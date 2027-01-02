// OS pasteboard type inspection for Karya Code (`clipboard_tags.rs`).
// Compiled on macOS with zero extra Rust crates so `ks-code` keeps `#![forbid(unsafe_code)]`.
#import <AppKit/AppKit.h>
#include <string.h>

static void ks_append_unique_type(
    id type,
    NSMutableSet<NSString *> *seen,
    NSMutableArray<NSString *> *ordered
) {
    if (![type isKindOfClass:[NSString class]]) {
        return;
    }
    NSString *s = (NSString *)type;
    if (s.length == 0 || [seen containsObject:s]) {
        return;
    }
    [seen addObject:s];
    [ordered addObject:s];
}

size_t ks_mac_clipboard_tags_for_name(const char *name_c, char *buf, size_t cap) {
    if (buf == NULL || cap == 0) {
        return 0;
    }
    buf[0] = '\0';
    @autoreleasepool {
        NSPasteboard *pb = nil;
        if (name_c != NULL && name_c[0] != '\0') {
            NSString *name = [NSString stringWithUTF8String:name_c];
            if (name != nil) {
                pb = [NSPasteboard pasteboardWithName:name];
            }
        } else {
            pb = [NSPasteboard generalPasteboard];
        }
        if (pb == nil) {
            return 0;
        }
        NSMutableSet<NSString *> *seen = [[NSMutableSet alloc] init];
        NSMutableArray<NSString *> *ordered = [[NSMutableArray alloc] init];
        NSArray<NSPasteboardType> *types = [pb types];
        if (types != nil) {
            for (NSPasteboardType type in types) {
                ks_append_unique_type(type, seen, ordered);
            }
        }
        NSArray<NSPasteboardItem *> *items = [pb pasteboardItems];
        if (items != nil) {
            for (NSPasteboardItem *item in items) {
                for (NSPasteboardType type in item.types) {
                    ks_append_unique_type(type, seen, ordered);
                }
            }
        }
        size_t pos = 0;
        for (NSString *type in ordered) {
            const char *utf8 = [type UTF8String];
            if (utf8 == NULL || utf8[0] == '\0') {
                continue;
            }
            size_t len = strlen(utf8);
            size_t need = (pos > 0 ? 1 : 0) + len;
            if (pos + need >= cap) {
                continue;
            }
            if (pos > 0) {
                buf[pos++] = '\n';
            }
            memcpy(buf + pos, utf8, len);
            pos += len;
        }
        buf[pos] = '\0';
        return pos;
    }
}

size_t ks_mac_clipboard_create_test_pasteboard(
    const char *type_c,
    const char *text_c,
    char *name_buf,
    size_t name_cap
) {
    if (type_c == NULL || text_c == NULL || name_buf == NULL || name_cap == 0) {
        return 0;
    }
    name_buf[0] = '\0';
    @autoreleasepool {
        NSPasteboard *pb = [NSPasteboard pasteboardWithUniqueName];
        if (pb == nil || pb.name == nil) {
            return 0;
        }
        NSString *type = [NSString stringWithUTF8String:type_c];
        NSString *text = [NSString stringWithUTF8String:text_c];
        if (type == nil || text == nil) {
            [pb releaseGlobally];
            return 0;
        }
        [pb clearContents];
        NSPasteboardItem *item = [[NSPasteboardItem alloc] init];
        [item setString:text forType:NSPasteboardTypeString];
        if (type.length > 0 && ![type isEqualToString:NSPasteboardTypeString]) {
            [item setData:[NSData data] forType:type];
        }
        [pb writeObjects:@[item]];
        const char *utf8 = [pb.name UTF8String];
        if (utf8 == NULL) {
            [pb releaseGlobally];
            return 0;
        }
        size_t len = strlen(utf8);
        if (len >= name_cap) {
            [pb releaseGlobally];
            return 0;
        }
        memcpy(name_buf, utf8, len + 1);
        return len;
    }
}

void ks_mac_clipboard_release_named(const char *name_c) {
    if (name_c == NULL || name_c[0] == '\0') {
        return;
    }
    @autoreleasepool {
        NSString *name = [NSString stringWithUTF8String:name_c];
        if (name != nil) {
            NSPasteboard *pb = [NSPasteboard pasteboardWithName:name];
            [pb releaseGlobally];
        }
    }
}
