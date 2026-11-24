// SPDX-License-Identifier: BSD-2-Clause
#include <AK/Atomic.h>
#include <AK/Math.h>
#include <AudioServer/PlatformAudio.h>
#include <LibAudio/ClientConnection.h>
#include <LibAudio/OutputSession.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
#include <LibIPC/Transport.h>
#include <LibMedia/Demuxer.h>
#include <LibMedia/DemuxerRegistry.h>
#include <LibMedia/IncrementallyPopulatedStream.h>
#include <LibMedia/RemoteVideoDecoder.h>
#include <LibMediaClient/Client.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibThreading/Thread.h>
#include <LibWebView/AudioServerControlClient.h>
#include <LibWebView/VideoDecoderServerControlClient.h>
#include <stdio.h>
#include <unistd.h>

extern "C" i64 ladybird_child_start(u32, u64*);
extern "C" i64 ladybird_child_start_with_args(u32, char const* const*, size_t, u64*);
extern "C" i32 ladybird_child_poll(u64, i64*);
extern "C" i32 ladybird_child_stop(u64);
extern "C" u64 ladybird_audio_fixture_metric(u32);
extern "C" unsigned ladybird_dross_umask(unsigned);

extern "C" int ladybird_directory_mode_probe()
{
    auto old_mask = ladybird_dross_umask(0027);
    auto private_dir = Core::System::mkdir("/private-profile"sv, 0700);
    if (private_dir.is_error()) return 1;
    auto private_info = MUST(Core::System::stat("/private-profile"sv));
    if ((private_info.st_mode & 0777) != 0700) return 2;
    MUST(Core::System::mkdir("/masked-profile"sv, 0777));
    if ((MUST(Core::System::stat("/masked-profile"sv)).st_mode & 0777) != 0750) return 3;
    auto existing = Core::System::mkdir("/private-profile"sv, 0755);
    if (!existing.is_error() || existing.error().code() != EEXIST) return 4;
    if ((MUST(Core::System::stat("/private-profile"sv)).st_mode & 0777) != 0700) return 5;
    if (!Core::System::mkdir("/../escape"sv, 0700).is_error()) return 6;
    if (!Core::System::mkdir("/invalid-mode"sv, 04755).is_error()) return 7;
    MUST(Core::System::rmdir("/private-profile"sv));
    MUST(Core::System::rmdir("/masked-profile"sv));
    ladybird_dross_umask(old_mask);
    printf("native directories: atomic 0700, umask, existing mode and confinement passed\n");
    return 0;
}

template<typename Predicate>
static bool wait_for(Core::EventLoop& loop, Predicate predicate)
{
    for (int retry = 0; retry < 10000; ++retry) {
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        if (predicate()) return true;
        usleep(1000);
    }
    return false;
}
static bool control(Core::EventLoop& loop, NonnullRefPtr<Core::ThreadedPromise<void>> promise)
{
    bool done = false, okay = false;
    promise->when_resolved([&] { okay = true; done = true; });
    promise->when_rejected([&](auto&&) { done = true; });
    return wait_for(loop, [&] { return done; }) && okay;
}
static bool stop_child(Core::EventLoop& loop, u64 token)
{
    i64 status = -1;
    if (!wait_for(loop, [&] { return ladybird_child_poll(token, &status) == 1; }) || status != 0) return false;
    return ladybird_child_stop(token) == 0;
}

extern "C" int ladybird_media_probe(u8 const* wave, size_t wave_size, u8 const* video, size_t video_size)
{
    Core::EventLoop loop;
    {
        RefPtr<Audio::PlaybackStream> stream;
        bool failed = false;
        auto creating = Audio::create_platform_playback_stream(Audio::OutputState::Suspended, 20, [](Span<float> output, MonotonicTime) -> ReadonlySpan<float> {
            for (size_t i = 0; i < output.size(); ++i) output[i] = (i & 1) ? -0.25f : 0.25f;
            return output;
        });
        creating->when_resolved([&](auto& value) { stream = value; });
        creating->when_rejected([&](auto&) { failed = true; });
        if (!wait_for(loop, [&] { return stream || failed; }) || failed) return 1;
        if (ladybird_audio_fixture_metric(2) != 0) return 2;
        if (!control(loop, stream->resume())) return 3;
        if (!wait_for(loop, [&] { return ladybird_audio_fixture_metric(1) >= 480; })) return 4;
        if (!control(loop, stream->set_volume(0))) return 5;
        if (!wait_for(loop, [&] { return ladybird_audio_fixture_metric(7) >= 480; })) return 16;
        if (!control(loop, stream->drain_buffer_and_suspend())) return 6;
        auto written = ladybird_audio_fixture_metric(2);
        if (ladybird_audio_fixture_metric(0) != written) return 7;
        if (!control(loop, stream->set_volume(1)) || !control(loop, stream->resume())) return 8;
        if (!wait_for(loop, [&] { return ladybird_audio_fixture_metric(2) > written + 960; })) return 9;
        if (!control(loop, stream->discard_buffer_and_suspend())) return 10;
        if (!wait_for(loop, [&] { return ladybird_audio_fixture_metric(3) != 0; })) return 11;
        stream = nullptr;
        printf("native audio: PCM playback, volume, actual queue drain and discard passed\n");
    }
    {
        RefPtr<Audio::RecordStream> stream;
        Atomic<u64> samples { 0 };
        Atomic<bool> invalid { false };
        bool failed = false, revoked = false;
        auto creating = Audio::create_platform_record_stream({ 48000, Audio::ChannelMap::stereo() }, 4096, {}, [&](ReadonlyBytes bytes, auto const& format) {
            if (format.sample_rate() != 48000 || format.channel_count() != 2 || bytes.size() % 8) invalid.store(true);
            auto* values = reinterpret_cast<float const*>(bytes.data());
            for (size_t i = 0; i < bytes.size() / sizeof(float); ++i)
                if (values[i] != ((i & 1) ? -0.25f : 0.25f)) invalid.store(true);
            samples.fetch_add(bytes.size() / sizeof(float));
        });
        creating->when_resolved([&](auto& value) { stream = value; });
        creating->when_rejected([&](auto&) { failed = true; });
        if (!wait_for(loop, [&] { return stream || failed; }) || failed) return 12;
        stream->on_capture_revoked = [&] { revoked = true; };
        if (!wait_for(loop, [&] { return samples.load() >= 960; }) || invalid.load()) return 13;
        if (ladybird_audio_fixture_metric(4) != 1) return 14;
        ladybird_audio_fixture_metric(6);
        if (!wait_for(loop, [&] { return revoked; })) return 15;
        stream = nullptr;
        printf("native audio: capture PCM and explicit revocation passed\n");
    }
    for (int iteration = 0; iteration < 2; ++iteration) {
        u64 child = 0;
        auto handle = ladybird_child_start(5, &child);
        if (handle < 0) return 20;
        auto controller = adopt_ref(*new MediaClient::Client(MUST(IPC::Transport::adopt_fd(handle))));
        auto connection = controller->connect_new_client().take_handle();
        if (!connection.has_value()) return 23;
        RefPtr<MediaClient::Client> client = adopt_ref(*new MediaClient::Client(MUST(connection->create_transport())));
        bool done = false, valid = false;
        client->decode_audio_data({ wave, wave_size }, 48000, [&](auto result) {
            done = true;
            if (result.is_error()) return;
            auto& pcm = result.value();
            valid = pcm.channel_count == 2 && pcm.sample_rate == 48000 && pcm.frame_count == 480;
            if (!valid) return;
            for (auto sample : pcm.channel(0)) if (fabsf(sample - 0.25f) > 0.0001f) valid = false;
            for (auto sample : pcm.channel(1)) if (fabsf(sample + 0.25f) > 0.0001f) valid = false;
        });
        if (!wait_for(loop, [&] { return done; }) || !valid) return 21;
        client->shutdown(); client = nullptr; controller->shutdown();
        if (!stop_child(loop, child)) return 22;
    }
    printf("MediaServer: original IPC decoded exact stereo PCM and restarted\n");
    {
        u64 child = 0;
        auto handle = ladybird_child_start(6, &child);
        if (handle < 0) return 30;
        auto control_client = adopt_ref(*new WebView::AudioServerControlClient(MUST(IPC::Transport::adopt_fd(handle))));
        auto connection = control_client->connect_new_client(1);
        if (!connection.has_value()) return 31;
        auto client = adopt_ref(*new Audio::ClientConnection(MUST(connection->create_transport())));
        bool devices = false;
        client->watch_devices([&](auto list) {
            if (!list.is_error()) devices = list.value().outputs.size() == 1 && list.value().inputs.is_empty();
        });
        if (!wait_for(loop, [&] { return devices; })) return 32;
        auto group = Audio::PlaybackGroupId { 7 };
        control_client->async_authorize_playback_group(1, group);
        auto session = Audio::OutputSession::create(group);
        RefPtr<Audio::PlaybackStream> stream;
        bool failed = false;
        auto creating = client->create_stream(Audio::OutputState::Playing, 20, session, [](Span<float> buffer, auto) -> ReadonlySpan<float> {
            for (auto& sample : buffer) sample = 0.125f;
            return buffer;
        });
        creating->when_resolved([&](auto& result) { stream = result; });
        creating->when_rejected([&](auto&) { failed = true; });
        if (!wait_for(loop, [&] { return stream || failed; }) || failed) return 33;
        auto written = ladybird_audio_fixture_metric(2);
        if (!wait_for(loop, [&] { return ladybird_audio_fixture_metric(2) > written + 480; })) return 34;
        if (!control(loop, stream->discard_buffer_and_suspend())) return 35;
        stream = nullptr;
        client->shutdown(); control_client->shutdown();
        if (!stop_child(loop, child)) return 36;
    }
    printf("AudioServer: original control, authorized group, shared ring playback and EOF passed\n");
    {
        u64 child = 0;
        char const* args[] { "--host-software-decoders" };
        auto handle = ladybird_child_start_with_args(7, args, 1, &child);
        if (handle < 0) return 40;
        auto client = adopt_ref(*new WebView::VideoDecoderServerControlClient(MUST(IPC::Transport::adopt_fd(handle))));
        Media::RemoteVideoDecoder::set_transport_requester([client](auto callback) {
            auto connection = client->connect_new_client();
            if (!connection.has_value()) callback(Error::from_errno(EIO));
            else callback(connection->create_transport());
        });
        Atomic<int> status { -1 };
        auto thread = MUST(Threading::Thread::try_create("Remote video acceptance"sv, [&] {
            auto bytes = MUST(ByteBuffer::copy(video, video_size));
            auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(move(bytes));
            auto demuxer = MUST(Media::create_demuxer(stream));
            auto track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Video));
            if (!track.has_value()) { status.store(41); return 0; }
            MUST(demuxer->create_context_for_track(*track));
            auto first = MUST(demuxer->get_next_sample_for_track(*track));
            auto decoder = Media::RemoteVideoDecoder::try_create(first.codec_id(), *first.new_codec_configuration());
            if (decoder.is_error()) { status.store(42); return 0; }
            decoder.value()->set_storage_freed_callback([] {});
            decoder.value()->set_decode_completed_callback([](auto) {});
            auto result = decoder.value()->receive_coded_data(first, Media::DecodeIntent::Output);
            if (result.is_error()) { status.store(43); return 0; }
            decoder.value()->signal_end_of_stream();
            auto output = decoder.value()->take_next_output(track->video_data().color_metadata);
            if (output.is_error() || output.value()->width() == 0 || output.value()->height() == 0 || !output.value()->pixel_buffer().is_valid()) { status.store(44); return 0; }
            status.store(0); return 0;
        }));
        thread->set_stack_size(8 << 20);
        thread->start();
        if (!wait_for(loop, [&] { return thread->has_exited(); })) Core::Process::terminate_immediately(45);
        (void)thread->join();
        if (status.load() != 0) return status.load();
        Media::RemoteVideoDecoder::set_transport_requester({});
        client->shutdown();
        if (!stop_child(loop, child)) return 46;
    }
    printf("VideoDecoderServer: original remote IPC decoded VP9 into shared pixels\n");
    return 0;
}
