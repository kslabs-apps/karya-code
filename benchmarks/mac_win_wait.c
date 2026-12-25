/*
 * Polls CGWindowListCopyWindowInfo every 5 ms until a visible on-screen window
 * owned by a process whose executable path starts with argv[1] appears.
 * Deliberately avoids macOS Accessibility (AXUIElement) APIs so GPUI stays in
 * its non-a11y code path during speed measurements (Spec 27 Trap C).
 *
 * Build: cc -O2 -framework CoreGraphics -framework CoreFoundation -framework ApplicationServices mac_win_wait.c -o mac_win_wait
 * Usage: mac_win_wait <app_bundle_path> <timeout_seconds>
 * Output: <elapsed_ms> <pid>
 */
#include <CoreFoundation/CoreFoundation.h>
#include <CoreGraphics/CoreGraphics.h>
#include <libproc.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec / 1000000.0;
}

static int pid_matches_prefix(pid_t pid, const char *prefix) {
    char pathbuf[PROC_PIDPATHINFO_MAXSIZE];
    int len = proc_pidpath(pid, pathbuf, sizeof(pathbuf));
    if (len <= 0) {
        return 0;
    }
    return strncmp(pathbuf, prefix, strlen(prefix)) == 0;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s <app_bundle_path> [timeout_seconds]\n", argv[0]);
        return 2;
    }
    const char *prefix = argv[1];
    double timeout_ms = (argc >= 3 ? atof(argv[2]) : 40.0) * 1000.0;
    double start = now_ms();

    while ((now_ms() - start) < timeout_ms) {
        CFArrayRef list = CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID
        );
        if (list) {
            CFIndex count = CFArrayGetCount(list);
            for (CFIndex i = 0; i < count; i++) {
                CFDictionaryRef info = (CFDictionaryRef)CFArrayGetValueAtIndex(list, i);
                if (!info) continue;

                CFNumberRef layer_ref = (CFNumberRef)CFDictionaryGetValue(info, kCGWindowLayer);
                int layer = 0;
                if (!layer_ref || !CFNumberGetValue(layer_ref, kCFNumberIntType, &layer) || layer != 0) {
                    continue;
                }

                CFDictionaryRef bounds_ref = (CFDictionaryRef)CFDictionaryGetValue(info, kCGWindowBounds);
                CGRect bounds;
                if (!bounds_ref || !CGRectMakeWithDictionaryRepresentation(bounds_ref, &bounds)) {
                    continue;
                }
                if (bounds.size.width < 100.0 || bounds.size.height < 80.0) {
                    continue;
                }

                CFNumberRef pid_ref = (CFNumberRef)CFDictionaryGetValue(info, kCGWindowOwnerPID);
                int pid = 0;
                if (!pid_ref || !CFNumberGetValue(pid_ref, kCFNumberIntType, &pid) || pid <= 0) {
                    continue;
                }

                if (pid_matches_prefix((pid_t)pid, prefix)) {
                    double elapsed = now_ms() - start;
                    printf("%.0f %d\n", elapsed, pid);
                    CFRelease(list);
                    return 0;
                }
            }
            CFRelease(list);
        }
        usleep(5000); /* 5 ms poll */
    }
    fprintf(stderr, "timeout waiting for window of %s after %.0f ms\n", prefix, timeout_ms);
    return 1;
}
