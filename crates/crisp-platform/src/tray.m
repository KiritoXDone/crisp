#import <AppKit/AppKit.h>

typedef void (^TrayCallback)(int32_t, uint8_t, uint64_t);
// Keep the action tags in sync with TrayAction::from_tag. Zero requests
// current state from the coordinator without blocking menu tracking.
enum { Refresh, Region, FullDisplay, Recall, Translate, Draw, History, Shelf, Collage, Pause, Settings, Quit };

@interface CrispTray : NSObject <NSMenuDelegate, NSApplicationDelegate>
@property(nonatomic, strong) NSStatusItem *item;
@property(nonatomic, copy) TrayCallback notify;
@property(nonatomic) uint64_t generation;
@property(nonatomic) uint64_t count;
@property(nonatomic) bool paused;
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

- (void)add:(NSString *)title tag:(NSInteger)tag key:(NSString *)key {
    NSMenuItem *entry = [self.item.menu addItemWithTitle:title action:@selector(selected:)
                                          keyEquivalent:key];
    if (key.length)
        entry.keyEquivalentModifierMask = NSEventModifierFlagOption | NSEventModifierFlagCommand;
    entry.target = self;
    entry.tag = tag;
}

- (void)updateState {
    NSMenu *menu = self.item.menu;
    [menu itemWithTag:Pause].state = self.paused ? NSControlStateValueOn : NSControlStateValueOff;
    [menu itemWithTag:History].title =
        [NSString stringWithFormat:@"Clipboard History (%llu)", self.count];
}

// Defer menu item construction and formatting until the first click.
- (void)menuNeedsUpdate:(NSMenu *)menu {
    if (!menu.numberOfItems) {
        [self add:@"Capture Region" tag:Region key:@"a"];
        [self add:@"Capture Full Display" tag:FullDisplay key:@"s"];
        [self add:@"Recall Last Capture" tag:Recall key:@""];
        [self add:@"Translate Screen Region" tag:Translate key:@""];
        [self add:@"Whiteboard / Draw" tag:Draw key:@""];
        [menu addItem:NSMenuItem.separatorItem];
        [self add:@"Clipboard History" tag:History key:@"v"];
        [self add:@"Top Staging Shelf" tag:Shelf key:@""];
        [self add:@"Collage Studio" tag:Collage key:@""];
        [self add:@"Pause Clipboard History" tag:Pause key:@""];
        [menu addItem:NSMenuItem.separatorItem];
        [self add:@"Settings & Permissions..." tag:Settings key:@""];
        [self add:@"Quit Crisp" tag:Quit key:@""];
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
    if (sender.tag == Pause) {
        self.paused = !self.paused;
        sender.state = self.paused ? NSControlStateValueOn : NSControlStateValueOff;
    }
    self.notify((int32_t)sender.tag, self.paused, self.count);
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

void crisp_tray_update(uint64_t generation, bool paused, uint64_t count) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (tray.generation != generation) return;
        tray.paused = paused;
        tray.count = count;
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
