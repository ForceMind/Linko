// Hosted test only. Keep WinRT types on this side of the C boundary.
#define LINKO_RW04_CAPTURE
#include "../preview/windows.cpp"
#include <array>

namespace {
constexpr int width = 128;
constexpr int height = 96;
using Exchange = int (*)(void*, const unsigned char*, int, int, unsigned char*);
constexpr std::array<COLORREF, 4> colors{
    RGB(205, 30, 60), RGB(25, 178, 60), RGB(35, 60, 205), RGB(210, 180, 40)};

struct Screen {
    bool source{};
    bool showing{};
    int pattern{};
    std::array<unsigned char, width * height * 4> pixels{};
};

LRESULT CALLBACK paintWindow(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    if (message == WM_NCCREATE) {
        auto* create = reinterpret_cast<CREATESTRUCTW*>(l);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(create->lpCreateParams));
    }
    auto* screen = reinterpret_cast<Screen*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (message != WM_PAINT || !screen) {
        return DefWindowProcW(hwnd, message, w, l);
    }
    PAINTSTRUCT paint{};
    auto dc = BeginPaint(hwnd, &paint);
    RECT area{};
    GetClientRect(hwnd, &area);
    if (screen->source) {
        const LONG x = area.right / 2;
        const LONG y = area.bottom / 2;
        for (int i = 0; i < 4; ++i) {
            RECT tile{(i % 2) * x, (i / 2) * y, (i % 2 + 1) * x, (i / 2 + 1) * y};
            auto brush = CreateSolidBrush(colors[(i + screen->pattern) % 4]);
            FillRect(dc, &tile, brush);
            DeleteObject(brush);
        }
    } else if (screen->showing) {
        BITMAPINFO info{};
        info.bmiHeader = {sizeof(BITMAPINFOHEADER), width, -height, 1, 32, BI_RGB};
        SetDIBitsToDevice(dc, 0, 0, width, height, 0, 0, 0, height,
                          screen->pixels.data(), &info, DIB_RGB_COLORS);
    } else {
        PatBlt(dc, 0, 0, area.right, area.bottom, BLACKNESS);
    }
    EndPaint(hwnd, &paint);
    return 0;
}

struct Window {
    HWND handle;
    ~Window() { if (handle && IsWindow(handle)) DestroyWindow(handle); }
};

void pump() {
    MSG msg{};
    while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

bool readback(HWND target, int pattern) {
    if (!RedrawWindow(target, nullptr, nullptr, RDW_INVALIDATE | RDW_UPDATENOW)) return false;
    auto dc = GetDC(target);
    if (!dc) return false;
    bool matches = true;
    for (int i = 0; i < 4; ++i) {
        const auto pixel = GetPixel(dc, width / 4 + i % 2 * (width / 2),
                                    height / 4 + i / 2 * (height / 2));
        if (pattern < 0) {
            matches &= pixel == RGB(0, 0, 0);
        } else {
            const auto expected = colors[(i + pattern) % 4];
            matches &= pixel != CLR_INVALID && std::abs(GetRValue(pixel) - GetRValue(expected)) < 40
                && std::abs(GetGValue(pixel) - GetGValue(expected)) < 40
                && std::abs(GetBValue(pixel) - GetBValue(expected)) < 40;
        }
    }
    ReleaseDC(target, dc);
    return matches;
}

int exercise(void* context, Exchange exchange) {
    auto instance = GetModuleHandleW(nullptr);
    WNDCLASSW type{};
    type.hInstance = instance;
    type.lpfnWndProc = paintWindow;
    type.style = CS_HREDRAW | CS_VREDRAW;
    type.lpszClassName = L"LinkoRW04OwnedWindow";
    if (!RegisterClassW(&type)) return 11;
    Screen input{}, output{};
    input.source = true;
    const auto create = [&](Screen& screen, int x, int cx, int cy) {
        return CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOPMOST, type.lpszClassName,
            L"Linko RW04", WS_POPUP | WS_VISIBLE, x, 40, cx, cy,
            nullptr, nullptr, instance, &screen);
    };
    Window source{create(input, 20, 256, 192)};
    Window target{create(output, 430, width, height)};
    if (!source.handle || !target.handle || !readback(target.handle, -1)) return 12;
    UpdateWindow(source.handle);
    DWORD pid{};
    auto tid = GetWindowThreadProcessId(source.handle, &pid);
    if (pid != GetCurrentProcessId() || tid != GetCurrentThreadId()) return 13;
    Preview capture;
    capture.start({source.handle, pid, tid, title(source.handle)});
    for (int stage = 0; stage < 2; ++stage) {
        input.pattern = stage;
        const int cx = stage == 0 ? 256 : 384;
        const int cy = stage == 0 ? 192 : 288;
        if (!SetWindowPos(source.handle, nullptr, 0, 0, cx, cy,
                          SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE)) return 14;
        RedrawWindow(source.handle, nullptr, nullptr, RDW_INVALIDATE | RDW_UPDATENOW);
        bool seen = false;
        const auto deadline = Clock::now() + 8s;
        while (!seen && Clock::now() < deadline) {
            pump();
            auto frame = capture.view().second;
            if (frame && frame->width == cx && frame->height == cy) {
                const auto* bgra = reinterpret_cast<const unsigned char*>(frame->pixels.data());
                int result = exchange(context, bgra, cx, cy, output.pixels.data());
                if (result < 0) return 15;
                if (result > 0) {
                    output.showing = true;
                    seen = readback(target.handle, stage);
                }
            }
            std::this_thread::sleep_for(40ms);
        }
        if (!seen) return 16 + stage;
    }
    output.showing = false;
    output.pixels.fill(0);
    if (!readback(target.handle, -1)) return 18;
    if (exchange(context, nullptr, 0, 0, nullptr) != 1) return 19;
    capture.stop();
    pump();
    if (capture.view().second || !readback(target.handle, -1)) return 20;
    return 0;
}
} // namespace

extern "C" __declspec(dllexport) int LinkoWindowFixture(void* context, Exchange exchange) noexcept {
    try {
        return exercise(context, exchange);
    } catch (...) {
        return 21;
    }
}
