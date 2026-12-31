#import <ApplicationServices/ApplicationServices.h>
#import <QuartzCore/QuartzCore.h>

// AX timeouts are per message. Recompute the remaining budget for each
// attribute and never pass zero (which resets the system default).
static CFTypeRef copyAttribute(AXUIElementRef element, CFStringRef key, double end) {
    float seconds = (float)(end - CACurrentMediaTime());
    if (seconds <= 0 || AXUIElementSetMessagingTimeout(element, seconds)) return NULL;
    CFTypeRef value = NULL;
    AXUIElementCopyAttributeValue(element, key, &value);
    return value;
}

#import <Foundation/Foundation.h>
#import <unistd.h>

static BOOL frameOf(AXUIElementRef node, double end, CGRect *frame) {
    CFTypeRef pos = copyAttribute(node, kAXPositionAttribute, end);
    CFTypeRef size = pos ? copyAttribute(node, kAXSizeAttribute, end) : NULL;
    BOOL valid = pos && size && CFGetTypeID(pos) == AXValueGetTypeID() &&
        CFGetTypeID(size) == AXValueGetTypeID() &&
        AXValueGetValue(pos, kAXValueCGPointType, &frame->origin) &&
        AXValueGetValue(size, kAXValueCGSizeType, &frame->size) &&
        frame->size.width > 0 && frame->size.height > 0 &&
        isfinite(CGRectGetMaxX(*frame)) && isfinite(CGRectGetMaxY(*frame));
    if (pos) CFRelease(pos);
    if (size) CFRelease(size);
    return valid;
}

static pid_t ownerAt(CGWindowID *number, CGPoint point, CGRect *frame) {
    CGWindowListOption options = *number ? kCGWindowListOptionIncludingWindow :
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements;
    NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(options, *number));
    for (NSDictionary *window in windows) {
        CGWindowID idValue = [window[(__bridge id)kCGWindowNumber] unsignedIntValue];
        pid_t pid = [window[(__bridge id)kCGWindowOwnerPID] intValue];
        NSDictionary *bounds = window[(__bridge id)kCGWindowBounds];
        if (!idValue || (*number && idValue != *number) || pid <= 0 || pid == getpid() ||
            ![window[(__bridge id)kCGWindowIsOnscreen] boolValue] ||
            [window[(__bridge id)kCGWindowLayer] intValue] != kCGNormalWindowLevel ||
            [window[(__bridge id)kCGWindowAlpha] doubleValue] <= 0 ||
            !bounds || !CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)bounds, frame) ||
            !CGRectContainsPoint(*frame, point)) continue;
        *number = idValue;
        return pid;
    }
    return 0;
}

static bool owned(AXUIElementRef node, pid_t pid) {
    pid_t actual = 0;
    return node && CFGetTypeID(node) == AXUIElementGetTypeID() &&
        AXUIElementGetPid(node, &actual) == kAXErrorSuccess && actual == pid;
}

void crisp_ax_elements(double x, double y, double seconds, CGWindowID number,
                       int (^matches)(double, double, double, double),
                       void (^visit)(double, double, double, double)) {
    @autoreleasepool {
        double end = CACurrentMediaTime() + seconds;
        if (seconds <= 0 || !AXIsProcessTrusted()) return;
        CGPoint point = CGPointMake(x, y);
        CGRect frame;
        pid_t pid = ownerAt(&number, point, &frame);
        if (!pid || !matches(frame.origin.x, frame.origin.y, frame.size.width, frame.size.height)) return;

        // Scope the hit to the owner even when our panel covers the screen.
        AXUIElementRef app = AXUIElementCreateApplication(pid);
        if (!app) return;
        AXUIElementRef node = NULL;
        float remaining = (float)(end - CACurrentMediaTime());
        if (remaining > 0 && !AXUIElementSetMessagingTimeout(app, remaining))
            AXUIElementCopyElementAtPosition(app, (float)x, (float)y, &node);
        CFRelease(app);

        // Only publish a path that reaches the matching AX window. A single
        // application may have several overlapping windows at the same point.
        CGRect path[16];
        int count = 0;
        bool matched = false;
        for (int i = 0; i < 20 && owned(node, pid) && CACurrentMediaTime() < end; ++i) {
            CGRect r;
            if (frameOf(node, end, &r)) {
                if (CGRectEqualToRect(r, frame)) {
                    CFTypeRef role = copyAttribute(node, kAXRoleAttribute, end);
                    matched = role && CFEqual(role, kAXWindowRole);
                    if (role) CFRelease(role);
                    if (matched) break;
                }
                if (count < 16 && CGRectContainsPoint(r, point) && CGRectContainsRect(frame, r))
                    path[count++] = r;
            }
            AXUIElementRef parent = (AXUIElementRef)copyAttribute(node, kAXParentAttribute, end);
            CFRelease(node);
            node = parent;
        }
        if (node) CFRelease(node);
        CGRect current;
        if (!matched || CACurrentMediaTime() >= end || ownerAt(&number, point, &current) != pid ||
            !CGRectEqualToRect(frame, current)) return;
        for (int i = 0; i < count; ++i) {
            CGRect r = path[i];
            visit(r.origin.x, r.origin.y, r.size.width, r.size.height);
        }
    }
}
