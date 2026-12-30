#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <Carbon/Carbon.h>
#import <signal.h>
#import <stdatomic.h>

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

// Retain just the last explicit snapshot. Workspace notifications never
// replace it. isEqual: distinguishes launches even if macOS recycles a PID.
static NSRunningApplication *previousApp;
static NSString *previousIdentity;

static int readFrontmost(char *bundle, char *title, size_t capacity, bool saveTarget) {
    @autoreleasepool {
        NSRunningApplication *app = NSWorkspace.sharedWorkspace.frontmostApplication;
        NSString *identity = app.bundleIdentifier ?: app.executableURL.path;
        NSString *name = app.localizedName ?: @"";
        pid_t pid = app.processIdentifier;
        bool valid = pid > 0 && identity.length &&
            [identity getCString:bundle maxLength:capacity encoding:NSUTF8StringEncoding] &&
            [name getCString:title maxLength:capacity encoding:NSUTF8StringEncoding];
        if (saveTarget) {
            @synchronized (NSRunningApplication.class) {
                previousApp = valid ? app : nil;
                previousIdentity = valid ? [identity copy] : nil;
            }
        }
        return valid ? pid : (app ? -1 : 0);
    }
}

int crisp_frontmost(char *bundle, char *title, size_t capacity) {
    return readFrontmost(bundle, title, capacity, false);
}

int crisp_capture_focus_target(char *bundle, char *title, size_t capacity) {
    return readFrontmost(bundle, title, capacity, true);
}

// Call with the target lock held. A PID or bundle identifier alone can be
// reused by another launch of the very same app.
static bool matchesTarget(NSRunningApplication *app, pid_t pid) {
    NSString *identity = app.bundleIdentifier ?: app.executableURL.path;
    return app && !app.terminated && app.processIdentifier == pid &&
        previousApp && !previousApp.terminated && [app isEqual:previousApp] &&
        [identity isEqualToString:previousIdentity];
}

int crisp_restore_focus(pid_t pid) {
    @autoreleasepool {
        if (pid <= 0 || kill(pid, 0) != 0) return 0;
        NSRunningApplication *target =
            [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        @synchronized (NSRunningApplication.class) {
            if (!matchesTarget(target, pid)) return 0;
        }
        if ([target isEqual:NSWorkspace.sharedWorkspace.frontmostApplication]) return 1;
        return [target activateWithOptions:0] ? 1 : -1;
    }
}

bool crisp_ax_trusted(void) {
    return AXIsProcessTrusted();
}

bool crisp_open_permission_settings(bool accessibility) {
    @autoreleasepool {
        // The first system prompt has its own Open Settings button. Opening
        // the pane at the same time hides that prompt behind other windows.
        // A previous build's prompt does not belong to this executable. In
        // particular, installing a different ad hoc build changes its TCC
        // identity. Only suppress repeat prompts in this UI process.
        static atomic_bool requested[2];
        bool granted = accessibility ? AXIsProcessTrusted() : CGPreflightScreenCaptureAccess();
        if (!granted && !atomic_exchange(&requested[accessibility], true)) {
            if (accessibility) {
                NSDictionary *options = @{(__bridge NSString *)kAXTrustedCheckOptionPrompt: @YES};
                AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)options);
            } else {
                CGRequestScreenCaptureAccess();
            }
            return true;
        }
        // macOS can suppress repeat prompts, especially after a denial.
        NSString *pane = accessibility
            ? @"x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            : @"x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
        return [NSWorkspace.sharedWorkspace openURL:[NSURL URLWithString:pane]];
    }
}

static bool canPaste(pid_t pid) {
    if (pid <= 0 || !AXIsProcessTrusted() || kill(pid, 0) != 0) return false;
    NSRunningApplication *live =
        [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
    NSRunningApplication *app = NSWorkspace.sharedWorkspace.frontmostApplication;
    return matchesTarget(live, pid) && matchesTarget(app, pid);
}

int crisp_send_paste(pid_t pid) {
    @autoreleasepool {
        NSRunningApplication *target;
        @synchronized (NSRunningApplication.class) {
            if (!canPaste(pid)) return 0;
            target = previousApp;
        }
        CGEventRef down = CGEventCreateKeyboardEvent(NULL, kVK_ANSI_V, true);
        CGEventRef up = CGEventCreateKeyboardEvent(NULL, kVK_ANSI_V, false);
        if (!down || !up) {
            if (down) CFRelease(down);
            if (up) CFRelease(up);
            return -1;
        }
        CGEventSetFlags(down, kCGEventFlagMaskCommand);
        CGEventSetFlags(up, kCGEventFlagMaskCommand);
        // Check again after allocation. Address both events to the same PID,
        // so a focus change cannot redirect either event to a different app.
        bool ready;
        @synchronized (NSRunningApplication.class) {
            ready = [target isEqual:previousApp] && canPaste(pid);
            if (ready) {
                CGEventPostToPid(pid, down);
                CGEventPostToPid(pid, up);
            }
        }
        CFRelease(down);
        CFRelease(up);
        return ready ? 1 : 0;
    }
}

int crisp_scroll_wheel(double x, double y, int32_t delta) {
    CGEventRef wheel = CGEventCreateScrollWheelEvent2(NULL, kCGScrollEventUnitPixel, 1, delta, 0, 0);
    if (!wheel) return -1;
    CGEventSetLocation(wheel, CGPointMake(x, y));
    CGEventSetFlags(wheel, 0);
    bool trusted = AXIsProcessTrusted();
    if (trusted) CGEventPost(kCGHIDEventTap, wheel);
    CFRelease(wheel);
    return trusted ? 1 : 0;
}
