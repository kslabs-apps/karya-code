// The live pill (`mac_pill.rs`): one NSStatusItem, there only while the app asks for it. A click opens the chat
// that waits longest (or runs), a right click or Control-click shows the menu.
#import <AppKit/AppKit.h>
#include <string.h>

static NSStatusItem *g_item = nil;
static NSString *g_front = nil;
static NSString *g_lines = nil;
static NSMutableArray<NSString *> *g_clicked = nil;

@interface KSPill : NSObject
@end

static KSPill *g_target = nil;

static void ks_pill_choose(NSString *thread) {
    if (g_clicked == nil) {
        g_clicked = [[NSMutableArray alloc] init];
    }
    [g_clicked addObject:[thread copy] ?: @""];
    [NSApp unhide:nil];
    [NSApp activateIgnoringOtherApps:YES];
    for (NSWindow *win in [NSApp windows]) {
        if (win.canBecomeMainWindow) {
            [win makeKeyAndOrderFront:nil];
            break;
        }
    }
}

@implementation KSPill

- (void)chosen:(NSMenuItem *)item {
    ks_pill_choose([item.representedObject isKindOfClass:[NSString class]] ? item.representedObject : @"");
}

- (void)clicked:(id)sender {
    (void)sender;
    NSEvent *event = [NSApp currentEvent];
    bool menu = event.type == NSEventTypeRightMouseUp || (event.modifierFlags & NSEventModifierFlagControl) != 0;
    if (!menu && event.type == NSEventTypeLeftMouseUp) {
        ks_pill_choose(g_front ?: @"");
        return;
    }
    // Also reached by VoiceOver and the keyboard, which get the menu.
    NSMenu *list = [[NSMenu alloc] init];
    list.autoenablesItems = NO;
    for (NSString *line in [g_lines componentsSeparatedByString:@"\n"]) {
        NSArray<NSString *> *part = [line componentsSeparatedByString:@"\t"];
        if (part.count < 3) {
            continue;
        }
        if ([part[0] isEqualToString:@"-"]) {
            [list addItem:[NSMenuItem separatorItem]];
            continue;
        }
        NSMenuItem *entry = [[NSMenuItem alloc] initWithTitle:part[2] action:@selector(chosen:) keyEquivalent:@""];
        if ([part[0] isEqualToString:@"h"] || [part[0] isEqualToString:@"s"]) {
            entry.action = nil;
            entry.enabled = NO;
        } else {
            entry.target = self;
            entry.representedObject = part[1];
        }
        [list addItem:entry];
    }
    // The item has a menu only while it is open, so that a plain click stays a click.
    g_item.menu = list;
    [g_item.button performClick:nil];
    g_item.menu = nil;
}

@end

void ks_mac_pill_show(const char *title_c, const char *front_c, const char *lines_c, const char *quota_c) {
    @autoreleasepool {
        if (![NSThread isMainThread] || title_c == NULL || front_c == NULL || lines_c == NULL) {
            return;
        }
        NSString *title = [NSString stringWithUTF8String:title_c] ?: @"";
        NSString *quota = quota_c != NULL ? ([NSString stringWithUTF8String:quota_c] ?: @"") : @"";
        g_front = [NSString stringWithUTF8String:front_c] ?: @"";
        g_lines = [NSString stringWithUTF8String:lines_c] ?: @"";
        if (g_item == nil) {
            g_target = [[KSPill alloc] init];
            g_item = [[NSStatusBar systemStatusBar] statusItemWithLength:NSVariableStatusItemLength];
            g_item.button.target = g_target;
            g_item.button.action = @selector(clicked:);
            [g_item.button sendActionOn:NSEventMaskLeftMouseUp | NSEventMaskRightMouseUp];
        }
        g_item.button.title = [@"\u25D4 " stringByAppendingString:title];
        g_item.button.toolTip = quota.length > 0 ? [NSString stringWithFormat:@"Karya Code · %@", quota] : @"Karya Code";
        g_item.button.accessibilityLabel = quota.length > 0
            ? [NSString stringWithFormat:@"Karya Code: %@ · %@", title, quota]
            : [@"Karya Code: " stringByAppendingString:title];
    }
}

void ks_mac_pill_hide(void) {
    @autoreleasepool {
        if (![NSThread isMainThread] || g_item == nil) {
            return;
        }
        [[NSStatusBar systemStatusBar] removeStatusItem:g_item];
        g_item = nil;
        g_target = nil;
    }
}

size_t ks_mac_pill_take_clicked(char *buf, size_t cap) {
    @autoreleasepool {
        if (buf == NULL || cap == 0 || ![NSThread isMainThread] || g_clicked.count == 0) {
            return 0;
        }
        NSString *thread = g_clicked.firstObject;
        [g_clicked removeObjectAtIndex:0];
        const char *utf8 = thread.UTF8String ?: "";
        size_t len = strlen(utf8);
        if (len >= cap) {
            len = cap - 1;
        }
        memcpy(buf, utf8, len);
        buf[len] = '\0';
        return len + 1;
    }
}
