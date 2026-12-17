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
    Clock::time_point expires{};
    int pattern{};
    std::array<unsigned char, width * height * 4> pixels{};

    void clear() {
        showing = false;
        pixels.fill(0);
    }
};

LRESULT CALLBACK paintWindow(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    if (message == WM_NCCREATE) {
        auto* create = reinterpret_cast<CREATESTRUCTW*>(l);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(create->lpCreateParams));
    }
    auto* screen = reinterpret_cast<Screen*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (screen && screen->showing && (message == WM_TIMER || message == WM_PAINT) &&
        Clock::now() >= screen->expires) {
        screen->clear();
        InvalidateRect(hwnd, nullptr, FALSE);
    }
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

bool matchesTile(COLORREF pixel, int i, int pattern) {
    const auto expected = colors[(i + pattern) % 4];
    return pixel != CLR_INVALID && std::abs(GetRValue(pixel) - GetRValue(expected)) < 40
        && std::abs(GetGValue(pixel) - GetGValue(expected)) < 40
        && std::abs(GetBValue(pixel) - GetBValue(expected)) < 40;
}

bool matchesPixels(const unsigned char* bgra, int cx, int cy, int pattern) {
    for (int i = 0; i < 4; ++i) {
        const int x = cx / 4 + i % 2 * (cx / 2);
        const int y = cy / 4 + i / 2 * (cy / 2);
        const auto* p = bgra + 4 * (y * cx + x);
        if (!matchesTile(RGB(p[2], p[1], p[0]), i, pattern)) return false;
    }
    return true;
}

bool readback(HWND target, int pattern, bool repaint = true) {
    if (repaint && !RedrawWindow(target, nullptr, nullptr, RDW_INVALIDATE | RDW_UPDATENOW)) return false;
    auto dc = GetDC(target);
    if (!dc) return false;
    bool matches = true;
    for (int i = 0; i < 4; ++i) {
        const auto pixel = GetPixel(dc, width / 4 + i % 2 * (width / 2),
                                    height / 4 + i / 2 * (height / 2));
        if (pattern < 0) {
            matches &= pixel == RGB(0, 0, 0);
        } else {
            matches &= matchesTile(pixel, i, pattern);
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
        const DWORD style = screen.source ? WS_OVERLAPPEDWINDOW : WS_POPUP;
        return CreateWindowExW(WS_EX_TOPMOST, type.lpszClassName,
            L"Linko RW04", style | WS_VISIBLE, x, 40, cx, cy,
            nullptr, nullptr, instance, &screen);
    };
    Window source{create(input, 10, 320, 240)};
    Window target{create(output, 480, width, height)};
    if (!source.handle || !target.handle || !readback(target.handle, -1)) return 12;
    if (!SetTimer(target.handle, 1, 20, nullptr)) return 22;
    UpdateWindow(source.handle);
    DWORD pid{};
    auto tid = GetWindowThreadProcessId(source.handle, &pid);
    if (pid != GetCurrentProcessId() || tid != GetCurrentThreadId()) return 13;
    Preview capture;
    capture.start({source.handle, pid, tid, title(source.handle)});
    int firstWidth = 0;
    for (int stage = 0; stage < 2; ++stage) {
        input.pattern = stage;
        const int cx = stage == 0 ? 320 : 448;
        const int cy = stage == 0 ? 240 : 336;
        if (!SetWindowPos(source.handle, nullptr, 0, 0, cx, cy,
                          SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE)) return 14;
        RedrawWindow(source.handle, nullptr, nullptr, RDW_INVALIDATE | RDW_UPDATENOW);
        bool seen = false;
        int sampled = 0, supplied = 0, decoded = 0, matched = 0;
        const auto deadline = Clock::now() + 8s;
        while (!seen && Clock::now() < deadline) {
            pump();
            auto frame = capture.view().second;
            if (frame) ++sampled;
            // WGC excludes invisible resize borders from the outer window.
            // Require a real dimension change and the new source pattern.
            if (frame && frame->width > firstWidth &&
                matchesPixels(reinterpret_cast<const unsigned char*>(frame->pixels.data()),
                              frame->width, frame->height, stage)) {
                ++supplied;
                const auto* bgra = reinterpret_cast<const unsigned char*>(frame->pixels.data());
                // Charge the entire call against the returned budget so crossing
                // the ABI can never extend the original decode deadline.
                std::array<unsigned char, width * height * 4> pending{};
                const auto before = Clock::now();
                int result = exchange(context, bgra, frame->width, frame->height, pending.data());
                if (result < 0) return 15;
                const auto expires = before + std::chrono::milliseconds(result);
                if (result > 0 && Clock::now() < expires) {
                    ++decoded;
                    if (matchesPixels(pending.data(), width, height, stage)) {
                        ++matched;
                        output.pixels = pending;
                        output.expires = expires;
                        output.showing = true;
                        seen = readback(target.handle, stage);
                        if (seen) firstWidth = frame->width;
                    }
                }
            }
            std::this_thread::sleep_for(40ms);
        }
        std::printf("WGC stage %d: sampled=%d supplied=%d decoded=%d matched=%d displayed=%d\n",
                    stage, sampled, supplied, decoded, matched, seen ? 1 : 0);
        if (!seen || !matched) return 16 + stage;
        if (stage == 0) {
            // Stop submitting frames but keep the HWND alive. A repaint must
            // not refresh the budget, and expiry must not require a repaint request.
            const auto limit = output.expires;
            if (!readback(target.handle, stage) || output.expires != limit) return 23;
            while (output.showing && Clock::now() < limit + 1s) {
                pump();
                std::this_thread::sleep_for(10ms);
            }
            pump();
            if (Clock::now() < limit || output.showing ||
                std::any_of(output.pixels.begin(), output.pixels.end(),
                            [](unsigned char pixel) { return pixel != 0; }) ||
                !readback(target.handle, -1, false) || !readback(target.handle, -1)) return 24;
        }
    }
    output.clear();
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
