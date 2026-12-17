#include "rtc_base/win32_socket_init.h"
#include <mfapi.h>
#include "third_party/libyuv/include/libyuv/convert.h"
#include "third_party/libyuv/include/libyuv/convert_argb.h"
#include "third_party/libyuv/include/libyuv/convert_from_argb.h"
#include "third_party/libyuv/include/libyuv/scale_argb.h"
#include "linko_probe/windows_h264_factory.h"

namespace {
constexpr char kVideoCodec[] = "H264";
auto CreateLoopbackEncoderFactory() { return CreateMfEncoderFactory(); }
auto CreateLoopbackDecoderFactory() { return CreateMfDecoderFactory(); }
}  // namespace

#include "linko_probe/local_transport_common.inc"

using WindowExchange = int (*)(void*, const unsigned char*, int, int, unsigned char*);
extern "C" __declspec(dllimport) int LinkoWindowFixture(void*, WindowExchange) noexcept;

namespace {
struct WindowSession {
    Endpoint& sender;
    Endpoint& receiver;
    FixtureTrack& track;
    bool revoked = false;
};

// The MSVC helper owns both HWNDs. Only packed WGC pixels enter here and
// only a decoded frame may populate the display buffer.
int ExchangeFrame(void* context, const unsigned char* bgra, int width, int height,
                  unsigned char* display) {
    auto& session = *static_cast<WindowSession*>(context);
    auto& sink = session.receiver.observer.sink;
    if (session.revoked || session.receiver.observer.invalid() ||
        session.sender.observer.invalid()) return -1;
    if (!bgra) {
        session.revoked = true;
        if (!session.receiver.Close() || !session.sender.Close()) return -1;
        auto late = webrtc::VideoFrame::Builder()
                        .set_video_frame_buffer(webrtc::I420Buffer::Create(kWidth, kHeight))
                        .build();
        sink.OnFrame(late);
        Clock::time_point ignored;
        return !sink.Take(ignored) ? 1 : -1;
    }
    if (!display || width < 1 || height < 1 || width > 4096 || height > 2160) return -1;
    std::vector<uint8_t> scaled(kWidth * kHeight * 4);
    if (libyuv::ARGBScale(bgra, width * 4, width, height, scaled.data(), kWidth * 4,
                         kWidth, kHeight, libyuv::kFilterBilinear)) return -1;
    auto input = webrtc::I420Buffer::Create(kWidth, kHeight);
    if (libyuv::ARGBToI420(scaled.data(), kWidth * 4,
                          input->MutableDataY(), input->StrideY(),
                          input->MutableDataU(), input->StrideU(),
                          input->MutableDataV(), input->StrideV(), kWidth, kHeight)) return -1;
    session.track.SendBuffer(input);
    Clock::time_point receipt;
    auto decoded = sink.Take(receipt);
    if (!decoded) return 0;
    if (decoded->width() != kWidth || decoded->height() != kHeight) return -1;
    auto pixels = decoded->ToI420ForInspection();
    if (!pixels || libyuv::I420ToARGB(pixels->DataY(), pixels->StrideY(),
                                     pixels->DataU(), pixels->StrideU(),
                                     pixels->DataV(), pixels->StrideV(),
                                     display, kWidth * 4, kWidth, kHeight)) return -1;
    // Return the remaining lifetime, rounded down. The DLL and this peer
    // use different C++ runtimes, so never exchange steady_clock epochs.
    const auto remaining = std::chrono::duration_cast<std::chrono::milliseconds>(
        receipt + 2s - Clock::now()).count();
    return remaining > 0 ? static_cast<int>(remaining) : 0;
}

bool WindowLoopback() {
    Runtime runtime;
    if (!runtime.Start()) return false;
    Endpoint sending(*runtime.signaling, 0);
    Endpoint receiving(*runtime.signaling, 0, true);
    auto source =
        runtime.signaling->BlockingCall([] { return webrtc::make_ref_counted<FixtureTrack>(); });
    std::string offer;
    if (!runtime.Connect(sending, receiving, source, offer)) return false;
    WindowSession session{sending, receiving, *source.get()};
    const int result = LinkoWindowFixture(&session, ExchangeFrame);
    if (result != 0 || !session.revoked) {
        std::fprintf(stderr, "WGC encrypted window fixture failed at stage %d\n", result);
        return false;
    }
    std::puts("WGC -> MF H264 UDP/DTLS -> HWND: expiry, resume, resize, revoke and blank passed.");
    return true;
}
}  // namespace

int main(int argc, char** argv) {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    webrtc::WinsockInitializer winsock;
    if (FAILED(MFStartup(MF_VERSION))) return 8;
    const bool paired = argc == 2 && std::string_view(argv[1]) == "--paired";
#ifdef LINKO_LIVE_VIEW
    if (!paired) return 11;
#endif
    const int result = paired ? RunPaired() : Run();
    const bool passed = result == 0 && (paired || (MfCodecCallbacksPassed() && WindowLoopback()));
    const HRESULT stopped = MFShutdown();
    return result == 0 && passed && SUCCEEDED(stopped) ? 0 : 9;
}
