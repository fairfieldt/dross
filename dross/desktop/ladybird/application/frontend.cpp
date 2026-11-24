// SPDX-License-Identifier: BSD-2-Clause
#include "../shell/include/oscar_ladybird.h"
#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibURL/URL.h>
#include <LibWebView/Application.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/PageBackingStores.h>
#include <LibWebView/URL.h>

namespace {
OscarLadybirdBytes bytes(StringView text) { return { reinterpret_cast<u8 const*>(text.characters_without_null_termination()), text.length() }; }
StringView text(OscarLadybirdBytes value) { return { reinterpret_cast<char const*>(value.data), value.len }; }

Web::UIEvents::KeyModifier modifiers(u32 value)
{
    using namespace Web::UIEvents;
    return static_cast<KeyModifier>((value & 1 ? Mod_Shift : 0) | (value & 2 ? Mod_Ctrl : 0)
        | (value & 4 ? Mod_Alt : 0) | (value & 8 ? Mod_Super : 0));
}

Web::UIEvents::KeyCode key_code(u32 code)
{
    using namespace Web::UIEvents;
    if (code < 0x110000) return code_point_to_key_code(code);
    if (code > 0x110100 && code <= 0x110118) return static_cast<KeyCode>(Key_F1 + code - 0x110101);
    switch (code - 0x110000) {
    case OSCAR_KEY_ENTER: return Key_Return;
    case OSCAR_KEY_BACKSPACE: return Key_Backspace;
    case OSCAR_KEY_DELETE: return Key_Delete;
    case OSCAR_KEY_LEFT: return Key_Left;
    case OSCAR_KEY_RIGHT: return Key_Right;
    case OSCAR_KEY_UP: return Key_Up;
    case OSCAR_KEY_DOWN: return Key_Down;
    case OSCAR_KEY_HOME: return Key_Home;
    case OSCAR_KEY_END: return Key_End;
    case OSCAR_KEY_TAB: return Key_Tab;
    case OSCAR_KEY_ESCAPE: return Key_Escape;
    case OSCAR_KEY_PAGE_UP: return Key_PageUp;
    case OSCAR_KEY_PAGE_DOWN: return Key_PageDown;
    case OSCAR_KEY_INSERT: return Key_Insert;
    case OSCAR_KEY_SHIFT: return Key_LeftShift;
    case OSCAR_KEY_CONTROL: return Key_LeftControl;
    case OSCAR_KEY_ALT: return Key_LeftAlt;
    case OSCAR_KEY_SUPER: return Key_LeftSuper;
    default: return Key_Invalid;
    }
}

class NativeApplication final : public WebView::Application {
public:
    NativeApplication(OscarLadybird* shell, OscarLadybirdEvent const& viewport)
        : Application("/"), m_shell(shell), m_generation(viewport.generation), m_width(viewport.width), m_height(viewport.height)
    {
        m_theme = MUST(Core::AnonymousBuffer::create_with_size(sizeof(Gfx::SystemTheme)));
        auto& theme = *m_theme.data<Gfx::SystemTheme>();
        for (auto& color : theme.color) color = Gfx::Color(Gfx::Color::White).value();
        for (auto role : { Gfx::ColorRole::BaseText, Gfx::ColorRole::ButtonText })
            theme.color[static_cast<int>(role)] = Gfx::Color(Gfx::Color::Black).value();
        theme.color[static_cast<int>(Gfx::ColorRole::Selection)] = Gfx::Color(44, 102, 204).value();
    }

    ErrorOr<void> start(StringView initial_url)
    {
        // The launcher's private directory is the complete profile namespace.
        for (auto& argument : m_arguments) { m_argv.append(const_cast<char*>(argument.characters())); m_argument_views.append(argument); }
        TRY(initialize({ static_cast<int>(m_argv.size()), m_argv.data(), m_argument_views }));
        auto& view = add_tab();
        auto url = WebView::sanitize_url(initial_url);
        if (!url.has_value()) return Error::from_errno(EINVAL);
        view.load_from_browser_ui(*url);
        return {};
    }

    Optional<WebView::ViewImplementation&> active_web_view() const override
    {
        for (auto const& view : m_views) if (view->view_id() == m_active) return *view;
        return {};
    }
    Optional<WebView::ViewImplementation&> open_blank_new_tab(Web::HTML::ActivateTab activate, WebView::ViewImplementation const*) const override
    {
        auto& self = const_cast<NativeApplication&>(*this);
        auto previous = self.m_active;
        auto& view = self.add_tab();
        if (activate == Web::HTML::ActivateTab::No) self.activate(previous);
        return view;
    }
    bool should_coordinate_browser_process() const override { return false; }
    bool should_use_os_geolocation() const override { return false; }
    void create_platform_options(WebView::BrowserOptions&, WebView::RequestServerOptions&, WebView::WebContentOptions& options) override
    {
        options.force_cpu_painting = WebView::ForceCPUPainting::Yes;
    }

    int run()
    {
        auto& loop = Core::EventLoop::current();
        while (!m_closed && !loop.was_exit_requested()) {
            loop.pump(Core::EventLoop::WaitMode::PollForEvents);
            OscarLadybirdEvent event {};
            auto result = oscar_ladybird_poll(m_shell, 5, &event);
            if (result < 0) return 1;
            if (result == 1) handle(event);
            if (m_needs_chrome) refresh_chrome();
            if (m_needs_paint && m_generation) paint();
        }
        for (auto& view : m_views) view->prepare_for_immediate_close();
        m_views.clear();
        return 0;
    }

private:
    WebView::HeadlessWebView& add_tab()
    {
        auto view = WebView::HeadlessWebView::create(m_theme, { static_cast<int>(m_width), static_cast<int>(m_height) });
        auto& reference = *view;
        configure(reference);
        m_views.append(move(view));
        activate(reference.view_id());
        return reference;
    }
    void configure(WebView::HeadlessWebView& view)
    {
        auto id = view.view_id();
        view.on_ready_to_paint = [this, id] { if (id == m_active) m_needs_paint = true; };
        view.on_title_change = [this](auto const&) { m_needs_chrome = true; };
        view.on_url_change = [this](auto const&) { m_needs_chrome = true; };
        view.on_loading_state_change = [this](bool) { m_needs_chrome = true; };
        view.on_browser_history_traversal_complete = [this] { m_needs_chrome = true; };
        view.on_top_level_navigation_commit = [this, id] { if (id == m_active) invalidate(); m_needs_chrome = true; };
        view.on_activate_tab = [this, id] { activate(id); };
        view.on_close = [this, id] {
            Core::EventLoop::current().deferred_invoke([this, id] {
                m_views.remove_first_matching([id](auto const& candidate) { return candidate->view_id() == id; });
                if (m_views.is_empty()) { m_closed = true; return; }
                if (m_active == id) activate(m_views.first()->view_id());
                m_needs_chrome = true;
            });
        };
        view.on_new_web_view = [this, &view](auto activate_tab, auto, WebView::CanonicalTraversable& traversable) {
            auto child = WebView::HeadlessWebView::create_child(view, traversable);
            auto& reference = *child;
            configure(reference);
            m_views.append(move(child));
            if (activate_tab == Web::HTML::ActivateTab::Yes) activate(reference.view_id());
            m_needs_chrome = true;
            return reference.handle();
        };
    }
    void invalidate()
    {
        m_generation = 0;
        m_needs_paint = false;
        if (oscar_ladybird_invalidate_page(m_shell) < 0) m_closed = true;
    }
    void activate(u64 id)
    {
        bool found = false;
        for (auto& view : m_views) {
            bool selected = view->view_id() == id;
            found |= selected;
            view->set_system_visibility_state(selected ? Web::HTML::VisibilityState::Visible : Web::HTML::VisibilityState::Hidden);
            view->set_has_system_focus(selected);
        }
        if (!found) return;
        m_active = id;
        m_needs_chrome = true;
        m_needs_paint = true;
    }
    void refresh_chrome()
    {
        Vector<String> titles, urls;
        for (auto const& view : m_views) { titles.append(view->title().to_utf8()); urls.append(view->displayed_url().serialize()); }
        Vector<OscarLadybirdTab> tabs;
        for (size_t i = 0; i < m_views.size(); ++i) {
            auto& view = *m_views[i];
            tabs.append({ view.view_id(), bytes(titles[i]), bytes(urls[i]),
                (view.can_navigate_back() ? 1u : 0u) | (view.can_navigate_forward() ? 2u : 0u) | (view.is_loading() ? 4u : 0u) });
        }
        if (oscar_ladybird_tabs(m_shell, tabs.data(), tabs.size(), m_active) < 0) m_closed = true;
        m_needs_chrome = false;
    }
    void paint()
    {
        m_needs_paint = false;
        auto active = active_web_view();
        if (!active.has_value()) return;
        auto frame = active->backing_stores().displayed_frame();
        if (!frame.has_value() || !frame->shared_image_buffer) return;
        auto bitmap = frame->shared_image_buffer->bitmap_if_present();
        if (!bitmap || frame->size.width() != static_cast<int>(m_width) || frame->size.height() != static_cast<int>(m_height)) return;
        auto rgba = MUST(ByteBuffer::create_uninitialized(static_cast<size_t>(m_width) * m_height * 4));
        for (u32 y = 0; y < m_height; ++y) for (u32 x = 0; x < m_width; ++x) {
            auto color = bitmap->get_pixel(x, y);
            auto offset = (static_cast<size_t>(y) * m_width + x) * 4;
            rgba[offset] = color.red(); rgba[offset + 1] = color.green(); rgba[offset + 2] = color.blue(); rgba[offset + 3] = color.alpha();
        }
        auto result = oscar_ladybird_frame(m_shell, m_generation, m_width, m_height, { rgba.data(), rgba.size() });
        if (result < 0 && result != OSCAR_LADYBIRD_STALE) m_closed = true;
    }
    void handle(OscarLadybirdEvent const& event)
    {
        if (event.kind == OSCAR_LADYBIRD_CLOSE) { m_closed = true; return; }
        if (event.kind == OSCAR_LADYBIRD_ACTIVATE) { activate(event.tab); return; }
        if (event.kind == OSCAR_LADYBIRD_NEW_TAB) { add_tab().load_from_browser_ui(URL::about_blank()); return; }
        if (event.kind == OSCAR_LADYBIRD_VIEWPORT) {
            m_generation = event.generation; m_width = event.width; m_height = event.height;
            for (auto& view : m_views) view->reset_viewport_size({ static_cast<int>(m_width), static_cast<int>(m_height) });
            m_needs_paint = true;
            return;
        }
        auto active = active_web_view();
        if (!active.has_value()) return;
        auto& view = *active;
        switch (event.kind) {
        case OSCAR_LADYBIRD_NAVIGATE:
            if (auto url = WebView::sanitize_url(text(event.text)); url.has_value()) view.load_from_browser_ui(*url);
            break;
        case OSCAR_LADYBIRD_BACK: view.traverse_the_history_by_delta(-1); break;
        case OSCAR_LADYBIRD_FORWARD: view.traverse_the_history_by_delta(1); break;
        case OSCAR_LADYBIRD_RELOAD: view.reload(); break;
        case OSCAR_LADYBIRD_CLOSE_TAB:
            for (auto& tab : m_views) if (tab->view_id() == event.tab) { tab->request_close(); break; }
            break;
        case OSCAR_LADYBIRD_FOCUS: view.set_has_system_focus(event.flags != 0); break;
        case OSCAR_LADYBIRD_KEY:
            view.enqueue_input_event(Web::KeyEvent { .type = event.flags == 2 ? Web::KeyEvent::Type::KeyUp : Web::KeyEvent::Type::KeyDown,
                .key = key_code(event.code), .modifiers = modifiers(event.modifiers), .code_point = event.code < 0x110000 ? event.code : 0,
                .repeat = event.flags == 1, .should_insert_text = false });
            break;
        case OSCAR_LADYBIRD_TEXT: view.commit_text_from_input_method(Utf16String::from_utf8(text(event.text))); break;
        case OSCAR_LADYBIRD_PREEDIT: view.set_marked_text_from_input_method(Utf16String::from_utf8(text(event.text))); break;
        case OSCAR_LADYBIRD_POINTER: {
            bool held = event.flags & 1;
            auto kind = held != m_primary ? (held ? Web::MouseEvent::Type::MouseDown : Web::MouseEvent::Type::MouseUp) : Web::MouseEvent::Type::MouseMove;
            auto button = held != m_primary ? Web::UIEvents::MouseButton::Primary : Web::UIEvents::MouseButton::None;
            m_primary = held;
            view.enqueue_input_event(Web::MouseEvent { .type = kind, .position = { event.x, event.y }, .screen_position = { event.x, event.y },
                .button = button, .buttons = held ? Web::UIEvents::MouseButton::Primary : Web::UIEvents::MouseButton::None,
                .modifiers = modifiers(event.modifiers), .click_count = button != Web::UIEvents::MouseButton::None ? 1 : 0 });
            break;
        }
        case OSCAR_LADYBIRD_WHEEL: {
            auto delta = static_cast<i32>(event.code) * -120.0;
            view.enqueue_input_event(Web::MouseEvent { .type = Web::MouseEvent::Type::MouseWheel, .position = { event.x, event.y }, .screen_position = { event.x, event.y },
                .modifiers = modifiers(event.modifiers), .wheel_delta_y = delta, .wheel_tick_120ths_y = delta });
            break;
        }
        default: break;
        }
    }
    OscarLadybird* m_shell;
    Array<ByteString, 3> m_arguments { "oscar-ladybird", "--profile-path", "/" };
    Vector<char*> m_argv;
    Vector<StringView> m_argument_views;
    Core::AnonymousBuffer m_theme;
    Vector<NonnullOwnPtr<WebView::HeadlessWebView>> m_views;
    u64 m_active { 0 }, m_generation;
    u32 m_width, m_height;
    bool m_closed { false }, m_needs_chrome { true }, m_needs_paint { false }, m_primary { false };
};
}

extern "C" int ladybird_browser_main(OscarLadybird* shell, char const* initial_url)
{
    OscarLadybirdEvent viewport {};
    while (true) {
        auto result = oscar_ladybird_poll(shell, 1000, &viewport);
        if (result < 0 || viewport.kind == OSCAR_LADYBIRD_CLOSE) return 1;
        if (result == 1 && viewport.kind == OSCAR_LADYBIRD_VIEWPORT) break;
    }
    NativeApplication application(shell, viewport);
    auto result = application.start(StringView { initial_url, strlen(initial_url) });
    if (result.is_error()) { warnln("Ladybird: {}", result.error()); return 1; }
    return application.run();
}
