#include <algorithm>
#include <atomic>
#include <chrono>
#if defined(__APPLE__) && defined(LINKO_HD)
#include <array>
#include <compression.h>
#include <condition_variable>
#endif
#include <cstdio>
#include <cstdlib>
#include <future>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <string_view>
#include <thread>
#include <utility>
#include <vector>
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#else
#include <unistd.h>
#endif

#ifdef LINKO_RW04_MF_H264
#include "api/video_codecs/h264_profile_level_id.h"
#endif

#include "api/audio/audio_device.h"
#include "api/audio_codecs/builtin_audio_decoder_factory.h"
#include "api/audio_codecs/builtin_audio_encoder_factory.h"
#include "api/candidate.h"
#include "api/create_modular_peer_connection_factory.h"
#include "api/enable_media.h"
#include "api/environment/environment_factory.h"
#include "api/jsep.h"
#include "api/make_ref_counted.h"
#ifdef LINKO_HD
#include "api/stats/rtc_stats_report.h"
#include "api/stats/rtcstats_objects.h"
#endif
#include "api/media_stream_interface.h"
#include "api/peer_connection_interface.h"
#include "api/rtp_receiver_interface.h"
#include "api/rtp_transceiver_interface.h"
#include "api/set_local_description_observer_interface.h"
#include "api/set_remote_description_observer_interface.h"
#include "api/video/i420_buffer.h"
#include "api/video/video_broadcaster.h"
#include "api/video/video_frame.h"
#include "api/video/video_sink_interface.h"
#include "modules/audio_device/audio_device_impl.h"
#include "p2p/base/basic_packet_socket_factory.h"
#include "p2p/client/basic_port_allocator.h"
#include "pc/session_description.h"
#include "pc/video_track_source.h"
#include "rtc_base/ip_address.h"
#include "rtc_base/network.h"
#include "rtc_base/socket_server.h"
#include "rtc_base/ssl_adapter.h"
#include "rtc_base/thread.h"
#ifdef LINKO_LIVE_VIEW
#include "third_party/libyuv/include/libyuv/convert.h"
#include "third_party/libyuv/include/libyuv/convert_argb.h"
#endif

namespace {
using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;
using Peer = webrtc::PeerConnectionInterface;

#ifdef LINKO_LIVE_VIEW
#ifdef LINKO_HD
constexpr int kWidth = 1920;
constexpr int kHeight = 1080;
#else
constexpr int kWidth = 640;
constexpr int kHeight = 480;
#endif
// Set once via the inherited pipe before starting WebRTC threads.
uint32_t local_address = 0x7f000001u;
#else
constexpr int kWidth = 128;
constexpr int kHeight = 96;
constexpr uint32_t local_address = 0x7f000001u;
#endif

class LoopbackNetwork final : public webrtc::NetworkManagerBase {
 public:
    LoopbackNetwork()
        : network_("linko", "Linko video", webrtc::IPAddress(local_address), 32,
                   local_address == 0x7f000001u ? webrtc::ADAPTER_TYPE_LOOPBACK
                                               : webrtc::ADAPTER_TYPE_ETHERNET) {
        const webrtc::IPAddress local(local_address);
        network_.AddIP(local);
        network_.set_default_local_address_provider(this);
        set_default_local_addresses(local, webrtc::IPAddress());
    }

    void StartUpdating() override {
        webrtc::Thread::Current()->PostTask([this] { NotifyNetworksChanged(); });
    }

    void StopUpdating() override {}
    std::vector<const webrtc::Network*> GetNetworks() const override { return {&network_}; }
    std::vector<const webrtc::Network*> GetAnyAddressNetworks() override { return {}; }

 private:
    webrtc::Network network_;
};

class FixtureTrack : public webrtc::VideoTrackSource {
 public:
    FixtureTrack() : VideoTrackSource(false) { SetState(kLive); }

    void Send(uint8_t luma) {
        const std::vector<uint8_t> y(kWidth * kHeight, luma);
        const std::vector<uint8_t> uv(kWidth * kHeight / 4, 128);
        auto buffer = webrtc::I420Buffer::Copy(kWidth, kHeight, y.data(), kWidth,
                                               uv.data(), kWidth / 2, uv.data(), kWidth / 2);
        SendBuffer(buffer);
    }

    void SendBuffer(webrtc::scoped_refptr<webrtc::VideoFrameBuffer> buffer) {
        const auto now = std::chrono::duration_cast<std::chrono::microseconds>(
            Clock::now().time_since_epoch()).count();
        const auto frame = webrtc::VideoFrame::Builder()
                               .set_video_frame_buffer(buffer)
                               .set_timestamp_us(now)
                               .build();
        broadcast_.OnFrame(frame);
    }

 protected:
    webrtc::VideoSourceInterface<webrtc::VideoFrame>* source() override { return &broadcast_; }

 private:
    webrtc::VideoBroadcaster broadcast_;
};

class FrameSink final : public webrtc::VideoSinkInterface<webrtc::VideoFrame> {
 public:
    FrameSink(uint8_t expected, bool keep_pixels)
        : expected_(expected), keep_pixels_(keep_pixels) {}

    void OnFrame(const webrtc::VideoFrame& frame) override {
        if (keep_pixels_) {
            if (frame.width() < 64 || frame.height() < 64 ||
                frame.width() > 1920 || frame.height() > 1080) {
                return;
            }
            std::lock_guard lock(mutex_);
            if (retired_) {
                return;
            }
#if defined(__APPLE__) && defined(LINKO_HD)
            // VideoToolbox can deliver several frames before the consumer wakes.
            // Retain at most three references and evict the oldest on overload.
            if (count_ == slots_.size()) Pop();
            slots_[(head_ + count_++) % slots_.size()] =
                {frame.video_frame_buffer(), Clock::now()};
            ready_.notify_one();
#else
            latest_ = frame.video_frame_buffer();
            arrived_ = Clock::now();
#endif
            return;
        }
        auto pixels = frame.video_frame_buffer()->ToI420ForInspection();
        if (!pixels || !pixels->DataY() || frame.width() != kWidth || frame.height() != kHeight) {
            return;
        }
        const int difference = static_cast<int>(*pixels->DataY()) - expected_;
        if (difference >= -16 && difference <= 16) {
            matches_.fetch_add(1);
        }
    }

    unsigned matches() const { return matches_.load(); }

    void Retire() {
        std::lock_guard lock(mutex_);
        retired_ = true;
#if defined(__APPLE__) && defined(LINKO_HD)
        while (count_) Pop();
        ready_.notify_all();
#else
        latest_ = nullptr;
#endif
    }

    bool HasPendingFrame() {
        std::lock_guard lock(mutex_);
#if defined(__APPLE__) && defined(LINKO_HD)
        return count_ != 0;
#else
        return latest_ != nullptr;
#endif
    }

    webrtc::scoped_refptr<webrtc::VideoFrameBuffer> Take(Clock::time_point& received_at) {
#if defined(__APPLE__) && defined(LINKO_HD)
        std::unique_lock lock(mutex_);
        ready_.wait_for(lock, 30ms, [this] { return retired_ || count_; });
        while (count_) {
            auto item = std::move(slots_[head_]);
            Pop();
            if (Clock::now() - item.second < 100ms) {
                received_at = item.second;
                return std::move(item.first);
            }
        }
        return nullptr;
#else
        std::lock_guard lock(mutex_);
        if (latest_ && Clock::now() - arrived_ >= 2s) {
            latest_ = nullptr;
        }
        if (latest_) {
            received_at = arrived_;
        }
        return std::exchange(latest_, nullptr);
#endif
    }

 private:
    uint8_t expected_;
    bool keep_pixels_;
    std::atomic<unsigned> matches_{0};
    std::mutex mutex_;
#if defined(__APPLE__) && defined(LINKO_HD)
    std::condition_variable ready_;
    using Slot = std::pair<webrtc::scoped_refptr<webrtc::VideoFrameBuffer>, Clock::time_point>;
    std::array<Slot, 3> slots_{};
    size_t head_ = 0;
    size_t count_ = 0;
    void Pop() {
        slots_[head_] = Slot{};
        head_ = (head_ + 1) % slots_.size();
        --count_;
    }
#else
    webrtc::scoped_refptr<webrtc::VideoFrameBuffer> latest_;
    Clock::time_point arrived_;
#endif
    bool retired_ = false;
};

class Observer final : public webrtc::PeerConnectionObserver {
 public:
    Observer(uint8_t expected, bool keep_pixels) : sink(expected, keep_pixels) {}
    void OnSignalingChange(Peer::SignalingState) override {}
    void OnDataChannel(webrtc::scoped_refptr<webrtc::DataChannelInterface>) override {
        invalid_.store(true);
    }
    void OnIceGatheringChange(Peer::IceGatheringState state) override {
        if (state == Peer::kIceGatheringComplete) {
            gathered.store(true);
        }
    }
    void OnIceCandidate(const webrtc::IceCandidate* candidate) override {
        const auto& details = candidate->candidate();
        if (details.address().ipaddr() != webrtc::IPAddress(local_address) ||
            !details.is_local() || details.protocol() != "udp") {
            invalid_.store(true);
        }
        candidates.fetch_add(1);
    }
    void OnTrack(webrtc::scoped_refptr<webrtc::RtpTransceiverInterface> transceiver) override {
        auto track = transceiver->receiver()->track();
        if (!track || track->kind() != webrtc::MediaStreamTrackInterface::kVideoKind || track_) {
            invalid_.store(true);
            return;
        }
        track_ = webrtc::scoped_refptr<webrtc::VideoTrackInterface>(
            static_cast<webrtc::VideoTrackInterface*>(track.get()));
        track_->AddOrUpdateSink(&sink, webrtc::VideoSinkWants());
    }

    void Detach() {
        if (track_) {
            track_->RemoveSink(&sink);
            track_ = nullptr;
        }
    }

    bool invalid() const { return invalid_.load(); }

    FrameSink sink;
    std::atomic<bool> gathered{false};
    std::atomic<unsigned> candidates{0};

 private:
    std::atomic<bool> invalid_{false};
    webrtc::scoped_refptr<webrtc::VideoTrackInterface> track_;
};

class NewDescription : public webrtc::CreateSessionDescriptionObserver {
 public:
    void OnSuccess(webrtc::SessionDescriptionInterface* description) override {
        result.set_value(std::unique_ptr<webrtc::SessionDescriptionInterface>(description));
    }
    void OnFailure(webrtc::RTCError) override { result.set_value(nullptr); }
    std::promise<std::unique_ptr<webrtc::SessionDescriptionInterface>> result;
};

class LocalDescription : public webrtc::SetLocalDescriptionObserverInterface {
 public:
    void OnSetLocalDescriptionComplete(webrtc::RTCError error) override { done.set_value(error.ok()); }
    std::promise<bool> done;
};

class RemoteDescription : public webrtc::SetRemoteDescriptionObserverInterface {
 public:
    void OnSetRemoteDescriptionComplete(webrtc::RTCError error) override { done.set_value(error.ok()); }
    std::promise<bool> done;
};

template <typename Predicate>
bool Until(Predicate predicate, Clock::duration limit) {
    const auto deadline = Clock::now() + limit;
    do {
        if (predicate()) {
            return true;
        }
        std::this_thread::sleep_for(25ms);
    } while (Clock::now() < deadline);
    return false;
}

class Endpoint {
 public:
    Endpoint(webrtc::Thread& signaling, uint8_t color, bool keep_pixels = false)
        : observer(color, keep_pixels), signaling_(signaling) {}
    ~Endpoint() { Close(); }

    bool Open(webrtc::PeerConnectionFactoryInterface& factory,
              const webrtc::Environment& environment,
              LoopbackNetwork& network, webrtc::BasicPacketSocketFactory& sockets) {
        auto allocator = std::make_unique<webrtc::BasicPortAllocator>(environment, &network, &sockets);
        allocator->set_flags(webrtc::PORTALLOCATOR_DISABLE_STUN | webrtc::PORTALLOCATOR_DISABLE_RELAY |
                             webrtc::PORTALLOCATOR_DISABLE_TCP);
        webrtc::PeerConnectionDependencies dependencies(&observer);
        dependencies.allocator = std::move(allocator);
        Peer::RTCConfiguration config;
        auto result = factory.CreatePeerConnectionOrError(config, std::move(dependencies));
        if (!result.ok()) {
            return false;
        }
        peer = result.MoveValue();
        return true;
    }

    bool Close() {
        // Close admission before detaching. An in-flight decode must not
        // repopulate the queue while the signaling thread drains the track.
        observer.sink.Retire();
        if (!peer) {
            return true;
        }
        signaling_.BlockingCall([&] { observer.Detach(); });
        peer->Close();
        bool closed = peer->signaling_state() == Peer::kClosed;
        peer = nullptr;
        return closed;
    }

    Observer observer;
    webrtc::scoped_refptr<Peer> peer;

 private:
    webrtc::Thread& signaling_;
};

struct ViewingDescription {
    std::string mid;
    std::string fingerprint;
    std::string ice_user;
    std::string ice_password;
    webrtc::RtpTransceiverDirection direction;

    bool operator==(const ViewingDescription&) const = default;
};

std::optional<ViewingDescription> ReadViewingDescription(
    const webrtc::SessionDescriptionInterface& description) {
    const auto* session = description.description();
    if (!session || session->contents().size() != 1 || session->transport_infos().size() != 1) {
        return std::nullopt;
    }
    const auto& media = session->contents().front();
    const auto* description_media = media.media_description();
    const auto* video = description_media ? description_media->as_video() : nullptr;
    if (media.rejected || media.mid().empty() || !video ||
        !std::any_of(video->codecs().begin(), video->codecs().end(),
                     [](const auto& codec) {
                         return codec.name == kVideoCodec && codec.clockrate == 90000;
                     })) {
        return std::nullopt;
    }
#ifdef LINKO_HD
    if (!std::any_of(video->codecs().begin(), video->codecs().end(), [](const auto& codec) {
            const auto profile = codec.params.find("profile-level-id");
            const auto mode = codec.params.find("packetization-mode");
            return codec.name == "H264" && codec.clockrate == 90000 &&
                   profile != codec.params.end() && profile->second == "42e028" &&
                   mode != codec.params.end() && mode->second == "1";
        })) return std::nullopt;
#elif defined(LINKO_RW04_MF_H264) && defined(LINKO_LIVE_VIEW)
    if (!std::any_of(video->codecs().begin(), video->codecs().end(), [](const auto& codec) {
            if (codec.name != "H264") return false;
            const auto profile = webrtc::ParseSdpForH264ProfileLevelId(codec.params);
            const auto mode = codec.params.find("packetization-mode");
            return profile && profile->profile == webrtc::H264Profile::kProfileConstrainedBaseline &&
                   static_cast<int>(profile->level) == 31 &&
                   mode != codec.params.end() && mode->second == "1";
        })) return std::nullopt;
#elif defined(LINKO_RW04_MF_H264)
    for (const auto& codec : video->codecs()) {
        if (codec.name != "H264") continue;
        const auto profile = webrtc::ParseSdpForH264ProfileLevelId(codec.params);
        const auto mode = codec.params.find("packetization-mode");
        if (!profile || profile->profile != webrtc::H264Profile::kProfileConstrainedBaseline ||
            profile->level != webrtc::H264Level::kLevel1_3 ||
            mode == codec.params.end() || mode->second != "1") return std::nullopt;
    }
#endif
    const auto bundles = session->GetGroupsByName("BUNDLE");
    if (bundles.size() > 1 ||
        (!bundles.empty() && (bundles.front()->content_names().size() != 1 ||
                             !bundles.front()->HasContentName(media.mid())))) {
        return std::nullopt;
    }
    const auto* transport = session->GetTransportInfoByName(media.mid());
    if (!transport) {
        return std::nullopt;
    }
    const auto& parameters = transport->description;
    const auto* fingerprint = parameters.identity_fingerprint.get();
    if (!fingerprint || fingerprint->algorithm != "sha-256" || fingerprint->digest.size() != 32 ||
        parameters.ice_ufrag.empty() || parameters.ice_pwd.empty()) {
        return std::nullopt;
    }
    return ViewingDescription{media.mid(), fingerprint->GetRfc4572Fingerprint(),
                              parameters.ice_ufrag, parameters.ice_pwd, video->direction()};
}

std::unique_ptr<webrtc::SessionDescriptionInterface> ParseVerifiedDescription(
    webrtc::SdpType type, const std::string& sdp, const ViewingDescription& expected) {
    auto description = webrtc::CreateSessionDescription(type, sdp);
    if (!description || ReadViewingDescription(*description) != expected) {
        return nullptr;
    }
    return description;
}

bool RejectsViewingSubstitutions(webrtc::SdpType type, const std::string& sdp,
                                const ViewingDescription& expected) {
    const auto rejected = [&](const std::string& changed) {
        const auto parsed = webrtc::CreateSessionDescription(type, changed);
        return parsed && ReadViewingDescription(*parsed) &&
               !ParseVerifiedDescription(type, changed, expected);
    };
    for (std::string_view prefix : {"a=fingerprint:sha-256 ", "a=ice-ufrag:", "a=ice-pwd:"}) {
        const auto at = sdp.find(prefix);
        if (at == std::string::npos || at + prefix.size() == sdp.size()) {
            return false;
        }
        std::string changed = sdp;
        char& first = changed[at + prefix.size()];
        first = first == 'A' ? 'B' : 'A';
        if (!rejected(changed)) {
            return false;
        }
    }
    const std::string direction = type == webrtc::SdpType::kOffer ? "a=sendonly" : "a=recvonly";
    const auto at = sdp.find(direction);
    if (at == std::string::npos) {
        return false;
    }
    std::string changed = sdp;
    changed.replace(at, direction.size(), "a=sendrecv");
    if (!rejected(changed) || ParseVerifiedDescription(type, "", expected)) {
        return false;
    }
    const std::string extra_media = sdp + "m=audio 0 UDP/TLS/RTP/SAVPF 0\r\n"
                                          "c=IN IP4 0.0.0.0\r\n"
                                          "a=mid:linko-extra\r\n"
                                          "a=inactive\r\n";
    const auto with_extra_media = webrtc::CreateSessionDescription(type, extra_media);
    return with_extra_media && with_extra_media->description()->contents().size() == 2 &&
           !ParseVerifiedDescription(type, extra_media, expected);
}

// Only the isolated child launched by paired_media enables this path. Never
// write a description to a terminal or to the normal probe report.
bool paired_fixture = false;

bool WriteDescription(const std::string& sdp) {
    if (sdp.empty() || sdp.size() > 32768) return false;
    uint32_t size = static_cast<uint32_t>(sdp.size());
    return std::fwrite(&size, sizeof(size), 1, stdout) == 1 &&
           std::fwrite(sdp.data(), 1, size, stdout) == size && std::fflush(stdout) == 0;
}

bool ReadDescription(std::string& sdp) {
    uint32_t size = 0;
    if (std::fread(&size, sizeof(size), 1, stdin) != 1 || !size || size > 32768) return false;
    sdp.assign(size, '\0');
    return std::fread(sdp.data(), 1, size, stdin) == size;
}

bool ApplyDescription(Endpoint& to, webrtc::SdpType type, const std::string& sdp,
                      const ViewingDescription& expected) {
    auto description = ParseVerifiedDescription(type, sdp, expected);
    if (!description) return false;
    auto remote = webrtc::make_ref_counted<RemoteDescription>();
    auto accepted = remote->done.get_future();
    to.peer->SetRemoteDescription(std::move(description), remote);
    return accepted.wait_for(8s) == std::future_status::ready && accepted.get();
}

bool Describe(webrtc::Thread& signaling, Endpoint& from, Endpoint* to,
              webrtc::SdpType type, std::string& sdp, bool check_substitutions) {
    auto pending = webrtc::make_ref_counted<NewDescription>();
    auto created = pending->result.get_future();
    if (type == webrtc::SdpType::kOffer) {
        from.peer->CreateOffer(pending.get(), {});
    } else {
        from.peer->CreateAnswer(pending.get(), {});
    }
    if (created.wait_for(8s) != std::future_status::ready) {
        return false;
    }
    auto description = created.get();
    if (!description) {
        return false;
    }
    auto local = webrtc::make_ref_counted<LocalDescription>();
    auto applied = local->done.get_future();
    from.peer->SetLocalDescription(std::move(description), local);
    if (applied.wait_for(8s) != std::future_status::ready || !applied.get() ||
        !Until([&] { return from.observer.gathered.load(); }, 8s) ||
        from.observer.invalid() || from.observer.candidates.load() == 0) {
        return false;
    }
    const auto expected = signaling.BlockingCall([&]() -> std::optional<ViewingDescription> {
        const auto* current = from.peer->local_description();
        if (!current || !current->ToString(&sdp)) {
            return std::nullopt;
        }
        return ReadViewingDescription(*current);
    });
    const auto direction = type == webrtc::SdpType::kOffer
                               ? webrtc::RtpTransceiverDirection::kSendOnly
                               : webrtc::RtpTransceiverDirection::kRecvOnly;
    if (!expected || expected->direction != direction) {
        return false;
    }
    if (check_substitutions && !RejectsViewingSubstitutions(type, sdp, *expected)) {
        std::fputs("loopback: viewing description substitution checks failed\n", stderr);
        return false;
    }
    if (!to) return WriteDescription(sdp);
    if (paired_fixture && (!WriteDescription(sdp) || !ReadDescription(sdp))) return false;
    return ApplyDescription(*to, type, sdp, *expected);
}

bool OpenPair(webrtc::Thread& signaling, webrtc::PeerConnectionFactoryInterface& factory,
              const webrtc::Environment& environment, LoopbackNetwork& network,
              webrtc::BasicPacketSocketFactory& sockets, Endpoint& sending,
              Endpoint& receiving, const webrtc::scoped_refptr<FixtureTrack>& source,
              std::string& offer, bool check_substitutions) {
    if (!sending.Open(factory, environment, network, sockets) ||
        !receiving.Open(factory, environment, network, sockets)) {
        std::fputs("loopback: create peers failed\n", stderr);
        return false;
    }
    auto track = factory.CreateVideoTrack(source, "linko-fixture");
    webrtc::RtpTransceiverInit init;
    init.direction = webrtc::RtpTransceiverDirection::kSendOnly;
    init.stream_ids = {"linko-local"};
    if (!track || !sending.peer->AddTransceiver(track, init).ok()) {
        std::fputs("loopback: create sending track failed\n", stderr);
        return false;
    }
    std::string answer;
    if (!Describe(signaling, sending, &receiving, webrtc::SdpType::kOffer, offer, check_substitutions) ||
        !Describe(signaling, receiving, &sending, webrtc::SdpType::kAnswer, answer, check_substitutions)) {
        std::fprintf(stderr, "loopback: negotiate failed (host candidates %u/%u)\n",
                     sending.observer.candidates.load(), receiving.observer.candidates.load());
        return false;
    }
    if (!Until([&] {
            return sending.peer->peer_connection_state() == Peer::PeerConnectionState::kConnected &&
                   receiving.peer->peer_connection_state() == Peer::PeerConnectionState::kConnected;
        }, 10s)) {
        std::fputs("loopback: ICE/DTLS did not connect\n", stderr);
        return false;
    }
    return true;
}

class Runtime {
 public:
    bool Start() {
        ssl_ = webrtc::InitializeSSL();
        if (!ssl_ || !network_thread->Start() || !signaling->Start()) {
            return false;
        }
        sockets = std::make_unique<webrtc::BasicPacketSocketFactory>(network_thread->socketserver());
        webrtc::PeerConnectionFactoryDependencies dependencies;
        dependencies.network_thread = network_thread.get();
        dependencies.signaling_thread = signaling.get();
        dependencies.socket_factory = network_thread->socketserver();
        dependencies.env = env;
        dependencies.adm =
            webrtc::AudioDeviceModuleImpl::Create(env, webrtc::AudioDeviceModule::kDummyAudio);
        if (!dependencies.adm) {
            return false;
        }
        dependencies.audio_encoder_factory = webrtc::CreateBuiltinAudioEncoderFactory();
        dependencies.audio_decoder_factory = webrtc::CreateBuiltinAudioDecoderFactory();
        dependencies.video_encoder_factory = CreateLoopbackEncoderFactory();
        dependencies.video_decoder_factory = CreateLoopbackDecoderFactory();
        webrtc::EnableMedia(dependencies);
        factory = webrtc::CreateModularPeerConnectionFactory(std::move(dependencies));
        if (!factory) {
            return false;
        }
        webrtc::PeerConnectionFactoryInterface::Options options;
        options.network_ignore_mask = 0;
        factory->SetOptions(options);
        return true;
    }

    ~Runtime() {
        factory = nullptr;
        if (sockets) {
            network_thread->BlockingCall([] {});
        }
        signaling.reset();
        network_thread.reset();
        if (ssl_) {
            webrtc::CleanupSSL();
        }
    }

    bool Connect(Endpoint& sending, Endpoint& receiving,
                 const webrtc::scoped_refptr<FixtureTrack>& source, std::string& offer,
                 bool check_substitutions = false) {
        return OpenPair(*signaling, *factory, env, loopback, *sockets, sending, receiving,
                        source, offer, check_substitutions);
    }

    std::unique_ptr<webrtc::Thread> signaling = webrtc::Thread::Create();

    bool OpenSingle(Endpoint& endpoint, const webrtc::scoped_refptr<FixtureTrack>& source) {
        if (!endpoint.Open(*factory, env, loopback, *sockets)) return false;
        if (!source) return true;
        auto track = factory->CreateVideoTrack(source, "linko-fixture");
        webrtc::RtpTransceiverInit init;
        init.direction = webrtc::RtpTransceiverDirection::kSendOnly;
        init.stream_ids = {"linko-local"};
        return track && endpoint.peer->AddTransceiver(track, init).ok();
    }

 private:
    bool ssl_ = false;
    const webrtc::Environment env = webrtc::CreateEnvironment();
    std::unique_ptr<webrtc::Thread> network_thread = webrtc::Thread::CreateWithSocketServer();
    LoopbackNetwork loopback;
    std::unique_ptr<webrtc::BasicPacketSocketFactory> sockets;
    webrtc::scoped_refptr<webrtc::PeerConnectionFactoryInterface> factory;
};

#ifndef LINKO_RW04_NETWORK_PREVIEW
bool KeepsReceiptTime() {
    FrameSink sink(0, true);
    auto frame = webrtc::VideoFrame::Builder()
                     .set_video_frame_buffer(webrtc::I420Buffer::Create(kWidth, kHeight))
                     .build();
    const auto before = Clock::now();
    sink.OnFrame(frame);
    const auto after = Clock::now();
    std::this_thread::sleep_for(10ms);
    Clock::time_point received;
    return sink.Take(received) && received >= before && received <= after;
}

bool Exercise(Runtime& runtime, uint8_t color, std::string& offer, bool check_substitutions) {
    Endpoint sending(*runtime.signaling, 0);
    Endpoint receiving(*runtime.signaling, color);
    auto source =
        runtime.signaling->BlockingCall([] { return webrtc::make_ref_counted<FixtureTrack>(); });
    if (!runtime.Connect(sending, receiving, source, offer, check_substitutions)) {
        return false;
    }
    for (unsigned i = 0; i < 120 && receiving.observer.sink.matches() < 3; ++i) {
        source->Send(color);
        std::this_thread::sleep_for(40ms);
    }
    if (receiving.observer.sink.matches() < 3 || sending.observer.invalid() ||
        receiving.observer.invalid()) {
        std::fprintf(stderr, "loopback: received %u matching decoded frames\n",
                     receiving.observer.sink.matches());
        return false;
    }
    if (!receiving.Close() || !sending.Close()) {
        std::fputs("loopback: peers did not close\n", stderr);
        return false;
    }
    const auto stopped = receiving.observer.sink.matches();
    source->Send(color);
    std::this_thread::sleep_for(150ms);
    return receiving.observer.sink.matches() == stopped;
}

bool RetiresPendingFrame(Runtime& runtime) {
    Endpoint sending(*runtime.signaling, 0);
    Endpoint receiving(*runtime.signaling, 0, true);
    auto source =
        runtime.signaling->BlockingCall([] { return webrtc::make_ref_counted<FixtureTrack>(); });
    std::string offer;
    if (!runtime.Connect(sending, receiving, source, offer)) {
        return false;
    }
    auto& sink = receiving.observer.sink;
    for (unsigned i = 0; i < 120 && !sink.HasPendingFrame(); ++i) {
        source->Send(120);
        std::this_thread::sleep_for(40ms);
    }
    if (!sink.HasPendingFrame() || sending.observer.invalid() || receiving.observer.invalid()) {
        std::fputs("loopback: no verified pending decoded frame before close\n", stderr);
        return false;
    }
    if (!receiving.Close() || sink.HasPendingFrame() || !sending.Close()) {
        return false;
    }
    // Deterministically replay a late decoder callback after the real close.
    auto late = webrtc::VideoFrame::Builder()
                    .set_video_frame_buffer(webrtc::I420Buffer::Create(kWidth, kHeight))
                    .build();
    sink.OnFrame(late);
    Clock::time_point receipt;
    return !sink.HasPendingFrame() && !sink.Take(receipt) && receiving.Close();
}

std::string IceUser(const std::string& sdp) {
    constexpr char leader[] = "a=ice-ufrag:";
    const auto at = sdp.find(leader);
    if (at == std::string::npos) {
        return {};
    }
    const auto start = at + sizeof(leader) - 1;
    return sdp.substr(start, sdp.find_first_of("\r\n", start) - start);
}

#ifdef LINKO_HD
class FrameCounts : public webrtc::RTCStatsCollectorCallback {
 public:
    unsigned pipe_frames = 0;
    void OnStatsDelivered(const webrtc::scoped_refptr<const webrtc::RTCStatsReport>& report) override {
        const auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(
            std::chrono::system_clock::now().time_since_epoch()).count();
        for (const auto* stats : report->GetStatsOfType<webrtc::RTCOutboundRtpStreamStats>()) {
            if (pipe_frames) {
                std::fprintf(stderr, "Motion tx ms=%lld input=%u encoded=%u sent=%u\n",
                             static_cast<long long>(ms), pipe_frames,
                             stats->frames_encoded.value_or(0), stats->frames_sent.value_or(0));
                continue;
            }
            std::fprintf(stderr, "HD counts encoded=%u sent=%u encode_ms=%.1f\n",
                         stats->frames_encoded.value_or(0), stats->frames_sent.value_or(0),
                         stats->total_encode_time.value_or(0) * 1000);
        }
        for (const auto* stats : report->GetStatsOfType<webrtc::RTCInboundRtpStreamStats>()) {
            if (pipe_frames) {
                std::fprintf(stderr, "Motion rx ms=%lld received=%u decoded=%u dropped=%u output=%u\n",
                             static_cast<long long>(ms), stats->frames_received.value_or(0),
                             stats->frames_decoded.value_or(0), stats->frames_dropped.value_or(0), pipe_frames);
                continue;
            }
            std::fprintf(stderr, "HD counts received=%u decoded=%u dropped=%u decode_ms=%.1f\n",
                         stats->frames_received.value_or(0), stats->frames_decoded.value_or(0),
                         stats->frames_dropped.value_or(0), stats->total_decode_time.value_or(0) * 1000);
        }
        done.set_value();
    }
    std::promise<void> done;
};
#endif

#ifdef LINKO_LIVE_VIEW
int StreamWindow(Endpoint& endpoint, FixtureTrack* source) {
    std::vector<uint8_t> frame(kWidth * kHeight * 4);
#if defined(__APPLE__) && defined(LINKO_HD)
    std::vector<uint8_t> packed(frame.size());
    std::vector<uint8_t> scratch(source ? compression_decode_scratch_buffer_size(COMPRESSION_LZ4)
                                        : compression_encode_scratch_buffer_size(COMPRESSION_LZ4));
#endif
    auto deadline = Clock::now() + 8s;
#if defined(__APPLE__) && defined(LINKO_HD)
    const bool measure = std::getenv("LINKO_MOTION_COUNTS") != nullptr;
    auto report_at = Clock::now();
    unsigned transferred = 0;
#endif
    while (!endpoint.observer.invalid() && Clock::now() < deadline) {
        if (source) {
#if defined(__APPLE__) && defined(LINKO_HD)
            uint32_t length = 0;
            if (std::fread(&length, sizeof(length), 1, stdin) != 1) break;
            if (!length || length > frame.size()) return 46;
            if (length < frame.size()) {
                if (std::fread(packed.data(), 1, length, stdin) != length ||
                    compression_decode_buffer(frame.data(), frame.size(), packed.data(), length,
                                              scratch.data(), COMPRESSION_LZ4) != frame.size()) return 47;
            } else
#endif
            if (std::fread(frame.data(), 1, frame.size(), stdin) != frame.size()) break;
            auto pixels = webrtc::I420Buffer::Create(kWidth, kHeight);
            if (libyuv::ARGBToI420(frame.data(), kWidth * 4,
                    pixels->MutableDataY(), pixels->StrideY(), pixels->MutableDataU(),
                    pixels->StrideU(), pixels->MutableDataV(), pixels->StrideV(),
                    kWidth, kHeight)) return 41;
            source->SendBuffer(pixels);
        } else {
            Clock::time_point receipt;
            auto decoded = endpoint.observer.sink.Take(receipt);
            if (!decoded) {
                std::this_thread::sleep_for(5ms);
                continue;
            }
            if (decoded->width() != kWidth || decoded->height() != kHeight ||
                Clock::now() >= receipt + 2s) return 42;
#if defined(__APPLE__) && defined(LINKO_HD)
            if (!LinkoCopyNativeFrame(decoded, frame.data()))
#endif
            {
                auto pixels = decoded->ToI420ForInspection();
                // Little-endian ABGR is opaque RGBA in the pinned App pipe.
                if (!pixels || libyuv::I420ToABGR(pixels->DataY(), pixels->StrideY(),
                        pixels->DataU(), pixels->StrideU(), pixels->DataV(), pixels->StrideV(),
                        frame.data(), kWidth * 4, kWidth, kHeight)) return 43;
            }
            const auto* data = frame.data();
            size_t size = frame.size();
#if defined(__APPLE__) && defined(LINKO_HD)
            // Local pipe only. A full-size block is raw, shorter blocks are independent LZ4.
            const size_t bytes = compression_encode_buffer(packed.data(), packed.size() - 1,
                frame.data(), frame.size(), scratch.data(), COMPRESSION_LZ4);
            if (bytes) {
                size = bytes;
                data = packed.data();
            }
            const auto length = static_cast<uint32_t>(size);
            if (std::fwrite(&length, sizeof(length), 1, stdout) != 1) break;
#endif
            if (std::fwrite(data, 1, size, stdout) != size ||
                std::fflush(stdout)) break;
        }
#if defined(__APPLE__) && defined(LINKO_HD)
        ++transferred;
        if (measure && Clock::now() >= report_at) {
            auto stats = webrtc::make_ref_counted<FrameCounts>();
            stats->pipe_frames = transferred;
            endpoint.peer->GetStats(stats.get());
            report_at = Clock::now() + 1s;
        }
#endif
        deadline = Clock::now() + 2s;
    }
#ifdef LINKO_HD
    if (std::getenv("LINKO_SYNTHETIC_FRAME_COUNTS")) {
        auto stats = webrtc::make_ref_counted<FrameCounts>();
        auto ready = stats->done.get_future();
        endpoint.peer->GetStats(stats.get());
        if (ready.wait_for(1s) != std::future_status::ready) return 45;
    }
#endif
    return endpoint.Close() ? 0 : 44;
}
#endif

// Each child owns one ICE agent. The descriptor comes exclusively from the
// supervisor's authenticated, size-limited stream. Never exchange pixels here.
int SinglePeer(bool sending) {
    Runtime runtime;
    if (!runtime.Start()) return 20;
    Endpoint endpoint(*runtime.signaling, 0, !sending);
    webrtc::scoped_refptr<FixtureTrack> track;
    if (sending) {
        track = runtime.signaling->BlockingCall([] { return webrtc::make_ref_counted<FixtureTrack>(); });
    }
    if (!runtime.OpenSingle(endpoint, track)) return 21;
    std::string local;
    if (sending && !Describe(*runtime.signaling, endpoint, nullptr,
                             webrtc::SdpType::kOffer, local, true)) return 22;
    std::string remote;
    if (!ReadDescription(remote)) return 23;
    auto type = sending ? webrtc::SdpType::kAnswer : webrtc::SdpType::kOffer;
    auto parsed = webrtc::CreateSessionDescription(type, remote);
    if (!parsed) return 24;
    auto expected = ReadViewingDescription(*parsed);
    auto direction = sending ? webrtc::RtpTransceiverDirection::kRecvOnly
                             : webrtc::RtpTransceiverDirection::kSendOnly;
    if (!expected || expected->direction != direction ||
        !ApplyDescription(endpoint, type, remote, *expected)) return 25;
    if (!sending && !Describe(*runtime.signaling, endpoint, nullptr,
                              webrtc::SdpType::kAnswer, local, true)) return 26;
    if (!Until([&] { return endpoint.peer->peer_connection_state() ==
                            Peer::PeerConnectionState::kConnected; }, 8s)) return 27;
#ifdef LINKO_LIVE_VIEW
    return StreamWindow(endpoint, track.get());
#else
    auto& sink = endpoint.observer.sink;
    if (sending) {
        for (int i = 0; i < 60; ++i) {
            if (endpoint.observer.invalid()) return 28;
            track->Send(i < 30 ? 55 : 185);
            std::this_thread::sleep_for(40ms);
        }
    } else {
        for (int color : {55, 185}) {
            if (!Until([&] {
                    Clock::time_point time;
                    auto frame = sink.Take(time);
                    if (!frame) return false;
                    auto pixels = frame->ToI420ForInspection();
                    if (!pixels || !pixels->DataY()) return false;
                    int delta = static_cast<int>(*pixels->DataY()) - color;
                    return delta >= -16 && delta <= 16;
                }, 6s)) return 29;
        }
    }
    if (endpoint.observer.invalid() || std::putchar('D') == EOF ||
        std::fflush(stdout) || std::getchar() != 'Q') return 30;
    return endpoint.Close() && !sink.HasPendingFrame() ? 0 : 31;
#endif
}

[[maybe_unused]] int RunPaired() {
#ifdef _WIN32
    if (_isatty(_fileno(stdout)) || _setmode(_fileno(stdout), _O_BINARY) == -1 ||
        _setmode(_fileno(stdin), _O_BINARY) == -1) return 11;
#else
    if (isatty(fileno(stdout))) return 11;
#endif
    uint32_t magic = 0;
    if (std::fread(&magic, sizeof(magic), 1, stdin) != 1) return 12;
#ifdef LINKO_LIVE_VIEW
    if (magic != 0x51575053 && magic != 0x51575056) return 12;
    if (std::fread(&local_address, sizeof(local_address), 1, stdin) != 1) return 12;
    if (local_address != 0x7f000001u && (local_address >> 24) != 10 &&
        (local_address >> 20) != 0xac1 && (local_address >> 16) != 0xc0a8 &&
        (local_address >> 16) != 0xa9fe) return 12;
#endif
    if (magic == 0x51575053 || magic == 0x51575056) return SinglePeer(magic == 0x51575053);
    if (magic != 0x5157504c) return 12;
    paired_fixture = true;
    Runtime runtime;
    std::string offer;
    return runtime.Start() && Exercise(runtime, 55, offer, true) ? 0 : 13;
}

[[maybe_unused]] int Run() {
    if (!KeepsReceiptTime()) {
        std::fputs("loopback: dequeue replaced the decoded frame timestamp\n", stderr);
        return 7;
    }
    std::puts("Loopback decode queue: dequeue preserves the original receipt timestamp.");
    Runtime runtime;
    if (!runtime.Start()) {
        return 1;
    }
    std::string first;
    std::string second;
    const bool passed = Exercise(runtime, 55, first, true) && Exercise(runtime, 185, second, false);
    if (!passed || IceUser(first).empty() || IceUser(second).empty() || IceUser(first) == IceUser(second)) {
        return 4;
    }
    if (!RetiresPendingFrame(runtime)) {
        std::fputs("loopback: decoded queue retirement failed\n", stderr);
        return 5;
    }
    std::puts("Loopback close: discarded pending decoded frame and rejected late callback.");
    std::puts("Loopback offer and answer: fingerprint, ICE, direction and extra media rejected.");
    std::printf("Loopback UDP/DTLS %s: decoded video, closed peers, and fresh ICE reconnection passed.\n",
                kVideoCodec);
    return 0;
}
#endif

}  // namespace
