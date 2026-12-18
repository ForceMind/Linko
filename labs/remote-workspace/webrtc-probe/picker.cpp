// Keep HWND, process ID and thread ID in the process that enumerated them.
#include "../preview/windows.cpp"
#include <fcntl.h>
#include <io.h>

int main() {
    if (GetFileType(GetStdHandle(STD_INPUT_HANDLE)) != FILE_TYPE_PIPE ||
        GetFileType(GetStdHandle(STD_OUTPUT_HANDLE)) != FILE_TYPE_PIPE ||
        _setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0) return 1;
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    std::vector<Source> list;
    EnumWindows([](HWND hwnd, LPARAM ptr) -> BOOL {
        auto& items = *reinterpret_cast<std::vector<Source>*>(ptr);
        Source item{hwnd, 0, 0, {}};
        item.thread = GetWindowThreadProcessId(hwnd, &item.process);
        if (!GetWindow(hwnd, GW_OWNER) && available(item)) {
            item.name = title(hwnd);
            if (!item.name.empty()) items.push_back(std::move(item));
        }
        return items.size() < 128;
    }, reinterpret_cast<LPARAM>(&list));
    if (std::putchar(static_cast<int>(list.size())) == EOF) return 2;
    for (const auto& item : list) {
        auto name = winrt::to_string(winrt::hstring(item.name));
        if (name.empty() || name.size() > 1024) return 3;
        auto length = static_cast<uint16_t>(name.size());
        if (std::fwrite(&length, 2, 1, stdout) != 1 ||
            std::fwrite(name.data(), 1, length, stdout) != length) return 4;
    }
    if (std::fflush(stdout)) return 5;
    const int selection = std::getchar();
    if (selection == EOF) return 6;
    const bool hd = (selection & 128) != 0;
    const int width = hd ? 1920 : 640, height = hd ? 1080 : 480;
    const auto index = static_cast<size_t>(selection & 127);
    if (index >= list.size()) return 6;
    const auto& item = list[index];
    if (!available(item) || title(item.window) != item.name) return 7;
    Preview capture;
    capture.start(item, hd);
    std::vector<std::byte> output(width * height * 4);
    auto deadline = Clock::now() + 8s;
    while (Clock::now() < deadline && available(item)) {
        const auto next = Clock::now() + (hd ? 33333us : 66667us);
        const auto frame = capture.view().second;
        if (!frame) {
            std::this_thread::sleep_for(25ms);
            continue;
        }
        std::fill(output.begin(), output.end(), std::byte{});
        const int w = std::min(width, height * frame->width / frame->height);
        const int h = std::min(height, width * frame->height / frame->width);
        if (!w || !h) return 8;
        for (int y = 0; y < h; ++y) {
            auto row = (y * frame->height / h) * frame->width;
            auto offset = (y + (height - h) / 2) * width + (width - w) / 2;
            for (int x = 0; x < w; ++x)
                std::memcpy(output.data() + 4 * (offset + x),
                            frame->pixels.data() + 4 * (row + x * frame->width / w), 4);
        }
        if (!available(item) || std::fwrite(output.data(), 1, output.size(), stdout) != output.size()
            || std::fflush(stdout)) return 9;
        deadline = Clock::now() + 2s;
        std::this_thread::sleep_until(next);
    }
    return 0;
}
