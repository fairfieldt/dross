// SPDX-License-Identifier: BSD-2-Clause
#include <LibCore/EventLoop.h>
#include <LibCore/Resource.h>
#include <LibIPC/Transport.h>
#include <LibGfx/Font/Font.h>
#include <LibWebView/CompositorClient.h>
#include <LibWebView/FontService.h>
#include <stdio.h>
#include <unistd.h>

extern "C" i64 ladybird_child_start(u32, u64*);
extern "C" i32 ladybird_child_poll(u64, i64*);
extern "C" i32 ladybird_child_stop(u64);
extern "C" i64 ladybird_resource_bundle();
extern "C" int ladybird_install_resources(u32);

static int check_native_fonts()
{
    auto service = WebView::FontService::create();
    auto catalog = service->clone_catalog();
    if (catalog.is_error()) return 20;
    Gfx::SharedFontProviderCallbacks callbacks {
        .open_font = [&](u64 generation, u64 face) { return service->open_font(generation, face); },
        .match_local_font = [&](String const& name) { return service->match_local_font(name); },
        .match_font = [&](String const& family, u16 weight, u16 width, u8 slope) { return service->match_font(family, weight, width, slope); },
        .match_font_for_code_point = [&](u32 code_point, u16 weight, u16 width, u8 slope, bool emoji) { return service->match_font_for_code_point(code_point, weight, width, slope, emoji); },
        .resolve_generic_family = [&](String const& family, u16 weight, u8 slope) { return service->resolve_generic_family(family, weight, slope); },
    };
    auto descriptor = catalog.release_value();
    auto result = Gfx::SharedFontProvider::create_from_catalog_file_or_empty(move(descriptor.file), descriptor.size, descriptor.generation, move(callbacks));
    if (result.is_error()) return 21;
    auto provider = result.release_value();
    for (u32 code_point : { 0x3042u, 0x4e00u }) {
        auto font = provider->get_font_for_code_point(code_point, 12, 400, Gfx::FontWidth::Normal, 0, false);
        if (!font || !font->contains_glyph(code_point)) return 22;
        auto match = Gfx::SystemFontMatcher::match_code_point(code_point, 400, Gfx::FontWidth::Normal, 0, false);
        if (!match.has_value()) return 23;
        auto direct = Gfx::SystemFontMatcher::load(*match);
        if (direct.is_error() || direct.value()->glyph_id_for_code_point(code_point) == 0) return 24;
        printf("ladybird-fonts: U+%04x glyph=%u family=%.*s\n", code_point, font->glyph_id_for_code_point(code_point), static_cast<int>(font->family().bytes_as_string_view().length()), font->family().bytes_as_string_view().characters_without_null_termination());
    }
    for (auto family : { "Noto Sans CJK JP"_fly_string, "Noto Sans CJK SC"_fly_string }) {
        auto font = provider->get_font(family, 12, 400, Gfx::FontWidth::Normal, 0);
        if (!font || !font->contains_glyph(0x4e00)) return 25;
    }
    auto style = provider->get_font("noto sans"_fly_string, 12, 700, Gfx::FontWidth::Normal, 1);
    if (!style || style->weight() != 700 || style->slope() != 1) return 26;
    auto mono = provider->resolve_generic_family("monospace"sv, 400, 0);
    if (!mono.has_value() || *mono != "Noto Sans Mono"_fly_string) return 27;
    for (u32 code_point : { 0x0378u, 0xd800u, 0x110000u }) {
        if (provider->get_font_for_code_point(code_point, 12, 400, Gfx::FontWidth::Normal, 0, false)) return 28;
    }
    puts("ladybird-fonts: native brokered Japanese/Han fallback, family/style matching and missing glyph rejection passed");
    return 0;
}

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
    if (auto fonts = check_native_fonts(); fonts != 0) return fonts;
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
