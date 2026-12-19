#import <Foundation/Foundation.h>

#include "linko_probe/loopback_preview.h"
#include "sdk/objc/components/video_codec/RTCVideoDecoderFactoryH264.h"
#include "sdk/objc/components/video_codec/RTCVideoEncoderFactoryH264.h"
#include "sdk/objc/components/video_frame_buffer/RTCCVPixelBuffer.h"
#include "sdk/objc/native/api/video_decoder_factory.h"
#include "sdk/objc/native/api/video_encoder_factory.h"
#include "sdk/objc/native/api/video_frame_buffer.h"

#ifdef LINKO_HD
#import "sdk/objc/base/RTCVideoCodecInfo.h"
#include "api/video/video_frame_buffer.h"
#include "third_party/libyuv/include/libyuv/convert_argb.h"

// Avoid copying the full decoded surface into a temporary I420 image.
static bool LinkoCopyNativeFrame(const webrtc::scoped_refptr<webrtc::VideoFrameBuffer>& frame,
                                 uint8_t* rgba) {
    @autoreleasepool {
        id image = webrtc::NativeToObjCVideoFrameBuffer(frame);
        if (![image isKindOfClass:[RTC_OBJC_TYPE(RTCCVPixelBuffer) class]]) return false;
        CVPixelBufferRef surface = ((RTC_OBJC_TYPE(RTCCVPixelBuffer)*)image).pixelBuffer;
        if (!surface || CVPixelBufferGetWidth(surface) != 1920 ||
            CVPixelBufferGetHeight(surface) != 1080 || CVPixelBufferGetPlaneCount(surface) != 2)
            return false;
        const auto format = CVPixelBufferGetPixelFormatType(surface);
        const bool full = format == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange;
        if (!full && format != kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange) return false;
        if (CVPixelBufferLockBaseAddress(surface, kCVPixelBufferLock_ReadOnly)) return false;
        const auto* y = static_cast<const uint8_t*>(CVPixelBufferGetBaseAddressOfPlane(surface, 0));
        const auto* uv = static_cast<const uint8_t*>(CVPixelBufferGetBaseAddressOfPlane(surface, 1));
        const int ys = static_cast<int>(CVPixelBufferGetBytesPerRowOfPlane(surface, 0));
        const int uvs = static_cast<int>(CVPixelBufferGetBytesPerRowOfPlane(surface, 1));
        const bool ok = y && uv && ys >= 1920 && uvs >= 1920 &&
            libyuv::NV12ToABGR(y, ys, uv, uvs, rgba, 1920 * 4, 1920, 1080) == 0;
        CVPixelBufferUnlockBaseAddress(surface, kCVPixelBufferLock_ReadOnly);
        return ok;
    }
}

// Both factories must advertise the same format as the fixed Windows worker.
static NSArray<RTC_OBJC_TYPE(RTCVideoCodecInfo) *> *LinkoHDFormats(void) {
    return @[[[RTC_OBJC_TYPE(RTCVideoCodecInfo) alloc] initWithName:@"H264"
        parameters:@{@"profile-level-id": @"42e028", @"packetization-mode": @"1",
                     @"level-asymmetry-allowed": @"1"}]];
}

@interface LinkoHDEncoder : RTC_OBJC_TYPE(RTCVideoEncoderFactoryH264)
@end
@implementation LinkoHDEncoder
- (NSArray<RTC_OBJC_TYPE(RTCVideoCodecInfo) *> *)supportedCodecs {
    return LinkoHDFormats();
}
@end

@interface LinkoHDDecoder : RTC_OBJC_TYPE(RTCVideoDecoderFactoryH264)
@end
@implementation LinkoHDDecoder
- (NSArray<RTC_OBJC_TYPE(RTCVideoCodecInfo) *> *)supportedCodecs {
    return LinkoHDFormats();
}
@end
#endif

namespace {
constexpr char kVideoCodec[] = "H264";

auto CreateLoopbackEncoderFactory() {
#ifdef LINKO_HD
    return webrtc::ObjCToNativeVideoEncoderFactory([LinkoHDEncoder new]);
#else
    return webrtc::ObjCToNativeVideoEncoderFactory([RTC_OBJC_TYPE(RTCVideoEncoderFactoryH264) new]);
#endif
}

auto CreateLoopbackDecoderFactory() {
#ifdef LINKO_HD
    return webrtc::ObjCToNativeVideoDecoderFactory([LinkoHDDecoder new]);
#else
    return webrtc::ObjCToNativeVideoDecoderFactory([RTC_OBJC_TYPE(RTCVideoDecoderFactoryH264) new]);
#endif
}
}  // namespace

#include "linko_probe/local_transport_common.inc"

#ifdef LINKO_RW04_NETWORK_PREVIEW
struct LinkoLoopbackPreview {
    std::mutex mutex;
    std::unique_ptr<Runtime> runtime = std::make_unique<Runtime>();
    std::unique_ptr<Endpoint> sending;
    std::unique_ptr<Endpoint> receiving;
    webrtc::scoped_refptr<FixtureTrack> source;
    bool closed = false;
};

extern "C" LinkoLoopbackPreview* linko_rw04_loopback_open(void) {
    auto preview = std::make_unique<LinkoLoopbackPreview>();
    if (!preview->runtime->Start()) {
        return nullptr;
    }
    auto& signaling = *preview->runtime->signaling;
    preview->sending = std::make_unique<Endpoint>(signaling, 0);
    preview->receiving = std::make_unique<Endpoint>(signaling, 0, true);
    preview->source = signaling.BlockingCall([] { return webrtc::make_ref_counted<FixtureTrack>(); });
    std::string offer;
    if (!preview->runtime->Connect(*preview->sending, *preview->receiving, preview->source, offer)) {
        return nullptr;
    }
    return preview.release();
}

extern "C" void linko_rw04_loopback_close(LinkoLoopbackPreview* preview) {
    delete preview;
}

extern "C" void linko_rw04_loopback_revoke(LinkoLoopbackPreview* preview) {
    std::lock_guard lock(preview->mutex);
    if (!preview->runtime) {
        return;
    }
    const bool receiver_closed = preview->receiving->Close();
    const bool sender_closed = preview->sending->Close();
    preview->receiving.reset();
    preview->sending.reset();
    preview->source = nullptr;
    preview->runtime.reset();
    preview->closed = receiver_closed && sender_closed;
}

extern "C" bool linko_rw04_loopback_was_closed(LinkoLoopbackPreview* preview) {
    std::lock_guard lock(preview->mutex);
    return preview->closed;
}

extern "C" bool linko_rw04_loopback_submit(LinkoLoopbackPreview* preview, CVPixelBufferRef input) {
    std::lock_guard lock(preview->mutex);
    if (!preview->runtime || !input || preview->receiving->observer.invalid()) {
        return false;
    }
    auto buffer = webrtc::ObjCToNativeVideoFrameBuffer(
        [[RTC_OBJC_TYPE(RTCCVPixelBuffer) alloc] initWithPixelBuffer:input]);
    if (!buffer) {
        return false;
    }
    preview->source->SendBuffer(buffer);
    return true;
}

static double ClockSeconds(Clock::time_point time) {
    return std::chrono::duration<double>(time.time_since_epoch()).count();
}

extern "C" double linko_rw04_loopback_now(void) {
    return ClockSeconds(Clock::now());
}

extern "C" CVPixelBufferRef linko_rw04_loopback_take(LinkoLoopbackPreview* preview,
                                                      double* received_at) {
    std::lock_guard lock(preview->mutex);
    if (!preview->runtime) {
        return nullptr;
    }
    auto& observer = preview->receiving->observer;
    Clock::time_point receipt;
    auto frame = observer.sink.Take(receipt);
    if (!frame || observer.invalid() || preview->sending->observer.invalid()) {
        return nullptr;
    }
    id image = webrtc::NativeToObjCVideoFrameBuffer(frame);
    if (![image isKindOfClass:[RTC_OBJC_TYPE(RTCCVPixelBuffer) class]]) {
        return nullptr;
    }
    CVPixelBufferRef pixels = ((RTC_OBJC_TYPE(RTCCVPixelBuffer)*)image).pixelBuffer;
    if (pixels && received_at) {
        *received_at = ClockSeconds(receipt);
    }
    return pixels ? CVPixelBufferRetain(pixels) : nullptr;
}
#else
int main(int argc, char** argv) {
    @autoreleasepool {
        if (argc == 2 && std::string_view(argv[1]) == "--paired") return RunPaired();
#ifdef LINKO_LIVE_VIEW
        return 11;
#else
        return Run();
#endif
    }
}
#endif
