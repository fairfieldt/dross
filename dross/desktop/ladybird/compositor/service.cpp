// SPDX-License-Identifier: BSD-2-Clause
#include <Compositor/ConnectionFromClient.h>
#include <Compositor/FontSkia.h>
#include <LibCore/EventLoop.h>
#include <LibCore/ResourceImplementationFile.h>
#include <LibIPC/Transport.h>
#include <string.h>

extern "C" int ladybird_compositor_main(uint32_t control, char const* resource_root)
{
    // The launcher supplies the control channel and the resource directory.
    // No process-global filesystem or network authority is acquired here.
    if (resource_root)
        Core::ResourceImplementation::install(make<Core::ResourceImplementationFile>(MUST(String::from_utf8(StringView { resource_root, strlen(resource_root) }))));
    Compositor::set_font_rasterizer(Compositor::FontRasterizer::FreeType);
    Core::EventLoop event_loop;
    auto transport = IPC::Transport::adopt_fd(static_cast<int>(control));
    if (transport.is_error())
        return 1;
    auto client = Compositor::ConnectionFromClient::construct(transport.release_value(), nullptr, false);
    client->async_gpu_device_identity_reported({});
    return event_loop.exec();
}
