#import <AppKit/AppKit.h>

typedef void (^TrayCallback)(int32_t, uint8_t, uint64_t);
// Keep the action tags in sync with TrayAction::from_tag. Zero requests
// current state from the coordinator without blocking menu tracking.
enum { Refresh, Region, FullDisplay, Recall, Translate, Draw, History, Shelf, Collage, Pause, Settings, Quit, Scroll, Record };

typedef struct { unichar key; uint32_t flags; } Shortcut;
@interface CrispTray : NSObject <NSMenuDelegate, NSApplicationDelegate> {
    Shortcut shortcuts[Record + 1];
}
@property(nonatomic, strong) NSStatusItem *item;
@property(nonatomic, copy) TrayCallback notify;
@property(nonatomic) uint64_t generation;
@property(nonatomic) uint64_t count;
@property(nonatomic) bool paused;
@property(nonatomic) bool captureDisabled;
@property(nonatomic) bool tracking;
@end

// Accessed exclusively on the main thread. Cross-thread commands carry only
// scalar values, so queued work cannot keep an agent or old callback alive.
static CrispTray *tray;

static void stopTray(void) {
    [NSApp stop:nil];
    // Wake nextEventMatchingMask when stop came from a dispatch block.
    [NSApp postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined
        location:NSZeroPoint modifierFlags:0 timestamp:0 windowNumber:0 context:nil
        subtype:0 data1:0 data2:0] atStart:YES];
}

@implementation CrispTray
// Finder normally reopens a running bundle without invoking main again.
- (BOOL)applicationShouldHandleReopen:(NSApplication *)app hasVisibleWindows:(BOOL)visible {
    self.notify(History, self.paused, self.count);
    return NO;
}

- (void)applyShortcut:(NSMenuItem *)item {
    Shortcut hint = shortcuts[item.tag];
    item.keyEquivalent = hint.key ? [NSString stringWithCharacters:&hint.key length:1] : @"";
    item.keyEquivalentModifierMask =
        (hint.flags & 1 ? NSEventModifierFlagCommand : 0) |
        (hint.flags & 2 ? NSEventModifierFlagOption : 0) |
        (hint.flags & 4 ? NSEventModifierFlagShift : 0) |
        (hint.flags & 8 ? NSEventModifierFlagControl : 0);
}

- (void)setShortcut:(Shortcut)shortcut tag:(NSInteger)tag {
    if (tag <= Refresh || tag > Record) return;
    shortcuts[tag] = shortcut;
    if (self.item.menu.numberOfItems)
        [self applyShortcut:[self.item.menu itemWithTag:tag]];
}

- (void)add:(NSString *)title tag:(NSInteger)tag {
    NSMenuItem *entry = [self.item.menu addItemWithTitle:title action:@selector(selected:)
                                          keyEquivalent:@""];
    entry.target = self;
    entry.tag = tag;
    [self applyShortcut:entry];
}

- (void)updateState {
    NSMenu *menu = self.item.menu;
    [menu itemWithTag:Region].enabled = !self.captureDisabled;
    [menu itemWithTag:FullDisplay].enabled = !self.captureDisabled;
    [menu itemWithTag:Scroll].enabled = !self.captureDisabled;
    [menu itemWithTag:Pause].state = self.paused ? NSControlStateValueOn : NSControlStateValueOff;
    [menu itemWithTag:History].title =
        [NSString stringWithFormat:@"Clipboard History (%llu)", self.count];
}

// Defer menu item construction and formatting until the first click.
- (void)menuNeedsUpdate:(NSMenu *)menu {
    if (!menu.numberOfItems) {
        [self add:@"Capture Region" tag:Region];
        [self add:@"Capture Full Display" tag:FullDisplay];
        [self add:@"Scroll Capture" tag:Scroll];
        [self add:@"Record Region" tag:Record];
        [self add:@"Recall Last Capture" tag:Recall];
        [self add:@"Translate Screen Region" tag:Translate];
        [self add:@"Whiteboard / Draw" tag:Draw];
        [menu addItem:NSMenuItem.separatorItem];
        [self add:@"Clipboard History" tag:History];
        [self add:@"Top Staging Shelf" tag:Shelf];
        [self add:@"Collage Studio" tag:Collage];
        [self add:@"Pause Clipboard History" tag:Pause];
        [menu addItem:NSMenuItem.separatorItem];
        [self add:@"Settings & Permissions..." tag:Settings];
        [self add:@"Quit Crisp" tag:Quit];
    }
    [self updateState];
}

- (void)menuWillOpen:(NSMenu *)menu {
    self.tracking = true;
    self.notify(Refresh, self.paused, self.count);
}

- (void)menuDidClose:(NSMenu *)menu {
    self.tracking = false;
}

- (void)selected:(NSMenuItem *)sender {
    // Only the coordinator can confirm that the monitor actually paused.
    bool requested = sender.tag == Pause ? !self.paused : self.paused;
    self.notify((int32_t)sender.tag, requested, self.count);
    if (sender.tag == Quit) stopTray();
}
@end

static NSImage *icon(void) {
    NSImage *image = [NSImage imageWithSize:NSMakeSize(18, 18) flipped:YES
        drawingHandler:^BOOL(NSRect __unused frame) {
            [NSColor.blackColor setStroke];
            NSBezierPath *corners = [NSBezierPath bezierPath];
            corners.lineWidth = 1.75;
            corners.lineCapStyle = NSLineCapStyleRound;
            corners.lineJoinStyle = NSLineJoinStyleRound;
            [corners moveToPoint:NSMakePoint(4.5, 14.8)];
            [corners appendBezierPathWithArcFromPoint:NSMakePoint(4.5, 4.5)
                                              toPoint:NSMakePoint(14.8, 4.5) radius:2.1];
            [corners lineToPoint:NSMakePoint(14.8, 4.5)];
            [corners moveToPoint:NSMakePoint(13.5, 3.2)];
            [corners appendBezierPathWithArcFromPoint:NSMakePoint(13.5, 13.5)
                                              toPoint:NSMakePoint(3.2, 13.5) radius:2.1];
            [corners lineToPoint:NSMakePoint(3.2, 13.5)];
            [corners stroke];
            return YES;
        }];
    image.template = YES;
    image.accessibilityDescription = @"Crisp";
    return image;
}

uint64_t crisp_tray_create(bool paused, uint64_t count, TrayCallback notify) {
    @autoreleasepool {
        if (!NSThread.isMainThread || tray || NSApp.running) return 0;
        NSApplication *app = NSApplication.sharedApplication;
        if (app.activationPolicy != NSApplicationActivationPolicyAccessory &&
            ![app setActivationPolicy:NSApplicationActivationPolicyAccessory]) return 0;
        NSStatusItem *item = [NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
        if (!item) return 0;
        static uint64_t next = 1;
        tray = [CrispTray new];
        app.delegate = tray;
        tray.item = item;
        tray.notify = notify;
        tray.generation = next++;
        tray.paused = paused;
        tray.count = count;
        item.button.image = icon();
        item.button.toolTip = @"Crisp";
        item.menu = [[NSMenu alloc] initWithTitle:@"Crisp"];
        item.menu.autoenablesItems = NO;
        item.menu.delegate = tray;
        return tray.generation;
    }
}

void crisp_tray_update(uint64_t generation, bool paused, uint64_t count, bool captureDisabled) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (tray.generation != generation) return;
        tray.paused = paused;
        tray.count = count;
        tray.captureDisabled = captureDisabled;
        if (tray.tracking) [tray updateState];
    });
}

void crisp_tray_stop(uint64_t generation) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (tray.generation != generation) return;
        [tray.item.menu cancelTracking];
        stopTray();
    });
}

void crisp_tray_run(void) {
    @autoreleasepool { [NSApp run]; }
}

void crisp_tray_destroy(void) {
    @autoreleasepool {
        if (NSApp.delegate == tray) NSApp.delegate = nil;
        tray.item.menu.delegate = nil;
        [NSStatusBar.systemStatusBar removeStatusItem:tray.item];
        tray = nil;
    }
}

void crisp_tray_key(uint64_t generation, int32_t tag, unichar key, uint32_t flags) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (tray.generation != generation) return;
        [tray setShortcut:(Shortcut){ key, flags } tag:tag];
    });
}

bool crisp_hotkey_prepare(void) {
    @autoreleasepool {
        return NSThread.isMainThread && !NSApp.running &&
            [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyAccessory];
    }
}

void crisp_hotkey_stop(void) {
    dispatch_async(dispatch_get_main_queue(), ^{ stopTray(); });
}
