// SPDX-License-Identifier: BSD-2-Clause
#include <Compositor/ConnectionFromClient.h>
#include <Compositor/FontSkia.h>
#include <Compositor/SkiaBackendContext.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Notifier.h>
#include <LibCore/ResourceImplementationFile.h>
#include <LibIPC/Transport.h>
#include <native_gl.h>
#include <string.h>

extern "C" int ladybird_graphics_control_ready();

extern "C" int ladybird_compositor_main(uint32_t control, char const* resource_root, uint32_t graphics_control)
{
    // The launcher supplies the control channel and the resource directory.
    // No process-global filesystem or network authority is acquired here.
    if (resource_root)
        Core::ResourceImplementation::install(make<Core::ResourceImplementationFile>(MUST(String::from_utf8(StringView { resource_root, strlen(resource_root) }))));
    Compositor::set_font_rasterizer(Compositor::FontRasterizer::FreeType);
    auto& event_loop = Core::EventLoop::initialize_for_current_thread();
    auto transport = IPC::Transport::adopt_fd(static_cast<int>(control));
    if (transport.is_error())
        return 1;
    Gfx::SkiaBackendContext::initialize_gpu_backend();
    auto context = Gfx::SkiaBackendContext::the_main_thread_context();
    if (!context && (ladybird_gl_hardware() || ladybird_gl_test_ganesh()))
        return 1;
    RefPtr<Core::Notifier> graphics_notifier;
    if (graphics_control) {
        graphics_notifier = Core::Notifier::construct(static_cast<int>(graphics_control), Core::Notifier::Type::Read);
        graphics_notifier->on_activation = [&event_loop] {
            auto request = ladybird_graphics_control_ready();
            if (request)
                event_loop.quit(request < 0 ? 1 : 0);
        };
    }
    int result;
    {
        auto client = Compositor::ConnectionFromClient::construct(transport.release_value(), move(context), false);
        client->async_gpu_device_identity_reported({});
        result = event_loop.exec();
    }
    if (graphics_notifier) {
        graphics_notifier->set_enabled(false);
        graphics_notifier->on_activation = {};
        graphics_notifier = nullptr;
    }
    Gfx::SkiaBackendContext::shutdown_gpu_backend();
    return result;
}

// Called on the same worker after C++ static finalization. Destroying queued
// callbacks can release the final surface/context references, before the Rust
// graphics owner proves driver retirement and releases the provider.
extern "C" void ladybird_compositor_finish()
{
    delete &Core::EventLoop::current();
}
