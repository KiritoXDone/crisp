// Objective-C interop for asynchronous ScreenCaptureKit callbacks and AppKit.
#import <AppKit/AppKit.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <CoreMedia/CoreMedia.h>
#import <QuartzCore/QuartzCore.h>
#import <IOSurface/IOSurface.h>

typedef struct {
    uint32_t id, width, height, points, height_points;
    int32_t x, y;
    double hz;
    bool primary, p3;
} Display;

int crisp_preflight(void) {
    if (@available(macOS 14.0, *)) {
        if (![SCScreenshotManager class]) return -1;
        return CGPreflightScreenCaptureAccess() ? 1 : 0;
    }
    return -1;
}

int crisp_displays(Display *out, uint32_t capacity) {
    uint32_t count = 0;
    // Sleeping displays remain addressable in the WindowServer desktop. They
    // disappear from the active list even while NSScreen still reports them.
    if (CGGetOnlineDisplayList(0, NULL, &count) != kCGErrorSuccess || !count) return -1;
    if (count > capacity) return count;
    CGDirectDisplayID *ids = calloc(count, sizeof(*ids));
    if (!ids) return -1;
    if (CGGetOnlineDisplayList(count, ids, &count) != kCGErrorSuccess) {
        free(ids);
        return -1;
    }
    uint32_t used = 0;
    for (uint32_t i = 0; i < count; ++i) {
        CGDirectDisplayID id = ids[i];
        if (CGDisplayMirrorsDisplay(id) != kCGNullDirectDisplay) continue;
        CGRect bounds = CGDisplayBounds(id);
        CGDisplayModeRef mode = CGDisplayCopyDisplayMode(id);
        if (!mode || bounds.size.width <= 0) {
            if (mode) CGDisplayModeRelease(mode);
            free(ids);
            return -1;
        }
        size_t w = CGDisplayModeGetPixelWidth(mode);
        size_t h = CGDisplayModeGetPixelHeight(mode);
        // Match orientation to Quartz bounds (some drivers already swap axes).
        if ((w > h) != (bounds.size.width > bounds.size.height)) {
            size_t temp = w; w = h; h = temp;
        }
        CGColorSpaceRef color = CGDisplayCopyColorSpace(id);
        out[used++] = (Display){id, w, h, bounds.size.width, bounds.size.height,
                           bounds.origin.x, bounds.origin.y,
                           CGDisplayModeGetRefreshRate(mode), CGDisplayIsMain(id),
                           color && CGColorSpaceIsWideGamutRGB(color)};
        if (color) CGColorSpaceRelease(color);
        CGDisplayModeRelease(mode);
    }
    free(ids);
    return used;
}

// Metadata only. Quartz omits kCGWindowName when the caller lacks access.
bool crisp_windows(void (^visit)(uint32_t, uint32_t, const char *, const char *,
                                 double, double, double, double)) {
    @autoreleasepool {
        NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID));
        if (!windows) return false;
        for (NSDictionary *window in windows) {
            if ([window[(__bridge id)kCGWindowLayer] intValue] != kCGNormalWindowLevel ||
                ![window[(__bridge id)kCGWindowIsOnscreen] boolValue] ||
                [window[(__bridge id)kCGWindowAlpha] doubleValue] <= 0) continue;
            CGRect rect;
            NSDictionary *bounds = window[(__bridge id)kCGWindowBounds];
            if (!bounds || !CGRectMakeWithDictionaryRepresentation(
                    (__bridge CFDictionaryRef)bounds, &rect)) continue;
            uint32_t number = [window[(__bridge id)kCGWindowNumber] unsignedIntValue];
            int pid = [window[(__bridge id)kCGWindowOwnerPID] intValue];
            if (!number || pid <= 0) continue;
            NSString *owner = window[(__bridge id)kCGWindowOwnerName];
            NSString *title = window[(__bridge id)kCGWindowName];
            visit(number, pid, owner.UTF8String ?: "", title.UTF8String ?: "",
                  rect.origin.x, rect.origin.y, rect.size.width, rect.size.height);
        }
        return true;
    }
}

void *crisp_watch_foreground(void (^notify)(uint32_t, const char *, const char *)) {
    @autoreleasepool {
        NSNotificationCenter *center = NSWorkspace.sharedWorkspace.notificationCenter;
        id token = [center addObserverForName:NSWorkspaceDidActivateApplicationNotification
            object:nil queue:nil usingBlock:^(NSNotification *note) {
                @autoreleasepool {
                    NSRunningApplication *app = note.userInfo[NSWorkspaceApplicationKey];
                    NSString *identity = app.bundleIdentifier ?: app.executableURL.path;
                    // Unknown identity must clear any previous terminal projection.
                    notify(MAX(0, app.processIdentifier), identity.UTF8String ?: "",
                           app.localizedName.UTF8String ?: "");
                }
            }];
        return (__bridge_retained void *)token;
    }
}

void crisp_unwatch_foreground(void *token) {
    @autoreleasepool {
        [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:CFBridgingRelease(token)];
    }
}

int crisp_frontmost(char *bundle, char *title, size_t capacity) {
    @autoreleasepool {
        NSRunningApplication *app = NSWorkspace.sharedWorkspace.frontmostApplication;
        if (!app) return 0;
        NSString *identity = app.bundleIdentifier ?: app.executableURL.path;
        NSString *name = app.localizedName ?: @"";
        if (![identity getCString:bundle maxLength:capacity encoding:NSUTF8StringEncoding] ||
            ![name getCString:title maxLength:capacity encoding:NSUTF8StringEncoding]) return -1;
        return app.processIdentifier;
    }
}

// Used on the main thread by the signed host smoke test. No activation.
int crisp_host_status(void) {
    int flags = CGDisplayIsAsleep(CGMainDisplayID()) ? 4 : 0;
    if (NSRunningApplication.currentApplication.activationPolicy == NSApplicationActivationPolicyAccessory) flags |= 1;
    for (NSWindow *window in NSApp.windows) {
        if (![window isKindOfClass:NSPanel.class] || !window.visible) continue;
        NSWindowCollectionBehavior required = NSWindowCollectionBehaviorCanJoinAllSpaces |
                                              NSWindowCollectionBehaviorFullScreenAuxiliary;
        if ((window.styleMask & NSWindowStyleMaskNonactivatingPanel) &&
            (window.collectionBehavior & required) == required && !window.keyWindow) flags |= 2;
        for (CALayer *layer in window.contentView.layer.sublayers) {
            if (![layer.contents isKindOfClass:IOSurface.class]) continue;
            IOSurfaceRef surface = (__bridge IOSurfaceRef)layer.contents;
            CFTypeRef name = IOSurfaceCopyValue(surface, kIOSurfaceColorSpace);
            if (name) {
                if (CFEqual(name, kCGColorSpaceDisplayP3)) flags |= 8;
                if (CFEqual(name, kCGColorSpaceSRGB)) flags |= 16;
                CFRelease(name);
            }
        }
    }
    return flags;
}

// Only the synchronous copy below can see the Rust destination. On timeout
// ARC keeps the result slot alive until the last callback drops its block.
int crisp_capture(uint32_t displayID, uint32_t width, uint32_t height, bool p3,
                  uint8_t *dst, size_t length) {
    @autoreleasepool {
        if (@available(macOS 14.0, *)) {
            if (crisp_preflight() != 1) return -1;
            dispatch_semaphore_t done = dispatch_semaphore_create(0);
            __block id result = nil;
            [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                onScreenWindowsOnly:YES completionHandler:^(SCShareableContent *content, NSError *error) {
                SCDisplay *target = nil;
                for (SCDisplay *display in content.displays) {
                    if (display.displayID == displayID) { target = display; break; }
                }
                if (!target || error) { dispatch_semaphore_signal(done); return; }
                SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:target excludingWindows:@[]];
                SCStreamConfiguration *config = [SCStreamConfiguration new];
                config.width = width;
                config.height = height;
                config.showsCursor = NO;
                config.pixelFormat = kCVPixelFormatType_32BGRA;
                config.colorSpaceName = p3 ? kCGColorSpaceDisplayP3 : kCGColorSpaceSRGB;
                [SCScreenshotManager captureSampleBufferWithFilter:filter configuration:config
                    completionHandler:^(CMSampleBufferRef sample, NSError *failure) {
                    if (sample && !failure) result = (__bridge id)CMSampleBufferGetImageBuffer(sample);
                    dispatch_semaphore_signal(done);
                }];
            }];
            if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC))) return -2;
            CVPixelBufferRef image = (__bridge CVPixelBufferRef)result;
            size_t row = (size_t)width * 4;
            if (!image || !height || row > length / height ||
                CVPixelBufferGetPixelFormatType(image) != kCVPixelFormatType_32BGRA ||
                CVPixelBufferGetWidth(image) != width || CVPixelBufferGetHeight(image) != height ||
                CVPixelBufferGetBytesPerRow(image) < row ||
                CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) return -3;
            const uint8_t *src = CVPixelBufferGetBaseAddress(image);
            size_t stride = CVPixelBufferGetBytesPerRow(image);
            if (src) {
                if (row == stride) memcpy(dst, src, row * height);
                else for (size_t y = 0; y < height; ++y) memcpy(dst + y * row, src + y * stride, row);
            }
            CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
            return src ? 0 : -3;
        }
        return -1;
    }
}
