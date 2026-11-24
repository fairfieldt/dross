// SPDX-License-Identifier: BSD-2-Clause
#include <LibCore/EventLoop.h>
#include <LibCore/Resource.h>
#include <LibIPC/Transport.h>
#include <LibWebView/CompositorClient.h>
#include <stdio.h>
#include <unistd.h>

extern "C" i64 ladybird_child_start(u32, u64*);
extern "C" i32 ladybird_child_poll(u64, i64*);
extern "C" i32 ladybird_child_stop(u64);
extern "C" i64 ladybird_resource_bundle();
extern "C" int ladybird_install_resources(u32);

extern "C" int ladybird_compositor_probe()
{
    Core::EventLoop loop;
    auto bundle = ladybird_resource_bundle();
    if (bundle >= 0) {
        if (ladybird_install_resources(bundle) != 0) return 11;
        auto fonts = Core::Resource::load_from_uri("resource://fonts"sv);
        if (fonts.is_error() || !fonts.value()->is_directory() || fonts.value()->children().is_empty()) return 12;
        auto font = Core::Resource::load_from_uri("resource://fonts/SerenitySans-Regular.ttf"sv);
        if (font.is_error() || font.value()->data().size() < 10000) return 13;
        if (!Core::Resource::load_from_uri("resource://fonts/../fonts/SerenitySans-Regular.ttf"sv).is_error()) return 14;
    }
    for (int iteration = 0; iteration < 2; ++iteration) {
        u64 child = 0;
        auto handle = ladybird_child_start(1, &child);
        if (handle < 0 || child == 0) return 1;
        auto transport = IPC::Transport::adopt_fd(static_cast<int>(handle));
        if (transport.is_error()) return 2;
        RefPtr<WebView::CompositorClient> client = adopt_ref(*new WebView::CompositorClient(transport.release_value()));
        auto connection = client->try_connect_web_content();
        if (connection.is_error()) return 3;
        auto response = connection.release_value();
        auto content = response.take_handle().create_transport();
        if (content.is_error()) return 4;
        if (client->try_create_context(Web::CompositorContextId { 1 }, {}, response.web_content_connection_id()).is_error()) return 5;
        i64 status = -1;
        if (ladybird_child_poll(child, &status) != 0) return 6;
        client->shutdown();
        client = nullptr;
        bool exited = false;
        for (int retry = 0; retry < 300; ++retry) {
            auto result = ladybird_child_poll(child, &status);
            if (result == 1) { exited = true; break; }
            if (result != 0) return 7;
            usleep(10000);
        }
        if (!exited || status != 0) return 8;
        if (ladybird_child_stop(child) != 0) return 9;
        if (ladybird_child_poll(child, &status) != -2) return 10;
    }
    return 0;
}
