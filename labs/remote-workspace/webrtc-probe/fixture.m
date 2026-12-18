// CI-only colored window. No device capture, input monitoring or user data.
#ifdef _WIN32
#include <windows.h>
static LRESULT CALLBACK draw(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
    if (msg == WM_TIMER) {
        InvalidateRect(hwnd, NULL, FALSE);
        return 0;
    }
    if (msg == WM_PAINT) {
        PAINTSTRUCT paint;
        HDC dc = BeginPaint(hwnd, &paint);
        RECT r;
        GetClientRect(hwnd, &r);
        HBRUSH brush = CreateSolidBrush((GetTickCount64() / 800) % 2 ?
                                      RGB(215, 20, 40) : RGB(20, 40, 215));
        FillRect(dc, &r, brush);
        DeleteObject(brush);
        EndPaint(hwnd, &paint);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, w, l);
}
int wmain(int argc, wchar_t **argv) {
    if (argc != 2) return 1;
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = draw;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"LinkoViewTest";
    if (!RegisterClassW(&wc)) return 2;
    HWND hwnd = CreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, argv[1],
        WS_OVERLAPPEDWINDOW | WS_VISIBLE, 25, 25, 400, 300, NULL, NULL, wc.hInstance, NULL);
    if (!hwnd || !SetTimer(hwnd, 1, 100, NULL)) return 3;
    MSG msg;
    while (GetMessageW(&msg, NULL, 0, 0) > 0) DispatchMessageW(&msg);
    return 0;
}
#else
#import <AppKit/AppKit.h>
@interface MotionView : NSView
@end
@implementation MotionView
- (void)drawRect:(NSRect)dirty {
    static unsigned drawn = 0;
    static double report = 0;
    double now = NSProcessInfo.processInfo.systemUptime;
    NSColor *color = ((long)(now / 0.8) & 1) ? NSColor.redColor : NSColor.blueColor;
    [color setFill];
    NSRectFill(self.bounds);
    [NSColor.whiteColor setFill];
    NSRectFill(NSMakeRect(fmod(now * 240, self.bounds.size.width), 0, 40, self.bounds.size.height));
    ++drawn;
    if (now >= report) {
        printf("Motion source ms=%.0f rendered=%u\n", NSDate.date.timeIntervalSince1970 * 1000, drawn);
        fflush(stdout);
        report = now + 1;
    }
}
@end
int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc != 2) return 1;
        [NSApplication sharedApplication].activationPolicy = NSApplicationActivationPolicyRegular;
        [NSApp finishLaunching];
        NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(40, 40, 800, 450)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        window.title = [NSString stringWithUTF8String:argv[1]];
        window.contentView = [[MotionView alloc] initWithFrame:window.contentView.bounds];
        [window orderFrontRegardless];
        // Drawing through setNeedsDisplay can coalesce to ~13 Hz on a hosted Mac.
        dispatch_source_t timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0,
            DISPATCH_TIMER_STRICT, dispatch_get_main_queue());
        dispatch_source_set_timer(timer, DISPATCH_TIME_NOW, NSEC_PER_SEC / 60, 0);
        dispatch_source_set_event_handler(timer, ^{
            [window.contentView display];
        });
        dispatch_resume(timer);
        [NSApp run];
        dispatch_source_cancel(timer);
    }
    return 0;
}
#endif
