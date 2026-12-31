// Test-only AppKit bridge. The driver touches only its own nonactivating NSPanel.
// Read the CPUI backing surface, never the desktop or another process's window.
#import <AppKit/AppKit.h>
#import <IOSurface/IOSurface.h>
#import <QuartzCore/QuartzCore.h>
#include <unistd.h>

static void fail(const char *why) {
    fprintf(stderr, "macos_panels: %s\n", why);
    _exit(1);
}

static NSScreen *target(void) {
    for (NSScreen *s in NSScreen.screens) {
        CGDirectDisplayID display = [s.deviceDescription[@"NSScreenNumber"] unsignedIntValue];
        if (display && CGDisplayIsBuiltin(display) && !CGDisplayIsMain(display)
            && !CGDisplayIsInMirrorSet(display)) return s;
    }
    fail("requires a built-in display extended beside an external primary display");
    return nil;
}

static void verify(NSWindow *w) {
    NSScreen *s = target();
    if (NSApp.active || w.keyWindow || w.mainWindow || ![w isKindOfClass:NSPanel.class]
        || !(w.styleMask & NSWindowStyleMaskNonactivatingPanel) || !w.ignoresMouseEvents
        || w.screen != s || !NSContainsRect(s.visibleFrame, w.frame))
        fail("panel must remain passive and entirely on the built-in display");
}

// Verify the native controls independently of the application's surface.
// NSButton frame coordinates are local to the container chosen by AppKit.
static CGFloat verifyTitleBar(NSWindow *w) {
    const NSWindowButton kinds[] = { NSWindowCloseButton, NSWindowMiniaturizeButton, NSWindowZoomButton };
    CGFloat previous = 0;
    for (size_t i = 0; i < 3; i++) {
        NSButton *button = [w standardWindowButton:kinds[i]];
        if (!button || button.hidden) fail("missing traffic light");
        NSRect rect = [button convertRect:button.bounds toView:nil];
        CGFloat left = NSMinX(rect);
        CGFloat center = NSHeight(w.frame) - NSMidY(rect);
        if ((i == 0 ? fabs(left - 20) > 0.5 : left <= previous) || fabs(center - 26) > 0.5) {
            fprintf(stderr, "traffic light %zu left %g center %g\n", i, left, center);
            fail("misaligned native title bar");
        }
        previous = NSMaxX(rect);
    }
    return previous;
}

static IOSurface *backing(CALayer *layer) {
    if ([layer.contents isKindOfClass:IOSurface.class]) return layer.contents;
    for (CALayer *child in layer.sublayers) {
        IOSurface *surface = backing(child);
        if (surface) return surface;
    }
    return nil;
}

static void saveFrame(NSWindow *w, NSString *name) {
    IOSurface *surface = backing(w.contentView.layer);
    IOSurfaceRef f = (__bridge IOSurfaceRef)surface;
    if (!f || IOSurfaceLock(f, kIOSurfaceLockReadOnly, NULL) != kIOReturnSuccess)
        fail("cannot read the CPUI surface");
    size_t width = IOSurfaceGetWidth(f), height = IOSurfaceGetHeight(f);
    size_t stride = IOSurfaceGetBytesPerRow(f);
    NSData *pixels = [NSData dataWithBytes:IOSurfaceGetBaseAddress(f) length:stride * height];
    IOSurfaceUnlock(f, kIOSurfaceLockReadOnly, NULL);
    CGDataProviderRef provider = CGDataProviderCreateWithCFData((__bridge CFDataRef)pixels);
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGImageRef image = CGImageCreate(width, height, 8, 32, stride, space,
        kCGBitmapByteOrder32Little | kCGImageAlphaPremultipliedFirst,
        provider, NULL, NO, kCGRenderingIntentDefault);
    CGDataProviderRelease(provider);
    CGColorSpaceRelease(space);
    if (!image) fail("invalid CPUI frame");
    NSBitmapImageRep *rep = [[NSBitmapImageRep alloc] initWithCGImage:image];
    CGImageRelease(image);
    NSString *path = [name stringByAppendingPathExtension:@"png"];
    if (![[rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}]
            writeToFile:path atomically:YES]) fail("cannot write snapshot");
}

// Local events only. Shift onto a row, wait beyond the tooltip delay, then
// compare both rounded ends with the unhovered group and with its middle.
static void advance(NSWindow *w, BOOL history) {
    static const struct Step {
        int tick;
        CGFloat x, y;
        int clicks;
        const char *frame;
    } settingsSteps[] = {
        {5, 0, 0, NO, "appearance"}, {6, 137, 159, YES, NULL}, {12, 0, 0, NO, "idle"},
        {13, 460, 163, NO, NULL}, {17, 0, 0, NO, "middle"},
        {18, 222, 163, NO, NULL}, {28, 0, 0, NO, "left"},
        {29, 209, 163, NO, NULL}, {32, 0, 0, NO, "margin"},
        {33, 777, 163, NO, NULL}, {43, 0, 0, NO, "right"},
        {44, 696, 163, NO, NULL}, {49, 0, 0, NO, "edit-link"},
        {50, 150, 159, NO, NULL}, {54, 0, 0, NO, "selected"},
        {55, 137, 377, YES, NULL}, {61, 0, 0, NO, "about"},
        {62, 137, 99, YES, NULL}, {68, 0, 0, NO, "general"},
    };
    static const struct Step historySteps[] = {
        // x = -1 targets the sidebar button next to the live traffic lights.
        {5, 0, 0, 0, "history"}, {7, -1, 26, 1, NULL}, {12, 0, 0, 0, "expanded"},
        {15, -1, 26, 1, NULL}, {20, 180, 109, 1, NULL}, {25, 0, 0, 0, "selection"},
        {33, 180, 109, 1, NULL}, {36, 180, 109, 2, NULL}, {43, 0, 0, 0, "copied"},
        {51, 0, 0, 0, "resized"}
    };
    const struct Step *steps = history ? historySteps : settingsSteps;
    size_t count = (history ? sizeof(historySteps) : sizeof(settingsSteps)) / sizeof(*steps);
    static int tick, index;
    verify(w);
    int phase = ++tick - steps[index].tick;
    if (phase < 0) return;
    if (steps[index].frame) {
        if (!w.visible) fail("window was not presented");
        verifyTitleBar(w);
        saveFrame(w, [NSString stringWithUTF8String:steps[index].frame]);
        if (history && !strcmp(steps[index].frame, "copied")) {
            NSRect frame = NSInsetRect(w.frame, -40, -20);
            if (!NSContainsRect(w.screen.visibleFrame, frame)) fail("no room to resize the panel");
            [w setFrame:frame display:YES];
        }
    } else {
        CGFloat x = steps[index].x < 0 ? verifyTitleBar(w) + 24 : steps[index].x;
        NSPoint pos = NSMakePoint(x, NSHeight(w.contentView.bounds) - steps[index].y);
        NSEventType kinds[] = {NSEventTypeMouseMoved, NSEventTypeLeftMouseDown, NSEventTypeLeftMouseUp};
        NSEvent *event = [NSEvent mouseEventWithType:kinds[phase] location:pos modifierFlags:0
            timestamp:NSProcessInfo.processInfo.systemUptime windowNumber:w.windowNumber
            context:nil eventNumber:tick clickCount:phase ? steps[index].clicks : 0 pressure:phase == 1 ? 1 : 0];
        if (phase == 0) [w.contentView mouseMoved:event];
        if (phase == 1) [w.contentView mouseDown:event];
        if (phase == 2) [w.contentView mouseUp:event];
        if (steps[index].clicks && phase < 2) return;
    }
    if (++index == count) _exit(0);
}

// Exercise the capture view itself. Never post input to the system, move the
// pointer, ask AppKit to activate a window or read pixels from the desktop.
static void advanceEditor(NSWindow *w) {
    enum { Shot, Drag, Click, Key };
    static const struct {
        int action;
        const char *text;
        CGFloat x, y, endX, endY;
        NSEventModifierFlags flags;
    } steps[] = {
        {Drag, NULL, 160, 80, 799.5, 399.5}, {Shot, "crop"},
        {Click, NULL, 564, 432}, {Drag, NULL, 260, 180, 359.5, 239.5}, {Shot, "black"},
        {Click, NULL, 660, 478}, {Shot, "mosaic"},
        {Click, NULL, 632, 478}, {Shot, "blur"},
        {Click, NULL, 564, 432}, {Click, NULL, 428, 478},
        {Drag, NULL, 400, 180, 499.5, 239.5}, {Shot, "white"},
        {Click, NULL, 588, 478}, {Key, "1", 18}, {Key, "a", 0},
        {Key, "7", 26}, {Key, "b", 11}, {Key, "d", 2}, {Key, "e", 14},
        {Shot, "color"}, {Key, "\r", 36}, {Drag, NULL, 540, 180, 639.5, 239.5},
        {Shot, "manual"}, {Click, NULL, 732, 478}, {Shot, "scan"},
        {Key, "z", 6, 0, 0, 0, NSEventModifierFlagCommand}, {Shot, "undo"},
        {Key, "Z", 6, 0, 0, 0, NSEventModifierFlagCommand | NSEventModifierFlagShift},
        {Shot, "redo"},
    };
    static int wait = 5, index, phase;
    verify(w);
    if (wait > 0) { --wait; return; }
    if (!w.visible || w.backingScaleFactor != 2) fail("expected a visible Retina editor");
    const typeof(steps[0]) *step = &steps[index];
    NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
    NSView *view = w.contentView;
    if (step->action == Shot) {
        saveFrame(w, [NSString stringWithUTF8String:step->text]);
    } else if (step->action == Key) {
        NSString *key = [NSString stringWithUTF8String:step->text];
        NSEvent *event = [NSEvent keyEventWithType:phase ? NSEventTypeKeyUp : NSEventTypeKeyDown
            location:NSZeroPoint modifierFlags:step->flags timestamp:now windowNumber:w.windowNumber
            context:nil characters:key charactersIgnoringModifiers:key.lowercaseString
            isARepeat:NO keyCode:(unsigned short)step->x];
        if (!phase++) { [view keyDown:event]; return; }
        [view keyUp:event];
    } else {
        BOOL drag = step->action == Drag;
        NSEventType type = phase == 0 ? NSEventTypeMouseMoved : phase == 1 ? NSEventTypeLeftMouseDown
            : phase == 2 && drag ? NSEventTypeLeftMouseDragged : NSEventTypeLeftMouseUp;
        NSPoint pos = NSMakePoint(drag && phase >= 2 ? step->endX : step->x,
            NSHeight(view.bounds) - (drag && phase >= 2 ? step->endY : step->y));
        NSEvent *event = [NSEvent mouseEventWithType:type location:pos modifierFlags:0
            timestamp:now windowNumber:w.windowNumber context:nil eventNumber:index
            clickCount:phase ? 1 : 0 pressure:phase == 1 ? 1 : 0];
        ++phase;
        if (type == NSEventTypeMouseMoved) { [view mouseMoved:event]; return; }
        if (type == NSEventTypeLeftMouseDown) { [view mouseDown:event]; return; }
        if (type == NSEventTypeLeftMouseDragged) { [view mouseDragged:event]; return; }
        [view mouseUp:event];
    }
    phase = 0;
    if (++index == sizeof(steps) / sizeof(*steps)) _exit(0);
    if (steps[index].action == Shot) wait = 4;
}

void crisp_test_guard_panel(void) {
    static NSWindow *panel;
    if (panel) {
        verify(panel);
        return;
    }
    for (NSWindow *w in NSApp.windows) {
        BOOL editor = [w.title isEqualToString:@"Crisp Capture"];
        BOOL history = [w.title isEqualToString:@"Clipboard history"];
        if (!editor && !history && ![w.title isEqualToString:@"Crisp settings"]) continue;
        if (w.visible || NSApp.active || w.keyWindow) fail("expected a hidden test panel");
        NSRect r = target().visibleFrame;
        w.ignoresMouseEvents = YES;
        [w setFrameOrigin:NSMakePoint(round(NSMidX(r) - NSWidth(w.frame) / 2),
                                     round(NSMidY(r) - NSHeight(w.frame) / 2))];
        verify(w);
        panel = w;
        NSNotificationCenter *notifications = NSNotificationCenter.defaultCenter;
        [notifications addObserverForName:NSApplicationDidChangeScreenParametersNotification
            object:nil queue:nil usingBlock:^(NSNotification *note) { fail("screen layout changed"); }];
        for (NSString *name in @[NSWindowDidBecomeKeyNotification, NSApplicationDidBecomeActiveNotification]) {
            [notifications addObserverForName:name object:nil queue:nil
                usingBlock:^(NSNotification *note) { fail("test took focus"); }];
        }
        [NSTimer scheduledTimerWithTimeInterval:0.07 repeats:YES block:^(NSTimer *timer) {
            if (editor) advanceEditor(w);
            else advance(w, history);
        }];
        return;
    }
    fail("missing test window before presentation");
}
