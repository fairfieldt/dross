// SPDX-License-Identifier: BSD-2-Clause
#include <AK/ByteBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibDatabase/Database.h>
#include <LibFileSystem/FileSystem.h>
#include <LibURL/Parser.h>
#include <UI/Qt/SessionStore.h>

using namespace Ladybird;
static URL::URL url(StringView text) { return URL::Parser::basic_parse(text).release_value(); }
static WebView::SessionHistorySnapshot history()
{
    WebView::SessionHistorySnapshot snapshot;
    for (u8 i = 0; i < 2; ++i) {
        Web::HTML::SessionHistoryEntryDescriptor entry;
        entry.step = i;
        entry.url = url(i ? "https://example.test/second"sv : "https://example.test/first"sv);
        entry.document_state.id = { 1, i + 1u };
        entry.document_state.ever_populated = true;
        entry.document_state.history_policy_container = Web::HTML::DocumentStateClient::Tag;
        entry.classic_history_api_state = Web::HTML::StorageSerializationRecord { MUST(ByteBuffer::copy({ &i, 1 })) };
        snapshot.entries.append(move(entry));
        snapshot.used_steps.append(i);
    }
    snapshot.current_used_step_index = 1;
    return snapshot;
}
static NonnullRefPtr<Database::Database> database()
{
    auto database = MUST(Database::Database::create("/", "Sessions"sv, { .foreign_keys = Database::Database::ForeignKeys::Yes }));
    VERIFY(MUST(SessionStore::migrate_schema(*database)) == Database::MigrationOutcome::Success);
    VERIFY(MUST(database->schema_version("Sessions"sv)) == Optional<u32> { 12u });
    return database;
}
extern "C" int ladybird_session_probe()
{
    Core::EventLoop loop;
    auto space_before = MUST(FileSystem::compute_disk_space(LexicalPath { "/" }));
    SessionWindowId window;
    SessionTabId first;
    {
        auto db = database();
        auto store = MUST(SessionStore::create(*db));
        VERIFY(store->is_persistent());
        window = MUST(store->window_opened());
        first = MUST(store->tab_opened({ .window_id = window, .initial_url = url("https://example.test/second"sv), .is_active = SessionStore::IsActive::Yes }));
        auto second = MUST(store->tab_opened({ .window_id = window, .initial_url = url("https://example.test/closed"sv) }));
        store->update_tab_state({ .tab_id = first, .history = history(), .url = url("https://example.test/second"sv) });
        MUST(store->tab_pinned_changed(first, true));
        store->window_geometry_changed(window, { .x = 10, .y = 20, .width = 800, .height = 600 });
        MUST(store->tab_closed({ .tab_id = second, .closed_at = UnixDateTime::now() }));
        store->flush_dirty_state();
        // Drop all SQLite objects without marking a clean exit, as a crash does.
    }
    {
        auto db = database();
        auto store = MUST(SessionStore::create(*db, SessionLaunchPolicy::Everything));
        VERIFY(store->consecutive_unclean_exits() == 1);
        auto plan = store->take_launch_plan();
        VERIFY(plan.size() == 1 && plan[0].window_id == window && plan[0].tabs.size() == 1);
        VERIFY(plan[0].tabs[0].tab_id == first && plan[0].tabs[0].pinned);
        VERIFY(plan[0].geometry.has_value() && plan[0].geometry->width == 800);
        auto restored = store->load_tab_history(first);
        VERIFY(restored.has_value() && restored->entries.size() == 2 && restored->current_used_step_index == 1);
        VERIFY(restored->entries[1].url == url("https://example.test/second"sv));
        VERIFY(restored->entries[1].classic_history_api_state.data.bytes() == history().entries[1].classic_history_api_state.data.bytes());
        auto closed = MUST(store->take_most_recently_closed());
        VERIFY(closed.has_value() && closed->tabs.size() == 1 && closed->tabs[0].active_url == url("https://example.test/closed"sv));
        store->application_quitting();
        MUST(store->window_closing({ .window_id = window, .active_tab_index = 0, .closed_at = UnixDateTime::now() }));
        store->mark_clean_exit();
    }
    {
        auto db = database();
        auto store = MUST(SessionStore::create(*db, SessionLaunchPolicy::Everything));
        VERIFY(store->consecutive_unclean_exits() == 0);
        VERIFY(store->take_launch_plan().size() == 1);
        store->mark_clean_exit();
    }
    auto space_after = MUST(FileSystem::compute_disk_space(LexicalPath { "/Sessions.db" }));
    VERIFY(space_after.total_bytes == space_before.total_bytes && space_after.free_bytes < space_before.free_bytes);
    {
        auto db = MUST(Database::Database::create_memory_backed());
        MUST(SessionStore::migrate_schema(*db));
        // Exercise the original incremental migrations with a populated v4
        // schema, not only creation of an empty current schema.
        MUST(db->execute_raw(R"SQL(
            INSERT INTO Sessions (id, kind, closed_time, active_tab_index) VALUES (1, 0, 0, 0);
            INSERT INTO SessionTabs (id, session_id, tab_ordinal, active_url, current_used_step_index) VALUES (2, 1, 0, 'https://example.test/old', 0);
            ALTER TABLE SessionEntries DROP COLUMN local_file_root_scope;
            ALTER TABLE SessionEntries DROP COLUMN local_file_root_path;
            DROP TABLE SessionUpgradeInsecureNavigations;
            ALTER TABLE SessionPolicyContainers DROP COLUMN insecure_requests_policy;
            ALTER TABLE Sessions DROP COLUMN maximized;
            ALTER TABLE Sessions DROP COLUMN height;
            ALTER TABLE Sessions DROP COLUMN width;
            ALTER TABLE Sessions DROP COLUMN y;
            ALTER TABLE Sessions DROP COLUMN x;
            ALTER TABLE Sessions DROP COLUMN restore_at_launch;
            ALTER TABLE Sessions DROP COLUMN activation_sequence;
            DROP TABLE SessionLifecycle;
            ALTER TABLE SessionTabs DROP COLUMN pinned;
            UPDATE SchemaVersions SET version = 4 WHERE store = 'Sessions';
        )SQL"));
        VERIFY(MUST(SessionStore::migrate_schema(*db)) == Database::MigrationOutcome::Success);
        VERIFY(MUST(db->schema_version("Sessions"sv)) == Optional<u32> { 12u });
        auto statement = MUST(db->prepare_statement("SELECT active_url, pinned FROM SessionTabs WHERE id = 2;"sv));
        bool found = false;
        db->execute_statement(statement, [&](auto id) -> ErrorOr<void> {
            VERIFY(db->result_column<ByteString>(id, 0) == "https://example.test/old"sv);
            VERIFY(db->result_column<i64>(id, 1) == 0);
            found = true;
            return {};
        });
        VERIFY(found);
    }
    {
        auto db = MUST(Database::Database::create_memory_backed());
        MUST(db->execute_raw("CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL); INSERT INTO SchemaVersions VALUES ('Sessions', 99);"sv));
        VERIFY(MUST(SessionStore::migrate_schema(*db)) == Database::MigrationOutcome::DatabaseTooNew);
    }
    return 0;
}
