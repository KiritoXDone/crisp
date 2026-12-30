// Linked only into the isolated desktop-test build by macos_smoke.py.
// Keep every mouse event local to the test editor, even if another app has focus.
#import <AppKit/AppKit.h>

static void report(const char *step) {
    fprintf(stderr, "desktop-test: %s\n", step);
}

// Hit the default toolbar's More button and its first entry, Save PNG.
// The fixture is 1536 by 920 physical pixels, drawn from the top left.
static void click(NSWindow *window, BOOL menu) {
    CGFloat scale = window.backingScaleFactor;
    CGFloat right = 1536 / scale, bottom = 920 / scale;
    CGFloat h = window.contentView.bounds.size.height;
    BOOL below = bottom + 52 <= h;
    CGFloat y = below ? bottom + 32 : h - 32;
    if (menu) y += (below && y + 304 <= h) ? 45 : -285;
    NSPoint point = NSMakePoint(right - (menu ? 214 : 124), h - y);
    NSEventType events[] = {NSEventTypeMouseMoved, NSEventTypeLeftMouseDown, NSEventTypeLeftMouseUp};
    for (int i = 0; i < 3; ++i) {
        [window sendEvent:[NSEvent mouseEventWithType:events[i] location:point modifierFlags:0
            timestamp:NSProcessInfo.processInfo.systemUptime windowNumber:window.windowNumber
            context:nil eventNumber:1 clickCount:1 pressure:i == 1 ? 1 : 0]];
    }
}

static void advance(NSTimer *timer) {
    static enum { More, Save, Cancel, TypeName, Retry, Reopen, Choose, Closed, Retained } step;
    static NSInteger stable;
    NSWindow *editor = nil;
    for (NSWindow *window in NSApp.windows) {
        if (window.isVisible && [window.title isEqualToString:@"Crisp Capture"]) editor = window;
    }
    NSSavePanel *picker = [NSApp.modalWindow isKindOfClass:NSSavePanel.class]
        ? (NSSavePanel *)NSApp.modalWindow : nil;
    switch (step) {
    case More: case Save: case Retry: case Reopen:
        if (!editor || NSApp.modalWindow || ++stable < 5) return;
        stable = 0;
        click(editor, step == Save || step == Reopen);
        ++step;
        break;
    case Cancel: case Choose:
        if (![picker.message isEqual:@"Save PNG"] || ![picker.nameFieldStringValue hasPrefix:@"Crisp-"]
            || ![picker.nameFieldStringValue hasSuffix:@".png"] || ++stable < 3) return;
        stable = 0;
        if (step == Cancel) {
            if (NSProcessInfo.processInfo.environment[@"CRISP_DESKTOP_KEYBOARD"]) {
                // Only external keyboard input can satisfy this check. Local
                // sendEvent: would also pass with another app in front.
                step = TypeName;
                report("ready for filename");
                return;
            }
            report("cancel native picker");
            step = Retry;
            [picker cancel:nil];
        } else {
            report("native picker reopened");
            // Setting a live NSSavePanel's properties can change the local
            // proxy without changing the actual filename or folder onscreen.
            if (NSProcessInfo.processInfo.environment[@"CRISP_DESKTOP_CONFIRM"]) {
                step = Closed;
            } else {
                step = Retained;
                [picker cancel:nil];
            }
        }
        break;
    case TypeName:
        if (![picker.nameFieldStringValue.stringByDeletingPathExtension isEqual:@"crispfocus"]) return;
        report("first picker received filename");
        step = Retry; // Wait for a real Escape to dismiss the modal window.
        break;
    case Closed: case Retained:
        if (NSApp.modalWindow || (editor != nil) != (step == Retained) || ++stable < 3) return;
        report(step == Retained ? "editor retained" : "editor closed");
        [timer invalidate];
        break;
    }
}

@interface CrispDesktopDriver : NSObject
@end
@implementation CrispDesktopDriver
+ (void)load {
    @autoreleasepool {
        NSString *root = NSProcessInfo.processInfo.environment[@"CRISP_DESKTOP_TEST_DIR"];
        if (!root || ![NSProcessInfo.processInfo.arguments containsObject:@"--interactive"]) return;
        dispatch_async(dispatch_get_main_queue(), ^{
            NSTimer *timer = [NSTimer timerWithTimeInterval:0.15 repeats:YES block:^(NSTimer *t) {
                advance(t);
            }];
            [NSRunLoop.mainRunLoop addTimer:timer forMode:NSRunLoopCommonModes];
            [NSRunLoop.mainRunLoop addTimer:timer forMode:NSModalPanelRunLoopMode];
        });
    }
}
@end
