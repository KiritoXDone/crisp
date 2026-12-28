#import <Carbon/Carbon.h>
#import <Foundation/Foundation.h>

typedef struct { uint32_t identifier, modifiers, key; } Hotkey;

@interface CrispHotkeys : NSObject {
@public
    OSType signature;
    EventHandlerRef handler;
    EventHotKeyRef *keys;
    size_t registered;
    void (^notify)(uint32_t);
}
@end

@implementation CrispHotkeys
- (void)dealloc {
    while (registered) UnregisterEventHotKey(keys[--registered]);
    if (handler) RemoveEventHandler(handler);
    free(keys);
}
@end

static OSStatus pressed(EventHandlerCallRef next, EventRef event, void *context) {
    (void)next;
    CrispHotkeys *group = (__bridge CrispHotkeys *)context;
    EventHotKeyID hotkey;
    OSStatus result = GetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID,
                                        NULL, sizeof(hotkey), NULL, &hotkey);
    if (result != noErr || hotkey.signature != group->signature) return eventNotHandledErr;
    group->notify(hotkey.id);
    return noErr;
}

void *crisp_register_hotkeys(const Hotkey *specs, size_t count,
                              void (^notify)(uint32_t), OSStatus *status) {
    @autoreleasepool {
        if (!NSThread.isMainThread) { *status = paramErr; return NULL; }
        static OSType nextSignature = 'Crsp';
        CrispHotkeys *group = [CrispHotkeys new];
        group->signature = nextSignature++;
        group->notify = [notify copy];
        group->keys = calloc(count, sizeof(EventHotKeyRef));
        if (!group->keys) { *status = memFullErr; return NULL; }
        EventTypeSpec type = {kEventClassKeyboard, kEventHotKeyPressed};
        EventTargetRef target = GetApplicationEventTarget();
        *status = InstallEventHandler(target, pressed, 1, &type, (__bridge void *)group,
                                      &group->handler);
        if (*status != noErr) return NULL;
        for (size_t i = 0; i < count; ++i) {
            EventHotKeyID key = {group->signature, specs[i].identifier};
            *status = RegisterEventHotKey(specs[i].key, specs[i].modifiers, key, target,
                                          kEventHotKeyExclusive, &group->keys[i]);
            if (*status != noErr) return NULL; // ARC rolls back the partial group.
            ++group->registered;
        }
        return (__bridge_retained void *)group;
    }
}

void crisp_unregister_hotkeys(void *group) {
    @autoreleasepool { (void)CFBridgingRelease(group); }
}
