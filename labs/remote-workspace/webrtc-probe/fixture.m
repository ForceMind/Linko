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
int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc != 2) return 1;
        [NSApplication sharedApplication].activationPolicy = NSApplicationActivationPolicyRegular;
        [NSApp finishLaunching];
        NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(40, 40, 400, 300)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        window.title = [NSString stringWithUTF8String:argv[1]];
        [window orderFrontRegardless];
        [NSTimer scheduledTimerWithTimeInterval:0.8 repeats:YES block:^(NSTimer *timer) {
            static BOOL red = NO;
            red = !red;
            window.backgroundColor = red ? NSColor.redColor : NSColor.blueColor;
            [window display];
        }];
        [NSApp run];
    }
    return 0;
}
#endif
