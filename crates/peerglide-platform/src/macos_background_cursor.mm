// AppKit cursor ownership on the Mac worker's main thread.
#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#include <dlfcn.h>
#include <unistd.h>
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <memory>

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

void runAppKitTurn(double seconds) {
    @autoreleasepool {
        NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny
                                          untilDate:[NSDate dateWithTimeIntervalSinceNow:seconds]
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

struct FocusObservation {
    bool frontMatches;
    bool ownerIsFront;
    bool panelIsKey;
    bool panelIsMain;

    bool preserved() const {
        return frontMatches && !panelIsKey && !panelIsMain;
    }

    void report(const char *phase) const {
        // Report only state, never application identifiers or input.
        std::fprintf(stderr,
                    "mac_cursor_focus phase=%s front_matches=%d owner_front=%d "
                    "panel_key=%d panel_main=%d\n",
                    phase, frontMatches, ownerIsFront, panelIsKey, panelIsMain);
    }
};

struct VisibilityObservation {
    unsigned samples = 0;
    unsigned visibleSamples = 0;
    unsigned transitions = 0;
    bool last = false;

    void observe(bool visible) {
        transitions += samples != 0 && visible != last;
        ++samples;
        visibleSamples += visible;
        last = visible;
    }
};

// Main thread only. A prepared panel is never ordered in before a grant.
ProbePanel *preparedPanel = nil;

ProbePanel *newCursorPanel(NSRect frame) {
    ProbePanel *panel = [[ProbePanel alloc] initWithContentRect:frame
                                                     styleMask:NSWindowStyleMaskBorderless |
                                                               NSWindowStyleMaskNonactivatingPanel
                                                       backing:NSBackingStoreBuffered
                                                         defer:NO];
    panel.releasedWhenClosed = NO;
    panel.opaque = NO;
    panel.backgroundColor = [NSColor colorWithWhite:0 alpha:0.02];
    panel.hasShadow = NO;
    panel.hidesOnDeactivate = NO;
    panel.level = NSPopUpMenuWindowLevel;
    return panel;
}

class CursorOwner {
public:
    CursorOwner(CursorVisibility readVisibility, SetConnectionProperty setProperty, int32_t connection)
        : readVisibility_(readVisibility), setProperty_(setProperty), connection_(connection) {}

    CursorOwner(const CursorOwner &) = delete;
    CursorOwner &operator=(const CursorOwner &) = delete;

    bool begin(uint64_t generation, double deadline) {
        if (generation <= last_ || current_ != 0 || deadline <= monotonicTime() || !readVisibility_()) {
            return false;
        }
        front_ = frontApplication();
        if (front_ <= 0 || front_ == getpid()) {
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
        const NSRect bounds = screen.frame;
        const CGFloat width = std::min<CGFloat>(10, bounds.size.width);
        const CGFloat height = std::min<CGFloat>(10, bounds.size.height);
        const NSRect frame = NSMakeRect(
            std::clamp(cursor.x - width / 2, NSMinX(bounds), NSMaxX(bounds) - width),
            std::clamp(cursor.y - height / 2, NSMinY(bounds), NSMaxY(bounds) - height),
            width, height);
        const double panelStart = monotonicTime();
        const bool prepared = preparedPanel != nil;
        panel_ = prepared ? preparedPanel : newCursorPanel(frame);
        preparedPanel = nil;
        if (panel_ == nil) {
            return false;
        }
        [panel_ setFrame:frame display:NO];
        const double orderStart = monotonicTime();
        [panel_ orderFrontRegardless];
        const double displayStart = monotonicTime();
        // A hit test can succeed synchronously before the panel has processed
        // its first display and cursor update. Flush those before hiding,
        // inside the original admission budget and before rechecking focus.
        [panel_ displayIfNeeded];
        [NSApp updateWindows];
        std::fprintf(stderr, "mac_cursor_panel prepared=%d setup_ms=%.1f order_ms=%.1f display_ms=%.1f\n",
                     prepared, (orderStart - panelStart) * 1000, (displayStart - orderStart) * 1000,
                     (monotonicTime() - displayStart) * 1000);
        if (monotonicTime() < deadline) {
            runAppKitTurn(0.005);
        }

        while (focusPreserved() && !ownsCursorPoint() && monotonicTime() < deadline) {
            runAppKitTurn(0.005);
        }
        const bool panelHit = ownsCursorPoint();
        const FocusObservation panelFocus = observeFocus();
        if (!panelHit || !panelFocus.preserved() || monotonicTime() >= deadline) {
            std::fprintf(stderr, "panel_hit=%d same_front_app=%d\n", panelHit, panelFocus.preserved());
            std::fprintf(stderr, "mac_cursor_panel deadline=%d\n", monotonicTime() >= deadline);
            panelFocus.report("before_hide");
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
        VisibilityObservation observation;
        const bool hidden = waitForVisibility(false, deadline, true, &observation);
        if (!hidden) {
            std::fprintf(stderr, "mac_cursor_hide samples=%u visible_samples=%u transitions=%u "
                         "last_visible=%d panel_hit=%d\n", observation.samples,
                         observation.visibleSamples, observation.transitions,
                         observation.last, ownsCursorPoint());
        }
        const FocusObservation hiddenFocus = observeFocus();
        const bool front = hiddenFocus.preserved();
        if (!front) {
            hiddenFocus.report("after_hide");
        }
        std::fprintf(stderr, "generation=%llu panel_hit=%d hidden=%d same_front_app=%d "
                    "property=%d hide=%d disassociate=%d\n",
                    static_cast<unsigned long long>(generation), panelHit, hidden, front,
                    property, hide, disassociate);
        return hidden && front && associationOwed_;
    }

    bool confirmed(uint64_t generation) const {
        if (current_ != generation || generation == 0 || !hideOwed_) {
            return false;
        }
        const bool visible = readVisibility_() != 0;
        const FocusObservation focus = observeFocus();
        if (visible || !focus.preserved()) {
            std::fprintf(stderr, "mac_cursor_unready visible=%d\n", visible);
            focus.report("readiness");
            return false;
        }
        return true;
    }

    bool release(uint64_t generation) {
        if (current_ == 0) {
            return generation != 0 && generation >= last_;
        }
        if (generation == 0 || generation != current_) {
            return false;
        }
        const bool beforeRestore = readVisibility_() != 0;
        const CGError association = associationOwed_
            ? CGAssociateMouseAndMouseCursorPosition(true)
            : kCGErrorSuccess;
        const bool showRequested = hideOwed_;
        const CGError show = showRequested ? CGDisplayShowCursor(display_) : kCGErrorSuccess;
        const bool afterShow = readVisibility_() != 0;
        // A successful native effect has one matching recovery. Keep failures
        // owed so the destructor can retry rather than acknowledge recovery.
        associationOwed_ = association != kCGErrorSuccess;
        hideOwed_ = show != kCGErrorSuccess;
        // Keep this connection's background cursor ownership until WindowServer
        // has had a chance to present the matching show. Never issue a second
        // show for a successful request, even if presentation is asynchronous.
        const double restoreDeadline = monotonicTime() + 0.25;
        if (showRequested && !hideOwed_ && !afterShow) {
            const double presentUntil = monotonicTime() + 0.04;
            while (!readVisibility_() && monotonicTime() < presentUntil) {
                runAppKitTurn(0.005);
            }
        }
        const bool beforeReset = readVisibility_() != 0;
        const CGError property = propertyOwed_ && !hideOwed_
            ? updateConnection(kCFBooleanFalse)
            : kCGErrorSuccess;
        if (!hideOwed_) {
            propertyOwed_ = property != kCGErrorSuccess;
        }
        const bool afterProperty = readVisibility_() != 0;
        [panel_ orderOut:nil];
        const bool panelRetired = !panel_.isVisible;
        [panel_ close];
        panel_ = nil;
        const bool afterPanel = readVisibility_() != 0;
        VisibilityObservation visible;
        const bool restored = waitForVisibility(true, restoreDeadline, false, &visible);
        std::fprintf(stderr,
                    "mac_cursor_restore generation=%llu before=%d show_requested=%d after_show=%d "
                    "before_reset=%d after_property=%d after_panel=%d samples=%u visible_samples=%u "
                    "transitions=%u last_visible=%d\n",
                    static_cast<unsigned long long>(generation), beforeRestore, showRequested,
                    afterShow, beforeReset, afterProperty, afterPanel, visible.samples, visible.visibleSamples,
                    visible.transitions, visible.last);
        const bool front = focusPreserved();
        if (!associationOwed_ && !hideOwed_ && !propertyOwed_ && restored && panelRetired) {
            current_ = 0;
        }
        std::fprintf(stderr, "release_generation=%llu visible=%d same_front_app=%d "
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

    FocusObservation observeFocus() const {
        const pid_t current = frontApplication();
        return {current == front_, current == getpid(),
                panel_.isKeyWindow != NO, panel_.isMainWindow != NO};
    }

    bool focusPreserved() const {
        return frontApplication() == front_ && !panel_.isKeyWindow && !panel_.isMainWindow;
    }

    bool waitForVisibility(
        bool visible, double deadline, bool preserveFocus,
        VisibilityObservation *observation = nullptr) const {
        double stableSince = 0;
        while (monotonicTime() < deadline && (!preserveFocus || focusPreserved())) {
            runAppKitTurn(0.005);
            const double now = monotonicTime();
            const bool currentVisibility = readVisibility_() != 0;
            if (observation != nullptr) {
                observation->observe(currentVisibility);
            }
            if (currentVisibility != visible) {
                stableSince = 0;
            } else if (stableSince == 0) {
                stableSince = now;
            } else if (now - stableSince >= 0.06) {
                return !preserveFocus || focusPreserved();
            }
        }
        return false;
    }

    pid_t front_ = 0;
    CursorVisibility readVisibility_;
    SetConnectionProperty setProperty_;
    int32_t connection_;
    CGDirectDisplayID display_ = CGMainDisplayID();
    ProbePanel *panel_ = nil;
    uint64_t last_ = 0;
    uint64_t current_ = 0;
    bool propertyOwed_ = false;
    bool hideOwed_ = false;
    bool associationOwed_ = false;
};

std::unique_ptr<CursorOwner> cursorOwner;
bool appStarted = false;

bool initializeAppKit() {
    if (appStarted) {
        return true;
    }
    const pid_t front = frontApplication();
    NSApplication *application = NSApplication.sharedApplication;
    // This worker owns a manual event pump, not an NSApplication run loop.
    // Only prepare the nonactivating panel; do not launch a foreground app.
    if (![application setActivationPolicy:NSApplicationActivationPolicyAccessory]) {
        std::fprintf(stderr, "mac_cursor_init accessory=0\n");
        return false;
    }
    appStarted = frontApplication() == front;
    if (!appStarted) {
        std::fprintf(stderr, "mac_cursor_init front_changed=1\n");
    }
    return appStarted;
}
} // namespace

extern "C" void linko_mac_cursor_prepare_appkit() {
    @autoreleasepool {
        if (![NSThread isMainThread]) {
            return;
        }
        // Construct the first backing store off the admission path. Do not
        // order the panel in or change any cursor property during startup.
        const double start = monotonicTime();
        bool ready = initializeAppKit() && NSScreen.screens.count != 0;
        if (ready && preparedPanel == nil) {
            const pid_t front = frontApplication();
            preparedPanel = newCursorPanel(NSMakeRect(0, 0, 10, 10));
            [preparedPanel displayIfNeeded];
            ready = preparedPanel != nil && !preparedPanel.isVisible &&
                    !preparedPanel.isKeyWindow && !preparedPanel.isMainWindow &&
                    front > 0 && front != getpid() && frontApplication() == front;
            if (!ready) {
                [preparedPanel orderOut:nil];
                [preparedPanel close];
                preparedPanel = nil;
            }
        }
        std::fprintf(stderr, "mac_cursor_startup ready=%d elapsed_ms=%.1f\n",
                     ready, (monotonicTime() - start) * 1000);
    }
}

extern "C" bool linko_mac_cursor_begin(uint64_t generation, uint32_t budgetMs) {
    @autoreleasepool {
        if (![NSThread isMainThread] || budgetMs == 0) {
            return false;
        }
        const double deadline = monotonicTime() + static_cast<double>(budgetMs) / 1000;
        if (!cursorOwner) {
            const auto read = reinterpret_cast<CursorVisibility>(
                dlsym(RTLD_DEFAULT, "CGCursorIsVisible"));
            const auto connection = reinterpret_cast<WindowServerConnection>(
                dlsym(RTLD_DEFAULT, "_CGSDefaultConnection"));
            const auto setProperty = reinterpret_cast<SetConnectionProperty>(
                dlsym(RTLD_DEFAULT, "CGSSetConnectionProperty"));
            if (read == nullptr || connection == nullptr || setProperty == nullptr) {
                std::fprintf(stderr, "Mac background cursor ownership symbols unavailable\n");
                return false;
            }
            if (!initializeAppKit() || monotonicTime() >= deadline) {
                std::fprintf(stderr, "mac_cursor_init deadline=%d\n", monotonicTime() >= deadline);
                return false;
            }
            const int32_t ownConnection = connection();
            if (ownConnection <= 0) {
                std::fprintf(stderr, "mac_cursor_init connection=0\n");
                return false;
            }
            cursorOwner = std::make_unique<CursorOwner>(read, setProperty, ownConnection);
        }
        return cursorOwner->begin(generation, deadline);
    }
}

extern "C" bool linko_mac_cursor_ready(uint64_t generation) {
    @autoreleasepool {
        return [NSThread isMainThread] && cursorOwner && cursorOwner->confirmed(generation);
    }
}

extern "C" bool linko_mac_cursor_release(uint64_t generation) {
    @autoreleasepool {
        return [NSThread isMainThread] && (!cursorOwner || cursorOwner->release(generation));
    }
}

extern "C" void linko_mac_cursor_pump() {
    if ([NSThread isMainThread] && appStarted) {
        runAppKitTurn(0);
    }
}
