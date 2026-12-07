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
        panel_ = [[ProbePanel alloc] initWithContentRect:frame
                                              styleMask:NSWindowStyleMaskBorderless |
                                                        NSWindowStyleMaskNonactivatingPanel
                                                backing:NSBackingStoreBuffered
                                                  defer:NO];
        [panel_ setFrame:frame display:NO];
        panel_.releasedWhenClosed = NO;
        panel_.opaque = NO;
        panel_.backgroundColor = [NSColor colorWithWhite:0 alpha:0.02];
        panel_.hasShadow = NO;
        panel_.hidesOnDeactivate = NO;
        panel_.level = NSPopUpMenuWindowLevel;
        [panel_ orderFrontRegardless];

        while (focusPreserved() && !ownsCursorPoint() && monotonicTime() < deadline) {
            runAppKitTurn(0.005);
        }
        const bool panelHit = ownsCursorPoint();
        if (!panelHit || !focusPreserved() || monotonicTime() >= deadline) {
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
        const bool hidden = waitForVisibility(false, deadline, true);
        const bool front = focusPreserved();
        std::fprintf(stderr, "generation=%llu panel_hit=%d hidden=%d same_front_app=%d "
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
        if (current_ == 0) {
            return generation != 0 && generation >= last_;
        }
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
        const bool restored = waitForVisibility(true, monotonicTime() + 0.25, false);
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

    bool focusPreserved() const {
        return frontApplication() == front_ && !panel_.isKeyWindow && !panel_.isMainWindow;
    }

    bool waitForVisibility(bool visible, double deadline, bool preserveFocus) const {
        double stableSince = 0;
        while (monotonicTime() < deadline && (!preserveFocus || focusPreserved())) {
            runAppKitTurn(0.005);
            const double now = monotonicTime();
            if ((readVisibility_() != 0) != visible) {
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
    if (![application setActivationPolicy:NSApplicationActivationPolicyAccessory]) {
        return false;
    }
    [application finishLaunching];
    appStarted = frontApplication() == front;
    return appStarted;
}
} // namespace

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
                return false;
            }
            const int32_t ownConnection = connection();
            if (ownConnection <= 0) {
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
