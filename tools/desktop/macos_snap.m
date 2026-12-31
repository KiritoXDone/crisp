// End-to-end verification on an isolated macOS desktop. Crisp receives no
// fixture geometry or test hooks. Use ScreenCaptureKit on our own AppKit
// window and compare a new clipboard or file export against that crop.
#import <AppKit/AppKit.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <CoreVideo/CoreVideo.h>

static void pump(double duration) {
    NSDate *until = [NSDate dateWithTimeIntervalSinceNow:duration];
    while (until.timeIntervalSinceNow > 0) @autoreleasepool {
        NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny
                                           untilDate:[NSDate dateWithTimeIntervalSinceNow:.01]
                                              inMode:NSDefaultRunLoopMode dequeue:YES];
        if (event) [NSApp sendEvent:event];
    }
}

static void require(BOOL ok, const char *message) {
    if (!ok) {
        fprintf(stderr, "FAIL %s\n", message);
        exit(1);
    }
}

// Sample the fixture's own window. This does not grant Crisp permission to
// capture the desktop and cannot silently substitute a generated test image.
static NSData *sample(NSWindow *window, NSRect targetRect) {
    CGWindowID wid = (CGWindowID)window.windowNumber;
    CGSize size = window.frame.size;
    __block NSData *sampled = nil;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    [SCShareableContent getCurrentProcessShareableContentWithCompletionHandler:
        ^(SCShareableContent *content, NSError *error) {
        for (SCWindow *target in content.windows) {
            if (target.windowID != wid || !target.onScreen) continue;
            SCContentFilter *filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:target];
            SCStreamConfiguration *config = [SCStreamConfiguration new];
            config.width = size.width;
            config.height = size.height;
            config.ignoreShadowsSingleWindow = YES;
            config.showsCursor = NO;
            config.colorSpaceName = kCGColorSpaceSRGB;
            config.pixelFormat = kCVPixelFormatType_32BGRA;
            [SCScreenshotManager captureSampleBufferWithFilter:filter configuration:config
                completionHandler:^(CMSampleBufferRef sample, NSError *failure) {
                CVPixelBufferRef image = sample ? CMSampleBufferGetImageBuffer(sample) : NULL;
                require(!failure && image && CVPixelBufferGetWidth(image) == size.width &&
                        CVPixelBufferGetHeight(image) == size.height &&
                        CVPixelBufferGetPixelFormatType(image) == kCVPixelFormatType_32BGRA &&
                        !CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly),
                        "ScreenCaptureKit window pixels");
                NSMutableData *pixels = [NSMutableData data];
                const uint8_t *src = CVPixelBufferGetBaseAddress(image);
                size_t stride = CVPixelBufferGetBytesPerRow(image);
                for (size_t y = NSMinY(targetRect); y < NSMaxY(targetRect); y++)
                    [pixels appendBytes:src + y * stride + (size_t)NSMinX(targetRect) * 4
                                length:(size_t)NSWidth(targetRect) * 4];
                sampled = pixels;
                CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
                dispatch_semaphore_signal(done);
            }];
            return;
        }
        if (error) NSLog(@"%@", error);
        dispatch_semaphore_signal(done);
    }];
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:8];
    while (dispatch_semaphore_wait(done, DISPATCH_TIME_NOW)) {
        require(deadline.timeIntervalSinceNow > 0, "ScreenCaptureKit timed out");
        pump(.02);
    }
    require(sampled != nil, "ScreenCaptureKit did not find the fixture");
    return sampled;
}

static NSData *pixels(CGImageRef image, CGSize size) {
    require(image && CGImageGetWidth(image) == size.width && CGImageGetHeight(image) == size.height,
            "unexpected crop dimensions");
    NSMutableData *rgba = [NSMutableData dataWithLength:size.width * size.height * 4];
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGBitmapInfo mode = kCGBitmapByteOrder32Little | (uint32_t)kCGImageAlphaPremultipliedFirst;
    CGContextRef bitmap = CGBitmapContextCreate(rgba.mutableBytes, size.width, size.height, 8,
                                                4 * size.width, space, mode);
    require(bitmap != NULL, "sRGB context");
    CGContextDrawImage(bitmap, (CGRect){CGPointZero, size}, image);
    CGContextRelease(bitmap);
    CGColorSpaceRelease(space);
    return rgba;
}

static NSRect rect(NSView *view) {
    NSRect bounds = [view isKindOfClass:NSButton.class]
        ? view.accessibilityFrame
        : [view.window convertRectToScreen:[view convertRect:view.bounds toView:nil]];
    bounds.origin.y = NSMaxY(view.window.frame) - NSMaxY(bounds);
    bounds.origin.x -= NSMinX(view.window.frame);
    return bounds;
}

int main(int argc, const char *argv[]) { @autoreleasepool {
    require((argc == 3 || argc == 4) && !strcmp(argv[1], "--isolated-desktop") &&
            (!strcmp(argv[2], "button") || !strcmp(argv[2], "card")),
            "usage: macos-snap --isolated-desktop card|button [/path/to/new.png]");
    BOOL useButton = !strcmp(argv[2], "button");
    NSString *file = argc == 4 ? [NSString stringWithUTF8String:argv[3]] : nil;
    NSFileManager *files = NSFileManager.defaultManager;
    if (argc == 4) {
        require(file.isAbsolutePath && [file.pathExtension.lowercaseString isEqual:@"png"] &&
                ![files fileExistsAtPath:file], "expected an absolute path to a new PNG");
    }
    [NSApplication sharedApplication];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
    [NSApp finishLaunching];
    NSScreen *screen = NSScreen.mainScreen;
    require(NSScreen.screens.count == 1 && screen.backingScaleFactor == 1,
            "use a single display at 1x");
    NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 780, 550)
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable
        backing:NSBackingStoreBuffered defer:NO];
    window.title = @"Crisp AppKit snap test";
    window.releasedWhenClosed = NO;
    window.backgroundColor = [NSColor colorWithSRGBRed:.88 green:.90 blue:.92 alpha:1];
    NSView *card = [[NSView alloc] initWithFrame:NSMakeRect(130, 150, 460, 300)];
    card.wantsLayer = YES;
    card.layer.backgroundColor = NSColor.whiteColor.CGColor;
    // Separate compositor samples can dither rounded corners differently.
    // Keep them outside the crop so every byte is independently verifiable.
    if (useButton) card.layer.cornerRadius = 14;
    [window.contentView addSubview:card];
    NSButton *button = [NSButton buttonWithTitle:@"Run" target:nil action:nil];
    button.frame = NSMakeRect(56, 162, 166, 64);
    button.bordered = NO;
    button.font = [NSFont systemFontOfSize:18];
    [card addSubview:button];
    window.initialFirstResponder = button;
    [window center];
    [NSApp activate];
    [window makeKeyAndOrderFront:nil];
    puts("Activate the test window by clicking the card away from Run.");
    fflush(stdout);
    NSDate *ready = [NSDate dateWithTimeIntervalSinceNow:20];
    while (!window.isKeyWindow || !NSApp.isActive) {
        require(ready.timeIntervalSinceNow > 0, "activate the AppKit test window");
        pump(.03);
    }
    [window makeFirstResponder:button];
    pump(.65);
    require(window.isVisible && NSContainsRect(screen.visibleFrame, window.frame), "window clipped");
    NSRect frame = window.frame;
    NSRect target = rect(useButton ? button : card);
    require(NSContainsRect(NSMakeRect(0, 0, frame.size.width, frame.size.height), target), "invalid target");
    NSData *expected = sample(window, target);
    NSPasteboard *board = file ? nil : NSPasteboard.generalPasteboard;
    NSInteger before = board.changeCount;
    printf("READY Run %.0f %.0f expected %s %.0f %.0f %.0f %.0f\n",
           NSMinX(frame) + NSMidX(rect(button)), NSMaxY(screen.frame) - NSMaxY(frame) + NSMidY(rect(button)),
           argv[2], NSMinX(frame) + NSMinX(target), NSMaxY(screen.frame) - NSMaxY(frame) + NSMinY(target),
           NSWidth(target), NSHeight(target));
    fflush(stdout);
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:120];
    while (file ? ![files fileExistsAtPath:file] : board.changeCount == before) {
        require(window.visible && NSEqualRects(frame, window.frame), "fixture moved or closed");
        require(deadline.timeIntervalSinceNow > 0, "no export within two minutes");
        pump(.05);
    }
    pump(.15);
    NSData *png = file ? [NSData dataWithContentsOfFile:file] : [board dataForType:NSPasteboardTypePNG];
    require(png.length >= 8 && !memcmp(png.bytes, "\x89PNG\r\n\x1a\n", 8), "expected a new PNG");
    NSBitmapImageRep *rep = [NSBitmapImageRep imageRepWithData:png];
    printf("PNG %ld x %ld\n", (long)rep.pixelsWide, (long)rep.pixelsHigh);
    NSData *actual = pixels(rep.CGImage, target.size);
    require([expected isEqualToData:actual], "export differs from the ScreenCaptureKit sample");
    printf("PASS %s %lu pixels matched\n", argv[2], (unsigned long)actual.length / 4);
    return 0;
}}
