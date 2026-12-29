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

void crisp_ax_elements(double x, double y, double seconds,
                       void (^visit)(double, double, double, double)) {
    if (seconds <= 0 || !AXIsProcessTrusted()) return;
    double end = CACurrentMediaTime() + seconds;
    AXUIElementRef system = AXUIElementCreateSystemWide();
    if (!system) return;
    AXUIElementRef node = NULL;
    if (AXUIElementSetMessagingTimeout(system, (float)seconds) == kAXErrorSuccess) {
        AXUIElementCopyElementAtPosition(system, (float)x, (float)y, &node);
        // The timeout on the system-wide object also affects other AX calls.
        AXUIElementSetMessagingTimeout(system, 0);
    }
    CFRelease(system);
    for (int i = 0; node && i < 16 && CACurrentMediaTime() < end; ++i) {
        if (CFGetTypeID(node) != AXUIElementGetTypeID()) break;
        CFTypeRef pos = copyAttribute(node, kAXPositionAttribute, end);
        CFTypeRef size = pos ? copyAttribute(node, kAXSizeAttribute, end) : NULL;
        CGPoint p;
        CGSize s;
        if (pos && size && CFGetTypeID(pos) == AXValueGetTypeID() &&
            CFGetTypeID(size) == AXValueGetTypeID() &&
            AXValueGetValue(pos, kAXValueCGPointType, &p) &&
            AXValueGetValue(size, kAXValueCGSizeType, &s)) {
            visit(p.x, p.y, s.width, s.height);
        }
        if (pos) CFRelease(pos);
        if (size) CFRelease(size);
        AXUIElementRef parent = i == 15 ? NULL :
            (AXUIElementRef)copyAttribute(node, kAXParentAttribute, end);
        CFRelease(node);
        node = parent;
    }
    if (node) CFRelease(node);
}
