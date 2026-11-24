// SPDX-License-Identifier: BSD-2-Clause
// Native engine test. The page, parser, bindings, CSS and layout are upstream LibWeb.
#include <AK/NeverDestroyed.h>
#include "../application/compositor.h"
#include <LibWeb/HTML/PaintConfig.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/Painting/PaintableTypes.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/Root.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Font/Typeface.h>
#include <LibJS/Script.h>
#include <LibJS/Runtime/Realm.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/Platform/FontPlugin.h>

namespace {
class EmbeddedFontProvider final : public Gfx::SystemFontProvider {
public:
    AK_ALLOC_WITH_KMALLOC;
    explicit EmbeddedFontProvider(ReadonlyBytes bytes)
        : m_typeface(MUST(Gfx::Typeface::try_load_from_temporary_memory(bytes))) { }
    virtual RefPtr<Gfx::Font> get_font(FlyString const&, float size, unsigned, unsigned, unsigned,
        Optional<Gfx::FontVariationSettings> const& variations, Optional<Gfx::ShapeFeatures> const& features) override
    {
        return m_typeface->font(size, variations.value_or({}), features.value_or({}));
    }
    virtual void for_each_typeface_with_family_name(FlyString const&, Function<void(Gfx::Typeface const&)> callback) override { callback(*m_typeface); }
private:
    NonnullRefPtr<Gfx::Typeface> m_typeface;
};

class NativeTestPageClient final : public Web::PageClient {
    GC_CELL(NativeTestPageClient, Web::PageClient);
    GC_DECLARE_ALLOCATOR(NativeTestPageClient);
public:
    explicit NativeTestPageClient(OwnPtr<NativeCompositor> compositor)
        : m_compositor(move(compositor))
        , m_palette(Gfx::PaletteImpl::create_with_anonymous_buffer(MUST(Core::AnonymousBuffer::create_with_size(sizeof(Gfx::SystemTheme))))) { }
    virtual Web::PageId id() const override { return Web::PageId { 1 }; }
    virtual Web::Page& page() override { return *m_page; }
    virtual Web::Page const& page() const override { return *m_page; }
    virtual bool is_connection_open() const override { return true; }
    virtual Gfx::Palette palette() const override { return m_palette; }
    virtual Web::DevicePixelRect screen_rect() const override { return { 0, 0, 640, 480 }; }
    virtual double zoom_level() const override { return 1; }
    virtual double device_pixel_ratio() const override { return 1; }
    virtual double device_pixels_per_css_pixel() const override { return 1; }
    virtual Web::CSS::PreferredColorScheme preferred_color_scheme() const override { return Web::CSS::PreferredColorScheme::Light; }
    virtual Web::CSS::PreferredContrast preferred_contrast() const override { return Web::CSS::PreferredContrast::Auto; }
    virtual Web::CSS::PreferredMotion preferred_motion() const override { return Web::CSS::PreferredMotion::NoPreference; }
    virtual size_t screen_count() const override { return 1; }
    virtual Queue<Web::QueuedInputEvent>& input_event_queue() override { return m_input; }
    virtual void report_finished_handling_input_event(Web::PageId, u64, Web::EventResult) override { }
    virtual Web::HTML::CrossProcessId allocate_cross_process_id() override { return { 1, m_next_id++ }; }
    virtual void request_frame() override { m_frame_requested = true; }
    virtual void request_file(Web::FileRequest) override { VERIFY_NOT_REACHED(); }
    virtual bool is_headless() const override { return true; }
    virtual bool supports_compositor() const override { return !!m_compositor; }
    virtual Web::Compositor::CompositorHost* compositor_host() override { return m_compositor.ptr(); }
    virtual Web::Compositor::CompositorHost const* compositor_host() const override { return m_compositor.ptr(); }
    virtual Web::CompositorContextId allocate_compositor_context_id(Web::PagePresentationRegistration registration) override {
        return MUST(m_compositor->register_context(registration == Web::PagePresentationRegistration::Yes ? Optional<Web::PageId> { id() } : Optional<Web::PageId> {}));
    }
    virtual void visit_edges(Visitor& visitor) override { Base::visit_edges(visitor); visitor.visit(m_page); }
    GC::Ptr<Web::Page> m_page;
    bool m_frame_requested { false };
private:
    OwnPtr<NativeCompositor> m_compositor;
    Gfx::Palette m_palette;
    Queue<Web::QueuedInputEvent> m_input;
    u64 m_next_id { 1 };
};
GC_DEFINE_ALLOCATOR(NativeTestPageClient);
}

extern "C" int ladybird_web_frontend_smoke(unsigned char const* font_bytes, size_t font_length, bool rasterize)
{
    Core::EventLoop::initialize_for_current_thread();
    static NeverDestroyed<Web::Platform::EventLoopPlugin> event_loop_plugin;
    Web::Platform::EventLoopPlugin::install(*event_loop_plugin);
    auto provider = make<EmbeddedFontProvider>(ReadonlyBytes { font_bytes, font_length });
    auto& font_provider = Gfx::FontDatabase::the().install_system_font_provider(move(provider));
    static NeverDestroyed<Web::Platform::FontPlugin> font_plugin(true, &font_provider);
    Web::Platform::FontPlugin::install(*font_plugin);
    Web::Bindings::initialize_agent(Web::HTML::AgentType::SimilarOriginWindow);
    auto& vm = Web::Bindings::main_thread_vm();
    Web::ResourceLoader::initialize(vm.heap());
    OwnPtr<NativeCompositor> compositor;
    if (rasterize) {
        auto created = NativeCompositor::create();
        if (created.is_error()) return 4;
        compositor = created.release_value();
    }
    auto client = GC::Root { vm.heap().allocate<NativeTestPageClient>(move(compositor)) };
    auto page = Web::Page::create(*client);
    client->m_page = page.ptr();
    auto traversable = Web::HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, nullptr, {});
    page->set_top_level_traversable(traversable);
    traversable->set_viewport_size({ 640, 480 });
    auto document = GC::Ref { *traversable->active_document() };
    auto source = R"JS(
        document.open();
        document.write(`<!doctype html><html><head><style>
            body { margin: 0; background: white; } #box { width:120px; height:48px; background:rgb(22,44,88); }
        </style></head><body><div id="box">Ladybird</div>
        <script>document.querySelector('#box').dataset.script = String(6 * 7);</script></body></html>`);
        document.close();
        const box = document.querySelector('#box');
        const bounds = box.getBoundingClientRect();
        box.dataset.script === '42' && box.textContent === 'Ladybird'
            && bounds.width === 120 && bounds.height === 48
            && getComputedStyle(box).backgroundColor === 'rgb(22, 44, 88)';
    )JS"sv;
    auto& settings = document->relevant_settings_object();
    auto script = Web::HTML::ClassicScript::create("native acceptance", Utf16String::from_utf8(source), settings, settings.api_base_url());
    if (!script->script_record()) return 1;
    auto result = script->run(Web::HTML::ClassicScript::RethrowErrors::Yes);
    if (result.is_error()) return 2;
    if (!result.value().is_boolean() || !result.value().as_bool()) return 3;
    outln("ladybird-web: native HTML, CSS, JavaScript and layout passed");
    if (rasterize) {
        Web::Layout::ForcedReadScope read { *document };
        document->update_layout(Web::DOM::UpdateLayoutReason::InternalsHitTest);
        if (!document->record_display_list(read, Web::HTML::PaintConfig {}, Web::Painting::PaintCommandCacheMode::ReadWrite)) return 5;
        auto bitmap = MUST(Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 640, 480 }));
        if (!client->compositor_host()->rasterize_last_recording(*document->layout_node_arena().host(), read, bitmap)) return 6;
        if (bitmap->get_pixel(100, 30) != Gfx::Color(22, 44, 88)) return 7;
        if (bitmap->get_pixel(200, 100) != Gfx::Color::White) return 8;
        outln("ladybird-web: native compositor rasterized exact CSS pixels");
    }
    return 0;
}
