// SPDX-License-Identifier: BSD-2-Clause
#include "../shell/include/oscar_ladybird.h"
#include <AK/LexicalPath.h>
#include <AK/HashTable.h>
#include <AK/ScopeGuard.h>
#include <AK/Time.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibURL/URL.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/PageBackingStores.h>
#include <LibWebView/URL.h>
#include <LibWebView/MicrophoneAuthorizer.h>
#include <LibWebView/HistoryStore.h>
#include <LibWebView/NativeDownload.h>
#include <LibWebCommon/Loader/DownloadFilename.h>
#include <UI/Qt/SessionStore.h>

extern "C" i64 ladybird_download_register(u32);
extern "C" void ladybird_download_cancel(u64);
extern "C" int ladybird_has_microphone_authority();

namespace {
class NativeMicrophoneAuthorizer final : public WebView::MicrophoneAuthorizer {
public:
    WebView::MicrophoneAuthorization authorization() const override
    {
        return ladybird_has_microphone_authority() ? WebView::MicrophoneAuthorization::Authorized : WebView::MicrophoneAuthorization::Denied;
    }
    void request_authorization(Function<void(WebView::MicrophoneAuthorization)> callback) override { callback(authorization()); }
    void open_system_settings() override { }
};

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

class NativeView final : public WebView::ViewImplementation {
public:
    AK_ALLOC_WITH_KMALLOC;
    Optional<Ladybird::SessionTabId> session_tab;
    String find_query;
    bool finding { false };
    bool consume_find_escape_release { false };
    Function<void(WebView::SessionHistorySnapshot const&, URL::URL const&)> on_session_history;
    Function<void(URL::URL const&, Optional<String> const&, WebView::HistoryVisitTransition)> on_visit;
    Function<void(URL::URL const&, String const&)> on_visit_title;
    Function<void(WebView::ContextMenuRequest)> on_context_menu;
    void did_change_session_history(WebView::SessionHistorySnapshot const& snapshot, URL::URL const& url) override { if (on_session_history) on_session_history(snapshot, url); }
    void did_visit_page(URL::URL const& url, Optional<String> const& title, WebView::HistoryVisitTransition transition) override { if (on_visit) on_visit(url, title, transition); }
    void did_change_visited_page_title(URL::URL const& url, String const& title) override { if (on_visit_title) on_visit_title(url, title); }
    void did_request_context_menu(WebView::ContextMenuRequest request) override { if (on_context_menu) on_context_menu(move(request)); }
    static NonnullOwnPtr<NativeView> create(Core::AnonymousBuffer theme, Web::DevicePixelSize size,
        WebView::IsPrivate is_private = WebView::IsPrivate::No, Optional<WebView::CanonicalTraversable&> traversable = {})
    {
        auto view = adopt_own(*new NativeView(move(theme), size, is_private));
        view->initialize_tab(Web::HTML::VisibilityState::Visible, traversable);
        return view;
    }
    void reset_viewport_size(Web::DevicePixelSize size)
    {
        m_size = size;
        set_window_size(size.to_type<int>());
        handle_resize();
    }
    void paste_context_text(StringView text)
    {
        if (text.is_empty()) return;
        m_context_clipboard = Web::Clipboard::SystemClipboardItem { { { .name = "text/plain"_string, .data = ByteString(text) } } };
        paste_from_clipboard(Web::Clipboard::PasteMode::PlainTextOnly);
        m_context_clipboard.clear();
    }
private:
    void read_clipboard_item(Function<void(Web::Clipboard::SystemClipboardItem)> callback) const override
    {
        if (m_context_clipboard.has_value()) callback(m_context_clipboard.release_value());
        else WebView::Application::the().read_clipboard_item(move(callback));
    }
    NativeView(Core::AnonymousBuffer theme, Web::DevicePixelSize size, WebView::IsPrivate is_private)
        : ViewImplementation(is_private), m_theme(move(theme)), m_size(size)
    {
        m_window_size = size.to_type<int>();
        // Oscar grants a resizable window, not authority to move, minimize or
        // make it fullscreen. Keep the engine's geometry tied to Configure.
        on_fullscreen_window = [this] { deny_fullscreen_window(); };
    }
    Core::AnonymousBuffer system_theme() override { return m_theme; }
    Web::DevicePixelSize viewport_size() const override { return m_size; }
    Gfx::IntPoint to_content_position(Gfx::IntPoint point) const override { return point; }
    Gfx::IntPoint to_widget_position(Gfx::IntPoint point) const override { return point; }
    Core::AnonymousBuffer m_theme;
    Web::DevicePixelSize m_size;
    mutable Optional<Web::Clipboard::SystemClipboardItem> m_context_clipboard;
};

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
        create_history();
        auto plan = m_sessions->take_launch_plan();
        if (plan.is_empty()) m_session_window = TRY(m_sessions->window_opened());
        else m_session_window = plan.first().window_id;
        for (auto& window : plan) {
            u64 selected = 0;
            for (size_t i = 0; i < window.tabs.size(); ++i) {
                auto const& tab = window.tabs[i];
                if (window.window_id != m_session_window)
                    m_sessions->tab_moved({ tab.tab_id, m_session_window, static_cast<i64>(m_views.size()) });
                auto history = m_sessions->load_tab_history(tab.tab_id);
                auto& view = add_tab(tab.tab_id);
                restore_history(view, move(history), tab.url);
                if (static_cast<i64>(i) == window.active_tab_index) selected = view.view_id();
            }
            if (window.window_id != m_session_window) m_sessions->window_detached(window.window_id);
            if (selected) activate(selected);
        }
        auto url = WebView::sanitize_url(initial_url);
        if (!url.has_value()) return Error::from_errno(EINVAL);
        if (m_views.is_empty() || *url != URL::about_blank()) add_tab().load_from_browser_ui(*url);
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
    void did_clear_history_since(UnixDateTime since) const override
    {
        if (m_history) m_history->remove_entries_accessed_since(since);
        if (m_sessions) if (auto result = m_sessions->remove_entries_accessed_since(since); result.is_error()) warnln("Ladybird sessions: {}", result.error());
    }
    NonnullOwnPtr<WebView::MicrophoneAuthorizer> create_microphone_authorizer() override { return make<NativeMicrophoneAuthorizer>(); }
    void display_error_dialog(StringView message) const override
    {
        auto& self = const_cast<NativeApplication&>(*this);
        auto serial = ++self.m_dialog_serial;
        if (oscar_ladybird_dialog(m_shell, serial, 1, bytes("Ladybird"sv), bytes(message), {}) < 0) return;
        self.m_dialogs.append({ serial, 0, 11, {}, {} });
    }
    NonnullRefPtr<Core::Promise<ByteString>> ask_user_for_download_path(ByteString const& file) const override
    {
        auto& self = const_cast<NativeApplication&>(*this);
        auto promise = Core::Promise<ByteString>::construct();
        auto serial = ++self.m_dialog_serial;
        auto name = LexicalPath::basename(file);
        if (oscar_ladybird_save_file(m_shell, serial, bytes(name)) < 0) {
            promise->reject(Error::from_errno(ECANCELED));
            return promise;
        }
        self.m_dialogs.append({ serial, 0, 9, {}, {}, promise });
        return promise;
    }
    ErrorOr<LexicalPath> default_path_for_downloaded_file(ByteString const& file) const override
    {
        // Attachment IPC needs a synchronous answer, but the destination still
        // comes only from an asynchronous native save picker. Promise::await
        // pumps Core; keep Oscar events moving on that same owner thread too.
        auto& self = const_cast<NativeApplication&>(*this);
        auto promise = ask_user_for_download_path(Web::sanitize_suggested_download_filename(file));
        auto timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(5), [&self, promise] {
            OscarLadybirdEvent event {};
            auto result = oscar_ladybird_poll(self.m_shell, 0, &event);
            if (result < 0) { self.m_platform_failed = true; self.m_closed = true; }
            else if (result == 1) self.handle(event);
            if (self.m_needs_chrome) self.refresh_chrome();
            if (self.m_needs_paint && self.m_generation) self.paint();
            if ((self.m_closed || Core::EventLoop::current().was_exit_requested()) && !promise->is_resolved() && !promise->is_rejected())
                promise->reject(Error::from_errno(ECANCELED));
        });
        timer->start();
        auto destination = promise->await();
        timer->stop();
        return LexicalPath { TRY(move(destination)) };
    }
    void set_clipboard_text(String text, ClipboardType type = ClipboardType::Text) override
    {
        if (type != ClipboardType::Text) return;
        oscar_ladybird_write_clipboard(m_shell, bytes(text));
        Application::set_clipboard_text(move(text), type);
    }
    void insert_clipboard_item(Web::Clipboard::SystemClipboardItem item) override
    {
        for (auto const& representation : item.system_clipboard_representations) {
            if (representation.name == "text/plain"sv) if (auto* text = representation.data.get_pointer<ByteString>()) oscar_ladybird_write_clipboard(m_shell, bytes(*text));
        }
        Application::insert_clipboard_item(move(item));
    }
    void read_clipboard_text(ClipboardType type, Function<void(Utf16String)> callback) const override
    {
        if (type != ClipboardType::Text) { callback({}); return; }
        const_cast<NativeApplication&>(*this).read_clipboard([callback = move(callback)](StringView text) { callback(Utf16String::from_utf8(text)); });
    }
    void read_clipboard_item(Function<void(Web::Clipboard::SystemClipboardItem)> callback) const override
    {
        const_cast<NativeApplication&>(*this).read_clipboard([callback = move(callback)](StringView text) {
            callback({ { { .name = "text/plain"_string, .data = ByteString(text) } } });
        });
    }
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
            if (result < 0) { warnln("Ladybird window poll failed: {}", result); return 1; }
            if (result == 1) handle(event);
            if (m_needs_chrome) refresh_chrome();
            if (m_needs_paint && m_generation) paint();
        }
        for (auto& dialog : m_dialogs) {
            oscar_ladybird_cancel_dialog(m_shell, dialog.id);
            if (dialog.download) dialog.download->reject(Error::from_errno(ECANCELED));
        }
        m_dialogs.clear();
        if (m_download_menu) oscar_ladybird_cancel_dialog(m_shell, m_download_menu);
        m_download_menu = 0;
        m_download_selected = {};
        m_context_menu_view.clear();
        i64 active_index = 0;
        for (size_t i = 0; i < m_views.size(); ++i) if (m_views[i]->view_id() == m_active) active_index = static_cast<i64>(i);
        if (auto result = m_sessions->window_closing({ m_session_window, active_index, UnixDateTime::now() }); result.is_error()) warnln("Ladybird sessions: {}", result.error());
        m_sessions->flush_dirty_state();
        m_sessions->mark_clean_exit(settings().restore_previous_session() ? Ladybird::SessionStore::AfterExit::KeepEverything : Ladybird::SessionStore::AfterExit::KeepPinnedTabs);
        Vector<Function<void()>> close_requests;
        for (auto& view : m_views) close_requests.append(view->prepare_for_close_without_prompting());
        for (auto& request : close_requests) request();
        m_views.clear();
        return m_platform_failed ? 1 : 0;
    }

private:
    void create_history()
    {
        auto session = [&]() -> ErrorOr<NonnullOwnPtr<Ladybird::SessionStore>> {
            if (!persists_sessions()) return Ladybird::SessionStore::create();
            auto database = TRY(Database::Database::create(profile().paths().data, "Sessions"sv, { .foreign_keys = Database::Database::ForeignKeys::Yes }));
            if (TRY(Ladybird::SessionStore::migrate_schema(database)) != Database::MigrationOutcome::Success)
                return Error::from_string_literal("Sessions database has a newer schema");
            return Ladybird::SessionStore::create(database, settings().restore_previous_session() ? Ladybird::SessionLaunchPolicy::Everything : Ladybird::SessionLaunchPolicy::PinnedOnly);
        }();
        if (session.is_error()) { warnln("Ladybird sessions: {}", session.error()); m_sessions = Ladybird::SessionStore::create(); }
        else m_sessions = session.release_value();
        auto history = [&]() -> ErrorOr<NonnullOwnPtr<WebView::HistoryStore>> {
            if (!persists_sessions()) return WebView::HistoryStore::create_disabled();
            auto database = TRY(Database::Database::create(profile().paths().data, "History"sv));
            // The original history queries join the shared Favicons table.
            // Check both schemas before changing a database from a newer build.
            if (TRY(WebView::FaviconStore::migrate_schema(database, Database::MigrationMode::CheckOnly)) != Database::MigrationOutcome::Success
                || TRY(WebView::HistoryStore::migrate_schema(database, Database::MigrationMode::CheckOnly)) != Database::MigrationOutcome::Success)
                return Error::from_string_literal("History database has a newer schema");
            if (TRY(WebView::FaviconStore::migrate_schema(database)) != Database::MigrationOutcome::Success)
                return Error::from_string_literal("Favicons database has a newer schema");
            if (TRY(WebView::HistoryStore::migrate_schema(database)) != Database::MigrationOutcome::Success)
                return Error::from_string_literal("History database has a newer schema");
            return WebView::HistoryStore::create(database);
        }();
        if (history.is_error()) { warnln("Ladybird history: {}", history.error()); m_history = WebView::HistoryStore::create(); }
        else m_history = history.release_value();
    }
    void restore_history(NativeView& view, Optional<WebView::SessionHistorySnapshot> snapshot, URL::URL const& url)
    {
        if (snapshot.has_value()) {
            auto result = view.restore_session_history_from_snapshot(snapshot.release_value());
            if (!result.is_error()) return;
            warnln("Ladybird session restore: {}", result.error());
        }
        view.load_from_browser_ui(url);
    }
    void reopen_closed_tab()
    {
        auto closed = m_sessions->take_most_recently_closed();
        if (closed.is_error()) { warnln("Ladybird sessions: {}", closed.error()); return; }
        auto unit = closed.release_value();
        if (!unit.has_value()) return;
        for (auto& tab : unit->tabs) restore_history(add_tab(), move(tab.history), tab.active_url);
    }
    void close_tab(u64 id)
    {
        for (auto& view : m_views) if (view->view_id() == id) {
            auto close = view->prepare_for_close_without_prompting();
            close();
            view->on_close();
            return;
        }
    }
    void request_tab_close(u64 id)
    {
        if (m_views.size() == 1) { request_window_close(); return; }
        for (auto& view : m_views) if (view->view_id() == id) {
            if (!view->needs_beforeunload_check()) { close_tab(id); return; }
            view->request_close_preflight([this, id](bool approved) { if (approved) close_tab(id); });
            return;
        }
    }
    void continue_window_close()
    {
        while (m_window_close_index < m_window_close_tabs.size()) {
            auto id = m_window_close_tabs[m_window_close_index++];
            for (auto& view : m_views) if (view->view_id() == id && view->needs_beforeunload_check()) {
                view->request_close_preflight([this](bool approved) {
                    if (!approved) { m_window_closing = false; return; }
                    continue_window_close();
                });
                return;
            }
        }
        file_downloader().cancel_unresumable_downloads();
        file_downloader().pause_active_downloads();
        m_closed = true;
    }
    void request_window_close()
    {
        if (m_window_closing) return;
        m_window_closing = true;
        m_window_close_index = 0;
        m_window_close_tabs.clear();
        for (auto const& view : m_views) m_window_close_tabs.append(view->view_id());
        if (file_downloader().has_unresumable_downloads()) {
            auto serial = ++m_dialog_serial;
            if (oscar_ladybird_dialog(m_shell, serial, 2, bytes("Downloads"sv), bytes("Close and cancel downloads that cannot be resumed?"sv), {}) < 0) {
                m_window_closing = false;
                return;
            }
            m_dialogs.append({ serial, 0, 11, {}, [this](bool accepted) {
                if (accepted) continue_window_close();
                else m_window_closing = false;
            } });
            return;
        }
        continue_window_close();
    }
    void show_choices(StringView title, Vector<String> labels, Function<void(u32, StringView)> selected, u32 clipboard_index = NumericLimits<u32>::max())
    {
        if (m_download_menu) return;
        Vector<OscarLadybirdBytes> choices;
        for (auto const& label : labels) choices.append(bytes(label));
        auto serial = ++m_dialog_serial;
        if (oscar_ladybird_menu(m_shell, serial, bytes(title), choices.data(), choices.size(), clipboard_index) < 0) return;
        m_download_menu = serial;
        m_download_selected = move(selected);
    }
    void show_context_menu(u64 id, WebView::ContextMenuRequest request)
    {
        if (id != m_active || m_download_menu) return;
        Vector<String> labels;
        Vector<Function<void()>> actions;
        u32 paste_index = NumericLimits<u32>::max();
        auto add = [&](StringView label, Function<void(NativeView&)> action) {
            labels.append(MUST(String::from_utf8(label)));
            // A page may close while its menu is open. Resolve the owning view
            // at activation instead of retaining a reference to a closed tab.
            actions.append([this, id, action = move(action)] {
                for (auto& view : m_views) if (view->view_id() == id) { action(*view); return; }
            });
        };
        auto copy_url = [this](URL::URL const& url) { set_clipboard_text(MUST(String::from_byte_string(WebView::url_text_to_copy(url)))); };
        auto open_link = [&](Web::HTML::PreparedNavigationDescriptor const& navigation) {
            add("Open link"sv, [navigation](auto& view) { view.load(navigation); });
            add("Open link in new tab"sv, [navigation](auto& view) { view.open_navigation_in_new_tab(navigation, Web::HTML::ActivateTab::No); });
            add("Copy link"sv, [copy_url, url = navigation.url](auto&) { copy_url(url); });
            add("Save link…"sv, [url = navigation.url](auto& view) { view.download_url(url, WebView::ViewImplementation::PromptForPath::Yes); });
        };
        if (request.link_navigation.has_value()) open_link(*request.link_navigation);
        if (request.kind == WebView::ContextMenuKind::Image && request.navigation.has_value()) {
            auto navigation = *request.navigation;
            add("Open image"sv, [navigation](auto& view) { view.load(navigation); });
            add("Open image in new tab"sv, [navigation](auto& view) { view.open_navigation_in_new_tab(navigation, Web::HTML::ActivateTab::No); });
            add("Copy image address"sv, [copy_url, url = navigation.url](auto&) { copy_url(url); });
            add("Save image…"sv, [url = navigation.url, mime = request.image_mime_type](auto& view) { view.download_url(url, WebView::ViewImplementation::PromptForPath::Yes, mime); });
        }
        if (request.kind == WebView::ContextMenuKind::Media && request.media.has_value()) {
            auto const& media = *request.media;
            using Action = WebView::ContextMenuMediaAction;
            add(media.is_playing ? "Pause"sv : "Play"sv, [](auto& view) { view.do_context_menu_media_action(Action::TogglePlay); });
            add(media.is_muted ? "Unmute"sv : "Mute"sv, [](auto& view) { view.do_context_menu_media_action(Action::ToggleMute); });
            add(media.has_user_agent_controls ? "Hide controls"sv : "Show controls"sv, [](auto& view) { view.do_context_menu_media_action(Action::ToggleControls); });
            add(media.is_looping ? "Stop looping"sv : "Loop"sv, [](auto& view) { view.do_context_menu_media_action(Action::ToggleLoop); });
            if (request.navigation.has_value()) {
                auto navigation = *request.navigation;
                add("Open media in new tab"sv, [navigation](auto& view) { view.open_navigation_in_new_tab(navigation, Web::HTML::ActivateTab::No); });
                add("Copy media address"sv, [copy_url, url = navigation.url](auto&) { copy_url(url); });
                add("Save media…"sv, [url = navigation.url](auto& view) { view.download_url(url, WebView::ViewImplementation::PromptForPath::Yes); });
            }
        }
        if (request.kind == WebView::ContextMenuKind::Page) {
            if (!request.is_editable && !request.selected_text.has_value()) {
                if (auto view = active_web_view(); view.has_value()) {
                    if (view->can_navigate_back()) add("Back"sv, [](auto& view) { view.traverse_the_history_by_delta(-1); });
                    if (view->can_navigate_forward()) add("Forward"sv, [](auto& view) { view.traverse_the_history_by_delta(1); });
                }
                add("Reload"sv, [](auto& view) { view.reload(); });
            }
            auto copy_selection = [this](NativeView& view, bool cut) {
                auto weak = view.make_weak_ptr();
                (cut ? view.cut_selected_text() : view.selected_text())->when_resolved([this, weak](ByteString const& value) {
                    if (weak && !value.is_empty()) set_clipboard_text(MUST(String::from_byte_string(value)));
                });
            };
            if (request.is_editable) add("Cut"sv, [copy_selection](auto& view) { copy_selection(view, true); });
            if (request.is_editable || request.selected_text.has_value()) add("Copy"sv, [copy_selection](auto& view) { copy_selection(view, false); });
            if (request.is_editable) { paste_index = labels.size(); add("Paste"sv, [](auto&) {}); }
            add("Select all"sv, [](auto& view) { view.select_all(); });
        }
        if (labels.is_empty()) return;
        show_choices("Page actions"sv, move(labels), [this, id, paste_index, actions = move(actions)](u32 index, StringView clipboard) {
            if (index == paste_index) {
                for (auto& view : m_views) if (view->view_id() == id) { view->paste_context_text(clipboard); return; }
                return;
            }
            if (index < actions.size()) actions[index]();
        }, paste_index);
        if (m_download_menu) m_context_menu_view = id;
    }
    void cancel_context_menu(u64 id)
    {
        if (m_context_menu_view != id) return;
        if (m_download_menu) oscar_ladybird_cancel_dialog(m_shell, m_download_menu);
        m_download_menu = 0;
        m_download_selected = {};
        m_context_menu_view.clear();
    }
    void show_downloads()
    {
        if (m_download_menu) return;
        auto view = active_web_view();
        auto downloads = file_downloader().downloads_of_session(view.has_value() ? view->is_private() : WebView::IsPrivate::No);
        if (downloads.is_empty()) { display_error_dialog("No downloads."sv); return; }
        Vector<String> labels;
        Vector<u64> ids;
        // The native list has a bounded row count. Keep the newest entries.
        for (size_t i = downloads.size(); i > 0 && labels.size() < 4096; --i) {
            auto const& download = downloads[i - 1];
            StringView status;
            switch (download.status) {
            case WebView::FileDownloader::DownloadStatus::InProgress: status = "Downloading"sv; break;
            case WebView::FileDownloader::DownloadStatus::Paused: status = "Paused"sv; break;
            case WebView::FileDownloader::DownloadStatus::Completed: status = "Saved"sv; break;
            case WebView::FileDownloader::DownloadStatus::Canceled: status = "Canceled"sv; break;
            case WebView::FileDownloader::DownloadStatus::Failed: status = "Failed"sv; break;
            }
            labels.append(MUST(String::formatted("{} — {}", download.destination.basename(), status)));
            ids.append(download.id);
        }
        show_choices("Downloads"sv, move(labels), [this, ids = move(ids)](u32 index, StringView) {
            if (index < ids.size()) show_download_actions(ids[index]);
        });
    }
    void show_download_actions(u64 id)
    {
        auto download = file_downloader().download(id);
        if (!download.has_value()) return;
        using Status = WebView::FileDownloader::DownloadStatus;
        Vector<String> labels;
        Vector<u32> actions;
        if (download->status == Status::InProgress && download->can_resume) { labels.append("Pause"_string); actions.append(0); }
        if (download->status == Status::Paused && download->can_resume) { labels.append("Resume…"_string); actions.append(1); }
        if (WebView::FileDownloader::status_is_active(download->status)) { labels.append("Cancel download"_string); actions.append(2); }
        if (download->status == Status::Failed || download->status == Status::Canceled) { labels.append("Retry…"_string); actions.append(3); }
        if (actions.is_empty()) return;
        show_choices(download->destination.basename(), move(labels), [this, id, actions = move(actions)](u32 index, StringView) {
            if (index >= actions.size()) return;
            switch (actions[index]) {
            case 0: file_downloader().pause_download(id); break;
            case 1: choose_download_destination(id, false); break;
            case 2: file_downloader().cancel_download(id); break;
            case 3: choose_download_destination(id, true); break;
            }
        });
    }
    void choose_download_destination(u64 id, bool retry)
    {
        auto download = file_downloader().download(id);
        if (!download.has_value()) return;
        auto promise = ask_user_for_download_path(download->destination.basename());
        promise->when_resolved([this, id, retry](ByteString const& selected) {
            auto download = file_downloader().download(id);
            LexicalPath destination(selected);
            if (!download.has_value()) { WebView::NativeDownloads::cancel(destination); return; }
            if (retry) {
                auto url = download->url;
                auto is_private = download->is_private;
                file_downloader().download_file(is_private, url, move(destination));
                return;
            }
            auto result = file_downloader().set_native_download_destination(id, destination);
            if (result.is_error()) {
                WebView::NativeDownloads::cancel(destination);
                display_error_dialog("This download could not be resumed."sv);
                return;
            }
            file_downloader().resume_download(id);
        });
    }
    NativeView& add_tab(Optional<Ladybird::SessionTabId> restored = {})
    {
        auto view = NativeView::create(m_theme, { static_cast<int>(m_width), static_cast<int>(m_height) });
        auto& reference = *view;
        reference.session_tab = restored;
        configure(reference);
        m_views.append(move(view));
        activate(reference.view_id());
        return reference;
    }
    void configure(NativeView& view)
    {
        auto id = view.view_id();
        view.on_context_menu = [this, id](auto request) { show_context_menu(id, move(request)); };
        if (view.is_private() == WebView::IsPrivate::No) {
            if (!view.session_tab.has_value()) {
                auto tab = m_sessions->tab_opened({ .window_id = m_session_window, .initial_url = URL::about_blank() });
                if (tab.is_error()) warnln("Ladybird sessions: {}", tab.error());
                else view.session_tab = tab.release_value();
            }
            view.on_session_history = [this, &view](auto const& history, auto const& url) {
                if (view.session_tab.has_value()) m_sessions->update_tab_state({ *view.session_tab, history, url });
            };
            view.on_visit = [this](auto const& url, auto const& title, auto transition) { m_history->record_visit(url, title, UnixDateTime::now(), transition); };
            view.on_visit_title = [this](auto const& url, auto const& title) { m_history->update_title(url, title); };
            view.set_reports_session_history(true);
        }
        view.on_cursor_change = [this, id](Gfx::Cursor const& cursor) {
            if (id != m_active) return;
            u32 native = 0;
            if (auto* standard = cursor.get_pointer<Gfx::StandardCursor>()) switch (*standard) {
            case Gfx::StandardCursor::IBeam: native = 1; break;
            case Gfx::StandardCursor::Hand: native = 2; break;
            case Gfx::StandardCursor::ResizeHorizontal: case Gfx::StandardCursor::ResizeColumn: native = 3; break;
            case Gfx::StandardCursor::ResizeVertical: case Gfx::StandardCursor::ResizeRow: native = 4; break;
            default: break;
            }
            oscar_ladybird_cursor(m_shell, native);
        };
        view.on_input_method_state_change = [this, id, &view] {
            if (id == m_active) update_input_method(view);
        };
        view.on_request_alert = [this, id](auto const& message) { show_dialog(id, 1, message.to_utf8(), {}); };
        view.on_request_confirm = [this, id](auto const& message) { show_dialog(id, 2, message.to_utf8(), {}); };
        view.on_request_prompt = [this, id](auto const& message, auto const& value) { show_dialog(id, 3, message.to_utf8(), value.to_utf8()); };
        view.on_request_before_unload = [this, id](auto const&, auto callback) { show_dialog(id, 4, "Leave this page?"sv, {}, move(callback)); };
        view.on_request_permission = [this, id](auto const& request, auto callback) {
            using namespace Web::Permissions;
            // Neither a location provider nor a notification endpoint is
            // delegated to this frontend. Do not record a user decision for
            // features the platform cannot provide.
            if (request.name != PermissionName::Microphone) { callback(PromptOutcome::Cancelled); return; }
            auto serial = ++m_dialog_serial;
            auto notice = request.kind == WebView::PermissionPromptKind::SystemDeniedNotice || !ladybird_has_microphone_authority();
            auto origin = request.is_file ? "Local file"_string : request.top_level_origin.serialize();
            auto message = notice ? "Microphone access is unavailable."sv : "Allow this page to use the microphone once?"sv;
            if (oscar_ladybird_dialog(m_shell, serial, notice ? 1 : 2, bytes(origin), bytes(message), {}) < 0) {
                callback(PromptOutcome::Cancelled); return;
            }
            m_dialogs.append({ serial, id, 10, {}, [callback = move(callback), notice](bool accepted) {
                callback(notice ? PromptOutcome::Cancelled : accepted ? PromptOutcome::AllowOnce : PromptOutcome::Dismissed);
            }, {}, request });
        };
        view.on_cancel_permission_prompt = [this, id](auto const& request) {
            for (auto const& dialog : m_dialogs) if (dialog.view == id && dialog.permission.has_value() && dialog.permission->is_same_request_as(request))
                oscar_ladybird_cancel_dialog(m_shell, dialog.id);
            m_dialogs.remove_all_matching([&](auto const& dialog) { return dialog.view == id && dialog.permission.has_value() && dialog.permission->is_same_request_as(request); });
        };
        view.on_request_set_prompt_text = [this, id](auto const& value) {
            for (auto& dialog : m_dialogs) if (dialog.view == id && dialog.kind == 3) {
                dialog.value = value.to_utf8();
                if (oscar_ladybird_prompt_text(m_shell, dialog.id, bytes(dialog.value)) < 0) m_closed = true;
            }
        };
        view.on_request_accept_dialog = [this, id] { answer_view_dialog(id, true); };
        view.on_request_dismiss_dialog = [this, id] { answer_view_dialog(id, false); };
        view.on_request_file_picker = [this, id, &view](auto const& accepted_types, auto) {
            Vector<String> extensions;
            bool has_mime_type = false;
            for (auto const& filter : accepted_types.filters) filter.visit(
                [&](Web::HTML::FileFilter::Extension const& extension) { extensions.append(extension.value.to_utf8()); },
                [&](auto const&) { has_mime_type = true; });
            // A MIME group may contain extensions unknown to the UI. Show all
            // files in that case, as the native picker accepts extension filters.
            Vector<OscarLadybirdBytes> filters;
            if (!has_mime_type) for (auto const& extension : extensions) filters.append(bytes(extension.bytes_as_string_view().trim("."sv, TrimMode::Left)));
            auto serial = ++m_dialog_serial;
            if (oscar_ladybird_pick_file(m_shell, serial, filters.data(), filters.size()) < 0) { view.file_picker_closed({}); return; }
            m_dialogs.append({ serial, id, 5, {}, {} });
        };
        view.on_request_color_picker = [this, id, &view](Gfx::Color color) {
            auto serial = ++m_dialog_serial;
            auto origin = view.displayed_url().origin().serialize();
            if (oscar_ladybird_color(m_shell, serial, bytes(origin), color.value() & 0xffffff) < 0) {
                view.color_picker_update({}, Web::HTML::ColorPickerUpdateState::Closed); return;
            }
            m_dialogs.append({ serial, id, 6, {}, {} });
        };
        view.on_request_select_dropdown = [this, id, &view](auto, auto, auto items) {
            Vector<String> labels, groups;
            Vector<OscarLadybirdChoice> choices;
            auto append = [&](Web::HTML::SelectItemOption const& option, StringView group) {
                labels.append(option.label.to_utf8()); groups.append(MUST(String::from_utf8(group)));
                choices.append({ option.id, (option.selected ? 1u : 0u) | (option.disabled ? 2u : 0u), {}, {} });
            };
            for (auto const& item : items) item.visit(
                [&](Web::HTML::SelectItemOption const& option) { append(option, {}); },
                [&](Web::HTML::SelectItemOptionGroup const& group) { auto label = group.label.to_utf8(); for (auto const& option : group.items) append(option, label); },
                [&](Web::HTML::SelectItemSeparator const&) {});
            for (size_t i = 0; i < choices.size(); ++i) { choices[i].label = bytes(labels[i]); choices[i].group = bytes(groups[i]); }
            auto serial = ++m_dialog_serial;
            auto origin = view.displayed_url().origin().serialize();
            if (oscar_ladybird_select(m_shell, serial, bytes(origin), choices.data(), choices.size()) < 0) { view.select_dropdown_closed({}); return; }
            m_dialogs.append({ serial, id, 7, {}, {} });
        };
        view.on_request_date_picker = [this, id](auto const& type, auto const& value, auto const&, auto const&) {
            auto kind = type.to_utf8();
            auto label = kind == "time"sv ? "Time (HH:MM)"sv : kind == "month"sv ? "Month (YYYY-MM)"sv
                : kind == "week"sv ? "Week (YYYY-Www)"sv : kind == "datetime-local"sv ? "Date and time (YYYY-MM-DDTHH:MM)"sv : "Date (YYYY-MM-DD)"sv;
            show_dialog(id, 8, label, value.to_utf8());
        };
        view.on_ready_to_paint = [this, id] { m_waiting_for_frame.remove(id); if (id == m_active) m_needs_paint = true; };
        view.on_title_change = [this](auto const&) { m_needs_chrome = true; };
        view.on_url_change = [this](auto const&) { m_needs_chrome = true; };
        view.on_loading_state_change = [this](bool) { m_needs_chrome = true; };
        view.on_browser_history_traversal_complete = [this] { m_needs_chrome = true; };
        view.on_top_level_navigation_commit = [this, id, &view] { clear_find(view); cancel_context_menu(id); m_waiting_for_frame.set(id); if (id == m_active) invalidate(); m_needs_chrome = true; };
        view.on_activate_tab = [this, id] { activate(id); };
        view.on_close = [this, id] {
            Core::EventLoop::current().deferred_invoke([this, id] {
                cancel_context_menu(id);
                for (auto const& dialog : m_dialogs) if (dialog.view == id) oscar_ladybird_cancel_dialog(m_shell, dialog.id);
                m_dialogs.remove_all_matching([id](auto const& dialog) { return dialog.view == id; });
                for (auto const& view : m_views) if (view->view_id() == id && view->session_tab.has_value())
                    if (auto result = m_sessions->tab_closed({ *view->session_tab, UnixDateTime::now() }); result.is_error()) warnln("Ladybird sessions: {}", result.error());
                m_views.remove_first_matching([id](auto const& candidate) { return candidate->view_id() == id; });
                m_waiting_for_frame.remove(id);
                if (m_views.is_empty()) { m_closed = true; return; }
                if (m_active == id) activate(m_views.first()->view_id());
                m_needs_chrome = true;
            });
        };
        view.on_new_web_view = [this, &view](auto activate_tab, auto, WebView::CanonicalTraversable& traversable) {
            auto child = NativeView::create(m_theme, { static_cast<int>(m_width), static_cast<int>(m_height) }, view.is_private(), traversable);
            auto& reference = *child;
            configure(reference);
            m_views.append(move(child));
            if (activate_tab == Web::HTML::ActivateTab::Yes) activate(reference.view_id());
            m_needs_chrome = true;
            return reference.handle();
        };
    }
    struct Dialog {
        u64 id, view;
        u32 kind;
        String value;
        Function<void(bool)> before_unload;
        RefPtr<Core::Promise<ByteString>> download;
        Optional<WebView::PermissionPromptRequest> permission;
    };
    void update_input_method(WebView::ViewImplementation const& view)
    {
        auto const& state = view.input_method_state();
        auto rect = state.caret_rect.value_or(Web::DevicePixelRect {}).to_type<int>();
        oscar_ladybird_text_state(m_shell, state.is_enabled, rect.x(), rect.y(), max(0, rect.width()), max(0, rect.height()));
    }
    void read_clipboard(Function<void(StringView)> callback)
    {
        if (m_clipboard_callback) { callback({}); return; }
        auto serial = ++m_dialog_serial;
        if (oscar_ladybird_read_clipboard(m_shell, serial) < 0) { callback({}); return; }
        m_clipboard_serial = serial;
        m_clipboard_callback = move(callback);
    }
    void clear_find(NativeView& view)
    {
        if (view.finding) view.find_in_page_end();
        view.finding = false;
        for (auto const& dialog : m_dialogs) if (dialog.view == view.view_id() && dialog.kind == 12)
            oscar_ladybird_cancel_dialog(m_shell, dialog.id);
        m_dialogs.remove_all_matching([&](auto const& dialog) { return dialog.view == view.view_id() && dialog.kind == 12; });
    }
    void show_find(NativeView& view)
    {
        for (auto const& dialog : m_dialogs) if (dialog.view == view.view_id() && dialog.kind == 12) return;
        show_dialog(view.view_id(), 12, "Find in page"sv, view.find_query.bytes_as_string_view());
    }
    void show_dialog(u64 id, u32 kind, StringView message, StringView value, Function<void(bool)> callback = {})
    {
        for (auto const& view : m_views) if (view->view_id() == id) {
            auto serial = ++m_dialog_serial;
            auto origin = view->displayed_url().origin().serialize();
            if (oscar_ladybird_dialog(m_shell, serial, kind == 4 ? 2 : (kind == 8 || kind == 12) ? 3 : kind, bytes(origin), bytes(message), bytes(value)) < 0) { m_closed = true; return; }
            m_dialogs.append({ serial, id, kind, MUST(String::from_utf8(value)), move(callback) });
            return;
        }
    }
    void answer_view_dialog(u64 view, bool accepted)
    {
        for (auto const& dialog : m_dialogs) if (dialog.view == view && dialog.kind >= 1 && dialog.kind <= 4) {
            if (oscar_ladybird_answer_dialog(m_shell, dialog.id, accepted) < 0) m_closed = true;
            return;
        }
    }
    void answer_dialog(u64 id, bool accepted, StringView value)
    {
        for (size_t i = 0; i < m_dialogs.size(); ++i) if (m_dialogs[i].id == id) {
            auto dialog = move(m_dialogs[i]);
            m_dialogs.remove(i);
            if (dialog.before_unload) { dialog.before_unload(accepted); return; }
            for (auto const& view : m_views) if (view->view_id() == dialog.view) {
                switch (dialog.kind) {
                case 1: view->alert_closed(); break;
                case 2: view->confirm_closed(accepted); break;
                case 3: view->prompt_closed(accepted ? Optional<Utf16String>(Utf16String::from_utf8(value)) : OptionalNone {}); break;
                case 6: view->color_picker_update({}, Web::HTML::ColorPickerUpdateState::Closed); break;
                case 7: view->select_dropdown_closed({}); break;
                case 8: view->date_picker_closed(accepted ? Optional<Utf16String>(Utf16String::from_utf8(value)) : OptionalNone {}); break;
                case 12:
                    if (accepted) {
                        view->find_query = MUST(String::from_utf8(value));
                        view->finding = !value.is_empty();
                        if (view->finding) view->find_in_page(Utf16String::from_utf8(value), CaseSensitivity::CaseInsensitive, true);
                        else view->find_in_page_end();
                    }
                    break;
                }
            }
            return;
        }
    }
    void invalidate()
    {
        m_generation = 0;
        m_needs_paint = false;
        if (oscar_ladybird_invalidate_page(m_shell) < 0) m_closed = true;
    }
    void activate(u64 id)
    {
        if (m_active != id) cancel_context_menu(m_active);
        bool found = false;
        for (auto& view : m_views) {
            bool selected = view->view_id() == id;
            if (!selected) view->consume_find_escape_release = false;
            found |= selected;
            view->set_system_visibility_state(selected ? Web::HTML::VisibilityState::Visible : Web::HTML::VisibilityState::Hidden);
            view->set_has_system_focus(selected);
        }
        if (!found) return;
        m_active = id;
        for (auto const& view : m_views) if (view->view_id() == id && view->session_tab.has_value()) m_sessions->active_tab_changed(*view->session_tab);
        if (auto view = active_web_view(); view.has_value()) update_input_method(*view);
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
        if (!active.has_value() || m_waiting_for_frame.contains(active->view_id())) return;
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
        if (event.kind == OSCAR_LADYBIRD_DOWNLOADS) { show_downloads(); return; }
        if (m_download_menu == event.tab && (event.kind == OSCAR_LADYBIRD_SELECT || event.kind == OSCAR_LADYBIRD_DIALOG)) {
            m_download_menu = 0;
            auto selected = move(m_download_selected);
            m_download_selected = {};
            m_context_menu_view.clear();
            if (event.kind == OSCAR_LADYBIRD_SELECT && selected) selected(event.code, event.flags & 2 ? text(event.text) : StringView {});
            return;
        }
        if (event.kind == OSCAR_LADYBIRD_DIALOG_SHOWN) {
            for (auto const& dialog : m_dialogs) if (dialog.id == event.tab && dialog.permission.has_value())
                for (auto& view : m_views) if (view->view_id() == dialog.view) view->did_show_permission_prompt(*dialog.permission);
            return;
        }
        if (event.kind == OSCAR_LADYBIRD_CLOSE) { request_window_close(); return; }
        if (event.kind == OSCAR_LADYBIRD_DIALOG) { answer_dialog(event.tab, event.flags != 0, text(event.text)); return; }
        if (event.kind == OSCAR_LADYBIRD_COLOR || event.kind == OSCAR_LADYBIRD_SELECT) {
            for (size_t i = 0; i < m_dialogs.size(); ++i) if (m_dialogs[i].id == event.tab) {
                auto id = m_dialogs[i].view;
                m_dialogs.remove(i);
                for (auto const& view : m_views) if (view->view_id() == id) {
                    if (event.kind == OSCAR_LADYBIRD_COLOR) view->color_picker_update(Gfx::Color((event.code >> 16) & 255, (event.code >> 8) & 255, event.code & 255), Web::HTML::ColorPickerUpdateState::Closed);
                    else view->select_dropdown_closed(event.code);
                }
                break;
            }
            return;
        }
        if (event.kind == OSCAR_LADYBIRD_CLIPBOARD) {
            if (event.tab == m_clipboard_serial && m_clipboard_callback) {
                auto callback = move(m_clipboard_callback);
                m_clipboard_callback = {};
                callback(event.flags ? text(event.text) : StringView {});
            }
            return;
        }
        if (event.kind == OSCAR_LADYBIRD_FILE) {
            auto raw = event.flags ? oscar_ladybird_take_picked(m_shell, event.tab) : -1;
            Optional<IPC::File> file;
            if (raw >= 0) file = IPC::File::adopt_fd(static_cast<int>(raw));
            for (size_t i = 0; i < m_dialogs.size(); ++i) if (m_dialogs[i].id == event.tab) {
                auto dialog = move(m_dialogs[i]);
                m_dialogs.remove(i);
                if (dialog.download) {
                    auto name = text(event.text);
                    if (!file.has_value() || name.is_empty() || name == "."sv || name == ".."sv || name.contains('/') || name.contains('\\') || name.contains('\0')) {
                        dialog.download->reject(Error::from_errno(ECANCELED));
                        return;
                    }
                    auto token = ladybird_download_register(file->take_fd());
                    if (token < 0) { dialog.download->reject(Error::from_errno(-token)); return; }
                    if (dialog.download->is_rejected()) { ladybird_download_cancel(token); return; }
                    dialog.download->resolve(ByteString::formatted("/.ladybird-download/{}/{}", token, name));
                    return;
                }
                auto id = dialog.view;
                for (auto const& view : m_views) if (view->view_id() == id) {
                    Vector<Web::HTML::SelectedFile> selected;
                    if (file.has_value()) selected.empend(Utf16String::from_utf8(text(event.text)), file.release_value());
                    view->file_picker_closed(move(selected));
                }
                break;
            }
            return;
        }
        if (event.kind == OSCAR_LADYBIRD_ACTIVATE) { activate(event.tab); return; }
        if (event.kind == OSCAR_LADYBIRD_REOPEN_TAB) { reopen_closed_tab(); return; }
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
        case OSCAR_LADYBIRD_FIND: show_find(static_cast<NativeView&>(view)); break;
        case OSCAR_LADYBIRD_FIND_NEXT:
            if (!static_cast<NativeView&>(view).finding) show_find(static_cast<NativeView&>(view));
            else if (event.flags & 1) view.find_in_page_previous_match();
            else view.find_in_page_next_match();
            break;
        case OSCAR_LADYBIRD_ZOOM:
            if (static_cast<i32>(event.code) > 0) view.zoom_in();
            else if (static_cast<i32>(event.code) < 0) view.zoom_out();
            else view.reset_zoom();
            break;
        case OSCAR_LADYBIRD_NAVIGATE:
            if (auto url = WebView::sanitize_url(text(event.text)); url.has_value()) view.load_from_browser_ui(*url);
            break;
        case OSCAR_LADYBIRD_BACK: view.traverse_the_history_by_delta(-1); break;
        case OSCAR_LADYBIRD_FORWARD: view.traverse_the_history_by_delta(1); break;
        case OSCAR_LADYBIRD_RELOAD: view.reload(); break;
        case OSCAR_LADYBIRD_CLOSE_TAB:
            request_tab_close(event.tab);
            break;
        case OSCAR_LADYBIRD_FOCUS:
            if (!event.flags) static_cast<NativeView&>(view).consume_find_escape_release = false;
            view.set_has_system_focus(event.flags != 0);
            break;
        case OSCAR_LADYBIRD_KEY:
            if (event.code == 0x110000 + OSCAR_KEY_ESCAPE) {
                auto& native = static_cast<NativeView&>(view);
                if (native.consume_find_escape_release) {
                    if (event.flags == 2) native.consume_find_escape_release = false;
                    break;
                }
                if (event.flags != 2 && native.finding) { clear_find(native); native.consume_find_escape_release = true; break; }
            }
            view.enqueue_input_event(Web::KeyEvent { .type = event.flags == 2 ? Web::KeyEvent::Type::KeyUp : Web::KeyEvent::Type::KeyDown,
                .key = key_code(event.code), .modifiers = modifiers(event.modifiers), .code_point = event.code < 0x110000 ? event.code : 0,
                .repeat = event.flags == 1, .should_insert_text = event.count == 1 && event.text.len > 0,
                .committed_text = event.count == 1 ? Optional<Utf16String>(Utf16String::from_utf8(text(event.text))) : OptionalNone {} });
            break;
        case OSCAR_LADYBIRD_TEXT: view.commit_text_from_input_method(Utf16String::from_utf8(text(event.text))); break;
        case OSCAR_LADYBIRD_PREEDIT: view.set_marked_text_from_input_method(Utf16String::from_utf8(text(event.text))); break;
        case OSCAR_LADYBIRD_POINTER: {
            bool held = event.flags & 1;
            auto kind = held != m_primary ? (held ? Web::MouseEvent::Type::MouseDown : Web::MouseEvent::Type::MouseUp) : Web::MouseEvent::Type::MouseMove;
            auto button = held != m_primary ? Web::UIEvents::MouseButton::Primary : Web::UIEvents::MouseButton::None;
            if (kind == Web::MouseEvent::Type::MouseDown) {
                auto now = MonotonicTime::now();
                auto distance = abs(static_cast<i64>(event.x) - m_click_position.x()) + abs(static_cast<i64>(event.y) - m_click_position.y());
                if (m_click_view == view.view_id() && m_click_time.has_value() && (now - *m_click_time).to_milliseconds() < 500 && distance < 8 && m_click_count < NumericLimits<int>::max()) ++m_click_count;
                else m_click_count = 1;
                m_click_view = view.view_id();
                m_click_time = now;
                m_click_position = { event.x, event.y };
            }
            m_primary = held;
            view.enqueue_input_event(Web::MouseEvent { .type = kind, .position = { event.x, event.y }, .screen_position = { event.x, event.y },
                .button = button, .buttons = held ? Web::UIEvents::MouseButton::Primary : Web::UIEvents::MouseButton::None,
                .modifiers = modifiers(event.modifiers), .click_count = m_click_count });
            break;
        }
        case OSCAR_LADYBIRD_WHEEL: {
            auto delta = static_cast<i32>(event.code) * -120.0;
            view.enqueue_input_event(Web::MouseEvent { .type = Web::MouseEvent::Type::MouseWheel, .position = { event.x, event.y }, .screen_position = { event.x, event.y },
                .modifiers = modifiers(event.modifiers), .wheel_delta_y = delta, .wheel_tick_120ths_y = delta });
            break;
        }
        case OSCAR_LADYBIRD_SECONDARY:
            m_click_time.clear();
            for (auto kind : { Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp })
                view.enqueue_input_event(Web::MouseEvent { .type = kind, .position = { event.x, event.y }, .screen_position = { event.x, event.y },
                    .button = Web::UIEvents::MouseButton::Secondary, .buttons = kind == Web::MouseEvent::Type::MouseDown ? Web::UIEvents::MouseButton::Secondary : Web::UIEvents::MouseButton::None,
                    .modifiers = modifiers(event.modifiers), .click_count = 1 });
            break;
        case OSCAR_LADYBIRD_TOUCH: {
            auto kind = event.flags == 0 ? Web::MouseEvent::Type::MouseDown : event.flags == 1 ? Web::MouseEvent::Type::MouseMove
                : event.flags == 2 ? Web::MouseEvent::Type::MouseUp : Web::MouseEvent::Type::MouseCancel;
            Web::PointerProperties properties { .pointer_id = static_cast<i32>(event.code), .pointer_type = Web::PointerType::Touch, .pressure = event.flags < 2 ? 0.5 : 0.0 };
            view.enqueue_input_event(Web::MouseEvent { .type = kind, .position = { event.x, event.y }, .screen_position = { event.x, event.y },
                .button = event.flags == 1 ? Web::UIEvents::MouseButton::None : Web::UIEvents::MouseButton::Primary,
                .buttons = event.flags < 2 ? Web::UIEvents::MouseButton::Primary : Web::UIEvents::MouseButton::None,
                .modifiers = modifiers(event.modifiers), .pointer_data = Web::PointerInputData(properties) });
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
    OwnPtr<Ladybird::SessionStore> m_sessions;
    OwnPtr<WebView::HistoryStore> m_history;
    Ladybird::SessionWindowId m_session_window { 0 };
    Vector<NonnullOwnPtr<NativeView>> m_views;
    Vector<Dialog> m_dialogs;
    HashTable<u64> m_waiting_for_frame;
    Vector<u64> m_window_close_tabs;
    size_t m_window_close_index { 0 };
    bool m_window_closing { false };
    u64 m_dialog_serial { 0 };
    u64 m_download_menu { 0 };
    Optional<u64> m_context_menu_view;
    Function<void(u32, StringView)> m_download_selected;
    u64 m_clipboard_serial { 0 };
    Function<void(StringView)> m_clipboard_callback;
    u64 m_active { 0 }, m_generation;
    u32 m_width, m_height;
    bool m_closed { false }, m_needs_chrome { true }, m_needs_paint { false }, m_primary { false }, m_platform_failed { false };
    Optional<MonotonicTime> m_click_time;
    Gfx::IntPoint m_click_position;
    u64 m_click_view { 0 };
    int m_click_count { 0 };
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

extern "C" int ladybird_local_file_install(u32, u8 const*, size_t);
extern "C" int ladybird_browser_open_file(u32 raw, char const* input)
{
    auto url = URL::Parser::basic_parse(StringView { input, strlen(input) });
    if (!url.has_value() || url->scheme() != "file"sv || (!url->serialized_host().is_empty() && url->serialized_host() != "localhost"sv))
        return ladybird_local_file_install(raw, nullptr, 0);
    auto path = LexicalPath::canonicalized_path(url->file_path());
    return ladybird_local_file_install(raw, reinterpret_cast<u8 const*>(path.characters()), path.length());
}
