#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#import <UserNotifications/UserNotifications.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

// Status codes shared with Rust (`crates/ks-code-cli/src/mac_notify.rs`):
//   0 = Unbundled (not running inside a `.app` bundle with CFBundleIdentifier)
//   1 = NotDetermined (permission never asked yet)
//   2 = Authorized (authorized / provisional / ephemeral)
//   3 = Denied
static _Atomic int g_status = 1;
static _Atomic bool g_delegate_installed = false;
static _Atomic bool g_status_refreshed = false;

static NSLock *g_lock = nil;
static NSMutableArray<NSString *> *g_clicked_threads = nil;
static NSDictionary *g_pending_notice = nil;

static void ks_ensure_init(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        g_lock = [[NSLock alloc] init];
        g_clicked_threads = [[NSMutableArray alloc] init];
    });
}

static bool ks_is_bundled(void) {
    @autoreleasepool {
        NSBundle *bundle = [NSBundle mainBundle];
        NSString *ident = bundle.bundleIdentifier;
        NSString *path = bundle.bundlePath;
        if (ident == nil || ident.length == 0) {
            return false;
        }
        return [path hasSuffix:@".app"];
    }
}

static int ks_map_auth_status(UNAuthorizationStatus status) {
    switch (status) {
        case UNAuthorizationStatusAuthorized:
            return 2;
        case UNAuthorizationStatusDenied:
            return 3;
        case UNAuthorizationStatusNotDetermined:
            return 1;
        default:
            // Provisional / Ephemeral on newer macOS versions allow delivery.
            return 2;
    }
}

@interface KSNotifyDelegate : NSObject <UNUserNotificationCenterDelegate>
@end

@implementation KSNotifyDelegate

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completionHandler {
    (void)center;
    (void)notification;
    if (@available(macOS 11.0, *)) {
        completionHandler(UNNotificationPresentationOptionBanner |
                          UNNotificationPresentationOptionSound |
                          UNNotificationPresentationOptionList);
    } else {
        completionHandler(UNNotificationPresentationOptionSound);
    }
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
didReceiveNotificationResponse:(UNNotificationResponse *)response
         withCompletionHandler:(void (^)(void))completionHandler {
    (void)center;
    ks_ensure_init();
    NSDictionary *info = response.notification.request.content.userInfo;
    NSString *tid = info[@"thread_id"];
    if (![tid isKindOfClass:[NSString class]]) {
        tid = @"";
    }
    [g_lock lock];
    [g_clicked_threads addObject:[tid copy]];
    [g_lock unlock];

    dispatch_async(dispatch_get_main_queue(), ^{
        [NSApp activateIgnoringOtherApps:YES];
        for (NSWindow *win in [NSApp windows]) {
            if (win.canBecomeMainWindow) {
                [win makeKeyAndOrderFront:nil];
                break;
            }
        }
    });
    completionHandler();
}

@end

static KSNotifyDelegate *g_delegate = nil;

static void ks_install_delegate_locked(void) {
    if (atomic_load(&g_delegate_installed)) {
        return;
    }
    if (!ks_is_bundled()) {
        return;
    }
    bool expected = false;
    if (atomic_compare_exchange_strong(&g_delegate_installed, &expected, true)) {
        g_delegate = [[KSNotifyDelegate alloc] init];
        [UNUserNotificationCenter currentNotificationCenter].delegate = g_delegate;
    }
}

static void ks_deliver_now(NSString *title, NSString *body, NSString *thread_id) {
    ks_install_delegate_locked();
    UNMutableNotificationContent *content = [[UNMutableNotificationContent alloc] init];
    content.title = title ?: @"Karya Code";
    content.body = body ?: @"Karya Code needs you";
    content.sound = [UNNotificationSound defaultSound];
    if (thread_id != nil && thread_id.length > 0) {
        content.userInfo = @{@"thread_id": thread_id};
    }
    NSString *req_id = (thread_id != nil && thread_id.length > 0)
        ? [NSString stringWithFormat:@"karya-%@", thread_id]
        : @"karya-waiting";
    UNNotificationRequest *req = [UNNotificationRequest requestWithIdentifier:req_id
                                                                      content:content
                                                                      trigger:nil];
    [[UNUserNotificationCenter currentNotificationCenter] addNotificationRequest:req
                                                           withCompletionHandler:^(NSError *error) {
                                                               (void)error;
                                                           }];
}

static void ks_request_auth_internal(bool deliver_pending) {
    if (!ks_is_bundled()) {
        atomic_store(&g_status, 0);
        return;
    }
    if (getenv("KS_CODE_NO_OS_NOTICES") != NULL) {
        return;
    }
    ks_install_delegate_locked();
    UNAuthorizationOptions opts = UNAuthorizationOptionAlert |
                                  UNAuthorizationOptionSound |
                                  UNAuthorizationOptionBadge;
    [[UNUserNotificationCenter currentNotificationCenter]
        requestAuthorizationWithOptions:opts
                      completionHandler:^(BOOL granted, NSError *error) {
                          (void)error;
                          atomic_store(&g_status, granted ? 2 : 3);
                          ks_ensure_init();
                          NSDictionary *pending = nil;
                          [g_lock lock];
                          pending = g_pending_notice;
                          g_pending_notice = nil;
                          [g_lock unlock];
                          if (granted && deliver_pending && pending != nil) {
                              ks_deliver_now(pending[@"title"], pending[@"body"], pending[@"thread_id"]);
                          }
                      }];
}

int ks_mac_notify_is_bundled(void) {
    return ks_is_bundled() ? 1 : 0;
}

void ks_mac_notify_refresh_status(void) {
    @autoreleasepool {
        if (!ks_is_bundled()) {
            atomic_store(&g_status, 0);
            return;
        }
        if (getenv("KS_CODE_NO_OS_NOTICES") != NULL) {
            return;
        }
        ks_install_delegate_locked();
        atomic_store(&g_status_refreshed, true);
        [[UNUserNotificationCenter currentNotificationCenter]
            getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
                atomic_store(&g_status, ks_map_auth_status(settings.authorizationStatus));
            }];
    }
}

int ks_mac_notify_status(void) {
    if (!ks_is_bundled()) {
        atomic_store(&g_status, 0);
        return 0;
    }
    return atomic_load(&g_status);
}

void ks_mac_notify_install_delegate(void) {
    @autoreleasepool {
        if (!ks_is_bundled() || getenv("KS_CODE_NO_OS_NOTICES") != NULL) {
            return;
        }
        ks_install_delegate_locked();
    }
}

int ks_mac_notify_is_delegate_installed(void) {
    return atomic_load(&g_delegate_installed) ? 1 : 0;
}

void ks_mac_notify_request_permission(void) {
    @autoreleasepool {
        if (!ks_is_bundled() || getenv("KS_CODE_NO_OS_NOTICES") != NULL) {
            return;
        }
        ks_install_delegate_locked();
        [[UNUserNotificationCenter currentNotificationCenter]
            getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
                int st = ks_map_auth_status(settings.authorizationStatus);
                atomic_store(&g_status, st);
                if (st == 1) {
                    ks_request_auth_internal(false);
                }
            }];
    }
}

int ks_mac_notify_send(const char *title_c, const char *body_c, const char *thread_id_c) {
    @autoreleasepool {
        if (!ks_is_bundled()) {
            atomic_store(&g_status, 0);
            return 0;
        }
        if (getenv("KS_CODE_NO_OS_NOTICES") != NULL) {
            return 0;
        }
        ks_ensure_init();
        ks_install_delegate_locked();

        NSString *title = title_c ? [NSString stringWithUTF8String:title_c] : @"Karya Code";
        NSString *body = body_c ? [NSString stringWithUTF8String:body_c] : @"Karya Code needs you";
        NSString *thread_id = (thread_id_c && thread_id_c[0] != '\0')
            ? [NSString stringWithUTF8String:thread_id_c]
            : @"";

        // Query live settings asynchronously before deciding to request permission or send.
        [[UNUserNotificationCenter currentNotificationCenter]
            getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
                int st = ks_map_auth_status(settings.authorizationStatus);
                atomic_store(&g_status, st);
                if (st == 2) {
                    ks_deliver_now(title, body, thread_id);
                } else if (st == 1) {
                    [g_lock lock];
                    g_pending_notice = @{
                        @"title": title ?: @"Karya Code",
                        @"body": body ?: @"Karya Code needs you",
                        @"thread_id": thread_id ?: @"",
                    };
                    [g_lock unlock];
                    ks_request_auth_internal(true);
                }
                // st == 3 (Denied): silently drop, never fall back to osascript.
            }];

        int current = atomic_load(&g_status);
        return (current == 3) ? 3 : 2;
    }
}

size_t ks_mac_notify_take_clicked_thread(char *buf, size_t cap) {
    @autoreleasepool {
        if (buf == NULL || cap == 0) {
            return 0;
        }
        ks_ensure_init();
        NSString *tid = nil;
        [g_lock lock];
        if (g_clicked_threads.count > 0) {
            tid = g_clicked_threads[0];
            [g_clicked_threads removeObjectAtIndex:0];
        }
        [g_lock unlock];
        if (tid == nil) {
            return 0;
        }
        const char *utf8 = [tid UTF8String];
        if (utf8 == NULL) {
            buf[0] = '\0';
            return 1;
        }
        size_t len = strlen(utf8);
        if (len >= cap) {
            len = cap - 1;
        }
        memcpy(buf, utf8, len);
        buf[len] = '\0';
        // Return len + 1 so caller distinguishes empty thread_id (1 byte) from "no click" (0).
        return len + 1;
    }
}

void ks_mac_notify_set_badge(const char *label_c) {
    @autoreleasepool {
        if (getenv("KS_CODE_NO_OS_NOTICES") != NULL) {
            return;
        }
        NSString *label = (label_c && label_c[0] != '\0')
            ? [NSString stringWithUTF8String:label_c]
            : nil;
        dispatch_async(dispatch_get_main_queue(), ^{
            if (NSApp != nil) {
                [[NSApp dockTile] setBadgeLabel:label];
            }
        });
    }
}

// Awake (`awake.rs`): no sleep by itself and no App Nap while an agent works. UserInitiated alone is not enough:
// about 40 seconds after hiding, macOS makes a wait of 25 ms three times as long. Computing is never slowed.
void *ks_mac_awake_start(void) {
    @autoreleasepool {
        id<NSObject> activity = [[NSProcessInfo processInfo]
            beginActivityWithOptions:NSActivityUserInitiated | NSActivityLatencyCritical
                              reason:@"An agent is working in Karya Code"];
        return activity ? (void *)CFBridgingRetain(activity) : NULL;
    }
}

void ks_mac_awake_end(void *held) {
    @autoreleasepool {
        if (held) {
            [[NSProcessInfo processInfo] endActivity:CFBridgingRelease(held)];
        }
    }
}
