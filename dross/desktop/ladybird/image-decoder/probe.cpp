// SPDX-License-Identifier: BSD-2-Clause
#include <AK/Array.h>
#include <LibCore/EventLoop.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/Environment.h>
#include <LibCore/Process.h>
#include <LibCore/Platform/ProcessResourceUsage.h>
#include <LibCore/native.h>
#include <LibImageDecoderClient/Client.h>
#include <LibIPC/Transport.h>
#include <LibIPC/TransportHandle.h>
#include <LibWebView/ImageDecoderControlClient.h>
#include <LibWebView/ProcessMonitor.h>
#include <stdio.h>
#include <unistd.h>

extern "C" i64 ladybird_child_start(u32, u64*);
extern "C" i32 ladybird_child_poll(u64, i64*);
extern "C" i32 ladybird_child_stop(u64);

static bool pixels_match(Gfx::Bitmap const& bitmap)
{
    if (bitmap.size() != Gfx::IntSize { 3, 3 })
        return false;
    constexpr Array<u32, 9> expected { 0xff0000, 0x00ff00, 0x0000ff, 0x804040, 0x408040, 0x404080, 0xffffff, 0x808080, 0x000000 };
    for (int y = 0; y < 3; ++y) {
        for (int x = 0; x < 3; ++x) {
            auto pixel = bitmap.get_pixel(x, y);
            if (pixel.alpha() != 255 || (pixel.value() & 0xffffff) != expected[y * 3 + x])
                return false;
        }
    }
    return true;
}

template<typename Predicate>
static bool wait_for(Core::EventLoop& loop, Predicate predicate)
{
    for (int retry = 0; retry < 500; ++retry) {
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        if (predicate())
            return true;
        usleep(10000);
    }
    return false;
}

extern "C" int ladybird_image_decoder_probe(u8 const* jxl, size_t jxl_size, u8 const* png, size_t png_size)
{
    Core::EventLoop loop;
    pid_t observed_pid = 0;
    Optional<int> observed_status;
    WebView::ProcessMonitor monitor([&](pid_t pid, Optional<int> status) {
        observed_pid = pid;
        observed_status = status;
    });
    {
        MUST(Core::Environment::put("LADYBIRD_SNAPSHOT_PROBE=enumerated"sv));
        bool found = false;
        for (auto entry : Core::Environment::entries()) {
            if (entry.name == "LADYBIRD_SNAPSHOT_PROBE"sv)
                found = entry.value == "enumerated"sv;
        }
        if (!found) return 18;
        MUST(Core::Environment::put("LADYBIRD_SNAPSHOT_PROBE"sv));
        if (Core::Environment::has("LADYBIRD_SNAPSHOT_PROBE"sv)) return 19;
    }
    {
        auto buffer = MUST(Core::AnonymousBuffer::create_with_size(4096));
        buffer.data<u8>()[0] = 42;
        auto readonly = ladybird_dross_memory_duplicate_readonly(buffer.fd());
        if (readonly < 0 || ladybird_dross_memory_map(readonly, 4096) != -13) return 14;
        auto mapped = ladybird_dross_memory_map_readonly(readonly, 0, 4096);
        if (mapped < 0 || *reinterpret_cast<u8 const*>(mapped) != 42) return 15;
        if (ladybird_dross_memory_unmap(reinterpret_cast<void*>(mapped), 4096) != 0) return 16;
        if (ladybird_dross_handle_close(readonly) != 0) return 17;
    }
    for (int iteration = 0; iteration < 2; ++iteration) {
        u64 child = 0;
        auto handle = ladybird_child_start(3, &child);
        if (handle < 0 || child == 0) return 1;
        auto process = MUST(Core::Process::adopt_native_child(child));
        if (process.pid() >= -1) return 20;
        monitor.add_process(process.pid());
        auto control_transport = IPC::Transport::adopt_fd(static_cast<int>(handle));
        if (control_transport.is_error()) return 2;
        RefPtr<WebView::ImageDecoderControlClient> control = adopt_ref(*new WebView::ImageDecoderControlClient(control_transport.release_value()));
        auto pair_result = IPC::TransportHandle::create_pair();
        if (pair_result.is_error()) return 3;
        auto pair = pair_result.release_value();
        control->async_connect_new_client(move(pair.second));
        auto transport = pair.first.create_transport();
        if (transport.is_error()) return 4;
        RefPtr<ImageDecoderClient::Client> client = adopt_ref(*new ImageDecoderClient::Client(transport.release_value()));
        for (auto bytes : { ReadonlyBytes { png, png_size }, ReadonlyBytes { jxl, jxl_size } }) {
            auto result = client->decode_first_frame_synchronously(bytes);
            if (result.is_error() || !pixels_match(*result.value().bitmap)) return 5;
        }
        bool resolved = false;
        bool rejected = false;
        auto promise = client->decode_image({ jxl, jxl_size }, [&](auto& image) -> ErrorOr<void> {
            resolved = image.frames.size() == 1 && pixels_match(*image.frames[0].bitmap);
            return {};
        }, [&](auto&) { rejected = true; });
        if (!wait_for(loop, [&] { return promise->is_resolved() || promise->is_rejected(); }) || !resolved || rejected) return 6;
        u8 invalid[] { 0xff, 0x0a, 0xff, 0xff };
        auto invalid_promise = client->decode_image(invalid, {}, [&](auto&) { rejected = true; });
        if (!wait_for(loop, [&] { return invalid_promise->is_rejected(); }) || !rejected) return 7;
        i64 status = -1;
        if (ladybird_child_poll(child, &status) != 0) return 8;
        auto usage = Core::Platform::process_resource_usage(Core::Platform::ProcessInfo(process.pid()));
        if (!usage.has_value() || usage->attributed_memory_bytes == 0 || usage->cpu_time_microseconds == 0) return 21;
        if (iteration == 0) {
            // An abrupt worker death must reject/settle any pending work and
            // notify the original client without terminating this process.
            bool died = false;
            client->on_death = [&] { died = true; };
            auto pending = client->decode_image({ jxl, jxl_size }, {}, {});
            if (Core::Process::terminate_process(process.pid(), Core::Process::TerminationMode::Forceful).is_error()) return 9;
            auto exit = process.wait_for_termination();
            if (exit.is_error() || exit.value() != 137) return 22;
            if (!wait_for(loop, [&] { return observed_pid == process.pid() && observed_status == 137; })) return 24;
            if (ladybird_child_stop(child) != 0) return 23;
            if (!wait_for(loop, [&] { return died && (pending->is_rejected() || pending->is_resolved()); })) return 10;
        } else {
            control->shutdown();
            client->shutdown();
            control = nullptr;
            client = nullptr;
            if (!wait_for(loop, [&] { return ladybird_child_poll(child, &status) == 1 && observed_pid == process.pid() && observed_status == 0; }) || status != 0) return 11;
            if (ladybird_child_stop(child) != 0) return 12;
        }
        if (ladybird_child_poll(child, &status) != -2) return 13;
    }
    return 0;
}
