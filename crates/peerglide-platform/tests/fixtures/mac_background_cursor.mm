// Standalone Actions fixture. This file is never linked into a Linko binary.
#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#include <dlfcn.h>
#include <unistd.h>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>

@interface ProbePanel : NSPanel
@end

@implementation ProbePanel
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }
@end

namespace {
using CursorVisibility = boolean_t (*)();
using WindowServerConnection = int32_t (*)();
using SetConnectionProperty = CGError (*)(int32_t, int32_t, CFStringRef, CFTypeRef);

pid_t frontApplication() {
    return NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier;
}

void runAppKitTurn() {
    @autoreleasepool {
        NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny
                                          untilDate:[NSDate dateWithTimeIntervalSinceNow:0.01]
                                             inMode:NSDefaultRunLoopMode
                                            dequeue:YES];
        if (event != nil) {
            [NSApp sendEvent:event];
        }
    }
}

double monotonicTime() {
    return NSProcessInfo.processInfo.systemUptime;
}

class CursorOwner {
public:
    CursorOwner(pid_t front, CursorVisibility readVisibility, SetConnectionProperty setProperty,
                int32_t connection, bool &exitRestored)
        : front_(front), readVisibility_(readVisibility), setProperty_(setProperty),
          connection_(connection), exitRestored_(exitRestored) {}

    ~CursorOwner() {
        if (current_ != 0) {
            exitRestored_ = release(current_);
        }
    }

    CursorOwner(const CursorOwner &) = delete;
    CursorOwner &operator=(const CursorOwner &) = delete;

    bool begin(uint64_t generation) {
        if (generation <= last_ || current_ != 0 || !focusPreserved() || !readVisibility_()) {
            return false;
        }
        last_ = current_ = generation;
        const NSPoint cursor = NSEvent.mouseLocation;
        NSScreen *screen = nil;
        for (NSScreen *candidate in NSScreen.screens) {
            if (NSMouseInRect(cursor, candidate.frame, NO)) {
                screen = candidate;
                break;
            }
        }
        if (screen == nil) {
            std::fprintf(stderr, "no AppKit screen at cursor\n");
            return false;
        }
        panel_ = [[ProbePanel alloc] initWithContentRect:NSMakeRect(cursor.x - 5, cursor.y - 5, 10, 10)
                                              styleMask:NSWindowStyleMaskBorderless |
                                                        NSWindowStyleMaskNonactivatingPanel
                                                backing:NSBackingStoreBuffered
                                                  defer:NO
                                                 screen:screen];
        panel_.releasedWhenClosed = NO;
        panel_.opaque = NO;
        panel_.backgroundColor = [NSColor colorWithWhite:0 alpha:0.02];
        panel_.hasShadow = NO;
        panel_.hidesOnDeactivate = NO;
        panel_.level = NSPopUpMenuWindowLevel;
        [panel_ orderFrontRegardless];

        const double hitDeadline = monotonicTime() + 0.7;
        while (focusPreserved() && !ownsCursorPoint() && monotonicTime() < hitDeadline) {
            runAppKitTurn();
        }
        const bool panelHit = ownsCursorPoint();
        if (!panelHit || !focusPreserved()) {
            std::fprintf(stderr, "panel_hit=%d same_front_app=%d\n", panelHit, focusPreserved());
            return false;
        }

        const CGError property = updateConnection(kCFBooleanTrue);
        propertyOwed_ = property == kCGErrorSuccess;
        if (!propertyOwed_) {
            std::fprintf(stderr, "background_cursor_property=%d\n", property);
            return false;
        }
        const CGError hide = CGDisplayHideCursor(display_);
        hideOwed_ = hide == kCGErrorSuccess;
        if (!hideOwed_) {
            std::fprintf(stderr, "hide_request=%d\n", hide);
            return false;
        }
        const CGError disassociate = CGAssociateMouseAndMouseCursorPosition(false);
        associationOwed_ = disassociate == kCGErrorSuccess;
        // Give WindowServer a frame to present after changing cursor visibility.
        panel_.contentView.needsDisplay = YES;
        [panel_ displayIfNeeded];
        const bool hidden = waitForVisibility(false);
        const bool front = focusPreserved();
        std::printf("generation=%llu panel_hit=%d hidden=%d same_front_app=%d "
                    "property=%d hide=%d disassociate=%d\n",
                    static_cast<unsigned long long>(generation), panelHit, hidden, front,
                    property, hide, disassociate);
        return hidden && front && associationOwed_;
    }

    bool confirmed(uint64_t generation) const {
        return current_ == generation && generation != 0 && hideOwed_ &&
               !readVisibility_() && focusPreserved();
    }

    bool release(uint64_t generation) {
        if (generation == 0 || generation != current_) {
            return false;
        }
        const CGError association = associationOwed_
            ? CGAssociateMouseAndMouseCursorPosition(true)
            : kCGErrorSuccess;
        const CGError show = hideOwed_ ? CGDisplayShowCursor(display_) : kCGErrorSuccess;
        // A successful native effect has one matching recovery. Keep failures
        // owed so the destructor can retry rather than acknowledge recovery.
        associationOwed_ = association != kCGErrorSuccess;
        hideOwed_ = show != kCGErrorSuccess;
        const CGError property = propertyOwed_ && !hideOwed_
            ? updateConnection(kCFBooleanFalse)
            : kCGErrorSuccess;
        if (!hideOwed_) {
            propertyOwed_ = property != kCGErrorSuccess;
        }
        [panel_ orderOut:nil];
        const bool panelRetired = !panel_.isVisible;
        [panel_ close];
        panel_ = nil;
        const bool restored = waitForVisibility(true);
        const bool front = focusPreserved();
        if (!associationOwed_ && !hideOwed_ && !propertyOwed_ && restored && front && panelRetired) {
            current_ = 0;
        }
        std::printf("release_generation=%llu visible=%d same_front_app=%d "
                    "associate=%d show=%d reset_property=%d panel_retired=%d\n",
                    static_cast<unsigned long long>(generation), restored, front,
                    association, show, property, panelRetired);
        return current_ == 0;
    }

private:
    CGError updateConnection(CFBooleanRef enabled) const {
        // Both connection arguments refer to this test process's own connection.
        return setProperty_(connection_, connection_, CFSTR("SetsCursorInBackground"), enabled);
    }

    bool ownsCursorPoint() const {
        return panel_ != nil && panel_.windowNumber > 0 &&
               [NSWindow windowNumberAtPoint:NSEvent.mouseLocation
                 belowWindowWithWindowNumber:0] == panel_.windowNumber;
    }

    bool focusPreserved() const {
        return frontApplication() == front_ && !panel_.isKeyWindow && !panel_.isMainWindow;
    }

    bool waitForVisibility(bool visible) const {
        const double deadline = monotonicTime() + 0.8;
        double stableSince = 0;
        while (monotonicTime() < deadline && focusPreserved()) {
            runAppKitTurn();
            const double now = monotonicTime();
            if ((readVisibility_() != 0) != visible) {
                stableSince = 0;
            } else if (stableSince == 0) {
                stableSince = now;
            } else if (now - stableSince >= 0.06) {
                return focusPreserved();
            }
        }
        return false;
    }

    pid_t front_;
    CursorVisibility readVisibility_;
    SetConnectionProperty setProperty_;
    int32_t connection_;
    bool &exitRestored_;
    CGDirectDisplayID display_ = CGMainDisplayID();
    ProbePanel *panel_ = nil;
    uint64_t last_ = 0;
    uint64_t current_ = 0;
    bool propertyOwed_ = false;
    bool hideOwed_ = false;
    bool associationOwed_ = false;
};

bool probe(pid_t expected, CursorVisibility visibility) {
    const auto connection = reinterpret_cast<WindowServerConnection>(
        dlsym(RTLD_DEFAULT, "_CGSDefaultConnection"));
    const auto setProperty = reinterpret_cast<SetConnectionProperty>(
        dlsym(RTLD_DEFAULT, "CGSSetConnectionProperty"));
    if (connection == nullptr || setProperty == nullptr) {
        std::fprintf(stderr, "background cursor ownership symbols unavailable\n");
        return false;
    }

    NSApplication *application = NSApplication.sharedApplication;
    if (![application setActivationPolicy:NSApplicationActivationPolicyAccessory]) {
        std::fprintf(stderr, "accessory policy unavailable\n");
        return false;
    }
    [application finishLaunching];
    const int32_t ownConnection = connection();
    if (ownConnection <= 0) {
        std::fprintf(stderr, "no WindowServer connection for probe process\n");
        return false;
    }

    __block BOOL foregroundChanged = NO;
    NSNotificationCenter *notifications = NSWorkspace.sharedWorkspace.notificationCenter;
    id observer = [notifications addObserverForName:NSWorkspaceDidActivateApplicationNotification
                                             object:nil queue:NSOperationQueue.mainQueue
                                         usingBlock:^(NSNotification *note) {
        NSRunningApplication *active = note.userInfo[NSWorkspaceApplicationKey];
        foregroundChanged |= active.processIdentifier != expected;
    }];
    bool passed = false;
    bool exitRestored = false;
    {
        CursorOwner owner(expected, visibility, setProperty, ownConnection, exitRestored);
        passed = owner.begin(1) && owner.confirmed(1) && owner.release(1) &&
                 owner.begin(2) && owner.confirmed(2) && !owner.confirmed(1) &&
                 !owner.release(1) && owner.confirmed(2) && owner.release(2) &&
                 !owner.begin(1) && owner.begin(3) && owner.confirmed(3);
        // Exercise scoped cleanup while the third native session is still active.
    }
    [notifications removeObserver:observer];
    const bool clean = visibility() && frontApplication() == expected && !foregroundChanged;
    std::printf("exit_cleanup visible=%d same_front_app=%d activation_changed=%d\n",
                visibility() != 0, frontApplication() == expected, foregroundChanged != NO);
    return passed && exitRestored && clean;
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
