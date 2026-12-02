//! The Webb section, with Notes and Scouts, driven through what the window reports, and the rules under them.
//! PARITY.md section 3. One test to a rule.
mod harness;
use harness::*;
use oscar_intl::Intl;
use oscar_ui::{Action, Event, Headless, Input, Key, Mods, Role, Scale, Ui, UiOptions};
use oscar_webb3::{
    App, Disk, HEIGHT, News, Request, Store, WIDTH, m,
    api::{Item, Note, Page, Scout, Session, WebbDisplay, WebbStatus, WebbUnread},
    display::{hides, is_webb, item_category, text_category},
    endpoints::{Answer, Api},
    route::Route,
    webb_rules::{Every, NoteDrafts, UnreadCount, note_draft_from_text, note_draft_to_text, note_matches, schedule, scout_matches},
};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::HashMap, fs, path::Path, rc::Rc};

const THREAD: &str = "webb-session";

fn webb_row(id: &str) -> Value {
    session(id, 9, "Webb's own thread", "idle", json!({"ext": {"agent": {"name": "webb"}}}))
}
fn status(ui: &mut Ui<Headless>, app: &mut App, fields: Value) {
    app.news(ui, News::Answer(Answer::Webb(WebbStatus::parse(&fields))));
}
fn running(ui: &mut Ui<Headless>, app: &mut App) {
    status(ui, app, json!({"configured": true, "online": true, "session": THREAD}));
}
fn page_of(session: &str, items: Vec<Item>) -> News {
    News::Page { session: session.into(), page: Page { epoch: 1, head_seq: 5, has_more: false, items, ..Page::default() }, older: false }
}
fn unread(count: i64, up_to: i64) -> News {
    News::Answer(Answer::WebbUnread(Some(WebbUnread { session: THREAD.into(), count, up_to })))
}
fn asked(requests: &[Request], call: Api) -> bool {
    requests.contains(&Request::Api(call))
}
/// A chat on show, with what it has said.
fn chat() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    running(&mut ui, &mut app);
    pump(&mut ui, &mut app);
    app.news(&mut ui, page_of(THREAD, vec![]));
    pump(&mut ui, &mut app);
    (ui, app)
}
fn has_button(ui: &mut Ui<Headless>, name: &str) -> bool {
    ui.frame().unwrap();
    ui.find(Role::Button, name).is_some()
}
/// A key the user pressed.
fn press(ui: &mut Ui<Headless>, key: Key) {
    ui.input(Input::press(key, Mods::default()));
}
/// Clicks a field and types into it.
fn fill(ui: &mut Ui<Headless>, name: &str, text: &str) {
    ui.frame().unwrap();
    let rect = ui.find(Role::TextField, name).unwrap_or_else(|| panic!("no field {name}: {}", ui.summary())).rect;
    let (x, y) = (rect.x + rect.w as i32 / 2, rect.y + rect.h as i32 / 2);
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Pointer { x, y, down: false });
    type_text(ui, text);
}
/// The titles of the rows of the list beside the page.
fn rows(ui: &mut Ui<Headless>) -> Vec<String> {
    ui.frame().unwrap();
    let list = ui.describe().into_iter().find(|i| i.role == Role::List && i.shown).expect("a list");
    list.items.into_iter().map(|item| item.name).collect()
}
/// Chooses a row of the list beside the page.
fn choose(ui: &mut Ui<Headless>, app: &mut App, name: &str) -> Vec<Request> {
    ui.frame().unwrap();
    let list = ui.describe().into_iter().find(|i| i.role == Role::List && i.shown).expect("a list");
    let at = list.items.iter().position(|item| item.name == name).unwrap_or_else(|| panic!("no row {name}"));
    ui.invoke(list.id, Action::Choose(at));
    pump(ui, app)
}
/// The number on Webb's row in the sidebar.
fn sidebar_badge(ui: &mut Ui<Headless>, app: &App) -> Option<u32> {
    ui.frame().unwrap();
    let sidebar = ui.get(app.sidebar()).unwrap();
    (0..sidebar.len()).filter_map(|at| sidebar.row(at)).find(|row| row.key == "webb").and_then(|row| row.badge)
}
/// What a row of the list says under its title.
fn detail(ui: &Ui<Headless>, app: &App, row: usize) -> String {
    let line: String = ui.get(app.list()).unwrap().row(row).unwrap().detail.iter().map(|line| line.text.as_str()).collect();
    line.replace(['\u{2068}', '\u{2069}'], "")
}

// What's in Webb's thread: section 3.3.

fn tool_item(status: &str, kind: &str, name: &str, server: &str, data: Value) -> Item {
    item(json!({"id": "t", "ord": 1, "seq": 1, "kind": "toolCall", "status": status,
                "call": {"callId": "c", "tool": {"kind": kind, "name": name, "server": server}, "title": name, "data": data}}))
}
fn webb3_tool_named(status: &str, name: &str, data: Value) -> Item {
    tool_item(status, "mcp", &format!("mcp__plugin_webb3_webb3__{name}"), "plugin_webb3_webb3", data)
}
fn message(text: &str, sender: Option<&str>) -> Item {
    let mut value = json!({"id": "u", "ord": 1, "seq": 1, "kind": "userMessage", "origin": "human", "content": [{"type": "text", "text": text}]});
    if let Some(sender) = sender {
        value["sender"] = json!(sender);
    }
    item(value)
}

#[test]
fn only_webbs_own_thread_counts_as_webbs() {
    let row = |fields: Value| Session::parse(&session("a", 1, "A", "idle", fields)).unwrap();
    assert!(is_webb(&row(json!({"ext": {"agent": {"name": "webb"}}}))));
    let scout = row(json!({"ext": {"agent": {"name": "builds"}}}));
    assert!(!is_webb(&scout) && scout.is_agent(), "narrower than being an agent");
    assert!(!is_webb(&row(json!({}))));
}

#[test]
fn reasoning_is_thinking() {
    assert_eq!(item_category(&item(json!({"id": "r", "ord": 1, "seq": 1, "kind": "reasoning", "text": "Hm"}))), Some("thinking"));
}

#[test]
fn replies_and_notices_always_show() {
    assert_eq!(item_category(&agent("a", 1, "Hello")), None);
    assert_eq!(item_category(&item(json!({"id": "n", "ord": 1, "seq": 1, "kind": "notice", "text": "Note", "code": "x"}))), None);
}

#[test]
fn a_next_step_box_a_question_and_a_sent_file_always_show() {
    assert_eq!(item_category(&tool_item("completed", "mcp", "mcp__ccd_turn__wrap_up", "ccd", json!(null))), None);
    assert_eq!(item_category(&tool_item("running", "mcp", "mcp__ccd_turn__wrap_up", "ccd", json!(null))), Some("tools"), "only a finished one is a box");
    assert_eq!(item_category(&tool_item("completed", "ask", "AskUserQuestion", "", json!(null))), None);
    assert_eq!(item_category(&tool_item("completed", "other", "SendUserFile", "", json!(null))), None);
}

#[test]
fn what_webb_says_to_the_user_always_shows() {
    for name in ["message_user", "ask_user", "say", "call_user"] {
        assert_eq!(item_category(&webb3_tool_named("completed", name, json!(null))), None, "{name}");
    }
}

#[test]
fn starts_and_messages_have_their_own_categories_until_they_fail() {
    for name in ["spawn_agent", "retry_start", "stop_task", "create_scout", "update_scout", "pause_scout", "resume_scout", "remove_scout"] {
        assert_eq!(item_category(&webb3_tool_named("completed", name, json!({}))), Some("starts"), "{name}");
        assert_eq!(item_category(&webb3_tool_named("failed", name, json!({}))), None, "{name}");
        assert_eq!(item_category(&webb3_tool_named("declined", name, json!({}))), None, "{name}");
        assert_eq!(item_category(&webb3_tool_named("completed", name, json!({"status": "held"}))), None, "{name} held");
    }
    for name in ["send_message", "post"] {
        assert_eq!(item_category(&webb3_tool_named("completed", name, json!({}))), Some("messages"), "{name}");
        assert_eq!(item_category(&webb3_tool_named("failed", name, json!({}))), None, "{name}");
    }
}

#[test]
fn anything_else_is_a_tool_and_only_webb3s_tools_are_webb3s() {
    assert_eq!(item_category(&webb3_tool_named("completed", "read_task", json!({}))), Some("tools"));
    assert_eq!(item_category(&webb3_tool_named("failed", "read_task", json!({}))), Some("tools"), "only starts and messages show on failure");
    assert_eq!(item_category(&tool_item("completed", "exec", "Bash", "", json!(null))), Some("tools"));
    assert_eq!(item_category(&tool_item("completed", "mcp", "mcp__other__spawn_agent", "other", json!(null))), Some("tools"), "someone else's");
    assert_eq!(item_category(&tool_item("completed", "mcp", "mcp__webb3__spawn_agent", "webb3", json!({}))), Some("starts"));
}

#[test]
fn a_message_with_the_users_own_words_or_files_always_shows() {
    assert_eq!(text_category("Please look", false, true), None);
    assert_eq!(text_category("<webb3-wake>time</webb3-wake> and my words", false, true), None);
    assert_eq!(text_category("<webb3-wake>time</webb3-wake>", true, true), None, "files");
    assert_eq!(text_category("   ", false, true), None, "no tags to go by");
}

#[test]
fn a_tag_counts_only_if_webb3_wrote_it() {
    assert_eq!(text_category("<webb3-wake>time</webb3-wake>", false, false), None);
    assert_eq!(text_category("<webb3-wake>time</webb3-wake>", false, true), Some("events"));
    assert_eq!(item_category(&message("<webb3-wake>time</webb3-wake>", None)), None);
    assert_eq!(item_category(&message("<webb3-wake>time</webb3-wake>", Some("webb3"))), Some("events"));
}

#[test]
fn reports_show_when_the_user_may_need_to_act() {
    let report = |status: &str| format!("<webb3-task-notification status=\"{status}\">x</webb3-task-notification>");
    for status in ["completed", "update", "stopped"] {
        assert_eq!(text_category(&report(status), false, true), Some("reports"), "{status}");
    }
    for status in ["failed", "needs_approval", "needs_input"] {
        assert_eq!(text_category(&report(status), false, true), None, "{status}");
    }
    assert_eq!(text_category("<webb3-scout-report scout=\"s\">x</webb3-scout-report>", false, true), Some("reports"));
}

#[test]
fn events_and_messages_go_by_their_first_tag() {
    for tag in ["webb3-wake", "webb3-heartbeat", "webb3-review", "webb3-todo-due"] {
        assert_eq!(text_category(&format!("<{tag}>x</{tag}>"), false, true), Some("events"), "{tag}");
    }
    for tag in ["webb3-message", "webb3-task", "cross-session-message", "agent-message"] {
        assert_eq!(text_category(&format!("<{tag}>x</{tag}>"), false, true), Some("messages"), "{tag}");
    }
    assert_eq!(text_category("<webb3-post kind=\"agent\">x</webb3-post>", false, true), Some("messages"));
    assert_eq!(text_category("<webb3-post kind=\"user\">x</webb3-post>", false, true), None);
    assert_eq!(text_category("<webb3-note>for the model</webb3-note><webb3-wake>x</webb3-wake>", false, true), Some("events"), "a note isn't one");
    assert_eq!(text_category("<webb3-user-completed>x</webb3-user-completed>", false, true), None, "what the user did");
}

#[test]
fn a_category_shows_unless_it_or_everything_is_turned_off() {
    let display = WebbDisplay::parse(&json!({"internal": true, "categories": {"thinking": false, "tools": true}}));
    assert!(hides(Some(&display), Some("thinking")));
    assert!(!hides(Some(&display), Some("tools")));
    assert!(!hides(Some(&display), Some("reports")), "one not named shows");
    assert!(!hides(Some(&display), None));
    let off = WebbDisplay::parse(&json!({"internal": false, "categories": {"tools": true}}));
    assert!(hides(Some(&off), Some("tools")), "the master switch beats what's kept");
    assert!(!hides(Some(&off), None), "what always shows, always shows");
}

// The unread count: section 3.4.

fn marker(count: i64, up_to: i64) -> WebbUnread {
    WebbUnread { session: THREAD.into(), count, up_to }
}
const LATER: u64 = 40_000_000_000;

#[test]
fn the_count_is_the_servers() {
    let mut count = UnreadCount::default();
    assert_eq!(count.refresh(0), Some(Api::WebbUnread));
    assert_eq!(count.answered(Some(marker(3, 7)), 0), None);
    assert_eq!(count.count(), 3);
}

#[test]
fn requests_go_one_at_a_time_and_one_overtaken_is_discarded() {
    let mut count = UnreadCount::default();
    assert_eq!(count.refresh(0), Some(Api::WebbUnread));
    assert_eq!(count.refresh(0), None, "the first is still out");
    assert_eq!(count.answered(Some(marker(3, 7)), 0), Some(Api::WebbUnread), "it's old by now, so it asks again");
    assert_eq!(count.count(), 0, "what the old one said doesn't count");
    assert_eq!(count.answered(Some(marker(4, 8)), 0), None);
    assert_eq!(count.count(), 4);
}

#[test]
fn a_chat_in_front_shows_nothing_unread_and_reads_exactly_what_it_was_told() {
    let mut count = UnreadCount::default();
    count.refresh(0);
    count.answered(Some(marker(3, 7)), 0);
    assert_eq!(count.reading(Some(THREAD), 0), Some(Api::WebbUnread), "it looks again as it comes to the front");
    assert_eq!(count.count(), 0);
    assert_eq!(count.answered(Some(marker(3, 7)), 0), Some(Api::WebbRead { session: THREAD.into(), up_to: 7 }));
    assert_eq!(count.answered(Some(marker(0, 7)), 0), None);
    assert_eq!(count.count(), 0);
    assert_eq!(count.reading(None, 0), None);
    assert_eq!(count.count(), 0);
}

#[test]
fn the_count_comes_back_when_the_chat_leaves_the_front() {
    let mut count = UnreadCount::default();
    count.reading(Some(THREAD), 0);
    count.answered(Some(marker(2, 5)), 0);
    assert_eq!(count.count(), 0);
    count.reading(None, 0);
    assert_eq!(count.count(), 2, "what the read hasn't said is still unread");
}

#[test]
fn a_chat_for_another_session_reads_nothing() {
    let mut count = UnreadCount::default();
    count.reading(Some("old-webb"), 0);
    assert_eq!(count.answered(Some(marker(3, 7)), 0), None);
    assert_eq!(count.count(), 3);
}

#[test]
fn a_read_that_finds_more_loads_before_reading_again() {
    let mut count = UnreadCount::default();
    count.reading(Some(THREAD), 0);
    assert_eq!(count.answered(Some(marker(1, 7)), 0), Some(Api::WebbRead { session: THREAD.into(), up_to: 7 }));
    assert_eq!(count.answered(Some(marker(1, 9)), 0), Some(Api::WebbUnread), "a reply came after the marker");
    assert_eq!(count.answered(Some(marker(1, 9)), 0), Some(Api::WebbRead { session: THREAD.into(), up_to: 9 }));
}

#[test]
fn a_marker_is_read_once_until_the_count_is_loaded_again() {
    let mut count = UnreadCount::default();
    count.reading(Some(THREAD), 0);
    count.answered(Some(marker(1, 7)), 0);
    assert_eq!(count.failed(0), None, "it isn't tried again by itself");
    assert_eq!(count.refresh(0), Some(Api::WebbUnread));
    assert_eq!(count.answered(Some(marker(1, 7)), 0), Some(Api::WebbRead { session: THREAD.into(), up_to: 7 }));
}

#[test]
fn a_failed_load_keeps_the_last_count_until_the_next_event() {
    let mut count = UnreadCount::default();
    count.refresh(0);
    count.answered(Some(marker(3, 7)), 0);
    count.refresh(0);
    assert_eq!(count.failed(0), None);
    assert_eq!(count.count(), 3);
    assert_eq!(count.refresh(0), Some(Api::WebbUnread));
}

#[test]
fn no_webb_session_means_no_count() {
    let mut count = UnreadCount::default();
    count.refresh(0);
    count.answered(Some(marker(3, 7)), 0);
    count.refresh(0);
    count.answered(None, 0);
    assert_eq!(count.count(), 0);
}

#[test]
fn only_webbs_session_event_counts_and_without_one_a_look_every_30_seconds() {
    let mut count = UnreadCount::default();
    assert_eq!(count.session_event("other", 0), None, "connecting looks first");
    count.refresh(0);
    count.answered(None, 0);
    assert_eq!(count.session_event("other", LATER / 2), None);
    assert_eq!(count.session_event("other", LATER), Some(Api::WebbUnread));
    count.answered(Some(marker(1, 2)), LATER);
    assert_eq!(count.session_event("other", LATER * 3), None, "there's one to go by now");
    assert_eq!(count.session_event(THREAD, LATER * 3), Some(Api::WebbUnread));
}

// Notes' and Scouts' rules: sections 3.5 and 3.6.

fn note(path: &str, version: i64, content: Option<&str>) -> Note {
    Note { path: path.into(), version, updated_at: 1000, updated_by: "webb".into(), content: content.map(str::to_string) }
}
fn scout(name: &str, title: Option<&str>) -> Scout {
    Scout::parse(&json!({"id": format!("s-{name}"), "name": name, "title": title, "state": "idle"})).unwrap()
}

#[test]
fn a_note_is_found_by_its_path_in_any_case() {
    assert!(note_matches(&note("Follow-Ups/deploy.md", 1, None), "  follow-ups "));
    assert!(note_matches(&note("a.md", 1, None), ""));
    assert!(!note_matches(&note("a.md", 1, None), "b"));
}

#[test]
fn a_scout_is_found_by_name_title_or_number() {
    let builds = scout("builds", Some("Nightly Builds"));
    assert!(scout_matches(&builds, None, ""));
    assert!(scout_matches(&builds, None, "BUILD"));
    assert!(scout_matches(&builds, None, "nightly"));
    assert!(scout_matches(&builds, Some(12), "#12"));
    assert!(scout_matches(&builds, Some(12), "12"));
    assert!(!scout_matches(&builds, Some(12), "#13"));
    assert!(!scout_matches(&builds, None, "12"), "without its task it has no number");
}

#[test]
fn a_schedule_reads_in_hours_when_it_can() {
    assert_eq!(schedule(Some(30)), Some(Every::Minutes(30)));
    assert_eq!(schedule(Some(120)), Some(Every::Hours(2)));
    assert_eq!(schedule(Some(90)), Some(Every::Minutes(90)));
    assert_eq!(schedule(Some(0)), None);
    assert_eq!(schedule(None), None);
}

#[test]
fn a_draft_outlasts_a_save_that_fails_and_one_overtaken_by_typing() {
    let mut drafts = NoteDrafts::default();
    let first = note("a.md", 3, Some("one"));
    assert_eq!(drafts.begin(&first).text, "one");
    drafts.set_text("a.md", "two");
    assert_eq!(drafts.begin(&note("a.md", 4, Some("theirs"))).text, "two", "a newer version doesn't replace what's being written");
    assert_eq!(drafts.start_save("a.md"), Some(("two".to_string(), 3)));
    assert_eq!(drafts.start_save("a.md"), None, "one at a time");
    drafts.failed("a.md");
    assert_eq!(drafts.find("a.md").unwrap().text, "two");
    drafts.start_save("a.md");
    drafts.set_text("a.md", "three");
    assert!(!drafts.saved("a.md", "two", &note("a.md", 4, Some("two"))), "typed since");
    assert_eq!(drafts.find("a.md").unwrap().version, 4);
    drafts.start_save("a.md");
    assert!(drafts.saved("a.md", "three", &note("a.md", 5, Some("three"))));
    assert!(drafts.find("a.md").is_none());
}

#[test]
fn a_draft_kept_on_disk_comes_back_with_its_version() {
    let mut drafts = NoteDrafts::default();
    drafts.begin(&note("a.md", 3, Some("line\n\nand another")));
    let back = note_draft_from_text(&note_draft_to_text(drafts.find("a.md").unwrap())).unwrap();
    assert_eq!((back.version, back.text.as_str(), back.saving), (3, "line\n\nand another", false));
    assert_eq!(note_draft_from_text("not a version\ntext"), None);
    assert_eq!(note_draft_from_text("nothing"), None);
}

// The section: section 3.2.

#[test]
fn opening_webb_asks_about_it_and_has_no_list_beside_it() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    assert!(asked(&pump(&mut ui, &mut app), Api::Webb));
    assert!(!ui.describe().into_iter().any(|i| i.role == Role::List && i.shown));
}

#[test]
fn webb_not_set_up_says_so() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    status(&mut ui, &mut app, json!({"configured": false, "online": false}));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Webb isn't set up on this server."));
    assert!(!has_button(&mut ui, "Start Webb"));
}

#[test]
fn webbs_machine_offline_says_so() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    status(&mut ui, &mut app, json!({"configured": true, "online": false}));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Webb's machine is offline."));
    assert!(!has_button(&mut ui, "Start Webb"));
}

#[test]
fn starting_webb_asks_then_looks_again_a_moment_later() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    pump(&mut ui, &mut app);
    status(&mut ui, &mut app, json!({"configured": true, "online": true}));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Webb is ready to start."));
    assert!(has_button(&mut ui, "Start Webb"));
    click(&mut ui, "Start Webb");
    assert!(asked(&pump(&mut ui, &mut app), Api::StartWebb));
    click(&mut ui, "Start Webb");
    assert!(!asked(&pump(&mut ui, &mut app), Api::StartWebb), "once");
    app.news(&mut ui, News::Answer(Answer::Done(Api::StartWebb)));
    assert!(!asked(&pump(&mut ui, &mut app), Api::Webb), "not at once");
    assert!(app.wake_at() < u64::MAX, "it wakes to look");
    assert!(asked(&wait(&mut ui, &mut app, 1000), Api::Webb));
    running(&mut ui, &mut app);
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Open(THREAD.into())), "{requests:?}");
}

#[test]
fn a_failed_start_says_why_and_can_be_tried_again() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    status(&mut ui, &mut app, json!({"configured": true, "online": true}));
    pump(&mut ui, &mut app);
    click(&mut ui, "Start Webb");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::StartWebb, status: Some(500), why: "no room".into() });
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "no room"));
    click(&mut ui, "Start Webb");
    assert!(asked(&pump(&mut ui, &mut app), Api::StartWebb));
}

#[test]
fn not_hearing_about_webb_can_be_tried_again() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::Webb, status: Some(500), why: "broken".into() });
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "broken"));
    click(&mut ui, "Try again");
    assert!(asked(&pump(&mut ui, &mut app), Api::Webb));
}

#[test]
fn a_session_opens_as_the_chat_headed_webb_with_its_message_box() {
    let (mut ui, mut app) = chat();
    app.news(&mut ui, live(webb_row(THREAD)));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Webb"));
    assert!(!has_label(&mut ui, "#9 Webb's own thread"));
    assert_eq!(app.route(), &Route::Webb(None));
    assert!(ui.find(Role::TextField, "Message").is_some());
}

#[test]
fn looking_again_does_not_navigate_the_chat_on_show() {
    let (mut ui, mut app) = chat();
    running(&mut ui, &mut app);
    let requests = pump(&mut ui, &mut app);
    assert!(!requests.iter().any(|request| matches!(request, Request::Open(_) | Request::Watch(_))), "{requests:?}");
}

#[test]
fn webbs_new_session_replaces_the_old() {
    let (mut ui, mut app) = chat();
    let replacement = webb_row("new-webb");
    app.news(&mut ui, live(replacement));
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, Api::Webb), "{requests:?}");
    status(&mut ui, &mut app, json!({"configured": true, "online": true, "session": "new-webb"}));
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Open("new-webb".into())), "{requests:?}");
}

#[test]
fn while_not_started_any_session_event_looks_again_as_it_may_be_webbs() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    status(&mut ui, &mut app, json!({"configured": true, "online": true}));
    pump(&mut ui, &mut app);
    app.news(&mut ui, live(session("a", 1, "A", "idle", json!({}))));
    assert!(asked(&pump(&mut ui, &mut app), Api::Webb));
}

#[test]
fn a_machine_coming_back_looks_again_while_there_is_no_chat() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    status(&mut ui, &mut app, json!({"configured": true, "online": false}));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Changed);
    assert!(asked(&pump(&mut ui, &mut app), Api::Webb));
}

#[test]
fn reconnecting_looks_again_at_webb_and_its_count() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, News::Stale);
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, Api::Webb) && asked(&requests, Api::WebbUnread), "{requests:?}");
}

// What the chat hides: section 3.3, in the window.

#[test]
fn the_chat_hides_what_settings_says_from_its_first_page_with_no_row_to_say_it_is_webbs() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    running(&mut ui, &mut app);
    let requests = pump(&mut ui, &mut app);
    let display_at = requests.iter().position(|r| *r == Request::Api(Api::WebbDisplay)).expect("it asks what to show");
    let open_at = requests.iter().position(|r| *r == Request::Open(THREAD.into())).expect("it opens");
    assert!(display_at < open_at, "the answer comes first, so nothing shows that shouldn't: {requests:?}");
    let shown = WebbDisplay::parse(&json!({"internal": true, "categories": {"thinking": false}}));
    app.news(&mut ui, News::Answer(Answer::WebbDisplay(shown)));
    let thought = item(json!({"id": "r", "ord": 2, "seq": 2, "kind": "reasoning", "status": "completed", "text": "Thought it over"}));
    app.news(&mut ui, page_of(THREAD, vec![agent("a", 1, "A reply"), thought]));
    pump(&mut ui, &mut app);
    assert!(says(&mut ui, "A reply"));
    assert!(!says(&mut ui, "Thought it over") && !says(&mut ui, "Thinking"));
}

#[test]
fn the_item_a_link_named_shows_whatever_settings_says() {
    let (mut ui, mut app) = opened();
    let shown = WebbDisplay::parse(&json!({"internal": false}));
    app.news(&mut ui, News::Answer(Answer::WebbDisplay(shown)));
    app.go(&mut ui, Route::Webb(Some("r".into())));
    running(&mut ui, &mut app);
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::OpenAt { session: THREAD.into(), item: "r".into() }), "{requests:?}");
    let thought = item(json!({"id": "r", "ord": 2, "seq": 2, "kind": "reasoning", "status": "completed", "text": "Thought it over"}));
    let other = item(json!({"id": "t", "ord": 3, "seq": 3, "kind": "reasoning", "status": "completed", "text": "Something else"}));
    app.news(&mut ui, page_of(THREAD, vec![thought, other]));
    pump(&mut ui, &mut app);
    assert!(says(&mut ui, "Thinking"), "{}", transcript_text(&mut ui));
    assert!(!says(&mut ui, "Something else"));
}

#[test]
fn a_change_of_settings_shows_at_once_and_reading_does_not_ask() {
    let (mut ui, mut app) = chat();
    app.news(&mut ui, page_of(THREAD, vec![tool("t", 1, "completed")]));
    pump(&mut ui, &mut app);
    assert!(says(&mut ui, "run t"));
    app.news(&mut ui, News::Settings("webb-read".into()));
    assert!(!asked(&pump(&mut ui, &mut app), Api::WebbDisplay));
    app.news(&mut ui, News::Settings("webb-display".into()));
    assert!(asked(&pump(&mut ui, &mut app), Api::WebbDisplay));
    app.news(&mut ui, News::Answer(Answer::WebbDisplay(WebbDisplay::parse(&json!({"internal": false})))));
    pump(&mut ui, &mut app);
    assert!(!says(&mut ui, "run t"));
}

#[test]
fn a_scouts_thread_is_not_webbs_and_hides_nothing() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, News::Answer(Answer::WebbDisplay(WebbDisplay::parse(&json!({"internal": false})))));
    app.go(&mut ui, Route::Scouts(None));
    status(&mut ui, &mut app, json!({"configured": true, "online": true, "session": THREAD, "scouts": [{"id": "s1", "name": "builds", "state": "idle"}]}));
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Scouts(Some("builds".into())));
    pump(&mut ui, &mut app);
    app.news(&mut ui, page_of("s1", vec![tool("t", 1, "completed")]));
    pump(&mut ui, &mut app);
    assert!(says(&mut ui, "run t"));
}

// Where a link to Webb's session goes.

#[test]
fn a_link_to_webbs_session_opens_the_webb_tab_and_keeps_its_item() {
    let (mut ui, mut app) = opened();
    running(&mut ui, &mut app);
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Task { id: THREAD.into(), item: Some("i".into()) });
    assert_eq!(app.route(), &Route::Webb(Some("i".into())));
}

#[test]
fn another_tasks_link_stays_a_task() {
    let (mut ui, mut app) = opened();
    running(&mut ui, &mut app);
    app.open_task(&mut ui, "other");
    assert_eq!(app.route(), &Route::task("other"));
}

#[test]
fn when_it_turns_out_later_the_task_on_show_moves_to_the_webb_tab_and_back_does_not_return_to_it() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Tasks);
    app.open_task(&mut ui, THREAD);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task(THREAD), "it doesn't wait to find out");
    running(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Webb(None));
    pump(&mut ui, &mut app);
    app.handle(&mut ui, Event::UnhandledKey { key: Key::Left, mods: Mods(Mods::ALT) });
    assert_eq!(app.route(), &Route::Tasks);
}

#[test]
fn with_no_answer_a_link_stays_a_task() {
    let (mut ui, mut app) = opened();
    app.open_task(&mut ui, THREAD);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::Webb, status: None, why: "timed out".into() });
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task(THREAD));
}

// The badge and when reading happens: section 3.4, in the window.

#[test]
fn the_badge_shows_the_servers_count_and_is_gone_at_zero() {
    let (mut ui, mut app) = opened();
    assert_eq!(app.webb_unread(), 0);
    app.news(&mut ui, News::Stale);
    pump(&mut ui, &mut app);
    app.news(&mut ui, unread(3, 7));
    pump(&mut ui, &mut app);
    assert_eq!(app.webb_unread(), 3);
    assert_eq!(sidebar_badge(&mut ui, &app), Some(3));
    app.news(&mut ui, News::Settings("webb-read".into()));
    pump(&mut ui, &mut app);
    app.news(&mut ui, unread(0, 7));
    pump(&mut ui, &mut app);
    assert_eq!(sidebar_badge(&mut ui, &app), None);
}

#[test]
fn a_ready_chat_in_front_of_the_user_reads_exactly_what_the_server_said() {
    let (mut ui, mut app) = chat();
    app.news(&mut ui, unread(3, 7));
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, Api::WebbRead { session: THREAD.into(), up_to: 7 }), "{requests:?}");
    assert_eq!(app.webb_unread(), 0);
}

#[test]
fn a_chat_still_loading_reads_nothing() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, News::Stale);
    pump(&mut ui, &mut app);
    app.news(&mut ui, unread(3, 7));
    app.go(&mut ui, Route::Webb(None));
    running(&mut ui, &mut app);
    let requests = pump(&mut ui, &mut app);
    assert!(!requests.iter().any(|r| matches!(r, Request::Api(Api::WebbRead { .. }))), "{requests:?}");
    assert_eq!(app.webb_unread(), 3);
}

#[test]
fn a_chat_in_a_window_without_focus_reads_nothing() {
    let (mut ui, mut app) = chat();
    app.news(&mut ui, unread(0, 7));
    pump(&mut ui, &mut app);
    app.handle(&mut ui, Event::WindowFocus(false));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Settings("webb-read".into()));
    pump(&mut ui, &mut app);
    app.news(&mut ui, unread(2, 9));
    let requests = pump(&mut ui, &mut app);
    assert!(!requests.iter().any(|r| matches!(r, Request::Api(Api::WebbRead { .. }))), "{requests:?}");
    assert_eq!(app.webb_unread(), 2);
    app.handle(&mut ui, Event::WindowFocus(true));
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, Api::WebbUnread), "coming back looks again: {requests:?}");
    app.news(&mut ui, unread(2, 9));
    assert!(asked(&pump(&mut ui, &mut app), Api::WebbRead { session: THREAD.into(), up_to: 9 }));
}

#[test]
fn notes_scouts_and_a_chat_left_behind_read_nothing() {
    let (mut ui, mut app) = chat();
    app.news(&mut ui, unread(0, 7));
    pump(&mut ui, &mut app);
    for route in [Route::Notes(None), Route::Scouts(None), Route::Tasks] {
        app.go(&mut ui, route.clone());
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::Settings("webb-read".into()));
        pump(&mut ui, &mut app);
        app.news(&mut ui, unread(2, 9));
        let requests = pump(&mut ui, &mut app);
        assert!(!requests.iter().any(|r| matches!(r, Request::Api(Api::WebbRead { .. }))), "{route:?}: {requests:?}");
        assert_eq!(app.webb_unread(), 2, "{route:?}");
    }
}

// Notes: section 3.5.

fn notes_open() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Notes(None));
    assert!(asked(&pump(&mut ui, &mut app), Api::Notes));
    (ui, app)
}
fn notes_list(ui: &mut Ui<Headless>, app: &mut App, list: Vec<Note>) {
    app.news(ui, News::Answer(Answer::Notes(list)));
    pump(ui, app);
}
fn a_note(ui: &mut Ui<Headless>, app: &mut App) {
    notes_list(ui, app, vec![note("a.md", 3, None), note("follow-ups/b.md", 1, None)]);
    let requests = choose(ui, app, "a.md");
    assert!(asked(&requests, Api::Note("a.md".into())), "{requests:?}");
    app.news(ui, News::Answer(Answer::Note(note("a.md", 3, Some("# Heading\n\nSome **words**")))));
    pump(ui, app);
}
fn page_text(ui: &mut Ui<Headless>) -> String {
    transcript_like(ui, |info| info.value.contains("Some words") || info.value.contains("words"))
}
fn transcript_like(ui: &mut Ui<Headless>, wanted: impl Fn(&oscar_ui::Info) -> bool) -> String {
    ui.frame().unwrap();
    ui.describe().into_iter().find(|i| i.role == Role::Document && i.shown && wanted(i)).map_or(String::new(), |info| info.value.chars().filter(|c| !matches!(c, '\u{2068}' | '\u{2069}')).collect())
}

#[test]
fn notes_list_their_path_author_and_time() {
    let (mut ui, mut app) = notes_open();
    notes_list(&mut ui, &mut app, vec![note("a.md", 3, None), Note { updated_by: "you".into(), ..note("b.md", 1, None) }, Note { updated_by: "builds".into(), ..note("c.md", 1, None) }]);
    assert_eq!(rows(&mut ui), ["a.md", "b.md", "c.md"]);
    assert_eq!([detail(&ui, &app, 0), detail(&ui, &app, 1), detail(&ui, &app, 2)], ["Webb", "You", "builds"]);
}

#[test]
fn no_notes_says_so() {
    let (mut ui, mut app) = notes_open();
    notes_list(&mut ui, &mut app, vec![]);
    assert_eq!(rows(&mut ui), ["No notes yet."]);
}

#[test]
fn a_filter_narrows_notes_and_says_so_if_nothing_is_left() {
    let (mut ui, mut app) = notes_open();
    notes_list(&mut ui, &mut app, vec![note("a.md", 1, None), note("follow-ups/b.md", 1, None)]);
    fill(&mut ui, "Filter notes", "FOLLOW");
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["follow-ups/b.md"]);
    type_text(&mut ui, "zzz");
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["No notes match."]);
}

#[test]
fn escape_clears_a_filter() {
    let (mut ui, mut app) = notes_open();
    notes_list(&mut ui, &mut app, vec![note("a.md", 1, None), note("b.md", 1, None)]);
    fill(&mut ui, "Filter notes", "b");
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["b.md"]);
    press(&mut ui, Key::Escape);
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["a.md", "b.md"]);
}

#[test]
fn each_section_keeps_its_own_filter() {
    let (mut ui, mut app) = notes_open();
    notes_list(&mut ui, &mut app, vec![note("a.md", 1, None), note("b.md", 1, None)]);
    fill(&mut ui, "Filter notes", "b");
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Scouts(None));
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Filter notes").is_none());
    assert!(ui.find(Role::TextField, "Filter Scouts").is_some());
    app.go(&mut ui, Route::Notes(None));
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["b.md"]);
}

#[test]
fn a_note_reads_as_markdown_with_who_and_when() {
    let (mut ui, mut app) = notes_open();
    a_note(&mut ui, &mut app);
    let text = page_text(&mut ui);
    assert!(text.contains("Heading") && text.contains("Some words") && !text.contains("**"), "{text}");
    assert!(has_label(&mut ui, "a.md"));
    assert!(has_label(&mut ui, "Webb"));
    assert!(has_button(&mut ui, "Edit"));
    assert_eq!(app.route(), &Route::Notes(Some("a.md".into())));
}

#[test]
fn a_note_changed_elsewhere_reads_again_and_the_list_follows() {
    let (mut ui, mut app) = notes_open();
    a_note(&mut ui, &mut app);
    app.news(&mut ui, News::Note("a.md".into()));
    assert!(asked(&pump(&mut ui, &mut app), Api::Notes));
    app.news(&mut ui, News::Answer(Answer::Notes(vec![note("a.md", 3, None)])));
    assert!(!asked(&pump(&mut ui, &mut app), Api::Note("a.md".into())), "the same version");
    app.news(&mut ui, News::Note("a.md".into()));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Notes(vec![note("a.md", 4, None)])));
    assert!(asked(&pump(&mut ui, &mut app), Api::Note("a.md".into())));
    app.news(&mut ui, News::Answer(Answer::Note(note("a.md", 4, Some("Newer words")))));
    pump(&mut ui, &mut app);
    assert!(page_text(&mut ui).contains("Newer words"));
    // One that's older, come late, changes nothing.
    app.news(&mut ui, News::Answer(Answer::Note(note("a.md", 3, Some("Older words")))));
    pump(&mut ui, &mut app);
    assert!(page_text(&mut ui).contains("Newer words"));
}

fn edit(ui: &mut Ui<Headless>, app: &mut App) {
    click(ui, "Edit");
    pump(ui, app);
}

#[test]
fn editing_saves_with_the_version_it_began_from_and_goes_back_to_reading() {
    let (mut ui, mut app) = notes_open();
    a_note(&mut ui, &mut app);
    edit(&mut ui, &mut app);
    assert!(has_button(&mut ui, "Save") && has_button(&mut ui, "Cancel") && !has_button(&mut ui, "Edit"));
    let field = ui.find(Role::TextField, "Note text").unwrap();
    assert_eq!(field.value, "# Heading\n\nSome **words**");
    type_text(&mut ui, " more");
    pump(&mut ui, &mut app);
    click(&mut ui, "Save");
    let requests = pump(&mut ui, &mut app);
    let content = "# Heading\n\nSome **words** more".to_string();
    assert!(asked(&requests, Api::WriteNote { path: "a.md".into(), content: content.clone(), version: 3 }), "{requests:?}");
    app.news(&mut ui, News::Answer(Answer::NoteSaved(note("a.md", 4, Some(&content)))));
    pump(&mut ui, &mut app);
    assert!(has_button(&mut ui, "Edit") && !has_button(&mut ui, "Save"));
    assert!(page_text(&mut ui).contains("Some words more"));
}

#[test]
fn a_save_that_fails_keeps_the_draft_and_says_why() {
    let (mut ui, mut app) = notes_open();
    a_note(&mut ui, &mut app);
    edit(&mut ui, &mut app);
    type_text(&mut ui, " mine");
    pump(&mut ui, &mut app);
    click(&mut ui, "Save");
    pump(&mut ui, &mut app);
    let content = "# Heading\n\nSome **words** mine".to_string();
    let why = "a.md is at version 5, not 3: read it again and merge your change.";
    app.news(&mut ui, News::ApiFailed { call: Api::WriteNote { path: "a.md".into(), content: content.clone(), version: 3 }, status: Some(400), why: why.into() });
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, why));
    assert_eq!(ui.find(Role::TextField, "Note text").unwrap().value, content);
    assert!(has_button(&mut ui, "Save"));
}

#[test]
fn a_live_version_change_does_not_replace_a_draft() {
    let (mut ui, mut app) = notes_open();
    a_note(&mut ui, &mut app);
    edit(&mut ui, &mut app);
    type_text(&mut ui, " mine");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Note("a.md".into()));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Notes(vec![note("a.md", 9, None)])));
    assert!(!asked(&pump(&mut ui, &mut app), Api::Note("a.md".into())));
    app.news(&mut ui, News::Answer(Answer::Note(note("a.md", 9, Some("Theirs")))));
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Note text").unwrap().value.ends_with(" mine"));
}

#[test]
fn cancel_drops_the_draft_and_reads_the_note_again() {
    let (mut ui, mut app) = notes_open();
    a_note(&mut ui, &mut app);
    edit(&mut ui, &mut app);
    type_text(&mut ui, " mine");
    pump(&mut ui, &mut app);
    click(&mut ui, "Cancel");
    assert!(asked(&pump(&mut ui, &mut app), Api::Note("a.md".into())));
    assert!(has_button(&mut ui, "Edit"));
    edit(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Note text").unwrap().value, "# Heading\n\nSome **words**");
}

#[test]
fn a_draft_survives_going_elsewhere_and_coming_back() {
    let (mut ui, mut app) = notes_open();
    a_note(&mut ui, &mut app);
    edit(&mut ui, &mut app);
    type_text(&mut ui, " mine");
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Notes(Some("follow-ups/b.md".into())));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Note(note("follow-ups/b.md", 1, Some("B")))));
    pump(&mut ui, &mut app);
    assert!(has_button(&mut ui, "Edit"), "another note has no draft");
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Notes(Some("a.md".into())));
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Note text").unwrap().value.ends_with(" mine"));
}

#[derive(Clone, Default)]
struct MemoryDisk(Rc<RefCell<HashMap<String, Vec<u8>>>>);
impl Disk for MemoryDisk {
    fn read(&mut self, name: &str, _limit: usize) -> Option<Vec<u8>> {
        self.0.borrow().get(name).cloned()
    }
    fn write(&mut self, name: &str, bytes: Vec<u8>) {
        self.0.borrow_mut().insert(name.to_string(), bytes);
    }
}

#[test]
fn a_draft_survives_a_restart_with_the_version_it_began_from() {
    let disk = MemoryDisk::default();
    {
        let (mut ui, mut app) = opened();
        app.attach_store(&mut ui, Store::open(Box::new(disk.clone())));
        app.go(&mut ui, Route::Notes(None));
        pump(&mut ui, &mut app);
        a_note(&mut ui, &mut app);
        edit(&mut ui, &mut app);
        type_text(&mut ui, " mine");
        pump(&mut ui, &mut app);
        app.finish();
    }
    let (mut ui, mut app) = opened();
    app.attach_store(&mut ui, Store::open(Box::new(disk)));
    app.go(&mut ui, Route::Notes(Some("a.md".into())));
    pump(&mut ui, &mut app);
    let field = ui.find(Role::TextField, "Note text").expect("it comes back as a draft");
    assert!(field.value.ends_with(" mine"), "{}", field.value);
    click(&mut ui, "Save");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.iter().any(|r| matches!(r, Request::Api(Api::WriteNote { version: 3, .. }))), "{requests:?}");
}

#[test]
fn a_new_note_asks_for_a_path_and_opens_what_it_made() {
    let (mut ui, mut app) = notes_open();
    notes_list(&mut ui, &mut app, vec![]);
    click(&mut ui, "New note");
    pump(&mut ui, &mut app);
    {
        let dialog = ui.dialog_window().expect("a dialog");
        dialog.type_text("project.md");
        let create = dialog.find(Role::Button, "Create").expect("Create");
        dialog.invoke(create.id, Action::Activate);
    }
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, Api::WriteNote { path: "project.md".into(), content: String::new(), version: 0 }), "{requests:?}");
    assert!(ui.dialog_window().is_none());
    app.news(&mut ui, News::Answer(Answer::NoteSaved(note("project.md", 1, Some("")))));
    let requests = pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Notes(Some("project.md".into())));
    assert!(asked(&requests, Api::Note("project.md".into())), "{requests:?}");
    assert_eq!(rows(&mut ui), ["project.md"]);
}

#[test]
fn a_new_note_needs_a_path() {
    let (mut ui, mut app) = notes_open();
    click(&mut ui, "New note");
    pump(&mut ui, &mut app);
    {
        let dialog = ui.dialog_window().expect("a dialog");
        let create = dialog.find(Role::Button, "Create").expect("Create");
        dialog.invoke(create.id, Action::Activate);
    }
    let requests = pump(&mut ui, &mut app);
    assert!(!requests.iter().any(|r| matches!(r, Request::Api(Api::WriteNote { .. }))), "{requests:?}");
    assert!(ui.dialog_window().is_some(), "it stays open");
    let dialog = ui.dialog_window().unwrap();
    let cancel = dialog.find(Role::Button, "Cancel").expect("Cancel");
    dialog.invoke(cancel.id, Action::Activate);
    assert!(!pump(&mut ui, &mut app).iter().any(|r| matches!(r, Request::Api(Api::WriteNote { .. }))));
    assert!(ui.dialog_window().is_none());
}

#[test]
fn a_new_notes_failure_says_why() {
    let (mut ui, mut app) = notes_open();
    let why = "\"\" isn't a note path like about-you.md or follow-ups/deploy.md.";
    app.news(&mut ui, News::ApiFailed { call: Api::WriteNote { path: "../x".into(), content: String::new(), version: 0 }, status: Some(400), why: why.into() });
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, why));
}

#[test]
fn a_note_that_isnt_there_says_so_and_is_forgotten() {
    let (mut ui, mut app) = notes_open();
    notes_list(&mut ui, &mut app, vec![note("a.md", 3, None)]);
    choose(&mut ui, &mut app, "a.md");
    app.news(&mut ui, News::Answer(Answer::NoteGone("a.md".into())));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Notes(None));
    assert!(has_label(&mut ui, "No note a.md."));
}

#[test]
fn a_note_deleted_while_being_read_stays_to_read() {
    let (mut ui, mut app) = notes_open();
    a_note(&mut ui, &mut app);
    notes_list(&mut ui, &mut app, vec![note("b.md", 1, None)]);
    app.news(&mut ui, News::Answer(Answer::NoteGone("a.md".into())));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Notes(Some("a.md".into())), "the page stays");
    assert!(page_text(&mut ui).contains("Some words"), "{}", page_text(&mut ui));
    assert!(has_label(&mut ui, "This note was deleted. Saving makes it again."));
}

#[test]
fn a_note_deleted_while_being_edited_keeps_the_words_and_the_keyboard() {
    let (mut ui, mut app) = notes_open();
    a_note(&mut ui, &mut app);
    click(&mut ui, "Edit");
    pump(&mut ui, &mut app);
    let editor = ui.find(Role::TextField, "Note text").unwrap().id;
    ui.focus(editor);
    type_text(&mut ui, " and more");
    pump(&mut ui, &mut app);
    let typed = ui.find(Role::TextField, "Note text").unwrap().value;
    notes_list(&mut ui, &mut app, vec![note("b.md", 1, None)]);
    app.news(&mut ui, News::Answer(Answer::NoteGone("a.md".into())));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Notes(Some("a.md".into())), "the page stays");
    assert_eq!(ui.find(Role::TextField, "Note text").unwrap().value, typed);
    assert_eq!(ui.describe().into_iter().find(|info| info.focused).map(|info| info.id), Some(editor));
    assert!(has_label(&mut ui, "This note was deleted. Saving makes it again."));
    click(&mut ui, "Save");
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, Api::WriteNote { path: "a.md".into(), content: typed, version: 0 }), "it makes it again: {requests:?}");
}

#[test]
fn a_note_deleted_while_being_read_can_be_made_again() {
    let (mut ui, mut app) = notes_open();
    a_note(&mut ui, &mut app);
    notes_list(&mut ui, &mut app, vec![]);
    app.news(&mut ui, News::Answer(Answer::NoteGone("a.md".into())));
    pump(&mut ui, &mut app);
    click(&mut ui, "Edit");
    pump(&mut ui, &mut app);
    click(&mut ui, "Save");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.iter().any(|request| matches!(request, Request::Api(Api::WriteNote { version: 0, .. }))), "{requests:?}");
}

#[test]
fn a_note_not_in_the_list_is_asked_after_as_it_may_have_gone() {
    let (mut ui, mut app) = notes_open();
    a_note(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Notes(vec![note("b.md", 1, None)])));
    assert!(asked(&pump(&mut ui, &mut app), Api::Note("a.md".into())));
}

#[test]
fn coming_back_to_a_note_goes_by_the_list_to_see_if_it_has_changed() {
    let (mut ui, mut app) = notes_open();
    a_note(&mut ui, &mut app);
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Note("a.md".into()));
    assert!(!asked(&pump(&mut ui, &mut app), Api::Notes), "not while something else is on show");
    app.go(&mut ui, Route::Notes(Some("a.md".into())));
    assert!(asked(&pump(&mut ui, &mut app), Api::Notes));
    app.news(&mut ui, News::Answer(Answer::Notes(vec![note("a.md", 4, None)])));
    assert!(asked(&pump(&mut ui, &mut app), Api::Note("a.md".into())));
}

#[test]
fn a_long_note_is_not_cut_short() {
    let (mut ui, mut app) = notes_open();
    notes_list(&mut ui, &mut app, vec![note("a.md", 1, None)]);
    choose(&mut ui, &mut app, "a.md");
    let content = format!("{}\n\nThe very end", "A paragraph of words.\n\n".repeat(2000));
    assert!(content.len() > 40_000);
    app.news(&mut ui, News::Answer(Answer::Note(note("a.md", 1, Some(&content)))));
    pump(&mut ui, &mut app);
    assert!(page_text(&mut ui).contains("The very end"));
}

#[test]
fn a_notes_answer_says_so_when_there_is_none() {
    let call = Api::Note("gone.md".into());
    assert_eq!(call.answer(&json!({"note": null})), Some(Answer::NoteGone("gone.md".into())));
    let saved = Api::WriteNote { path: "a.md".into(), content: "x".into(), version: 0 };
    let value = json!({"note": {"path": "a.md", "version": 1, "updatedAt": 2, "updatedBy": "you", "content": "x"}});
    assert!(matches!(saved.answer(&value), Some(Answer::NoteSaved(note)) if note.version == 1));
}

// Scouts: section 3.6.

fn scouts_open(scouts: Value) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Scouts(None));
    status(&mut ui, &mut app, json!({"configured": true, "online": true, "session": THREAD, "scouts": scouts}));
    (ui, app)
}
fn builds() -> Value {
    json!({"id": "s1", "name": "builds", "title": "Nightly builds", "machineName": "bench", "state": "idle", "everyMinutes": 30, "lastActivityAt": CLOCK_NOW - 3_600_000})
}
fn scout_row(id: &str, number: i64, state: &str, fields: Value) -> Session {
    Session::parse(&session(id, number, "Task's title", state, fields)).unwrap()
}

#[test]
fn scouts_ask_for_each_task_and_show_it_with_their_schedule() {
    let (mut ui, mut app) = scouts_open(json!([builds(), {"id": "s2", "name": "mail", "state": "running", "everyMinutes": 120}]));
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, Api::Session("s1".into())) && asked(&requests, Api::Session("s2".into())), "{requests:?}");
    app.news(&mut ui, News::Answer(Answer::Session(scout_row("s1", 12, "idle", json!({"cwd": "/w/x", "machineName": "bench"})))));
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["#12 Nightly builds", "mail"]);
    assert_eq!(detail(&ui, &app, 0), "bench · Claude · /w/x · every 30 min");
    assert_eq!(detail(&ui, &app, 1), "running · every 2 h");
}

#[test]
fn a_scouts_task_is_asked_for_once_and_again_after_a_reconnection() {
    let (mut ui, mut app) = scouts_open(json!([builds()]));
    pump(&mut ui, &mut app);
    status(&mut ui, &mut app, json!({"configured": true, "online": true, "session": THREAD, "scouts": [builds()]}));
    assert!(!asked(&pump(&mut ui, &mut app), Api::Session("s1".into())));
    app.news(&mut ui, News::Stale);
    assert!(asked(&pump(&mut ui, &mut app), Api::Webb));
    status(&mut ui, &mut app, json!({"configured": true, "online": true, "session": THREAD, "scouts": [builds()]}));
    assert!(asked(&pump(&mut ui, &mut app), Api::Session("s1".into())));
}

#[test]
fn scouts_tasks_are_asked_for_only_while_scouts_are_on_show() {
    let (mut ui, mut app) = opened();
    status(&mut ui, &mut app, json!({"configured": true, "online": true, "session": THREAD, "scouts": [builds()]}));
    assert!(!asked(&pump(&mut ui, &mut app), Api::Session("s1".into())));
    app.go(&mut ui, Route::Scouts(None));
    assert!(asked(&pump(&mut ui, &mut app), Api::Webb));
    status(&mut ui, &mut app, json!({"configured": true, "online": true, "session": THREAD, "scouts": [builds()]}));
    assert!(asked(&pump(&mut ui, &mut app), Api::Session("s1".into())));
}

#[test]
fn a_scout_whose_task_can_not_be_had_still_shows_from_what_is_known() {
    let (mut ui, mut app) = scouts_open(json!([builds()]));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::Session("s1".into()), status: Some(404), why: "gone".into() });
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["Nightly builds"]);
    assert_eq!(detail(&ui, &app, 0), "idle · bench · every 30 min");
}

#[test]
fn a_paused_scout_says_paused_whatever_its_task_is_doing() {
    let mut paused = builds();
    paused["paused"] = json!(true);
    let (mut ui, mut app) = scouts_open(json!([paused]));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Session(scout_row("s1", 12, "running", json!({"activity": "thinking"})))));
    pump(&mut ui, &mut app);
    assert!(detail(&ui, &app, 0).starts_with("Paused"), "{}", detail(&ui, &app, 0));
}

#[test]
fn a_scouts_status_is_its_tasks_when_it_has_one() {
    let (mut ui, mut app) = scouts_open(json!([builds()]));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Session(scout_row("s1", 12, "running", json!({"activity": "thinking"})))));
    pump(&mut ui, &mut app);
    assert!(detail(&ui, &app, 0).starts_with("Thinking"), "{}", detail(&ui, &app, 0));
}

#[test]
fn a_live_event_for_a_scout_updates_it_in_place() {
    let (mut ui, mut app) = scouts_open(json!([builds()]));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Session(scout_row("s1", 14, "idle", json!({}))));
    let requests = pump(&mut ui, &mut app);
    assert!(!asked(&requests, Api::Webb), "{requests:?}");
    assert_eq!(rows(&mut ui), ["#14 Nightly builds"]);
}

#[test]
fn a_new_agent_session_looks_again_for_scouts() {
    let (mut ui, mut app) = scouts_open(json!([builds()]));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Session(scout_row("s9", 20, "idle", json!({"ext": {"agent": {"name": "new-one"}}}))));
    assert!(asked(&pump(&mut ui, &mut app), Api::Webb));
    app.news(&mut ui, News::Session(scout_row("t1", 21, "idle", json!({}))));
    let requests = pump(&mut ui, &mut app);
    assert!(!asked(&requests, Api::Webb), "an ordinary task doesn't: {requests:?}");
}

#[test]
fn a_filter_finds_scouts_by_name_title_or_number() {
    let (mut ui, mut app) = scouts_open(json!([builds(), {"id": "s2", "name": "mail", "state": "idle"}]));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Session(scout_row("s1", 12, "idle", json!({})))));
    pump(&mut ui, &mut app);
    fill(&mut ui, "Filter Scouts", "mail");
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["mail"]);
    press(&mut ui, Key::Escape);
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["#12 Nightly builds", "mail"]);
    type_text(&mut ui, "#12");
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["#12 Nightly builds"]);
    type_text(&mut ui, "9");
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["No Scouts match."]);
}

#[test]
fn no_scouts_says_so() {
    let (mut ui, mut app) = scouts_open(json!([]));
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["No Scouts yet."]);
}

#[test]
fn scouts_with_webb_not_set_up_says_that() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Scouts(None));
    status(&mut ui, &mut app, json!({"configured": false, "online": false}));
    pump(&mut ui, &mut app);
    assert_eq!(rows(&mut ui), ["Webb isn't set up on this server."]);
}

#[test]
fn opening_a_scout_shows_its_task_by_its_name_in_the_route() {
    let (mut ui, mut app) = scouts_open(json!([builds()]));
    pump(&mut ui, &mut app);
    let requests = choose(&mut ui, &mut app, "Nightly builds");
    assert_eq!(app.route(), &Route::Scouts(Some("builds".into())));
    assert!(requests.contains(&Request::Open("s1".into())), "{requests:?}");
    app.news(&mut ui, News::Answer(Answer::Session(scout_row("s1", 12, "idle", json!({})))));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "#12 Task's title"), "a Scout's task is a task, by its own name");
}

#[test]
fn a_link_to_a_scout_waits_to_hear_who_the_scouts_are() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::parse("#/webb/scouts/builds"));
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, Api::Webb), "{requests:?}");
    assert!(!requests.contains(&Request::Open("s1".into())));
    status(&mut ui, &mut app, json!({"configured": true, "online": true, "scouts": [builds()]}));
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Open("s1".into())), "{requests:?}");
}

#[test]
fn a_scout_gone_while_its_task_is_being_written_to_stays_on_the_task() {
    let (mut ui, mut app) = scouts_open(json!([builds()]));
    app.news(&mut ui, News::Answer(Answer::Session(scout_row("s1", 12, "idle", json!({"control": {"can": {"send": true}}})))));
    app.go(&mut ui, Route::Scouts(Some("builds".into())));
    pump(&mut ui, &mut app);
    let field = ui.find(Role::TextField, "Message").unwrap().id;
    ui.focus(field);
    type_text(&mut ui, "half a thought");
    pump(&mut ui, &mut app);
    status(&mut ui, &mut app, json!({"configured": true, "online": true, "session": THREAD, "scouts": []}));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("s1"), "it's still a task");
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "half a thought");
    assert_eq!(ui.describe().into_iter().find(|info| info.focused).map(|info| info.id), Some(field));
}

#[test]
fn a_scout_that_has_gone_says_so_and_its_task_stays_on_show() {
    let (mut ui, mut app) = scouts_open(json!([builds()]));
    pump(&mut ui, &mut app);
    choose(&mut ui, &mut app, "Nightly builds");
    status(&mut ui, &mut app, json!({"configured": true, "online": true, "scouts": []}));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("s1"));
    assert!(has_label(&mut ui, "No Scout builds."));
}

#[test]
fn a_link_to_no_such_scout_says_so() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::parse("#/webb/scouts/nobody"));
    status(&mut ui, &mut app, json!({"configured": true, "online": true, "scouts": []}));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Scouts(None));
    assert!(has_label(&mut ui, "No Scout nobody."));
}

#[test]
fn a_chat_and_a_scout_take_turns_on_the_one_page() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    status(&mut ui, &mut app, json!({"configured": true, "online": true, "session": THREAD, "scouts": [builds()]}));
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Scouts(Some("builds".into())));
    assert!(pump(&mut ui, &mut app).contains(&Request::Open("s1".into())));
    app.go(&mut ui, Route::Webb(None));
    assert!(pump(&mut ui, &mut app).contains(&Request::Open(THREAD.into())), "back to the chat");
    assert_eq!(app.route(), &Route::Webb(None));
}

// The keyboard's find: section 3.2.

#[test]
fn the_chat_keeps_the_keyboards_find_wherever_the_keyboard_is() {
    let (mut ui, mut app) = chat();
    let sidebar = app.sidebar();
    ui.focus(sidebar);
    app.handle(&mut ui, Event::UnhandledKey { key: Key::Character('f'), mods: Mods(Mods::CTRL) });
    pump(&mut ui, &mut app);
    ui.frame().unwrap();
    assert!(ui.describe().iter().any(|info| info.role == Role::TextField && info.focused && info.name != "Message"), "{}", ui.summary());
}

// How it looks. Each scene goes to target/webb-shots to be read, in each language the toolkit tries things out in.

fn opened_in(locale: &str) -> (Ui<Headless>, App) {
    let mut text = harness::text();
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for font in ["fonts/NotoSansArabic-Regular.ttf", "fonts/NotoSansHebrew-Regular.ttf"] {
        text.register(Box::leak(fs::read(desktop.join(font)).unwrap().into_boxed_slice()));
    }
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: Scale::ONE, text, intl: Intl::new(&[locale]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let app = App::build(&mut ui, random);
    ui.frame().unwrap();
    (ui, app)
}
fn write_png(ui: &Ui<Headless>, name: &str) {
    let canvas = ui.canvas();
    let (width, height) = (canvas.width(), canvas.height());
    let bytes: Vec<u8> = canvas.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("target/webb-shots");
    fs::create_dir_all(&directory).unwrap();
    let file = fs::File::create(directory.join(format!("{name}.png"))).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
}
fn shot(ui: &mut Ui<Headless>, app: &mut App, locale: &str, name: &str) {
    pump(ui, app);
    ui.frame().unwrap();
    write_png(ui, &format!("{name}-{locale}"));
}

#[test]
fn every_scene_draws_in_each_language() {
    for locale in ["en", "en-XA", "ar-XB"] {
        // Not started.
        let (mut ui, mut app) = opened_in(locale);
        app.set_clock(clock_now);
        app.go(&mut ui, Route::Webb(None));
        status(&mut ui, &mut app, json!({"configured": true, "online": true}));
        shot(&mut ui, &mut app, locale, "1-ready");
        status(&mut ui, &mut app, json!({"configured": true, "online": false}));
        shot(&mut ui, &mut app, locale, "2-offline");

        // The chat, with a bit of everything it's mostly made of.
        let thread = vec![
            user("u1", 1, "Is the deploy finished?"),
            webb3_tool("t1", "read_task", "completed", json!({"task": "9"}), json!({"task": {"number": 9, "title": "Deploy the site"}, "turns": [{}, {}]})),
            webb3_tool("t2", "spawn_agent", "completed", json!({"prompt": "Check the deploy logs\nand report back.", "machine": "bench", "harness": "claude"}), json!({"task": {"id": "t9", "number": 41, "title": "Check the deploy logs", "agent": "bench-claude", "project": "site"}})),
            webb3_tool("t3", "send_message", "completed", json!({"task": "41", "message": "Look at the last hour first. Then the rest."}), json!({"task": "t9", "number": 41, "title": "Check the deploy logs", "agent": "bench-claude"})),
            agent("a1", 5, "It finished at **14:02**. Nothing failed."),
            webb3_tool("t4", "message_user", "completed", json!({"text": "The deploy finished."}), json!({"status": "sent", "item": {"id": "i1", "kind": "message", "state": "open", "text": "The deploy finished."}})),
        ];
        app.news(&mut ui, live(webb_row(THREAD)));
        running(&mut ui, &mut app);
        pump(&mut ui, &mut app);
        app.news(&mut ui, page_of(THREAD, thread));
        shot(&mut ui, &mut app, locale, "3-chat");

        // Notes.
        let notes = vec![
            Note { updated_at: clock_now() - 300_000, ..note("about-you.md", 3, None) },
            Note { updated_by: "you".into(), updated_at: clock_now() - 7_200_000, ..note("follow-ups/deploy.md", 1, None) },
            Note { updated_by: "builds".into(), updated_at: clock_now() - 259_200_000, ..note("project-notes.md", 8, None) },
        ];
        app.go(&mut ui, Route::Notes(None));
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::Answer(Answer::Notes(notes)));
        shot(&mut ui, &mut app, locale, "4-notes");
        app.go(&mut ui, Route::Notes(Some("about-you.md".into())));
        pump(&mut ui, &mut app);
        let content = "# About you\n\nLikes plain words. Quiet after **22:00**.\n\n- Mornings are for reading\n- Prefers `git` over the web";
        app.news(&mut ui, News::Answer(Answer::Note(Note { updated_at: clock_now() - 300_000, ..note("about-you.md", 3, Some(content)) })));
        shot(&mut ui, &mut app, locale, "5-note");
        click(&mut ui, &word(locale, m::notes_edit()));
        shot(&mut ui, &mut app, locale, "6-note-edit");
        fill(&mut ui, &word(locale, m::notes_filter()), "zzz");
        shot(&mut ui, &mut app, locale, "7-notes-none");
        click(&mut ui, &word(locale, m::notes_new()));
        pump(&mut ui, &mut app);
        ui.dialog_window().unwrap().frame().unwrap();
        write_png(ui.dialog_window().unwrap(), &format!("8-new-note-{locale}"));
        let cancel = ui.dialog_window().unwrap().describe().into_iter().find(|i| i.role == Role::Button && i.name != word(locale, m::notes_create())).unwrap();
        ui.dialog_window().unwrap().invoke(cancel.id, Action::Activate);
        pump(&mut ui, &mut app);

        // Scouts.
        app.go(&mut ui, Route::Scouts(None));
        let mut paused = builds();
        paused["id"] = json!("s3");
        paused["name"] = json!("mail");
        paused["title"] = json!("Unread mail");
        paused["paused"] = json!(true);
        status(&mut ui, &mut app, json!({"configured": true, "online": true, "session": THREAD, "scouts": [builds(), paused, {"id": "s4", "name": "certs", "state": "running", "everyMinutes": 120, "machineDisplayName": "Bench"}]}));
        app.news(&mut ui, News::Answer(Answer::Session(scout_row("s1", 12, "running", json!({"activity": "thinking", "cwd": "/home/tom/site", "machineDisplayName": "Bench", "machineColor": "blue", "reviewed": false, "lastActivityAt": clock_now() - 60_000})))));
        shot(&mut ui, &mut app, locale, "9-scouts");
        drop((ui, app));
    }
}

/// What the window calls something in this language.
fn word(locale: &str, message: oscar_ui::Msg) -> String {
    Intl::new(&[locale]).format(&message)
}
