#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#include <dlfcn.h>
#include <unistd.h>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>

extern "C" bool linko_mac_cursor_begin(uint64_t, uint32_t);
extern "C" bool linko_mac_cursor_ready(uint64_t);
extern "C" bool linko_mac_cursor_release(uint64_t);

namespace {
using CursorVisibility = boolean_t (*)();

pid_t frontApplication() {
    return NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier;
}

bool probe(pid_t expected, CursorVisibility visibility) {
    __block BOOL foregroundChanged = NO;
    NSNotificationCenter *notifications = NSWorkspace.sharedWorkspace.notificationCenter;
    id observer = [notifications addObserverForName:NSWorkspaceDidActivateApplicationNotification
                                             object:nil queue:NSOperationQueue.mainQueue
                                         usingBlock:^(NSNotification *note) {
        NSRunningApplication *active = note.userInfo[NSWorkspaceApplicationKey];
        foregroundChanged |= active.processIdentifier != expected;
    }];
    bool passed = true;
    for (uint64_t generation = 1; generation <= 3; ++generation) {
        const bool ready = linko_mac_cursor_begin(generation, 1000) &&
            linko_mac_cursor_ready(generation) && frontApplication() == expected;
        const bool staleRejected = generation == 1 ||
            (!linko_mac_cursor_ready(generation - 1) && !linko_mac_cursor_release(generation - 1));
        const bool restored = linko_mac_cursor_release(generation) && visibility() &&
            frontApplication() == expected;
        if (!ready || !staleRejected || !restored) {
            passed = false;
            break;
        }
    }
    [notifications removeObserver:observer];
    std::printf("exit_cleanup visible=%d same_front_app=%d activation_changed=%d\n",
                visibility() != 0, frontApplication() == expected, foregroundChanged != NO);
    return passed && !foregroundChanged;
}
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        // The legacy query is optional, but this probe cannot pass without it.
        const auto visibility = reinterpret_cast<CursorVisibility>(
            dlsym(RTLD_DEFAULT, "CGCursorIsVisible"));
        if (argc != 2 || visibility == nullptr) {
            std::fprintf(stderr, "cursor visibility observation unavailable\n");
            return 2;
        }
        if (std::strcmp(argv[1], "observe") == 0) {
            std::printf("%d %d\n", frontApplication(), visibility() != 0);
            return 0;
        }
        const auto expected = static_cast<pid_t>(std::strtol(argv[1], nullptr, 10));
        if (expected <= 0 || expected == getpid() || frontApplication() != expected) {
            std::fprintf(stderr, "external foreground application changed before takeover\n");
            return 2;
        }
        return probe(expected, visibility) ? 0 : 1;
    }
}
