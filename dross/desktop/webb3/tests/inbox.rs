//! The Inbox and To-dos, driven through semantics with a fixture for each kind of item: one test for each rule of
//! PARITY.md sections 2.6 and 2.7, and what's shown in each language, as pictures to look at.
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{Action, Event, Headless, Id, Info, Input, Item, Key, Mods, Role, Scale, Ui, UiOptions, widgets::{List, ListRow, Mark, Picture, RowKind}};
use oscar_webb3::{
    App, Disk, HEIGHT, News, Request, Store, WIDTH,
    api::{InboxItem, InboxPage, Machine, Permission, ProposalRun, Session, TodoItem, TodoList},
    endpoints::{Answer, Api, RunTarget},
    route::Route,
    rules::{self, InboxKind, Outcome, Told},
};
use serde_json::{Value, json};
use std::{cell::{Cell, RefCell}, collections::BTreeMap, fs, path::Path, rc::Rc, sync::Arc};

const NOW: i64 = 1_800_000_000_000;

fn text() -> TextSystem {
    let mut system = TextSystem::new(1 << 20);
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for font in ["fonts/NotoSans-Regular.ttf", "fonts/NotoSans-Bold.ttf", "fonts/NotoSans-Italic.ttf", "fonts/NotoSansMono-Regular.ttf", "fonts/NotoSansArabic-Regular.ttf"] {
        let bytes = fs::read(desktop.join(font)).unwrap();
        system.register(Box::leak(bytes.into_boxed_slice()));
    }
    system
}
fn random() -> [u8; 16] {
    use std::sync::atomic::{AtomicU8, Ordering};
    static NEXT: AtomicU8 = AtomicU8::new(1);
    [NEXT.fetch_add(1, Ordering::Relaxed); 16]
}
std::thread_local! {
    /// How far the clock has moved on, for each test on its own.
    static LATER: Cell<i64> = const { Cell::new(0) };
}
fn clock() -> i64 {
    NOW + LATER.get()
}
fn opened_in(locale: &str, width: u32, height: u32) -> (Ui<Headless>, App) {
    let options = UiOptions { width, height, scale: Scale::ONE, text: text(), intl: Intl::new(&[locale]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let mut app = App::build(&mut ui, random);
    app.set_clock(clock);
    ui.frame().unwrap();
    (ui, app)
}
fn opened() -> (Ui<Headless>, App) {
    opened_in("en", WIDTH, HEIGHT)
}
fn pump(ui: &mut Ui<Headless>, app: &mut App) -> Vec<Request> {
    ui.frame().unwrap();
    let now = ui.backend().clock;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => break,
            event => app.handle(ui, event),
        }
    }
    ui.frame().unwrap();
    app.take_requests()
}
/// Lets this much time go by, with what the window does by itself in it.
fn wait(ui: &mut Ui<Headless>, app: &mut App, millis: u64) -> Vec<Request> {
    let until = ui.backend().clock + millis * 1_000_000;
    let mut requests = Vec::new();
    ui.frame().unwrap();
    while app.wake_at() <= until {
        ui.backend_mut().clock = app.wake_at().max(ui.backend().clock);
        app.handle(ui, Event::Timeout);
        requests.extend(pump(ui, app));
    }
    ui.backend_mut().clock = until;
    requests.extend(pump(ui, app));
    requests
}
fn lists(inbox: Vec<Value>, permissions: Vec<Value>) -> News {
    lists_with(vec![], inbox, permissions, vec![])
}
fn lists_with(sessions: Vec<Value>, inbox: Vec<Value>, permissions: Vec<Value>, machines: Vec<Value>) -> News {
    News::Lists {
        sessions: sessions.iter().filter_map(Session::parse).collect(),
        inbox: inbox.iter().filter_map(InboxItem::parse).collect(),
        permissions: permissions.iter().filter_map(Permission::parse).collect(),
        machines: machines.iter().filter_map(Machine::parse).collect(),
    }
}
/// The window in the Inbox with these, at what's first.
fn inbox_with(inbox: Vec<Value>, permissions: Vec<Value>) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(inbox, permissions));
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    (ui, app)
}
/// The window with one item open.
fn showing(item: Value) -> (Ui<Headless>, App) {
    let id = item["id"].as_str().unwrap().to_string();
    let (mut ui, mut app) = inbox_with(vec![item], vec![]);
    app.open_inbox_item(&mut ui, &id);
    pump(&mut ui, &mut app);
    (ui, app)
}
fn press(ui: &mut Ui<Headless>, key: Key) {
    ui.input(Input::press(key, Mods::default()));
}
fn press_with(ui: &mut Ui<Headless>, key: Key, mods: u8) {
    ui.input(Input::press(key, Mods(mods)));
}
fn type_text(ui: &mut Ui<Headless>, text: &str) {
    ui.type_text(text);
}
/// What's shown of a control's text, without what keeps it apart from what's around it.
fn bare(text: &str) -> String {
    text.replace(['\u{2068}', '\u{2069}'], "")
}
fn control(ui: &mut Ui<Headless>, role: Role, name: &str) -> Info {
    ui.find(role, name).unwrap_or_else(|| panic!("no {role:?} {name} in {}", ui.summary()))
}
fn click(ui: &mut Ui<Headless>, name: &str) {
    let button = control(ui, Role::Button, name);
    ui.invoke(button.id, Action::Activate);
}
/// Goes to a section by the sidebar.
fn nav(ui: &mut Ui<Headless>, name: &str) {
    ui.frame().unwrap();
    let sidebar = ui.describe().into_iter().find(|i| i.role == Role::Navigation && i.items.iter().any(|item| item.name == name)).expect(name);
    let at = sidebar.items.iter().position(|item| item.name == name).unwrap();
    ui.invoke(sidebar.id, Action::Choose(at));
}
/// The number on the Inbox's row in the sidebar.
fn inbox_count(ui: &Ui<Headless>, app: &App) -> Option<u32> {
    let sidebar = ui.get(app.sidebar()).unwrap();
    (0..sidebar.len()).filter_map(|at| sidebar.row(at)).find(|row| row.title == "Inbox").unwrap().badge
}
fn has_button(ui: &mut Ui<Headless>, name: &str) -> bool {
    ui.find(Role::Button, name).is_some_and(|button| button.shown)
}
fn has_label(ui: &mut Ui<Headless>, name: &str) -> bool {
    ui.find(Role::Label, name).is_some_and(|label| label.shown)
}
fn focused(ui: &mut Ui<Headless>) -> Option<Info> {
    ui.describe().into_iter().find(|info| info.focused)
}
fn type_into(ui: &mut Ui<Headless>, app: &mut App, name: &str, text: &str) -> Vec<Request> {
    let field = control(ui, Role::TextField, name);
    ui.focus(field.id);
    type_text(ui, text);
    pump(ui, app)
}
fn value_of(ui: &mut Ui<Headless>, name: &str) -> String {
    control(ui, Role::TextField, name).value
}
/// Picks an option of a question by what it says.
fn choose(ui: &mut Ui<Headless>, name: &str) {
    let controls = ui.describe();
    if let Some(check) = controls.iter().find(|i| i.role == Role::Checkbox && i.shown && i.name == name) {
        return ui.invoke(check.id, Action::Activate);
    }
    let group = controls.iter().find(|i| i.role == Role::RadioGroup && i.shown && i.items.iter().any(|item| item.name == name)).expect(name);
    let at = group.items.iter().position(|item| item.name == name).unwrap();
    ui.invoke(group.id, Action::Choose(at));
}
/// The text of the page's documents, as they read.
fn page_text(ui: &mut Ui<Headless>) -> String {
    ui.frame().unwrap();
    let texts: Vec<String> = ui.describe().into_iter().filter(|i| i.role == Role::Document && i.shown).map(|i| bare(&i.value)).collect();
    texts.join("\n")
}
fn shows(ui: &mut Ui<Headless>, words: &str) -> bool {
    page_text(ui).contains(words)
}
fn list_of(ui: &mut Ui<Headless>, app: &App) -> Vec<Item> {
    let list = app.list();
    ui.describe().into_iter().find(|i| i.id == list).unwrap().items
}
fn names(ui: &mut Ui<Headless>, app: &App) -> Vec<String> {
    list_of(ui, app).into_iter().map(|row| row.name).collect()
}
fn row(ui: &Ui<Headless>, list: Id<List>, key: &str) -> ListRow {
    let list = ui.get(list).unwrap();
    (0..list.len()).find(|at| list.key_of(*at) == Some(key)).and_then(|at| list.row(at)).unwrap_or_else(|| panic!("no row {key}")).clone()
}
fn details(row: &ListRow) -> Vec<String> {
    row.detail.iter().map(|line| line.text.clone()).collect()
}
fn choose_row(ui: &mut Ui<Headless>, app: &App, key: &str) {
    let rows = list_of(ui, app);
    let at = rows.iter().position(|row| row.value == key).unwrap_or_else(|| panic!("no row {key} in {rows:?}"));
    ui.invoke(app.list().into(), Action::Choose(at));
}
fn use_row(ui: &mut Ui<Headless>, app: &App, key: &str) {
    let rows = list_of(ui, app);
    let at = rows.iter().position(|row| row.value == key).unwrap_or_else(|| panic!("no row {key} in {rows:?}"));
    ui.invoke(app.list().into(), Action::ActivateRow(at));
}
fn toggle_history(ui: &mut Ui<Headless>, app: &App) {
    let rows = list_of(ui, app);
    let at = rows.iter().position(|row| row.value == "group:completed").unwrap();
    ui.invoke(app.list().into(), Action::ToggleRow(at));
}
fn only_reply(requests: Vec<Request>) -> (String, Value) {
    match requests.as_slice() {
        [Request::Reply { id, body }] => (id.clone(), body.clone()),
        other => panic!("{other:?}"),
    }
}
fn with(mut value: Value, fields: Value) -> Value {
    for (key, field) in fields.as_object().unwrap() {
        value[key] = field.clone();
    }
    value
}
fn from() -> Value {
    json!({"id": "t1", "number": 12, "title": "Ship the release", "harness": "claude", "machineName": "indite"})
}

// A fixture for each kind.
fn message() -> Value {
    json!({"id": "m", "revision": 1, "kind": "message", "state": "open", "text": "The backup finished.\n\nAll files were copied.", "createdAt": NOW - 300_000, "seenAt": 1, "from": from(), "sessionId": "t1"})
}
fn notification() -> Value {
    json!({"id": "n", "revision": 4, "kind": "message", "state": "notified", "text": "The call ended.", "createdAt": NOW - 7_200_000, "notification": {"source": "call"}, "from": from(), "sessionId": "t1"})
}
fn need() -> Value {
    json!({"id": "need", "revision": 1, "kind": "message", "state": "open", "text": "Plug in the drive, then say which port.", "needs": "Plug in the drive", "replies": ["Left port", "Right port"], "createdAt": NOW - 60_000, "seenAt": 1, "from": from(), "sessionId": "t1"})
}
fn question() -> Value {
    json!({"id": "q", "revision": 3, "kind": "question", "state": "open", "text": "Which?", "createdAt": NOW - 120_000, "seenAt": 1, "from": from(), "sessionId": "t1", "questions": [
        {"id": "one", "question": "**Which** colour?", "options": [{"label": "Red", "description": "The warm one"}, {"label": "Blue"}], "other": true},
        {"id": "many", "question": "Which days?", "multiSelect": true, "options": [{"label": "Monday", "description": "First"}, {"label": "Friday"}]},
        {"id": "why", "question": "Why?", "options": []},
    ]})
}
fn secret() -> Value {
    json!({"id": "s", "revision": 1, "kind": "question", "state": "open", "text": "Key?", "seenAt": 1, "from": from(), "sessionId": "t1", "questions": [{"id": "key", "question": "The key?", "secret": true, "options": []}]})
}
const BLOB: &str = "aa00000000000000000000000000000000000000000000000000000000000000";
const BLOB2: &str = "bb00000000000000000000000000000000000000000000000000000000000000";
const GIF: &str = "cc00000000000000000000000000000000000000000000000000000000000000";
fn pictured() -> Value {
    json!({"id": "p", "revision": 1, "kind": "question", "state": "open", "text": "Pick", "seenAt": 1, "questions": [{"id": "pick", "question": "Which layout?",
        "images": [{"blob": BLOB, "mediaType": "image/png", "alt": "All of them"}, {"blob": GIF, "mediaType": "image/gif", "alt": "Moving"}],
        "options": [{"label": "Wide", "image": {"blob": BLOB2, "mediaType": "image/jpeg", "alt": "The wide one"}}, {"label": "Tall"}]}]})
}
fn approval() -> Value {
    json!({"id": "a", "revision": 2, "kind": "approval", "state": "open", "text": "Update the scout", "createdAt": NOW - 3_600_000, "seenAt": 1, "from": from(), "sessionId": "t1",
        "held": {"tool": "update_scout", "machine": "indite", "disclosure": {"title": "Scout night", "fields": [
            {"label": "Instructions", "before": "old words", "after": "new words", "changed": true},
            {"label": "Schedule", "before": "every 30 min", "after": "every 30 min", "changed": false},
            {"label": "Model", "before": "small", "after": "large", "changed": true},
        ]}}})
}
fn proposal() -> Value {
    json!({"id": "pr", "revision": 1, "kind": "message", "state": "open", "text": "I can deploy this.", "seenAt": 1, "from": from(), "sessionId": "t1",
        "proposal": {"label": "Deploy", "prompt": "Deploy it to staging."}})
}
fn start_proposal() -> Value {
    json!({"id": "sp", "revision": 1, "kind": "message", "state": "open", "text": "Start a review?", "seenAt": 1,
        "proposal": {"label": "Start review", "prompt": "Review the patch.", "title": "Review", "start": {"machineId": "m1", "machineName": "indite", "harness": "codex", "cwd": "/work", "model": "gpt", "effort": "high"}}})
}
fn permission() -> Value {
    json!({"id": "perm", "sessionId": "t1", "tool": "Bash", "summary": "Run `npm test`", "state": "pending", "createdAt": NOW - 1_000, "options": [
        {"id": "1", "label": "Just this once", "kind": "allowOnce"}, {"id": "2", "label": "Every time", "kind": "allowAlways"}, {"id": "3", "label": "No", "kind": "deny"}]})
}
fn empty_permission() -> Value {
    json!({"id": "site", "sessionId": "t1", "tool": "Site", "summary": "example.com", "state": "pending", "options": []})
}
fn closed(id: &str, closed_at: i64) -> Value {
    json!({"id": id, "revision": 2, "kind": "question", "state": "answered", "text": "Which colour?", "answeredVia": "web", "createdAt": 1, "closedAt": closed_at, "seenAt": 1, "from": from(), "sessionId": "t1",
        "questions": [{"id": "one", "question": "Which colour?", "options": [{"label": "Red"}]}, {"id": "key", "question": "The key?", "secret": true, "options": []}],
        "answer": {"answers": {"one": ["Red"], "key": ["hunter2"]}, "note": "Thanks."}})
}
fn task(id: &str, number: i64, title: &str) -> Value {
    json!({"id": id, "number": number, "title": title, "state": "idle", "headSeq": 5, "epoch": 1, "reviewed": true, "live": true, "harness": "claude", "machineName": "m1", "createdAt": number})
}
fn closed_page(items: Vec<Value>, next: Option<&str>) -> News {
    News::Answer(Answer::ClosedInbox {
        page: InboxPage { items: items.iter().filter_map(InboxItem::parse).collect(), next: next.map(str::to_string) },
        first: true,
    })
}
fn picture() -> Arc<Picture> {
    Arc::new(Picture::new(4, 2, vec![0xff0000; 8]).unwrap())
}
fn asked(requests: &[Request], call: &Api) -> bool {
    requests.iter().any(|request| matches!(request, Request::Api(api) if api == call))
}

// What a row says.

#[test]
fn needs_you_lists_items_then_permissions_with_how_many() {
    let (mut ui, app) = inbox_with(vec![message(), question()], vec![permission()]);
    let rows = list_of(&mut ui, &app);
    let keys: Vec<&str> = rows.iter().map(|row| row.value.as_str()).collect();
    assert_eq!(keys, ["group:needs", "i:m", "i:q", "p:perm", "group:completed"]);
    assert_eq!(rows[0].role, Role::Heading);
    assert_eq!(rows[0].name, "Needs you");
    assert_eq!(bare(&row(&ui, app.list(), "group:needs").trailing), "3");
}

#[test]
fn with_nothing_waiting_it_says_so_with_no_heading() {
    let (mut ui, app) = inbox_with(vec![], vec![]);
    assert_eq!(names(&mut ui, &app), ["Nothing waiting.", "History"]);
    assert_eq!(list_of(&mut ui, &app)[1].role, Role::Disclosure);
}

#[test]
fn a_row_leads_with_what_it_is_about_then_who_and_how_long_ago() {
    let (ui, app) = inbox_with(vec![message(), question(), approval()], vec![permission()]);
    let list = app.list();
    let shown = row(&ui, list, "i:m");
    assert_eq!(shown.title, "The backup finished.");
    assert_eq!(details(&shown), ["#12 Ship the release · Message", "All files were copied."]);
    assert_eq!(bare(&shown.trailing), "5m");
    assert_eq!(row(&ui, list, "i:q").title, "Which colour?", "a question's own words");
    assert_eq!(details(&row(&ui, list, "i:q"))[0], "#12 Ship the release · Question");
    assert_eq!(row(&ui, list, "i:a").title, "Update the scout");
    assert_eq!(details(&row(&ui, list, "i:a"))[0], "#12 Ship the release · Approval");
    assert_eq!(row(&ui, list, "p:perm").title, "Run npm test");
    assert_eq!(details(&row(&ui, list, "p:perm"))[0], "A task · Approval");
}

#[test]
fn a_row_from_nobody_says_webb3() {
    let item = json!({"id": "x", "kind": "message", "state": "open", "text": "Hello", "seenAt": 1});
    let (ui, app) = inbox_with(vec![item], vec![]);
    assert_eq!(details(&row(&ui, app.list(), "i:x"))[0], "webb3 · Message");
}

#[test]
fn a_permission_row_names_its_task_once_that_is_known() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists_with(vec![task("t1", 7, "Deploy")], vec![], vec![permission()], vec![]));
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    assert_eq!(details(&row(&ui, app.list(), "p:perm"))[0], "#7 Deploy · Approval");
}

#[test]
fn what_is_unseen_has_a_dot_and_what_is_seen_does_not() {
    let unseen = with(message(), json!({"id": "new", "seenAt": null}));
    let (ui, app) = inbox_with(vec![unseen, message(), notification()], vec![permission()]);
    let list = app.list();
    let dotted = |key: &str| matches!(row(&ui, list, key).mark, Some(Mark::Dot(_)));
    assert!(dotted("i:new"));
    assert!(!dotted("i:m"));
    assert!(dotted("i:n"), "an unread notification");
    assert!(dotted("p:perm"), "a permission waits");
}

#[test]
fn a_rows_age_moves_on_by_itself() {
    let (mut ui, mut app) = inbox_with(vec![message()], vec![]);
    LATER.set(60_000);
    wait(&mut ui, &mut app, 31_000);
    assert_eq!(bare(&row(&ui, app.list(), "i:m").trailing), "6m");
}

// The words of a row, from `windows/Webb.Core.Tests/InboxPresentationTests.cs`.

fn item(value: Value) -> InboxItem {
    InboxItem::parse(&with(json!({"id": "x"}), value)).unwrap()
}

#[test]
fn a_rows_words_are_the_items_own() {
    let cases = [
        (json!({"text": "# **Repair the inbox**\n\nRun `Get-AppxPackage` and read [the guide](https://example.test)."}), Some("Repair the inbox"), "Run Get-AppxPackage and read the guide."),
        (json!({"kind": "question", "questions": [{"id": "q", "question": "**Publish the update?**"}], "text": "The tests pass.\nThe release is signed."}), Some("Publish the update?"), "The tests pass. The release is signed."),
        (json!({"needs": "Plug in the drive", "text": "**Plug in the drive**\nThen open the backup folder."}), Some("Plug in the drive"), "Then open the backup folder."),
        (json!({"text": "# Status update\nhttps://example.test\n\n**The backup finished**\nAll files were copied."}), Some("The backup finished"), "All files were copied."),
        (json!({"text": "\n"}), None, ""),
        (json!({"kind": "question"}), None, ""),
        (json!({"kind": "approval", "held": {"tool": "Bash"}}), Some("Bash"), ""),
        (json!({"text": "## Check `test_file.txt`\n- Keep _this text_ and **the label**."}), Some("Check test_file.txt"), "Keep this text and the label."),
        (json!({"text": "https://example.test"}), None, ""),
        (json!({"text": "Repair the inbox\nReview the row.", "proposal": {"title": "An unrelated proposed task", "prompt": "Do a different task"}}), Some("Repair the inbox"), "Review the row."),
        (json!({"proposal": {"title": "Review the patch", "prompt": "Please review it"}}), Some("Review the patch"), ""),
    ];
    for (value, heading, preview) in cases {
        let content = rules::inbox_content(&item(value.clone()));
        assert_eq!((content.heading.as_deref(), content.preview.as_str()), (heading, preview), "{value}");
    }
}

#[test]
fn a_permissions_words_come_from_its_question_summary_or_tool() {
    let permission = |value: Value| Permission::parse(&with(json!({"id": "p"}), value)).unwrap();
    let content = rules::permission_content(&permission(json!({"summary": "Run `npm test`", "tool": "Bash"})));
    assert_eq!((content.heading.as_deref(), content.preview.as_str()), (Some("Run npm test"), ""));
    let content = rules::permission_content(&permission(json!({"summary": "Writes the report.", "questions": [{"id": "q", "question": "Allow this write?"}], "tool": "Write"})));
    assert_eq!((content.heading.as_deref(), content.preview.as_str()), (Some("Allow this write?"), "Writes the report."));
    let content = rules::permission_content(&permission(json!({"tool": "Bash"})));
    assert_eq!((content.heading.as_deref(), content.preview.as_str()), (Some("Bash"), ""));
}

#[test]
fn a_rows_words_are_cut_between_graphemes() {
    let family = "👨‍👩‍👧‍👦";
    let content = rules::inbox_content(&item(json!({"text": format!("## {}\n\nSupporting text", family.repeat(300))})));
    let heading = content.heading.unwrap();
    assert_eq!(heading, format!("{}…", family.repeat(160)));
    assert_eq!(content.preview, "Supporting text");
    assert_eq!(rules::clipped("short", 160), "short");
}

#[test]
fn a_kind_is_what_the_item_is_for() {
    let kind = |value: Value| rules::inbox_kind(&item(value));
    assert_eq!(kind(json!({"notification": {"source": "call"}})), InboxKind::Notification);
    assert_eq!(kind(json!({"kind": "question"})), InboxKind::Question);
    assert_eq!(kind(json!({"kind": "approval"})), InboxKind::Approval);
    assert_eq!(kind(json!({"needs": "Plug it in"})), InboxKind::Need);
    assert_eq!(kind(json!({"needs": ""})), InboxKind::Message);
}

#[test]
fn an_outcome_is_how_it_ended_and_what_the_task_was_told() {
    let outcome = |value: Value| rules::outcome(&item(value));
    assert_eq!(outcome(json!({"state": "notified"})), Outcome::Unread);
    assert_eq!(outcome(json!({"state": "notified", "seenAt": 2})), Outcome::Read);
    assert_eq!(outcome(json!({"state": "settled", "answeredVia": "system"})), Outcome::CallDelivered);
    assert_eq!(outcome(json!({"state": "answered", "answeredVia": "thread"})), Outcome::AnsweredInTask);
    assert_eq!(outcome(json!({"state": "dismissed", "answeredVia": "withdrawn"})), Outcome::Withdrawn);
    assert_eq!(outcome(json!({"state": "dismissed", "answeredVia": "agent"})), Outcome::CompletedByTask);
    assert_eq!(outcome(json!({"state": "dismissed"})), Outcome::Completed(None));
    assert_eq!(outcome(json!({"state": "dismissed", "handoff": {"state": "sent"}})), Outcome::Completed(Some(Told::Telling)));
    assert_eq!(outcome(json!({"state": "answered", "handoff": {"state": "delivered"}})), Outcome::Replied(Some(Told::Delivered)));
    assert_eq!(outcome(json!({"state": "answered", "kind": "question"})), Outcome::Answered);
    assert_eq!(outcome(json!({"state": "skipped", "kind": "question"})), Outcome::Skipped);
    assert_eq!(outcome(json!({"state": "approved"})), Outcome::Allowed);
    assert_eq!(outcome(json!({"state": "denied"})), Outcome::Denied);
}

// Seen.

#[test]
fn rows_on_screen_count_as_seen_and_notifications_do_not() {
    let unseen = with(message(), json!({"id": "new", "seenAt": null}));
    let (mut ui, mut app) = inbox_with(vec![unseen, notification(), message()], vec![]);
    let requests = wait(&mut ui, &mut app, 1);
    assert_eq!(requests.iter().filter(|r| matches!(r, Request::Api(Api::MarkSeen(_)))).count(), 1, "{requests:?}");
    assert!(asked(&requests, &Api::MarkSeen(vec!["new".into()])), "{requests:?}");
}

#[test]
fn a_row_is_marked_once_and_again_if_it_comes_back_revised() {
    let unseen = with(message(), json!({"id": "new", "seenAt": null}));
    let (mut ui, mut app) = inbox_with(vec![unseen.clone()], vec![]);
    assert!(asked(&wait(&mut ui, &mut app, 1), &Api::MarkSeen(vec!["new".into()])));
    assert!(wait(&mut ui, &mut app, 2000).iter().all(|r| !matches!(r, Request::Api(Api::MarkSeen(_)))), "not while that's on its way");
    app.news(&mut ui, lists(vec![with(unseen, json!({"revision": 9}))], vec![]));
    assert!(asked(&wait(&mut ui, &mut app, 1), &Api::MarkSeen(vec!["new".into()])));
}

#[test]
fn a_row_off_screen_waits_until_it_comes_into_view() {
    let items: Vec<Value> = (0..40).map(|at| with(message(), json!({"id": format!("i{at}"), "seenAt": null}))).collect();
    let (mut ui, mut app) = inbox_with(items, vec![]);
    let requests = wait(&mut ui, &mut app, 1);
    let first: Vec<String> = requests.iter().find_map(|r| match r { Request::Api(Api::MarkSeen(ids)) => Some(ids.clone()), _ => None }).expect("what's on screen");
    assert!(first.contains(&"i0".to_string()), "{first:?}");
    assert!(!first.contains(&"i39".to_string()), "{first:?}");
    // Scrolling says nothing, so it's noticed in a moment.
    let list = list_of(&mut ui, &app);
    let last = list.iter().find(|row| row.value == "i:i39").unwrap().rect;
    ui.input(Input::Wheel { x: last.x + 20, y: 200, delta: -(last.y) });
    let requests = wait(&mut ui, &mut app, 500);
    let later: Vec<String> = requests.iter().filter_map(|r| match r { Request::Api(Api::MarkSeen(ids)) => Some(ids.clone()), _ => None }).flatten().collect();
    assert!(later.contains(&"i39".to_string()), "{later:?}");
}

#[test]
fn nothing_is_seen_without_the_focus_or_in_another_section() {
    let unseen = with(message(), json!({"id": "new", "seenAt": null}));
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![unseen], vec![]));
    assert!(wait(&mut ui, &mut app, 1000).is_empty(), "it's in the Tasks section");
    app.handle(&mut ui, Event::WindowFocus(false));
    app.go(&mut ui, Route::Inbox(None));
    assert!(wait(&mut ui, &mut app, 1000).iter().all(|r| !matches!(r, Request::Api(Api::MarkSeen(_)))));
    app.handle(&mut ui, Event::WindowFocus(true));
    assert!(asked(&wait(&mut ui, &mut app, 1), &Api::MarkSeen(vec!["new".into()])));
}

#[test]
fn a_mark_that_fails_is_said_and_tried_again() {
    let unseen = with(message(), json!({"id": "new", "seenAt": null}));
    let (mut ui, mut app) = inbox_with(vec![unseen.clone()], vec![]);
    assert!(asked(&wait(&mut ui, &mut app, 1), &Api::MarkSeen(vec!["new".into()])));
    app.news(&mut ui, News::ApiFailed { call: Api::MarkSeen(vec!["new".into()]), status: None, why: "No way".into() });
    assert!(has_label(&mut ui, "No way"));
    app.news(&mut ui, lists(vec![unseen], vec![]));
    assert!(asked(&wait(&mut ui, &mut app, 1), &Api::MarkSeen(vec!["new".into()])));
}

// Going there.

#[test]
fn going_to_the_inbox_opens_what_is_first_in_a_wide_window() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![message(), question()], vec![]));
    nav(&mut ui, "Inbox");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("m".into())));
}

#[test]
fn going_to_the_inbox_opens_nothing_in_a_narrow_window() {
    let (mut ui, mut app) = opened_in("en", 600, HEIGHT);
    app.news(&mut ui, lists(vec![message(), question()], vec![]));
    nav(&mut ui, "Inbox");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(None));
}

#[test]
fn after_an_answer_the_page_clears_and_it_stays_at_the_list() {
    let (mut ui, mut app) = showing(message());
    click(&mut ui, "Complete");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Replied("m".into()));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(None), "no moving on by itself");
    assert_eq!(focused(&mut ui).map(|f| f.id), Some(app.list().into()));
}

#[test]
fn coming_back_after_an_answer_opens_the_newest_need() {
    let older = with(message(), json!({"id": "older", "createdAt": 5}));
    let newer = with(message(), json!({"id": "newer", "createdAt": 9}));
    let (mut ui, mut app) = showing(message());
    click(&mut ui, "Complete");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Replied("m".into()));
    app.news(&mut ui, lists(vec![older, newer], vec![]));
    assert_eq!(app.route(), &Route::Inbox(None), "a live change doesn't open anything");
    app.go(&mut ui, Route::Tasks);
    nav(&mut ui, "Inbox");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("newer".into())));
}

#[test]
fn coming_back_to_an_item_still_open_stays_on_it() {
    let (mut ui, mut app) = inbox_with(vec![message(), question()], vec![]);
    app.open_inbox_item(&mut ui, "q");
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Tasks);
    nav(&mut ui, "Inbox");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("q".into())));
}

#[test]
fn links_name_items_as_the_server_writes_them() {
    let (mut ui, mut app) = inbox_with(vec![message()], vec![permission()]);
    app.go(&mut ui, Route::parse("#/?item=i%3Am"));
    pump(&mut ui, &mut app);
    assert!(has_button(&mut ui, "Complete"));
    app.go(&mut ui, Route::parse("#/?item=p:perm"));
    pump(&mut ui, &mut app);
    assert!(has_button(&mut ui, "Every time"));
}

#[test]
fn a_link_to_something_closed_asks_after_it_and_opens_history() {
    let (mut ui, mut app) = inbox_with(vec![], vec![]);
    app.open_inbox_item(&mut ui, "old");
    assert!(asked(&pump(&mut ui, &mut app), &Api::InboxItem("old".into())));
    let item = InboxItem::parse(&closed("old", NOW - 60_000)).unwrap();
    app.news(&mut ui, News::Answer(Answer::InboxItem(item)));
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, &Api::ClosedInbox { before: None, limit: 30 }), "{requests:?}");
    assert!(shows(&mut ui, "Answered · 1m"), "{}", page_text(&mut ui));
    assert!(list_of(&mut ui, &app).iter().any(|row| row.value == "c:old"));
}

#[test]
fn a_link_to_what_is_gone_says_so_and_leaves_the_list() {
    let (mut ui, mut app) = inbox_with(vec![], vec![]);
    app.open_inbox_item(&mut ui, "old");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::InboxItem("old".into()), status: Some(404), why: "not found".into() });
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "This is no longer available."));
    assert_eq!(app.route(), &Route::Inbox(None));
}

// History.

#[test]
fn history_starts_closed_and_asks_when_it_opens() {
    let (mut ui, mut app) = inbox_with(vec![message()], vec![]);
    assert!(!list_of(&mut ui, &app).iter().any(|row| row.value.starts_with("c:")));
    assert_eq!(row(&ui, app.list(), "group:completed").trailing, "", "how many isn't known");
    toggle_history(&mut ui, &app);
    assert!(asked(&pump(&mut ui, &mut app), &Api::ClosedInbox { before: None, limit: 30 }));
    assert_eq!(row(&ui, app.list(), "group:completed").kind, RowKind::Disclosure { open: true, chevron_only: false });
    app.news(&mut ui, closed_page(vec![closed("c1", NOW - 60_000), closed("c2", NOW - 120_000)], Some("cursor 1")));
    pump(&mut ui, &mut app);
    let keys: Vec<String> = list_of(&mut ui, &app).into_iter().map(|row| row.value).collect();
    assert_eq!(keys, ["group:needs", "i:m", "group:completed", "c:c1", "c:c2", "more-completed"]);
    assert_eq!(bare(&row(&ui, app.list(), "group:completed").trailing), "2");
    assert_eq!(bare(&row(&ui, app.list(), "c:c1").trailing), "1m", "how long since it closed");
}

#[test]
fn show_more_goes_on_from_the_servers_cursor() {
    let (mut ui, mut app) = inbox_with(vec![], vec![]);
    toggle_history(&mut ui, &app);
    pump(&mut ui, &mut app);
    app.news(&mut ui, closed_page(vec![closed("c1", 1)], Some("cursor 1")));
    pump(&mut ui, &mut app);
    use_row(&mut ui, &app, "more-completed");
    assert!(asked(&pump(&mut ui, &mut app), &Api::ClosedInbox { before: Some("cursor 1".into()), limit: 30 }));
    let page = InboxPage { items: vec![InboxItem::parse(&closed("c2", 1)).unwrap(), InboxItem::parse(&closed("c1", 1)).unwrap()], next: None };
    app.news(&mut ui, News::Answer(Answer::ClosedInbox { page, first: false }));
    pump(&mut ui, &mut app);
    let keys: Vec<String> = list_of(&mut ui, &app).into_iter().map(|row| row.value).collect();
    assert_eq!(keys, ["empty-needs", "group:completed", "c:c1", "c:c2"]);
}

#[test]
fn empty_history_says_none() {
    let (mut ui, mut app) = inbox_with(vec![], vec![]);
    toggle_history(&mut ui, &app);
    pump(&mut ui, &mut app);
    app.news(&mut ui, closed_page(vec![], None));
    pump(&mut ui, &mut app);
    assert_eq!(names(&mut ui, &app), ["Nothing waiting.", "History", "None."]);
}

#[test]
fn history_that_cannot_load_says_so() {
    let (mut ui, mut app) = inbox_with(vec![], vec![]);
    toggle_history(&mut ui, &app);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::ClosedInbox { before: None, limit: 30 }, status: None, why: "no".into() });
    assert!(has_label(&mut ui, "Couldn't load history. no"));
}

#[test]
fn open_history_is_looked_at_again_when_something_changes() {
    let (mut ui, mut app) = inbox_with(vec![], vec![]);
    toggle_history(&mut ui, &app);
    pump(&mut ui, &mut app);
    app.news(&mut ui, lists(vec![], vec![]));
    assert!(asked(&pump(&mut ui, &mut app), &Api::ClosedInbox { before: None, limit: 30 }));
}

#[test]
fn a_closed_item_shows_how_it_ended_and_offers_nothing() {
    let (mut ui, mut app) = inbox_with(vec![], vec![]);
    toggle_history(&mut ui, &app);
    pump(&mut ui, &mut app);
    app.news(&mut ui, closed_page(vec![closed("c1", NOW - 60_000)], None));
    pump(&mut ui, &mut app);
    choose_row(&mut ui, &app, "c:c1");
    pump(&mut ui, &mut app);
    let text = page_text(&mut ui);
    assert!(text.contains("Answered · 1m"), "{text}");
    assert!(text.contains("Which colour?"), "{text}");
    assert!(text.contains("Red"), "{text}");
    assert!(text.contains("Thanks."), "the note: {text}");
    assert!(!text.contains("hunter2"), "a secret isn't said again: {text}");
    for button in ["Answer", "Skip", "Complete", "Mark read", "Send"] {
        assert!(!has_button(&mut ui, button), "{button}");
    }
}

#[test]
fn a_reply_shows_with_what_became_of_telling_the_task() {
    let replied = json!({"id": "c", "kind": "message", "state": "answered", "needs": "Plug it in", "text": "Plug it in", "closedAt": NOW - 1000, "handoff": {"state": "delivered"}, "answer": {"reply": "Done it"}});
    let (mut ui, mut app) = inbox_with(vec![], vec![]);
    toggle_history(&mut ui, &app);
    pump(&mut ui, &mut app);
    app.news(&mut ui, closed_page(vec![replied], None));
    pump(&mut ui, &mut app);
    choose_row(&mut ui, &app, "c:c");
    pump(&mut ui, &mut app);
    let text = page_text(&mut ui);
    assert!(text.contains("Replied · the task was told · now"), "{text}");
    assert!(text.contains("Done it"), "{text}");
}

#[test]
fn closing_history_lets_go_of_a_closed_item_on_show() {
    let (mut ui, mut app) = inbox_with(vec![], vec![]);
    toggle_history(&mut ui, &app);
    pump(&mut ui, &mut app);
    app.news(&mut ui, closed_page(vec![closed("c1", 1)], None));
    pump(&mut ui, &mut app);
    choose_row(&mut ui, &app, "c:c1");
    pump(&mut ui, &mut app);
    toggle_history(&mut ui, &app);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(None));
}

// Questions.

#[test]
fn one_choice_is_a_radio_group_and_any_is_checkboxes() {
    let (mut ui, _app) = showing(question());
    let controls = ui.describe();
    let group = controls.iter().find(|i| i.role == Role::RadioGroup && i.shown).expect("one choice");
    assert_eq!(group.items.iter().map(|item| item.name.as_str()).collect::<Vec<_>>(), ["Red", "Blue"]);
    assert_eq!(group.items[0].value, "The warm one", "its description, under it");
    let boxes: Vec<&str> = controls.iter().filter(|i| i.role == Role::Checkbox && i.shown).map(|i| i.name.as_str()).collect();
    assert_eq!(boxes, ["Monday", "Friday"]);
    let monday = controls.iter().find(|i| i.name == "Monday").unwrap();
    assert_eq!(monday.items[0].name, "First");
}

#[test]
fn an_open_question_shows_its_questions_not_its_text() {
    let (mut ui, _app) = showing(question());
    let text = page_text(&mut ui);
    assert!(text.contains("Which colour?"), "{text}");
    assert!(!text.contains("Which?"), "{text}");
}

#[test]
fn every_question_of_a_set_goes_together() {
    let (mut ui, mut app) = showing(question());
    choose(&mut ui, "Blue");
    choose(&mut ui, "Monday");
    choose(&mut ui, "Friday");
    type_into(&mut ui, &mut app, "Your answer", " Because ");
    click(&mut ui, "Answer");
    let (id, body) = only_reply(pump(&mut ui, &mut app));
    assert_eq!(id, "q");
    assert_eq!(body, json!({"action": "answer", "answers": {"one": ["Blue"], "many": ["Monday", "Friday"], "why": ["Because"]}}));
}

#[test]
fn nothing_goes_until_every_question_has_an_answer_and_it_says_which_is_next() {
    let (mut ui, mut app) = showing(question());
    choose(&mut ui, "Blue");
    pump(&mut ui, &mut app);
    click(&mut ui, "Answer");
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(has_label(&mut ui, "Answer every question."));
    assert_eq!(focused(&mut ui).unwrap().name, "Monday");
    choose(&mut ui, "Monday");
    pump(&mut ui, &mut app);
    click(&mut ui, "Answer");
    assert!(pump(&mut ui, &mut app).is_empty());
    assert_eq!(focused(&mut ui).unwrap().name, "Your answer");
}

#[test]
fn own_words_take_the_place_of_one_choice_and_a_choice_of_own_words() {
    let (mut ui, mut app) = showing(question());
    choose(&mut ui, "Red");
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Another answer", "Green");
    let group = ui.describe().into_iter().find(|i| i.role == Role::RadioGroup && i.shown).unwrap();
    assert!(group.items.iter().all(|item| !item.state.checked), "typing replaces it");
    choose(&mut ui, "Blue");
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Another answer"), "", "and choosing replaces what was typed");
}

#[test]
fn own_words_go_with_choices_when_any_number_may_be() {
    let item = json!({"id": "q", "kind": "question", "state": "open", "text": "", "seenAt": 1, "questions": [
        {"id": "a", "question": "Which?", "multiSelect": true, "other": true, "options": [{"label": "One"}, {"label": "Two"}]}]});
    let (mut ui, mut app) = showing(item);
    choose(&mut ui, "Two");
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Another answer", "Three");
    click(&mut ui, "Answer");
    let (_, body) = only_reply(pump(&mut ui, &mut app));
    assert_eq!(body["answers"]["a"], json!(["Two", "Three"]));
}

#[test]
fn skip_goes_without_answers() {
    let (mut ui, mut app) = showing(question());
    click(&mut ui, "Skip");
    let (_, body) = only_reply(pump(&mut ui, &mut app));
    assert_eq!(body, json!({"action": "skip"}));
}

#[test]
fn a_question_with_no_questions_can_be_skipped_and_shows_its_text() {
    let item = json!({"id": "q", "kind": "question", "state": "open", "text": "Anything?", "seenAt": 1, "questions": []});
    let (mut ui, mut app) = showing(item);
    assert!(shows(&mut ui, "Anything?"));
    assert!(!has_button(&mut ui, "Answer"));
    click(&mut ui, "Skip");
    assert_eq!(only_reply(pump(&mut ui, &mut app)).1, json!({"action": "skip"}));
}

// Secrets.

#[test]
fn a_secret_is_masked_and_goes_as_typed() {
    let (mut ui, mut app) = showing(secret());
    type_into(&mut ui, &mut app, "Your answer", "hunter2");
    assert_eq!(value_of(&mut ui, "Your answer"), "•••••••", "what's shown isn't what's typed");
    click(&mut ui, "Answer");
    let (_, body) = only_reply(pump(&mut ui, &mut app));
    assert_eq!(body["answers"]["key"], json!(["hunter2"]));
}

#[test]
fn a_secret_cannot_be_copied() {
    let (mut ui, mut app) = showing(secret());
    type_into(&mut ui, &mut app, "Your answer", "hunter2");
    press_with(&mut ui, Key::Character('a'), Mods::CTRL);
    press_with(&mut ui, Key::Character('c'), Mods::CTRL);
    press_with(&mut ui, Key::Character('x'), Mods::CTRL);
    pump(&mut ui, &mut app);
    assert_eq!(ui.clipboard(), "");
    assert_eq!(value_of(&mut ui, "Your answer"), "•••••••");
}

#[test]
fn a_secret_is_cleared_once_sent_even_if_sending_fails() {
    let (mut ui, mut app) = showing(secret());
    type_into(&mut ui, &mut app, "Your answer", "hunter2");
    click(&mut ui, "Answer");
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your answer"), "");
    app.news(&mut ui, News::AnswerFailed { id: "s".into(), status: None, why: "No connection".into() });
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your answer"), "");
    assert!(has_label(&mut ui, "No connection"));
    assert!(control(&mut ui, Role::Button, "Answer").enabled);
}

#[test]
fn a_secret_is_not_kept_when_it_goes_off_screen() {
    let (mut ui, mut app) = inbox_with(vec![secret(), message()], vec![]);
    app.open_inbox_item(&mut ui, "s");
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Your answer", "hunter2");
    app.open_inbox_item(&mut ui, "m");
    pump(&mut ui, &mut app);
    app.open_inbox_item(&mut ui, "s");
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your answer"), "");
}

// Pictures.

#[test]
fn pictures_are_asked_for_when_they_can_be_read() {
    let (mut ui, mut app) = inbox_with(vec![], vec![]);
    app.news(&mut ui, lists(vec![pictured()], vec![]));
    app.open_inbox_item(&mut ui, "p");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Image(BLOB.into())), "{requests:?}");
    assert!(requests.contains(&Request::Image(BLOB2.into())), "{requests:?}");
    assert!(!requests.contains(&Request::Image(GIF.into())), "this client can't read a GIF: {requests:?}");
}

#[test]
fn a_picture_shows_its_words_until_it_comes() {
    let (mut ui, mut app) = showing(pictured());
    let overview = control(&mut ui, Role::Image, "All of them");
    assert!(overview.rect.w > 0, "its words have room");
    app.news(&mut ui, News::Image { blob: BLOB.into(), picture: Some(picture()) });
    pump(&mut ui, &mut app);
    let thumb = control(&mut ui, Role::Image, "The wide one");
    assert_eq!((thumb.rect.w, thumb.rect.h), (72, 72));
}

#[test]
fn a_picture_enlarges_over_the_window_and_picks_nothing() {
    let (mut ui, mut app) = showing(pictured());
    app.news(&mut ui, News::Image { blob: BLOB2.into(), picture: Some(picture()) });
    pump(&mut ui, &mut app);
    let thumb = control(&mut ui, Role::Image, "The wide one");
    ui.invoke(thumb.id, Action::Activate);
    assert!(pump(&mut ui, &mut app).is_empty());
    let dialog = ui.dialog_window().expect("a window over this one");
    assert!(dialog.find(Role::Image, "The wide one").is_some());
    let close = dialog.find(Role::Button, "Close").unwrap();
    dialog.invoke(close.id, Action::Activate);
    pump(&mut ui, &mut app);
    assert!(ui.dialog_window().is_none());
    assert!(ui.describe().iter().filter(|i| i.role == Role::Checkbox && i.shown).all(|check| !check.state.checked));
}

#[test]
fn escape_closes_an_enlarged_picture() {
    let (mut ui, mut app) = showing(pictured());
    app.news(&mut ui, News::Image { blob: BLOB.into(), picture: Some(picture()) });
    pump(&mut ui, &mut app);
    let overview = control(&mut ui, Role::Image, "All of them");
    ui.invoke(overview.id, Action::Activate);
    pump(&mut ui, &mut app);
    press(ui.dialog_window().unwrap(), Key::Escape);
    pump(&mut ui, &mut app);
    assert!(ui.dialog_window().is_none());
}

#[test]
fn a_picture_that_cannot_be_had_stays_its_words_and_opens_nothing() {
    let (mut ui, mut app) = showing(pictured());
    app.news(&mut ui, News::Image { blob: BLOB.into(), picture: None });
    pump(&mut ui, &mut app);
    let overview = control(&mut ui, Role::Image, "All of them");
    ui.invoke(overview.id, Action::Activate);
    pump(&mut ui, &mut app);
    assert!(ui.dialog_window().is_none());
    assert!(ui.find(Role::Image, "Moving").is_some(), "nor is one this can't read");
}

#[test]
fn options_with_pictures_clear_each_other_when_only_one_may_be_chosen() {
    let (mut ui, mut app) = showing(pictured());
    choose(&mut ui, "Wide");
    pump(&mut ui, &mut app);
    choose(&mut ui, "Tall");
    pump(&mut ui, &mut app);
    click(&mut ui, "Answer");
    let (_, body) = only_reply(pump(&mut ui, &mut app));
    assert_eq!(body["answers"]["pick"], json!(["Tall"]));
}

// Needs.

#[test]
fn a_suggested_reply_goes_as_it_shows() {
    let (mut ui, mut app) = showing(need());
    click(&mut ui, "Right port");
    let (_, body) = only_reply(pump(&mut ui, &mut app));
    assert_eq!(body, json!({"action": "reply", "text": "Right port"}));
}

#[test]
fn complete_becomes_send_reply_with_words_written() {
    let (mut ui, mut app) = showing(need());
    assert!(!control(&mut ui, Role::Button, "Send").enabled);
    assert!(has_button(&mut ui, "Complete"));
    type_into(&mut ui, &mut app, "Your reply", "Done it");
    assert!(control(&mut ui, Role::Button, "Send").enabled);
    assert!(!has_button(&mut ui, "Complete"));
    click(&mut ui, "Send reply");
    let (_, body) = only_reply(pump(&mut ui, &mut app));
    assert_eq!(body, json!({"action": "reply", "text": "Done it"}));
}

#[test]
fn complete_with_nothing_written_completes_it() {
    let (mut ui, mut app) = showing(need());
    click(&mut ui, "Complete");
    assert_eq!(only_reply(pump(&mut ui, &mut app)).1, json!({"action": "dismiss"}));
}

#[test]
fn enter_sends_a_reply_and_shift_enter_goes_on_to_a_new_line() {
    let (mut ui, mut app) = showing(need());
    type_into(&mut ui, &mut app, "Your reply", "One");
    press_with(&mut ui, Key::Enter, Mods::SHIFT);
    type_text(&mut ui, "Two");
    assert!(pump(&mut ui, &mut app).is_empty());
    press(&mut ui, Key::Enter);
    assert_eq!(only_reply(pump(&mut ui, &mut app)).1, json!({"action": "reply", "text": "One\nTwo"}));
}

#[test]
fn a_reply_that_fails_keeps_what_was_written_and_says_why() {
    let (mut ui, mut app) = showing(need());
    type_into(&mut ui, &mut app, "Your reply", "Done it");
    click(&mut ui, "Send");
    pump(&mut ui, &mut app);
    assert!(!control(&mut ui, Role::TextField, "Your reply").enabled, "nothing else while it's on its way");
    app.news(&mut ui, News::AnswerFailed { id: "need".into(), status: None, why: "No connection".into() });
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your reply"), "Done it");
    assert!(has_label(&mut ui, "No connection"));
    assert!(control(&mut ui, Role::Button, "Send").enabled);
}

#[test]
fn a_need_with_no_task_can_only_be_completed() {
    let item = with(need(), json!({"sessionId": null, "from": null}));
    let (mut ui, mut app) = showing(item);
    assert!(ui.find(Role::TextField, "Your reply").is_none());
    click(&mut ui, "Complete");
    assert_eq!(only_reply(pump(&mut ui, &mut app)).1, json!({"action": "dismiss"}));
}

// Approvals.

#[test]
fn an_approval_says_what_would_change_field_by_field() {
    let (mut ui, _app) = showing(approval());
    let text = page_text(&mut ui);
    for words in ["Tool approval", "Update the scout", "update_scout · indite", "Scout night", "Schedule — unchanged", "every 30 min", "Model — changed", "Before", "small", "After", "large"] {
        assert!(text.contains(words), "{words} in {text}");
    }
}

#[test]
fn instructions_start_closed_and_any_field_opens_and_closes() {
    let (mut ui, mut app) = showing(approval());
    assert!(shows(&mut ui, "Instructions — changed"));
    assert!(!shows(&mut ui, "old words"));
    let body = ui.describe().into_iter().find(|i| i.role == Role::Document && i.shown).unwrap();
    ui.invoke(body.id, Action::Choose(0));
    pump(&mut ui, &mut app);
    assert!(shows(&mut ui, "old words"));
    assert!(shows(&mut ui, "new words"));
    let body = ui.describe().into_iter().find(|i| i.role == Role::Document && i.shown).unwrap();
    ui.invoke(body.id, Action::Choose(0));
    pump(&mut ui, &mut app);
    assert!(!shows(&mut ui, "old words"));
}

#[test]
fn an_unchanged_field_has_no_before_and_after() {
    let item = with(approval(), json!({"held": {"tool": "t", "disclosure": {"title": "T", "fields": [{"label": "Schedule", "before": "same", "after": "same", "changed": false}]}}}));
    let (mut ui, _app) = showing(item);
    assert!(shows(&mut ui, "same"));
    assert!(!shows(&mut ui, "Before"));
}

#[test]
fn an_approval_is_data_and_not_markdown() {
    let item = with(approval(), json!({"text": "**Really** [click](#/s/x)"}));
    let (mut ui, _app) = showing(item);
    assert!(shows(&mut ui, "**Really** [click](#/s/x)"));
}

#[test]
fn allow_and_deny_are_what_an_approval_offers() {
    let (mut ui, mut app) = showing(approval());
    assert!(!has_button(&mut ui, "Complete"));
    click(&mut ui, "Deny");
    assert_eq!(only_reply(pump(&mut ui, &mut app)).1, json!({"action": "deny"}));
    app.news(&mut ui, News::AnswerFailed { id: "a".into(), status: None, why: "no".into() });
    click(&mut ui, "Allow");
    assert_eq!(only_reply(pump(&mut ui, &mut app)).1, json!({"action": "approve"}));
}

// Proposals.

fn run(state: &str, kind: &str, number: Option<i64>) -> ProposalRun {
    ProposalRun::parse(&json!({"clientMessageId": "c", "commandId": "command", "kind": kind, "state": state, "task": {"id": "t9", "number": number}, "at": 5})).unwrap()
}
fn run_call(requests: &[Request]) -> Option<(String, String, String)> {
    requests.iter().find_map(|request| match request {
        Request::Api(Api::RunProposal { item, prompt, client_id }) => Some((item.clone(), prompt.clone(), client_id.clone())),
        _ => None,
    })
}

#[test]
fn a_proposal_says_where_it_goes_and_its_button_is_the_servers() {
    let (mut ui, _app) = showing(proposal());
    assert!(has_label(&mut ui, "Sends to #12 Ship the release"));
    assert_eq!(value_of(&mut ui, "Prompt"), "Deploy it to staging.");
    assert!(has_button(&mut ui, "Deploy"));
    assert!(has_button(&mut ui, "Edit"));
    assert!(has_button(&mut ui, "Complete"), "it's still a message");
}

#[test]
fn a_proposed_new_task_says_where_it_would_run() {
    let (mut ui, _app) = showing(start_proposal());
    assert!(has_label(&mut ui, "New task on indite · codex · gpt · high · /work"), "{}", ui.summary());
}

#[test]
fn a_prompt_cannot_be_changed_until_edit_is_pressed() {
    let (mut ui, mut app) = showing(proposal());
    let field = control(&mut ui, Role::TextField, "Prompt");
    ui.focus(field.id);
    type_text(&mut ui, "x");
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Prompt"), "Deploy it to staging.");
    click(&mut ui, "Edit");
    pump(&mut ui, &mut app);
    assert!(has_button(&mut ui, "Done"));
    type_text(&mut ui, " Now.");
    pump(&mut ui, &mut app);
    click(&mut ui, "Deploy");
    let (item, prompt, _) = run_call(&pump(&mut ui, &mut app)).expect("it goes");
    assert_eq!((item.as_str(), prompt.as_str()), ("pr", "Deploy it to staging. Now."));
}

#[test]
fn a_run_says_how_it_is_going_and_follows_the_command() {
    let (mut ui, mut app) = showing(proposal());
    click(&mut ui, "Deploy");
    assert!(run_call(&pump(&mut ui, &mut app)).is_some());
    assert!(!control(&mut ui, Role::Button, "Deploy").enabled, "only once");
    app.news(&mut ui, News::Answer(Answer::Run { id: "pr".into(), run: Some(run("queued", "send", Some(12))) }));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Waiting for the machine to connect…"));
    assert!(!control(&mut ui, Role::Button, "Deploy").enabled);
    assert!(!control(&mut ui, Role::Button, "Edit").enabled);
    let requests = wait(&mut ui, &mut app, 1100);
    assert!(asked(&requests, &Api::Command("command".into())), "{requests:?}");
    let command = |state: &str| oscar_webb3::api::Command::parse(&json!({"id": "command", "state": state})).unwrap();
    app.news(&mut ui, News::Answer(Answer::Command(command("sent"))));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Sending…"));
    assert!(asked(&wait(&mut ui, &mut app, 1100), &Api::Command("command".into())));
    app.news(&mut ui, News::Answer(Answer::Command(command("accepted"))));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Sent to #12"));
    assert!(has_button(&mut ui, "Deploy again"));
    assert!(control(&mut ui, Role::Button, "Deploy again").enabled);
    assert!(wait(&mut ui, &mut app, 3000).is_empty(), "it's over");
}

#[test]
fn a_lost_answer_is_checked_with_the_same_id() {
    let (mut ui, mut app) = showing(proposal());
    click(&mut ui, "Deploy");
    let (_, _, sent_id) = run_call(&pump(&mut ui, &mut app)).unwrap();
    app.news(&mut ui, News::ApiFailed { call: Api::RunProposal { item: "pr".into(), prompt: "x".into(), client_id: sent_id.clone() }, status: None, why: "lost".into() });
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "No answer from the server. Check before sending again."));
    click(&mut ui, "Check");
    let (_, prompt, again_id) = run_call(&pump(&mut ui, &mut app)).unwrap();
    assert_eq!(again_id, sent_id);
    assert_eq!(prompt, "Deploy it to staging.");
}

#[test]
fn a_refusal_is_final_and_says_why() {
    let (mut ui, mut app) = showing(proposal());
    click(&mut ui, "Deploy");
    let (_, _, sent_id) = run_call(&pump(&mut ui, &mut app)).unwrap();
    app.news(&mut ui, News::ApiFailed { call: Api::RunProposal { item: "pr".into(), prompt: "x".into(), client_id: sent_id.clone() }, status: Some(400), why: "This proposal has gone.".into() });
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "This proposal has gone."));
    click(&mut ui, "Deploy");
    let (_, _, new_id) = run_call(&pump(&mut ui, &mut app)).unwrap();
    assert_ne!(new_id, sent_id, "it's a new try");
}

#[test]
fn what_failed_says_so_and_can_go_again() {
    let (mut ui, mut app) = showing(with(proposal(), json!({"run": {"clientMessageId": "c", "commandId": "command", "kind": "send", "state": "failed", "error": "Machine gone", "at": 1}})));
    assert!(has_label(&mut ui, "Not delivered: Machine gone"));
    click(&mut ui, "Deploy");
    assert!(run_call(&pump(&mut ui, &mut app)).is_some());
}

#[test]
fn a_started_task_can_be_opened_and_not_started_again() {
    let started = json!({"clientMessageId": "c", "commandId": "command", "kind": "start", "state": "applied", "task": {"id": "t9", "number": 9}, "at": 1});
    let (mut ui, mut app) = showing(with(start_proposal(), json!({"run": started})));
    assert!(has_label(&mut ui, "Started #9"));
    assert!(!has_button(&mut ui, "Edit"));
    click(&mut ui, "Started");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("t9"));
}

// Permissions.

#[test]
fn a_permission_opens_in_the_inbox_with_the_servers_options() {
    let (mut ui, mut app) = inbox_with(vec![], vec![permission()]);
    choose_row(&mut ui, &app, "p:perm");
    let requests = pump(&mut ui, &mut app);
    assert!(!requests.iter().any(|request| matches!(request, Request::Open(_))), "{requests:?}");
    assert!(shows(&mut ui, "Bash"));
    assert!(shows(&mut ui, "Run npm test"));
    assert!(ui.find(Role::Button, "Allow").is_none());
    click(&mut ui, "Every time");
    let requests = pump(&mut ui, &mut app);
    let [Request::Permission { id, decision, answers, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!((id.as_str(), decision.as_str()), ("perm", "allowAlways"));
    assert!(answers.is_empty());
}

#[test]
fn a_permission_with_no_options_says_where_to_answer_it() {
    let (mut ui, mut app) = inbox_with(vec![], vec![empty_permission()]);
    choose_row(&mut ui, &app, "p:site");
    pump(&mut ui, &mut app);
    assert!(shows(&mut ui, "Answer in the Claude app."));
    assert!(shows(&mut ui, "example.com"));
    assert!(!has_button(&mut ui, "Answer"));
}

#[test]
fn allowing_needs_a_permissions_questions_answered_and_denying_does_not() {
    let asking = with(permission(), json!({"questions": [{"id": "q", "question": "Which?", "options": [{"label": "Red"}]}]}));
    let (mut ui, mut app) = inbox_with(vec![], vec![asking]);
    choose_row(&mut ui, &app, "p:perm");
    pump(&mut ui, &mut app);
    click(&mut ui, "Just this once");
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(has_label(&mut ui, "Answer every question."));
    choose(&mut ui, "Red");
    pump(&mut ui, &mut app);
    click(&mut ui, "Just this once");
    let requests = pump(&mut ui, &mut app);
    let [Request::Permission { decision, answers, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(decision, "allowOnce");
    assert_eq!(answers["q"], ["Red"]);
    app.news(&mut ui, News::PermissionAnswered("perm".into()));
    pump(&mut ui, &mut app);
    click(&mut ui, "No");
    let requests = pump(&mut ui, &mut app);
    let [Request::Permission { decision, answers, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(decision, "deny");
    assert!(answers.is_empty());
}

#[test]
fn a_permission_refused_says_why_and_looks_again() {
    let (mut ui, mut app) = inbox_with(vec![], vec![permission()]);
    choose_row(&mut ui, &app, "p:perm");
    pump(&mut ui, &mut app);
    click(&mut ui, "No");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::AnswerFailed { id: "perm".into(), status: Some(400), why: "already allowed".into() });
    let requests = pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "already allowed"));
    assert!(asked(&requests, &Api::Inbox), "{requests:?}");
    // When it's gone, the page stays and goes on saying so.
    app.news(&mut ui, News::Answer(Answer::Inbox(vec![])));
    app.news(&mut ui, News::Answer(Answer::Permissions(vec![])));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Permission("perm".into()));
    assert!(has_label(&mut ui, "already allowed"));
}

// Messages and notifications.

#[test]
fn a_message_is_completed_and_the_button_says_so() {
    let (mut ui, mut app) = showing(message());
    assert!(ui.find(Role::Button, "Mark read").is_none());
    click(&mut ui, "Complete");
    assert_eq!(only_reply(pump(&mut ui, &mut app)).1, json!({"action": "dismiss"}));
}

#[test]
fn a_notification_is_read_by_saying_so_with_the_revision_on_show() {
    let (mut ui, mut app) = showing(notification());
    assert!(ui.find(Role::Button, "Complete").is_none());
    click(&mut ui, "Mark read");
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Seen { id: "n".into(), revision: 4 }]);
    app.news(&mut ui, News::Replied("n".into()));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(None));
}

#[test]
fn a_read_on_its_way_keeps_the_page_until_it_has_gone_through() {
    let (mut ui, mut app) = showing(notification());
    click(&mut ui, "Mark read");
    pump(&mut ui, &mut app);
    // The live stream can tell of it before its own reply comes, and the reply may yet be a refusal.
    app.news(&mut ui, lists(vec![], vec![]));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("n".into())));
    app.news(&mut ui, News::Replied("n".into()));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(None));
}

#[test]
fn a_notification_that_changed_says_so_and_shows_what_it_says_now() {
    let (mut ui, mut app) = showing(notification());
    click(&mut ui, "Mark read");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::AnswerFailed { id: "n".into(), status: Some(409), why: "This item changed. Read it again.".into() });
    assert!(asked(&pump(&mut ui, &mut app), &Api::InboxItem("n".into())));
    assert!(has_label(&mut ui, "This item changed. Read it again."));
    let revised = InboxItem::parse(&with(notification(), json!({"revision": 5, "text": "The call ended badly."}))).unwrap();
    app.news(&mut ui, News::Answer(Answer::InboxItem(revised)));
    pump(&mut ui, &mut app);
    assert!(shows(&mut ui, "The call ended badly."));
    assert!(has_label(&mut ui, "This item changed. Read it again."));
    click(&mut ui, "Mark read");
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Seen { id: "n".into(), revision: 5 }]);
}

#[test]
fn an_items_text_is_markdown_with_links_that_work() {
    let item = with(message(), json!({"text": "**Bold** and [a task](#/s/t1)"}));
    let (mut ui, mut app) = showing(item);
    assert!(shows(&mut ui, "Bold and a task"));
    let body = ui.describe().into_iter().find(|i| i.role == Role::Document && i.shown).unwrap();
    ui.invoke(body.id, Action::Choose(0));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("t1"));
}

#[test]
fn a_call_opens_to_show_how_it_went() {
    let item = with(message(), json!({"callHistory": {"state": "missed", "transcript": [{"who": "user", "text": "Hello?"}, {"who": "assistant", "text": "Hi"}]}}));
    let (mut ui, mut app) = showing(item);
    assert!(shows(&mut ui, "Call history"));
    assert!(!shows(&mut ui, "Missed"));
    let body = ui.describe().into_iter().find(|i| i.role == Role::Document && i.shown).unwrap();
    ui.invoke(body.id, Action::Choose(0));
    pump(&mut ui, &mut app);
    assert!(shows(&mut ui, "Missed"));
    assert!(shows(&mut ui, "You: Hello?"));
    assert!(shows(&mut ui, "Assistant: Hi"));
}

// Its task.

#[test]
fn the_link_opens_the_items_task() {
    let (mut ui, mut app) = showing(message());
    click(&mut ui, "#12 Ship the release");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("t1"));
}

#[test]
fn a_shortcut_opens_the_items_task_too() {
    let (mut ui, mut app) = showing(message());
    press_with(&mut ui, Key::Character('o'), Mods::CTRL);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("t1"));
}

#[test]
fn a_permissions_link_opens_its_task() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists_with(vec![task("t1", 7, "Deploy")], vec![], vec![permission()], vec![]));
    app.go(&mut ui, Route::Permission("perm".into()));
    pump(&mut ui, &mut app);
    click(&mut ui, "#7 Deploy");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("t1"));
}

#[test]
fn an_item_from_nobody_has_no_link() {
    let item = json!({"id": "x", "kind": "message", "state": "open", "text": "Hello", "seenAt": 1});
    let (mut ui, mut app) = showing(item);
    assert!(shows(&mut ui, "Hello"));
    press_with(&mut ui, Key::Character('o'), Mods::CTRL);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("x".into())));
}

// What the server says when something's already been answered.

#[test]
fn something_already_answered_says_so_and_shows_how_it_ended() {
    let (mut ui, mut app) = showing(question());
    choose(&mut ui, "Red");
    click(&mut ui, "Skip");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::AnswerFailed { id: "q".into(), status: Some(400), why: "That was already answered.".into() });
    assert!(asked(&pump(&mut ui, &mut app), &Api::InboxItem("q".into())));
    assert!(has_label(&mut ui, "That was already answered."));
    assert!(ui.find(Role::Label, "400").is_none(), "only its words");
    let closed = with(closed("q", NOW - 1000), json!({"questions": question()["questions"]}));
    app.news(&mut ui, News::Answer(Answer::InboxItem(InboxItem::parse(&closed).unwrap())));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("q".into())), "it stays, to say how it ended");
    assert!(shows(&mut ui, "Answered · now"), "{}", page_text(&mut ui));
    assert!(has_label(&mut ui, "That was already answered."));
    assert!(!has_button(&mut ui, "Answer"));
    assert!(!list_of(&mut ui, &app).iter().any(|row| row.value == "i:q"));
}

#[test]
fn an_answer_that_could_not_get_there_keeps_the_page_as_it_was() {
    let (mut ui, mut app) = showing(question());
    choose(&mut ui, "Red");
    click(&mut ui, "Skip");
    pump(&mut ui, &mut app);
    assert!(!control(&mut ui, Role::Button, "Skip").enabled, "only once");
    app.news(&mut ui, News::AnswerFailed { id: "q".into(), status: None, why: "No connection".into() });
    assert!(pump(&mut ui, &mut app).is_empty(), "there's nothing new to ask");
    assert!(has_label(&mut ui, "No connection"));
    assert!(control(&mut ui, Role::Button, "Skip").enabled);
    let group = ui.describe().into_iter().find(|i| i.role == Role::RadioGroup && i.shown).unwrap();
    assert!(group.items[0].state.checked);
}

#[test]
fn an_answer_on_its_way_does_not_hold_up_another_item() {
    let (mut ui, mut app) = inbox_with(vec![message(), approval()], vec![]);
    app.open_inbox_item(&mut ui, "m");
    pump(&mut ui, &mut app);
    click(&mut ui, "Complete");
    pump(&mut ui, &mut app);
    app.open_inbox_item(&mut ui, "a");
    pump(&mut ui, &mut app);
    click(&mut ui, "Allow");
    assert_eq!(only_reply(pump(&mut ui, &mut app)).0, "a");
    // The first's answer doesn't close the second.
    app.news(&mut ui, News::Replied("m".into()));
    assert_eq!(app.route(), &Route::Inbox(Some("a".into())));
}

// The snapshot, and what's being typed.

#[test]
fn a_change_in_the_inbox_fetches_only_the_inbox() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, News::InboxChanged);
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Api(Api::Inbox), Request::Api(Api::Permissions)]);
}

#[test]
fn changes_while_the_inbox_is_on_its_way_come_to_one_more_fetch() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, News::InboxChanged);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::InboxChanged);
    app.news(&mut ui, News::InboxChanged);
    assert!(pump(&mut ui, &mut app).is_empty());
    app.news(&mut ui, News::Answer(Answer::Inbox(vec![])));
    app.news(&mut ui, News::Answer(Answer::Permissions(vec![])));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Api(Api::Inbox), Request::Api(Api::Permissions)]);
}

#[test]
fn the_list_and_the_count_change_only_when_both_halves_have_come() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    let item = InboxItem::parse(&with(message(), json!({"seenAt": null}))).unwrap();
    app.news(&mut ui, News::InboxChanged);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Inbox(vec![item])));
    assert_eq!(names(&mut ui, &app), ["Nothing waiting.", "History"]);
    app.news(&mut ui, News::Answer(Answer::Permissions(vec![])));
    assert_eq!(names(&mut ui, &app), ["Needs you", "The backup finished.", "History"]);
    assert_eq!(inbox_count(&ui, &app), Some(1));
}

#[test]
fn a_snapshot_that_fails_keeps_what_was_there_and_says_so() {
    let (mut ui, mut app) = inbox_with(vec![message()], vec![permission()]);
    app.news(&mut ui, News::InboxChanged);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::Inbox, status: None, why: "no".into() });
    app.news(&mut ui, News::ApiFailed { call: Api::Permissions, status: None, why: "no".into() });
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Couldn't refresh the Inbox."));
    assert_eq!(names(&mut ui, &app)[1], "The backup finished.");
    app.news(&mut ui, News::InboxChanged);
    assert_eq!(pump(&mut ui, &mut app).len(), 2, "and it goes on trying");
}

#[test]
fn what_is_being_typed_stays_while_the_list_moves_on() {
    let (mut ui, mut app) = showing(question());
    choose(&mut ui, "Red");
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Your answer", "Because");
    let field = focused(&mut ui).unwrap().id;
    // The same item again, with something else new in the list, and it's now seen.
    let newer = with(message(), json!({"id": "new", "seenAt": null}));
    app.news(&mut ui, lists(vec![newer, with(question(), json!({"seenAt": 99, "urgency": "high"}))], vec![]));
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your answer"), "Because");
    assert_eq!(focused(&mut ui).unwrap().id, field, "and it's still being typed in");
    type_text(&mut ui, " so");
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your answer"), "Because so");
    let group = ui.describe().into_iter().find(|i| i.role == Role::RadioGroup && i.shown).unwrap();
    assert!(group.items[0].state.checked);
}

#[test]
fn an_item_that_changes_keeps_what_has_been_answered_of_it() {
    let (mut ui, mut app) = showing(question());
    choose(&mut ui, "Blue");
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Your answer", "Because");
    let mut changed = question();
    changed["questions"][2]["question"] = json!("Why is that?");
    app.news(&mut ui, lists(vec![changed], vec![]));
    pump(&mut ui, &mut app);
    assert!(shows(&mut ui, "Why is that?"));
    assert_eq!(value_of(&mut ui, "Your answer"), "Because");
    let group = ui.describe().into_iter().find(|i| i.role == Role::RadioGroup && i.shown).unwrap();
    assert!(group.items[1].state.checked);
    type_text(&mut ui, " so");
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your answer"), "Because so", "and whoever was typing goes on");
}

#[test]
fn a_need_that_changes_keeps_the_reply_being_written() {
    let (mut ui, mut app) = showing(need());
    type_into(&mut ui, &mut app, "Your reply", "Half");
    app.news(&mut ui, lists(vec![with(need(), json!({"text": "Plug it in now."}))], vec![]));
    pump(&mut ui, &mut app);
    assert!(shows(&mut ui, "Plug it in now."));
    type_text(&mut ui, " done");
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your reply"), "Half done");
    assert!(has_button(&mut ui, "Send reply"));
    assert_eq!(ui.describe().into_iter().filter(|i| i.role == Role::Button && i.name == "Send reply").count(), 1);
}

#[test]
fn an_edited_prompt_stays_through_changes_and_comes_back_with_its_item() {
    let (mut ui, mut app) = inbox_with(vec![proposal(), message()], vec![]);
    app.open_inbox_item(&mut ui, "pr");
    pump(&mut ui, &mut app);
    click(&mut ui, "Edit");
    pump(&mut ui, &mut app);
    type_text(&mut ui, " Now.");
    pump(&mut ui, &mut app);
    app.news(&mut ui, lists(vec![with(proposal(), json!({"text": "I can deploy that."})), message()], vec![]));
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Prompt"), "Deploy it to staging. Now.");
    app.open_inbox_item(&mut ui, "m");
    pump(&mut ui, &mut app);
    app.open_inbox_item(&mut ui, "pr");
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Prompt"), "Deploy it to staging. Now.");
    assert!(has_button(&mut ui, "Done"));
}

#[test]
fn a_secret_stays_while_the_item_it_answers_changes() {
    let (mut ui, mut app) = showing(secret());
    type_into(&mut ui, &mut app, "Your answer", "hunter2");
    app.news(&mut ui, lists(vec![with(secret(), json!({"text": "Key, please?"}))], vec![]));
    pump(&mut ui, &mut app);
    click(&mut ui, "Answer");
    assert_eq!(only_reply(pump(&mut ui, &mut app)).1["answers"]["key"], json!(["hunter2"]));
}

#[test]
fn half_an_answer_comes_back_with_its_item() {
    let (mut ui, mut app) = inbox_with(vec![question(), need(), message()], vec![]);
    app.open_inbox_item(&mut ui, "q");
    pump(&mut ui, &mut app);
    choose(&mut ui, "Blue");
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Your answer", "Because");
    app.open_inbox_item(&mut ui, "need");
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Your reply", "Half");
    app.open_inbox_item(&mut ui, "m");
    pump(&mut ui, &mut app);
    app.open_inbox_item(&mut ui, "q");
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your answer"), "Because");
    assert!(ui.describe().into_iter().find(|i| i.role == Role::RadioGroup && i.shown).unwrap().items[1].state.checked);
    app.open_inbox_item(&mut ui, "need");
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your reply"), "Half");
    assert!(has_button(&mut ui, "Send reply"));
}

const CLOSED_NOW: &str = "This was closed. It can't be answered now.";

/// The task the fixtures are from, which can be sent messages.
fn their_task() -> Value {
    with(task("t1", 12, "Ship the release"), json!({"control": {"can": {"send": true}}}))
}
/// A question that takes a typed answer, from a task the list knows, as the user is typing it.
fn typing_an_answer() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists_with(vec![their_task()], vec![question()], vec![], vec![]));
    app.go(&mut ui, Route::Inbox(None));
    app.open_inbox_item(&mut ui, "q");
    pump(&mut ui, &mut app);
    choose(&mut ui, "Monday");
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Your answer", "Because of the");
    (ui, app)
}
/// The task's question goes from the Inbox while it's open, as a newer message from the task closes it.
fn closed_under_them(ui: &mut Ui<Headless>, app: &mut App) -> Vec<Request> {
    app.news(ui, lists_with(vec![their_task()], vec![], vec![], vec![]));
    pump(ui, app)
}
fn closed_question() -> News {
    News::Answer(Answer::InboxItem(InboxItem::parse(&with(closed("q", NOW - 1000), json!({"from": from(), "sessionId": "t1", "questions": question()["questions"]}))).unwrap()))
}
fn enabled(ui: &mut Ui<Headless>, role: Role, name: &str) -> bool {
    control(ui, role, name).enabled
}

#[test]
fn an_item_closed_elsewhere_stays_on_the_page_and_says_so() {
    let (mut ui, mut app) = typing_an_answer();
    closed_under_them(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("q".into())), "the page stays");
    assert!(shows(&mut ui, "Which colour?"), "what it showed is still there: {}", page_text(&mut ui));
    assert!(has_label(&mut ui, CLOSED_NOW));
}

#[test]
fn what_is_typed_and_chosen_stays_when_it_closes_with_the_keyboard_in_it() {
    let (mut ui, mut app) = typing_an_answer();
    let field = control(&mut ui, Role::TextField, "Your answer").id;
    closed_under_them(&mut ui, &mut app);
    assert_eq!(focused(&mut ui).map(|info| info.id), Some(field), "the keyboard stays where it was");
    assert_eq!(value_of(&mut ui, "Your answer"), "Because of the");
    // And it's still where they were in it.
    type_text(&mut ui, " weather");
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your answer"), "Because of the weather");
    let controls = ui.describe();
    assert!(controls.iter().find(|i| i.role == Role::Checkbox && i.shown && i.name == "Monday").unwrap().state.checked);
}

#[test]
fn what_cant_work_now_is_disabled() {
    let (mut ui, mut app) = typing_an_answer();
    closed_under_them(&mut ui, &mut app);
    assert!(!enabled(&mut ui, Role::Button, "Answer"));
    assert!(!enabled(&mut ui, Role::Button, "Skip"));
    assert!(!enabled(&mut ui, Role::Checkbox, "Monday"));
    assert!(!ui.describe().into_iter().find(|i| i.role == Role::RadioGroup && i.shown).unwrap().enabled);
}

#[test]
fn what_is_typed_can_be_copied_after_it_closes() {
    let (mut ui, mut app) = typing_an_answer();
    closed_under_them(&mut ui, &mut app);
    press_with(&mut ui, Key::Character('a'), Mods::CTRL);
    press_with(&mut ui, Key::Character('c'), Mods::CTRL);
    pump(&mut ui, &mut app);
    assert_eq!(ui.clipboard(), "Because of the");
}

#[test]
fn hearing_how_it_ended_changes_nothing_being_typed() {
    let (mut ui, mut app) = typing_an_answer();
    let field = control(&mut ui, Role::TextField, "Your answer").id;
    let asked_now = closed_under_them(&mut ui, &mut app);
    assert!(asked(&asked_now, &Api::InboxItem("q".into())), "it asks how it ended");
    app.news(&mut ui, closed_question());
    pump(&mut ui, &mut app);
    assert_eq!(focused(&mut ui).map(|info| info.id), Some(field));
    assert_eq!(value_of(&mut ui, "Your answer"), "Because of the");
    assert!(has_label(&mut ui, CLOSED_NOW));
}

#[test]
fn a_closed_item_lives_in_history_with_its_row_selected() {
    let (mut ui, mut app) = typing_an_answer();
    closed_under_them(&mut ui, &mut app);
    app.news(&mut ui, closed_question());
    pump(&mut ui, &mut app);
    let selected = ui.get(app.list()).unwrap().selected_key().map(String::from);
    assert_eq!(selected.as_deref(), Some("c:q"), "{:?}", names(&mut ui, &app));
}

#[test]
fn a_need_closed_elsewhere_keeps_its_reply_and_enter_sends_nothing() {
    let (mut ui, mut app) = showing(need());
    type_into(&mut ui, &mut app, "Your reply", "Left, I");
    let field = control(&mut ui, Role::TextField, "Your reply").id;
    app.news(&mut ui, lists(vec![], vec![]));
    pump(&mut ui, &mut app);
    assert_eq!(focused(&mut ui).map(|info| info.id), Some(field));
    assert_eq!(value_of(&mut ui, "Your reply"), "Left, I");
    assert!(has_label(&mut ui, CLOSED_NOW));
    assert!(!enabled(&mut ui, Role::Button, "Send"));
    assert!(!enabled(&mut ui, Role::Button, "Left port"));
    press(&mut ui, Key::Enter);
    let requests = pump(&mut ui, &mut app);
    assert!(!requests.iter().any(|request| matches!(request, Request::Reply { .. })), "{requests:?}");
}

#[test]
fn an_approval_closed_elsewhere_stays_readable_with_nothing_to_press() {
    let (mut ui, mut app) = showing(approval());
    app.news(&mut ui, lists(vec![], vec![]));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("a".into())));
    assert!(shows(&mut ui, "Update the scout"));
    assert!(!enabled(&mut ui, Role::Button, "Allow"));
    assert!(!enabled(&mut ui, Role::Button, "Deny"));
    assert!(has_label(&mut ui, CLOSED_NOW));
}

#[test]
fn a_notification_read_elsewhere_stays_open_and_says_it_was_closed() {
    let (mut ui, mut app) = showing(notification());
    app.news(&mut ui, lists(vec![], vec![]));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("n".into())));
    assert!(shows(&mut ui, "The call ended."));
    assert!(has_label(&mut ui, "This was closed."));
    assert!(!enabled(&mut ui, Role::Button, "Mark read"));
}

#[test]
fn a_permission_answered_elsewhere_stays_on_the_page() {
    let (mut ui, mut app) = inbox_with(vec![], vec![permission()]);
    choose_row(&mut ui, &app, "p:perm");
    pump(&mut ui, &mut app);
    app.news(&mut ui, lists(vec![], vec![]));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Permission("perm".into()), "the page stays");
    assert!(shows(&mut ui, "Run `npm test`") || shows(&mut ui, "Run npm test"), "{}", page_text(&mut ui));
    assert!(has_label(&mut ui, CLOSED_NOW));
    assert!(!enabled(&mut ui, Role::Button, "Just this once"));
}

#[test]
fn a_permission_answered_here_leaves_the_page() {
    let (mut ui, mut app) = inbox_with(vec![], vec![permission()]);
    choose_row(&mut ui, &app, "p:perm");
    pump(&mut ui, &mut app);
    click(&mut ui, "No");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::PermissionAnswered("perm".into()));
    app.news(&mut ui, lists(vec![], vec![]));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(None));
}

#[test]
fn an_item_that_opens_again_can_be_answered_again_with_what_was_typed() {
    let (mut ui, mut app) = typing_an_answer();
    closed_under_them(&mut ui, &mut app);
    app.news(&mut ui, lists_with(vec![their_task()], vec![with(question(), json!({"revision": 4}))], vec![], vec![]));
    pump(&mut ui, &mut app);
    assert!(!has_label(&mut ui, CLOSED_NOW));
    assert!(enabled(&mut ui, Role::Button, "Answer"));
    assert_eq!(value_of(&mut ui, "Your answer"), "Because of the");
}

#[test]
fn what_was_typed_comes_back_with_a_closed_item_through_history() {
    let (mut ui, mut app) = typing_an_answer();
    closed_under_them(&mut ui, &mut app);
    app.news(&mut ui, closed_question());
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, closed_page(vec![with(closed("q", NOW - 1000), json!({"questions": question()["questions"]}))], None));
    pump(&mut ui, &mut app);
    choose_row(&mut ui, &app, "c:q");
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your answer"), "Because of the");
    assert!(has_label(&mut ui, CLOSED_NOW));
    assert!(!has_button(&mut ui, "Answer"));
    assert!(ui.describe().into_iter().find(|i| i.role == Role::Checkbox && i.shown && i.name == "Monday").unwrap().state.checked);
}

#[test]
fn a_closed_item_with_nothing_typed_shows_only_how_it_ended() {
    let (mut ui, mut app) = showing(question());
    closed_under_them(&mut ui, &mut app);
    app.news(&mut ui, closed_question());
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, closed_page(vec![with(closed("q", NOW - 1000), json!({"questions": question()["questions"]}))], None));
    pump(&mut ui, &mut app);
    choose_row(&mut ui, &app, "c:q");
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Your answer").is_none());
    assert!(shows(&mut ui, "Answered"), "{}", page_text(&mut ui));
    assert!(!has_label(&mut ui, CLOSED_NOW));
}

#[derive(Clone, Default)]
struct Files(Rc<RefCell<BTreeMap<String, Vec<u8>>>>);
impl Disk for Files {
    fn read(&mut self, name: &str, limit: usize) -> Option<Vec<u8>> {
        self.0.borrow().get(name).filter(|bytes| bytes.len() <= limit).cloned()
    }
    fn write(&mut self, name: &str, bytes: Vec<u8>) {
        self.0.borrow_mut().insert(name.to_string(), bytes);
    }
}
fn inbox_on(files: &Files, item: Value) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.attach_store(&mut ui, Store::open(Box::new(files.clone())));
    let id = item["id"].as_str().unwrap().to_string();
    app.news(&mut ui, lists(vec![item], vec![]));
    app.go(&mut ui, Route::Inbox(None));
    app.open_inbox_item(&mut ui, &id);
    pump(&mut ui, &mut app);
    (ui, app)
}
fn stored(files: &Files) -> String {
    files.0.borrow().get("drafts.json").map_or(String::new(), |bytes| String::from_utf8_lossy(bytes).into_owned())
}

#[test]
fn half_an_answer_comes_back_after_a_restart() {
    let files = Files::default();
    let (mut ui, mut app) = inbox_on(&files, question());
    choose(&mut ui, "Blue");
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Your answer", "Because");
    app.finish();
    let (mut ui, mut app) = inbox_on(&files, question());
    assert_eq!(value_of(&mut ui, "Your answer"), "Because");
    assert!(ui.describe().into_iter().find(|i| i.role == Role::RadioGroup && i.shown).unwrap().items[1].state.checked);
    let _ = pump(&mut ui, &mut app);
}

#[test]
fn half_a_reply_to_something_closed_since_comes_back_after_a_restart() {
    let files = Files::default();
    let (mut ui, mut app) = inbox_on(&files, need());
    type_into(&mut ui, &mut app, "Your reply", "Left, I");
    app.finish();
    let (mut ui, mut app) = opened();
    app.attach_store(&mut ui, Store::open(Box::new(files.clone())));
    app.news(&mut ui, lists(vec![], vec![]));
    app.go(&mut ui, Route::Inbox(Some("need".into())));
    assert!(asked(&pump(&mut ui, &mut app), &Api::InboxItem("need".into())));
    let closed = with(closed("need", NOW - 1000), json!({"text": "Plug in the drive", "needs": "Plug in the drive", "from": from(), "sessionId": "t1"}));
    app.news(&mut ui, News::Answer(Answer::InboxItem(InboxItem::parse(&closed).unwrap())));
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your reply"), "Left, I");
    assert!(has_label(&mut ui, CLOSED_NOW));
    assert!(!enabled(&mut ui, Role::Button, "Send"));
}

#[test]
fn a_secret_is_never_stored() {
    let files = Files::default();
    let (mut ui, mut app) = inbox_on(&files, secret());
    type_into(&mut ui, &mut app, "Your answer", "hunter2");
    app.finish();
    assert!(!stored(&files).contains("hunter2"), "{}", stored(&files));
    let (mut ui, _app) = inbox_on(&files, secret());
    assert_eq!(value_of(&mut ui, "Your answer"), "");
}

#[test]
fn a_draft_goes_once_the_answer_has_gone() {
    let files = Files::default();
    let (mut ui, mut app) = inbox_on(&files, need());
    type_into(&mut ui, &mut app, "Your reply", "Left, I");
    app.finish();
    assert!(stored(&files).contains("Left, I"));
    click(&mut ui, "Send");
    pump(&mut ui, &mut app);
    assert!(stored(&files).contains("Left, I"), "until it has gone");
    app.news(&mut ui, News::Replied("need".into()));
    pump(&mut ui, &mut app);
    app.finish();
    assert!(!stored(&files).contains("Left, I"));
}

#[test]
fn a_draft_stays_if_the_answer_fails() {
    let files = Files::default();
    let (mut ui, mut app) = inbox_on(&files, need());
    type_into(&mut ui, &mut app, "Your reply", "Left, I");
    click(&mut ui, "Send");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::AnswerFailed { id: "need".into(), status: None, why: "timed out".into() });
    pump(&mut ui, &mut app);
    app.finish();
    assert!(stored(&files).contains("Left, I"));
}

#[test]
fn a_draft_goes_when_the_user_clears_it() {
    let files = Files::default();
    let (mut ui, mut app) = inbox_on(&files, need());
    type_into(&mut ui, &mut app, "Your reply", "L");
    app.finish();
    assert!(stored(&files).contains("\"L\"") || stored(&files).contains("L"));
    press(&mut ui, Key::Backspace);
    pump(&mut ui, &mut app);
    app.finish();
    assert!(!stored(&files).contains("inbox:need"), "{}", stored(&files));
}

#[test]
fn what_is_typed_can_go_to_a_task_that_can_still_be_messaged() {
    let (mut ui, mut app) = typing_an_answer();
    closed_under_them(&mut ui, &mut app);
    click(&mut ui, "Send to task");
    let requests = pump(&mut ui, &mut app);
    let sent: Vec<(String, String)> = requests.iter().filter_map(|request| match request {
        Request::Send { session, text, .. } => Some((session.clone(), text.clone())),
        _ => None,
    }).collect();
    assert_eq!(sent, [("t1".to_string(), "Because of the".to_string())], "{requests:?}");
}

#[test]
fn sending_to_the_task_says_so_and_lets_go_of_the_draft() {
    let (mut ui, mut app) = typing_an_answer();
    closed_under_them(&mut ui, &mut app);
    click(&mut ui, "Send to task");
    let requests = pump(&mut ui, &mut app);
    let client_id = requests.iter().find_map(|request| match request {
        Request::Send { client_id, .. } => Some(client_id.clone()),
        _ => None,
    }).unwrap();
    app.news(&mut ui, News::Sent { session: "t1".into(), client_id });
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Sent to the task."));
    assert_eq!(value_of(&mut ui, "Your answer"), "");
    assert!(!has_button(&mut ui, "Send to task"));
}

#[test]
fn sending_to_the_task_that_fails_keeps_the_words_and_says_why() {
    let (mut ui, mut app) = typing_an_answer();
    closed_under_them(&mut ui, &mut app);
    click(&mut ui, "Send to task");
    let requests = pump(&mut ui, &mut app);
    let client_id = requests.iter().find_map(|request| match request {
        Request::Send { client_id, .. } => Some(client_id.clone()),
        _ => None,
    }).unwrap();
    assert!(!enabled(&mut ui, Role::Button, "Send to task"), "one at a time");
    app.news(&mut ui, News::SendFailed { session: "t1".into(), client_id: client_id.clone(), why: "timed out".into() });
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your answer"), "Because of the");
    assert!(has_label(&mut ui, "timed out"));
    click(&mut ui, "Send to task");
    let again = pump(&mut ui, &mut app);
    assert!(again.iter().any(|request| matches!(request, Request::Send { client_id: id, .. } if *id == client_id)), "the same send: {again:?}");
}

#[test]
fn a_task_that_cant_be_messaged_offers_nothing_to_send() {
    let (mut ui, mut app) = opened();
    let gone_quiet = with(task("t1", 12, "Ship the release"), json!({"control": {"can": {"send": false}}, "live": true}));
    app.news(&mut ui, lists_with(vec![gone_quiet.clone()], vec![question()], vec![], vec![]));
    app.go(&mut ui, Route::Inbox(None));
    app.open_inbox_item(&mut ui, "q");
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Your answer", "Because");
    app.news(&mut ui, lists_with(vec![gone_quiet], vec![], vec![], vec![]));
    pump(&mut ui, &mut app);
    assert!(!has_button(&mut ui, "Send to task"));
    assert!(has_label(&mut ui, CLOSED_NOW));
}

#[test]
fn a_secret_is_not_offered_to_the_task() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists_with(vec![their_task()], vec![secret()], vec![], vec![]));
    app.go(&mut ui, Route::Inbox(None));
    app.open_inbox_item(&mut ui, "s");
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Your answer", "hunter2");
    app.news(&mut ui, lists_with(vec![their_task()], vec![], vec![], vec![]));
    pump(&mut ui, &mut app);
    assert!(!has_button(&mut ui, "Send to task"));
    assert_eq!(control(&mut ui, Role::TextField, "Your answer").value, "•••••••", "it stays, masked");
}

#[test]
fn a_task_page_hears_of_a_permission_when_only_the_inbox_changes() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists_with(vec![task("t1", 7, "Deploy")], vec![], vec![], vec![]));
    app.open_task(&mut ui, "t1");
    pump(&mut ui, &mut app);
    assert!(!has_button(&mut ui, "Every time"));
    app.news(&mut ui, News::Answer(Answer::Inbox(vec![])));
    app.news(&mut ui, News::Answer(Answer::Permissions(vec![Permission::parse(&permission()).unwrap()])));
    pump(&mut ui, &mut app);
    assert!(has_button(&mut ui, "Every time"));
    app.news(&mut ui, News::Answer(Answer::Inbox(vec![])));
    app.news(&mut ui, News::Answer(Answer::Permissions(vec![])));
    pump(&mut ui, &mut app);
    assert!(!has_button(&mut ui, "Every time"));
}

#[test]
fn a_question_in_a_task_asks_for_its_pictures_and_shows_them() {
    let asking = with(pictured(), json!({"sessionId": "t1"}));
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists_with(vec![task("t1", 7, "Deploy")], vec![asking], vec![], vec![]));
    app.open_task(&mut ui, "t1");
    let requests = pump(&mut ui, &mut app);
    app.news(&mut ui, News::Page { session: "t1".into(), page: Default::default(), older: false });
    let later = pump(&mut ui, &mut app);
    assert!(requests.iter().chain(&later).any(|r| *r == Request::Image(BLOB.into())), "{requests:?} {later:?}");
    app.news(&mut ui, News::Image { blob: BLOB.into(), picture: Some(picture()) });
    pump(&mut ui, &mut app);
    let overview = control(&mut ui, Role::Image, "All of them");
    ui.invoke(overview.id, Action::Activate);
    pump(&mut ui, &mut app);
    assert!(ui.dialog_window().is_some(), "it enlarges there too");
}

#[test]
fn the_inbox_count_follows_the_rule() {
    let (ui, app) = inbox_with(
        vec![with(message(), json!({"id": "new", "seenAt": null})), message(), question(), notification(), with(notification(), json!({"id": "read", "seenAt": 1}))],
        vec![permission()],
    );
    // New, a question that waits, an unread notification, and a permission.
    assert_eq!(inbox_count(&ui, &app), Some(4));
}

// Keyboard.

fn on_the_list(ui: &mut Ui<Headless>, app: &mut App) {
    let list = app.list();
    ui.focus(list);
    pump(ui, app);
}

#[test]
fn j_and_k_walk_the_rows_and_stop_at_the_ends() {
    let (mut ui, mut app) = inbox_with(vec![message(), question()], vec![permission()]);
    on_the_list(&mut ui, &mut app);
    let go = |ui: &mut Ui<Headless>, app: &mut App, c: char| {
        type_text(ui, &c.to_string());
        pump(ui, app);
        app.route().clone()
    };
    assert_eq!(go(&mut ui, &mut app, 'j'), Route::Inbox(Some("m".into())), "with nothing open, the first");
    assert_eq!(go(&mut ui, &mut app, 'j'), Route::Inbox(Some("q".into())));
    assert_eq!(go(&mut ui, &mut app, 'j'), Route::Permission("perm".into()));
    assert_eq!(go(&mut ui, &mut app, 'j'), Route::Permission("perm".into()), "it stops");
    assert_eq!(go(&mut ui, &mut app, 'k'), Route::Inbox(Some("q".into())));
    assert_eq!(go(&mut ui, &mut app, 'K'), Route::Inbox(Some("m".into())));
    assert_eq!(go(&mut ui, &mut app, 'k'), Route::Inbox(Some("m".into())), "it stops");
}

#[test]
fn j_and_k_are_only_letters_in_a_field() {
    let (mut ui, mut app) = showing(need());
    type_into(&mut ui, &mut app, "Your reply", "jk");
    assert_eq!(value_of(&mut ui, "Your reply"), "jk");
    assert_eq!(app.route(), &Route::Inbox(Some("need".into())));
}

#[test]
fn j_and_k_leave_the_keyboard_on_the_list_and_nothing_is_typed() {
    let (mut ui, mut app) = inbox_with(vec![need(), question()], vec![]);
    on_the_list(&mut ui, &mut app);
    type_text(&mut ui, "j");
    pump(&mut ui, &mut app);
    assert_eq!(focused(&mut ui).map(|f| f.id), Some(app.list().into()));
    type_text(&mut ui, "j");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("q".into())));
    assert_eq!(focused(&mut ui).map(|f| f.id), Some(app.list().into()));
}

#[test]
fn enter_goes_on_to_what_answers_it() {
    let (mut ui, mut app) = inbox_with(vec![need()], vec![]);
    on_the_list(&mut ui, &mut app);
    type_text(&mut ui, "j");
    pump(&mut ui, &mut app);
    press(&mut ui, Key::Enter);
    pump(&mut ui, &mut app);
    assert_eq!(focused(&mut ui).unwrap().name, "Your reply");
}

#[test]
fn enter_goes_on_to_a_question_and_to_a_button() {
    let (mut ui, mut app) = inbox_with(vec![question(), message()], vec![]);
    on_the_list(&mut ui, &mut app);
    type_text(&mut ui, "j");
    pump(&mut ui, &mut app);
    press(&mut ui, Key::Enter);
    pump(&mut ui, &mut app);
    assert_eq!(focused(&mut ui).unwrap().role, Role::RadioGroup);
    on_the_list(&mut ui, &mut app);
    type_text(&mut ui, "j");
    pump(&mut ui, &mut app);
    press(&mut ui, Key::Enter);
    assert!(pump(&mut ui, &mut app).is_empty(), "it goes there, and that's all");
    assert_eq!(focused(&mut ui).unwrap().name, "Complete");
}

#[test]
fn letters_and_digits_never_answer_anything() {
    for item in [approval(), question(), message(), need(), notification()] {
        let (mut ui, mut app) = showing(item);
        on_the_list(&mut ui, &mut app);
        type_text(&mut ui, "adeyns12");
        assert!(pump(&mut ui, &mut app).is_empty());
    }
}

#[test]
fn arrow_keys_open_rows_and_leave_the_keyboard_on_the_list() {
    let (mut ui, mut app) = inbox_with(vec![message(), question()], vec![]);
    on_the_list(&mut ui, &mut app);
    press(&mut ui, Key::Down);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("m".into())));
    assert_eq!(focused(&mut ui).map(|f| f.id), Some(app.list().into()));
    press(&mut ui, Key::Down);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("q".into())));
}

#[test]
fn the_keys_open_history_too() {
    let (mut ui, mut app) = inbox_with(vec![], vec![]);
    on_the_list(&mut ui, &mut app);
    press(&mut ui, Key::Down);
    press(&mut ui, Key::Right);
    assert!(asked(&pump(&mut ui, &mut app), &Api::ClosedInbox { before: None, limit: 30 }));
}

// To-dos.

fn linked() -> Value {
    json!({"id": "t1", "number": 12, "title": "Ship the release", "state": "idle", "machine": "indite", "harness": "claude"})
}
fn todo() -> Value {
    json!({"id": "d1", "number": 7, "ref": "A7", "title": "Renew the certificate", "status": "open", "priority": "high", "details": "It **runs out** soon.", "nextStep": "Run the renewal.", "updatedAt": 5,
        "proposal": {"sendPrompt": "Next step for To-do A7", "startPrompt": "To-do A7: start", "tasks": [linked()], "blockedBy": []}})
}
fn todo_list(todos: Vec<Value>) -> News {
    News::Answer(Answer::Todos(TodoList { todos: todos.iter().filter_map(TodoItem::parse).collect(), projects: vec![] }))
}
fn todo_news(value: Value) -> News {
    News::Answer(Answer::Todo(TodoItem::parse(&value).unwrap()))
}
fn machines() -> Vec<Value> {
    vec![
        json!({"id": "m1", "name": "indite", "connected": true, "models": {
            "claude": {"models": [{"id": "opus", "name": "Opus", "efforts": ["low", "high"], "defaultEffort": "low", "supportsFastMode": true}, {"id": "small", "efforts": []}],
                       "defaultModel": "opus", "defaultEffort": "high", "permissionModes": [{"id": "default", "name": "Ask"}, {"id": "bypass", "name": "Never ask"}], "defaultPermissionMode": "bypass", "defaultFastMode": true},
            "pi": {"models": [], "permissionModes": []}}}),
        json!({"id": "m2", "name": "gone", "connected": false, "models": {"codex": {"models": []}}}),
        json!({"id": "m3", "name": "hidden", "connected": true, "defaultHidden": true}),
        json!({"id": "m4", "name": "vm", "connected": true, "vm": {"state": "running"}}),
    ]
}
/// The window in To-dos with these.
fn in_todos(todos: Vec<Value>) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists_with(vec![], vec![], vec![], machines()));
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    click(&mut ui, "To-dos");
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, &Api::Todos { status: "open".into() }), "{requests:?}");
    app.news(&mut ui, todo_list(todos));
    pump(&mut ui, &mut app);
    (ui, app)
}
/// The window on one To-do.
fn on_todo(value: Value) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = in_todos(vec![value]);
    choose_row(&mut ui, &app, "t:7");
    pump(&mut ui, &mut app);
    (ui, app)
}
fn run_todo(requests: &[Request]) -> Option<(String, String, String, RunTarget)> {
    requests.iter().find_map(|request| match request {
        Request::Api(Api::RunTodo { id, prompt, client_id, target }) => Some((id.clone(), prompt.clone(), client_id.clone(), target.clone())),
        _ => None,
    })
}

#[test]
fn the_to_dos_button_shows_them_beside_the_page() {
    let (mut ui, mut app) = in_todos(vec![todo()]);
    assert_eq!(names(&mut ui, &app), ["A7 · Renew the certificate"]);
    assert_eq!(details(&row(&ui, app.list(), "t:7")), ["Run the renewal."]);
    assert!(has_button(&mut ui, "New To-do"));
    nav(&mut ui, "Inbox");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(None));
    assert!(!has_button(&mut ui, "New To-do"));
    assert!(has_button(&mut ui, "To-dos"));
}

#[test]
fn with_no_to_dos_it_says_so_once_it_knows() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    click(&mut ui, "To-dos");
    pump(&mut ui, &mut app);
    assert_eq!(names(&mut ui, &app), ["Loading…"]);
    app.news(&mut ui, todo_list(vec![]));
    pump(&mut ui, &mut app);
    assert_eq!(names(&mut ui, &app), ["No open To-dos."]);
}

#[test]
fn only_what_is_open_is_listed() {
    let (mut ui, app) = in_todos(vec![todo(), with(todo(), json!({"id": "d2", "number": 8, "ref": "A8", "status": "done"}))]);
    assert_eq!(names(&mut ui, &app), ["A7 · Renew the certificate"]);
}

#[test]
fn a_to_do_says_what_it_is_and_what_is_next() {
    let (mut ui, app) = on_todo(todo());
    assert_eq!(app.route(), &Route::Todos { id: Some("7".into()), create: false });
    assert!(has_label(&mut ui, "Renew the certificate"));
    assert!(has_label(&mut ui, "A7 · Open · High"));
    let text = page_text(&mut ui);
    assert!(text.contains("It runs out soon."), "{text}");
    assert!(text.contains("Next step"), "{text}");
    assert!(text.contains("Run the renewal."), "{text}");
}

#[test]
fn opening_a_to_do_asks_for_all_of_it() {
    let (mut ui, mut app) = in_todos(vec![todo()]);
    choose_row(&mut ui, &app, "t:7");
    assert!(asked(&pump(&mut ui, &mut app), &Api::Todo("7".into())));
}

#[test]
fn a_link_to_a_to_do_finds_it() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::parse("#/todos/7"));
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, &Api::Todo("7".into())), "{requests:?}");
    assert!(has_label(&mut ui, "Loading…"));
    app.news(&mut ui, todo_news(todo()));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Renew the certificate"));
}

#[test]
fn a_to_do_that_cannot_be_had_says_why() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::parse("#/todos/99"));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::Todo("99".into()), status: Some(404), why: "Not found".into() });
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Not found"));
}

#[test]
fn a_new_to_do_needs_a_title_and_comes_from_a_form() {
    let (mut ui, mut app) = in_todos(vec![]);
    click(&mut ui, "New To-do");
    pump(&mut ui, &mut app);
    let form = ui.dialog_window().expect("a form");
    assert!(form.find(Role::Button, "Create").is_some());
    let create = form.find(Role::Button, "Create").unwrap();
    form.invoke(create.id, Action::Activate);
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(ui.dialog_window().is_some(), "it waits for a title");
    let form = ui.dialog_window().unwrap();
    assert_eq!(focused(form).unwrap().name, "Title");
    type_text(form, "Buy milk");
    let next = form.find(Role::TextField, "Next step").unwrap();
    form.focus(next.id);
    type_text(form, "Go to the shop");
    let create = form.find(Role::Button, "Create").unwrap();
    form.invoke(create.id, Action::Activate);
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, &Api::NewTodo { title: "Buy milk".into(), next_step: "Go to the shop".into() }), "{requests:?}");
    assert!(ui.dialog_window().is_none());
    let made = json!({"id": "d9", "number": 9, "ref": "A9", "title": "Buy milk", "status": "open"});
    app.news(&mut ui, todo_news(made));
    assert!(asked(&pump(&mut ui, &mut app), &Api::Todos { status: "open".into() }), "the list comes again");
}

#[test]
fn cancelling_a_new_to_do_makes_nothing() {
    let (mut ui, mut app) = in_todos(vec![]);
    click(&mut ui, "New To-do");
    pump(&mut ui, &mut app);
    press(ui.dialog_window().unwrap(), Key::Escape);
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(ui.dialog_window().is_none());
}

#[test]
fn a_link_can_ask_for_a_new_to_do() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::parse("#/todos/new"));
    pump(&mut ui, &mut app);
    assert!(ui.dialog_window().is_some());
}

#[test]
fn editing_sends_only_what_changed() {
    let (mut ui, mut app) = on_todo(todo());
    click(&mut ui, "Edit To-do");
    pump(&mut ui, &mut app);
    let form = ui.dialog_window().expect("a form");
    assert_eq!(form.find(Role::TextField, "Title").unwrap().value, "Renew the certificate");
    assert_eq!(form.find(Role::TextField, "Details").unwrap().value, "It **runs out** soon.");
    let next = form.find(Role::TextField, "Next step").unwrap();
    form.focus(next.id);
    type_text(form, " Today.");
    let save = form.find(Role::Button, "Save").unwrap();
    form.invoke(save.id, Action::Activate);
    let requests = pump(&mut ui, &mut app);
    let change = json!({"nextStep": "Run the renewal. Today."});
    assert!(asked(&requests, &Api::UpdateTodo { id: "d1".into(), change }), "{requests:?}");
    assert!(ui.dialog_window().is_none());
}

#[test]
fn editing_with_no_changes_sends_nothing() {
    let (mut ui, mut app) = on_todo(todo());
    click(&mut ui, "Edit To-do");
    pump(&mut ui, &mut app);
    let form = ui.dialog_window().unwrap();
    let save = form.find(Role::Button, "Save").unwrap();
    form.invoke(save.id, Action::Activate);
    assert!(pump(&mut ui, &mut app).is_empty());
}

#[test]
fn a_to_do_can_be_completed_and_then_only_read() {
    let (mut ui, mut app) = on_todo(todo());
    click(&mut ui, "Complete To-do");
    assert!(asked(&pump(&mut ui, &mut app), &Api::UpdateTodo { id: "d1".into(), change: json!({"status": "done"}) }));
    app.news(&mut ui, todo_news(with(todo(), json!({"status": "done"}))));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "A7 · Done · High"));
    assert!(!has_button(&mut ui, "Complete To-do"));
    assert!(!has_button(&mut ui, "Send"));
    assert!(has_label(&mut ui, "Renew the certificate"), "it's still there to read");
}

#[test]
fn a_change_that_fails_says_why() {
    let (mut ui, mut app) = on_todo(todo());
    click(&mut ui, "Complete To-do");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::UpdateTodo { id: "d1".into(), change: json!({}) }, status: Some(400), why: "Not allowed".into() });
    assert!(has_label(&mut ui, "Not allowed"));
}

#[test]
fn a_blocked_to_do_says_by_what_and_offers_no_next_step() {
    let mut blocked = todo();
    blocked["proposal"]["blockedBy"] = json!(["A1", "A2"]);
    let (mut ui, _app) = on_todo(blocked);
    assert!(has_label(&mut ui, "Blocked by A1, A2"));
    assert!(!has_button(&mut ui, "Send"));
}

#[test]
fn the_next_step_goes_to_a_linked_task() {
    let (mut ui, mut app) = on_todo(todo());
    let target = control(&mut ui, Role::Select, "Send next step to");
    assert_eq!(bare(&target.value), "#12 Ship the release");
    assert_eq!(value_of(&mut ui, "Prompt"), "Next step for To-do A7");
    click(&mut ui, "Send");
    let (id, prompt, _, target) = run_todo(&pump(&mut ui, &mut app)).expect("it goes");
    assert_eq!((id.as_str(), prompt.as_str()), ("d1", "Next step for To-do A7"));
    assert_eq!(target, RunTarget::Task("t1".into()));
}

#[test]
fn choosing_a_new_task_changes_the_prompt_unless_it_has_been_edited() {
    let (mut ui, mut app) = on_todo(todo());
    let target = control(&mut ui, Role::Select, "Send next step to");
    ui.invoke(target.id, Action::Choose(1));
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Prompt"), "To-do A7: start");
    assert!(has_button(&mut ui, "Start task"));
    ui.invoke(target.id, Action::Choose(0));
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Prompt"), "Next step for To-do A7");
    click(&mut ui, "Edit");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "!");
    pump(&mut ui, &mut app);
    ui.invoke(target.id, Action::Choose(1));
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Prompt"), "Next step for To-do A7!");
}

#[test]
fn a_task_waiting_on_the_user_says_so_and_leads_there() {
    let mut waiting = todo();
    waiting["proposal"]["tasks"][0]["decision"] = json!({"kind": "question", "item": "q1", "text": "Which?"});
    let (mut ui, mut app) = on_todo(waiting);
    assert!(has_label(&mut ui, "#12 is waiting for your answer."));
    click(&mut ui, "Open it");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("q1".into())));
}

#[test]
fn a_task_waiting_for_a_permission_says_approval() {
    let mut waiting = todo();
    waiting["proposal"]["tasks"][0]["decision"] = json!({"kind": "permission"});
    let (mut ui, mut app) = on_todo(waiting);
    assert!(has_label(&mut ui, "#12 is waiting for your approval."));
    click(&mut ui, "Open it");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("t1"));
}

/// A To-do with no linked task, and the form that asks where.
fn asking_where(value: Value) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = on_todo(value);
    click(&mut ui, "Start task");
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(ui.dialog_window().is_some(), "a form");
    (ui, app)
}
fn unlinked() -> Value {
    let mut value = todo();
    value["proposal"]["tasks"] = json!([]);
    value
}
fn select_value(form: &mut Ui<Headless>, name: &str) -> String {
    bare(&form.find(Role::Select, name).unwrap_or_else(|| panic!("no {name}")).value)
}
fn select_options(form: &mut Ui<Headless>, name: &str) -> Vec<String> {
    form.find(Role::Select, name).unwrap().items.into_iter().map(|item| bare(&item.name)).collect()
}

#[test]
fn starting_a_task_asks_where_with_what_each_machine_offers() {
    let (mut ui, _app) = asking_where(unlinked());
    let form = ui.dialog_window().unwrap();
    assert_eq!(select_options(form, "Machine"), ["indite", "gone · offline"], "hidden machines and VMs aren't offered");
    assert_eq!(select_value(form, "Machine"), "indite");
    assert_eq!(select_options(form, "Agent"), ["Claude", "Pi"]);
    assert_eq!(select_value(form, "Agent"), "Claude");
    assert_eq!(form.find(Role::TextField, "Folder").unwrap().value, "~");
    assert_eq!(select_options(form, "Model"), ["Opus", "small"]);
    assert_eq!(select_value(form, "Model"), "Opus");
    assert_eq!(select_value(form, "Reasoning effort"), "high", "the machine's default for its default model");
    assert_eq!(select_value(form, "Permissions"), "Never ask");
    assert!(form.find(Role::Checkbox, "Fast mode").unwrap().state.checked);
    assert_eq!(form.find(Role::TextField, "Prompt").unwrap().value, "To-do A7: start");
}

#[test]
fn a_start_goes_with_what_was_chosen() {
    let (mut ui, mut app) = asking_where(unlinked());
    assert!(!control(&mut ui, Role::Button, "Preparing…").enabled);
    let form = ui.dialog_window().unwrap();
    let start = form.find(Role::Button, "Start task").unwrap();
    form.invoke(start.id, Action::Activate);
    let requests = pump(&mut ui, &mut app);
    assert!(ui.dialog_window().is_none());
    let (id, prompt, _, target) = run_todo(&requests).expect("it goes");
    assert_eq!((id.as_str(), prompt.as_str()), ("d1", "To-do A7: start"));
    let RunTarget::Start(start) = target else { panic!() };
    assert_eq!((start.machine_id.as_str(), start.harness.as_str(), start.cwd.as_str()), ("m1", "claude", "~"));
    assert_eq!((start.model.as_deref(), start.effort.as_deref(), start.permission_mode.as_deref(), start.fast_mode), (Some("opus"), Some("high"), Some("bypass"), Some(true)));
    assert!(has_label(&mut ui, "Starts a task on indite · claude · ~"));
}

#[test]
fn another_model_brings_its_own_efforts_and_may_have_no_fast_mode() {
    let (mut ui, mut app) = asking_where(unlinked());
    let form = ui.dialog_window().unwrap();
    let model = form.find(Role::Select, "Model").unwrap();
    form.invoke(model.id, Action::Choose(1));
    pump(&mut ui, &mut app);
    let form = ui.dialog_window().unwrap();
    assert_eq!(select_value(form, "Model"), "small");
    assert!(select_options(form, "Reasoning effort").is_empty());
    assert!(!form.find(Role::Checkbox, "Fast mode").unwrap().enabled);
    let start = form.find(Role::Button, "Start task").unwrap();
    form.invoke(start.id, Action::Activate);
    let (_, _, _, target) = run_todo(&pump(&mut ui, &mut app)).expect("it goes");
    let RunTarget::Start(start) = target else { panic!() };
    assert_eq!((start.model.as_deref(), start.effort, start.fast_mode), (Some("small"), None, None));
}

#[test]
fn another_machine_brings_its_own_agents() {
    let (mut ui, mut app) = asking_where(unlinked());
    let form = ui.dialog_window().unwrap();
    let machine = form.find(Role::Select, "Machine").unwrap();
    form.invoke(machine.id, Action::Choose(1));
    pump(&mut ui, &mut app);
    let form = ui.dialog_window().unwrap();
    assert_eq!(select_options(form, "Agent"), ["Codex"]);
    assert_eq!(select_value(form, "Agent"), "Codex");
}

#[test]
fn what_the_server_suggests_is_what_it_starts_with() {
    let mut value = unlinked();
    value["proposal"]["start"] = json!({"machineId": "m2", "harness": "codex", "cwd": "/work"});
    let (mut ui, _app) = asking_where(value);
    let form = ui.dialog_window().unwrap();
    assert_eq!(select_value(form, "Machine"), "gone · offline");
    assert_eq!(select_value(form, "Agent"), "Codex");
    assert_eq!(form.find(Role::TextField, "Folder").unwrap().value, "/work");
}

#[test]
fn a_start_needs_a_prompt() {
    let (mut ui, mut app) = asking_where(unlinked());
    let form = ui.dialog_window().unwrap();
    let prompt = form.find(Role::TextField, "Prompt").unwrap();
    form.focus(prompt.id);
    press_with(form, Key::Character('a'), Mods::CTRL);
    press(form, Key::Backspace);
    let start = form.find(Role::Button, "Start task").unwrap();
    form.invoke(start.id, Action::Activate);
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(ui.dialog_window().is_some(), "it waits for one");
}

#[test]
fn cancelling_a_start_goes_back_to_how_it_was() {
    let (mut ui, mut app) = asking_where(unlinked());
    press(ui.dialog_window().unwrap(), Key::Escape);
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(ui.dialog_window().is_none());
    assert!(control(&mut ui, Role::Button, "Start task").enabled);
}

#[test]
fn a_to_dos_run_says_how_it_is_going_and_locks_what_it_went_with() {
    let (mut ui, mut app) = on_todo(todo());
    click(&mut ui, "Send");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Run { id: "d1".into(), run: Some(run("sent", "send", Some(12))) }));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Sending…"));
    assert!(!control(&mut ui, Role::Select, "Send next step to").enabled);
    let mut landed = todo();
    landed["proposal"]["lastRun"] = json!({"clientMessageId": "c", "commandId": "command", "kind": "send", "state": "accepted", "task": {"id": "t1", "number": 12}, "at": 9});
    app.news(&mut ui, todo_news(landed));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Sent to #12"));
    assert!(has_button(&mut ui, "Send again"));
    assert!(control(&mut ui, Role::Select, "Send next step to").enabled);
}

#[test]
fn a_change_from_elsewhere_comes_in_without_losing_an_edited_prompt() {
    let (mut ui, mut app) = on_todo(todo());
    click(&mut ui, "Edit");
    pump(&mut ui, &mut app);
    type_text(&mut ui, " carefully");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Todo("d1".into()));
    assert!(asked(&pump(&mut ui, &mut app), &Api::Todo("7".into())));
    app.news(&mut ui, todo_news(with(todo(), json!({"title": "Renew it now", "updatedAt": 9}))));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Renew it now"));
    assert_eq!(value_of(&mut ui, "Prompt"), "Next step for To-do A7 carefully");
}

#[test]
fn a_to_do_closed_elsewhere_keeps_the_edited_prompt_and_the_keyboard() {
    let (mut ui, mut app) = on_todo(todo());
    click(&mut ui, "Edit");
    pump(&mut ui, &mut app);
    type_text(&mut ui, " carefully");
    pump(&mut ui, &mut app);
    let editor = control(&mut ui, Role::TextField, "Prompt").id;
    assert_eq!(focused(&mut ui).map(|info| info.id), Some(editor));
    app.news(&mut ui, todo_news(with(todo(), json!({"status": "done", "updatedAt": 9}))));
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Prompt"), "Next step for To-do A7 carefully");
    assert_eq!(focused(&mut ui).map(|info| info.role), Some(Role::TextField), "the keyboard stays in it");
    assert!(has_label(&mut ui, "This To-do was closed. It can't be sent now."));
    assert!(!enabled(&mut ui, Role::Button, "Send"));
}

#[test]
fn a_to_do_closed_elsewhere_with_nothing_edited_just_shows_it_closed() {
    let (mut ui, mut app) = on_todo(todo());
    app.news(&mut ui, todo_news(with(todo(), json!({"status": "done", "updatedAt": 9}))));
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Prompt").is_none());
    assert!(!has_label(&mut ui, "This To-do was closed. It can't be sent now."));
    assert!(has_label(&mut ui, "Renew the certificate"), "the page stays");
}

#[test]
fn a_change_to_another_to_do_only_changes_the_list() {
    let (mut ui, mut app) = on_todo(todo());
    app.news(&mut ui, News::Todo("other".into()));
    let requests = pump(&mut ui, &mut app);
    assert!(asked(&requests, &Api::Todos { status: "open".into() }));
    assert!(!asked(&requests, &Api::Todo("7".into())));
}

#[test]
fn j_and_k_walk_the_to_dos_too() {
    let second = with(todo(), json!({"id": "d2", "number": 8, "ref": "A8", "title": "Another"}));
    let (mut ui, mut app) = in_todos(vec![todo(), second]);
    on_the_list(&mut ui, &mut app);
    type_text(&mut ui, "j");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "j");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Todos { id: Some("8".into()), create: false });
}

#[test]
fn the_narrowest_window_still_shows_the_answer_buttons() {
    let (mut ui, mut app) = opened_in("en", oscar_webb3::MIN_WIDTH, oscar_webb3::MIN_HEIGHT);
    app.news(&mut ui, lists(vec![question()], vec![]));
    app.open_inbox_item(&mut ui, "q");
    pump(&mut ui, &mut app);
    let answer = control(&mut ui, Role::Button, "Answer");
    assert!(answer.rect.w > 0 && answer.rect.y + answer.rect.h as i32 <= oscar_webb3::MIN_HEIGHT as i32);
}

// What it looks like: pictures to read, in `target/webb3-inbox`.

fn shot(ui: &mut Ui<Headless>, locale: &str, name: &str) {
    ui.frame().unwrap();
    save(ui, locale, name);
}
fn save(ui: &Ui<Headless>, locale: &str, name: &str) {
    let canvas = ui.canvas();
    let (width, height) = (canvas.width(), canvas.height());
    let bytes: Vec<u8> = canvas.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("target/webb3-inbox");
    fs::create_dir_all(&directory).unwrap();
    let file = fs::File::create(directory.join(format!("{locale}-{name}.png"))).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
}
fn colored_picture(width: u32, height: u32) -> Arc<Picture> {
    let pixels = (0..width * height).map(|at| {
        let (x, y) = (at % width, at / width);
        (x * 255 / width) << 16 | (y * 255 / height) << 8 | 0x60
    });
    Arc::new(Picture::new(width, height, pixels.collect()).unwrap())
}

/// What a page looks like once what's open on it has closed elsewhere, with something being written.
fn closed_scenes(locale: &str) {
    let (mut ui, mut app) = opened_in(locale, WIDTH, HEIGHT);
    let items = |inbox: Vec<Value>, permissions: Vec<Value>| lists_with(vec![their_task()], inbox, permissions, vec![]);
    app.news(&mut ui, items(vec![question()], vec![]));
    app.go(&mut ui, Route::Inbox(Some("q".into())));
    pump(&mut ui, &mut app);
    let fields: Vec<_> = ui.describe().into_iter().filter(|info| info.role == Role::TextField && info.shown).collect();
    ui.focus(fields.last().unwrap().id);
    type_text(&mut ui, "Because of the weather");
    pump(&mut ui, &mut app);
    app.news(&mut ui, items(vec![], vec![]));
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "closed-question");

    let (mut ui, mut app) = opened_in(locale, WIDTH, HEIGHT);
    app.news(&mut ui, items(vec![need()], vec![]));
    app.go(&mut ui, Route::Inbox(Some("need".into())));
    pump(&mut ui, &mut app);
    let fields: Vec<_> = ui.describe().into_iter().filter(|info| info.role == Role::TextField && info.shown).collect();
    ui.focus(fields.last().unwrap().id);
    type_text(&mut ui, "Left, I think");
    pump(&mut ui, &mut app);
    app.news(&mut ui, items(vec![], vec![]));
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "closed-need");

    let (mut ui, mut app) = opened_in(locale, WIDTH, HEIGHT);
    app.news(&mut ui, items(vec![], vec![permission()]));
    app.go(&mut ui, Route::Permission("perm".into()));
    pump(&mut ui, &mut app);
    app.news(&mut ui, items(vec![], vec![]));
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "closed-permission");

    let (mut ui, mut app) = opened_in(locale, WIDTH, HEIGHT);
    app.news(&mut ui, items(vec![notification()], vec![]));
    app.go(&mut ui, Route::Inbox(Some("n".into())));
    pump(&mut ui, &mut app);
    app.news(&mut ui, items(vec![], vec![]));
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "closed-notification");
}

fn scenes(locale: &str) {
    closed_scenes(locale);
    let open = || opened_in(locale, WIDTH, HEIGHT);
    let every = vec![with(message(), json!({"seenAt": null})), notification(), need(), question(), approval(), proposal(), secret()];
    let sessions = vec![task("t1", 12, "Ship the release")];
    let filled = |ui: &mut Ui<Headless>, app: &mut App| {
        app.news(ui, lists_with(sessions.clone(), every.clone(), vec![permission(), empty_permission()], machines()));
    };
    for (name, route) in [
        ("message", Route::Inbox(Some("m".into()))),
        ("notification", Route::Inbox(Some("n".into()))),
        ("need", Route::Inbox(Some("need".into()))),
        ("question", Route::Inbox(Some("q".into()))),
        ("approval", Route::Inbox(Some("a".into()))),
        ("proposal", Route::Inbox(Some("pr".into()))),
        ("secret", Route::Inbox(Some("s".into()))),
        ("permission", Route::Permission("perm".into())),
        ("permission-empty", Route::Permission("site".into())),
    ] {
        let (mut ui, mut app) = open();
        filled(&mut ui, &mut app);
        app.go(&mut ui, route);
        pump(&mut ui, &mut app);
        shot(&mut ui, locale, name);
    }

    let (mut ui, mut app) = open();
    app.news(&mut ui, lists(vec![], vec![]));
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "empty");

    let (mut ui, mut app) = open();
    app.news(&mut ui, lists(vec![pictured()], vec![]));
    app.open_inbox_item(&mut ui, "p");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Image { blob: BLOB.into(), picture: Some(colored_picture(640, 300)) });
    app.news(&mut ui, News::Image { blob: BLOB2.into(), picture: Some(colored_picture(300, 200)) });
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "pictures");
    let overview = ui.find(Role::Image, "All of them").unwrap();
    ui.invoke(overview.id, Action::Activate);
    pump(&mut ui, &mut app);
    let dialog = ui.dialog_window().unwrap();
    dialog.frame().unwrap();
    save(dialog, locale, "picture-enlarged");

    let (mut ui, mut app) = open();
    app.news(&mut ui, lists(vec![], vec![]));
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    toggle_history(&mut ui, &app);
    pump(&mut ui, &mut app);
    app.news(&mut ui, closed_page(vec![closed("c1", NOW - 60_000), closed("c2", NOW - 7_200_000)], Some("more")));
    pump(&mut ui, &mut app);
    choose_row(&mut ui, &app, "c:c1");
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "history");

    let (mut ui, mut app) = open();
    app.news(&mut ui, lists(vec![question()], vec![]));
    app.open_inbox_item(&mut ui, "q");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::AnswerFailed { id: "q".into(), status: Some(400), why: "That was already answered.".into() });
    pump(&mut ui, &mut app);
    let answered = with(closed("q", NOW - 1000), json!({"questions": question()["questions"], "answer": {"answers": {"one": ["Red"], "many": ["Monday"], "why": ["Because"]}}}));
    app.news(&mut ui, News::Answer(Answer::InboxItem(InboxItem::parse(&answered).unwrap())));
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "already-answered");

    let long_words = "A rather long sentence that goes on for longer than any line can, so that it has to wrap at least once somewhere and possibly more than that.";
    let long = json!({"id": "long", "kind": "question", "state": "open", "createdAt": NOW - 90_000, "seenAt": 1, "text": long_words, "sessionId": "t1",
        "from": {"id": "t1", "number": 1234, "title": long_words},
        "questions": [{"id": "l", "question": long_words, "options": [{"label": long_words, "description": long_words}, {"label": "Short"}], "other": true},
                      {"id": "m", "question": "And which of these?", "multiSelect": true, "options": [{"label": long_words, "description": long_words}]}]});
    let (mut ui, mut app) = opened_in(locale, oscar_webb3::MIN_WIDTH, oscar_webb3::MIN_HEIGHT);
    app.news(&mut ui, lists(vec![long, with(need(), json!({"replies": [long_words, "Yes", "No"]}))], vec![]));
    app.open_inbox_item(&mut ui, "long");
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "long-narrow");
    app.open_inbox_item(&mut ui, "need");
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "need-narrow");

    let second = with(todo(), json!({"id": "d2", "number": 8, "ref": "A8", "title": "Order new drives", "nextStep": ""}));
    let mut decided = todo();
    decided["proposal"]["tasks"][0]["decision"] = json!({"kind": "question", "item": "q1"});
    let (mut ui, mut app) = opened_in(locale, WIDTH, HEIGHT);
    app.news(&mut ui, lists_with(vec![], vec![], vec![], machines()));
    app.go(&mut ui, Route::Todos { id: None, create: false });
    pump(&mut ui, &mut app);
    app.news(&mut ui, todo_list(vec![decided.clone(), second]));
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "todos");
    choose_row(&mut ui, &app, "t:7");
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "todo");

    app.go(&mut ui, Route::Todos { id: None, create: true });
    pump(&mut ui, &mut app);
    let dialog = ui.dialog_window().unwrap();
    dialog.frame().unwrap();
    save(dialog, locale, "todo-new");
    press(ui.dialog_window().unwrap(), Key::Escape);
    pump(&mut ui, &mut app);

    let (mut ui, mut app) = open();
    app.news(&mut ui, lists_with(vec![], vec![], vec![], machines()));
    app.go(&mut ui, Route::Todos { id: None, create: false });
    pump(&mut ui, &mut app);
    let mut new_only = unlinked();
    new_only["proposal"]["start"] = json!({"machineId": "m1", "harness": "claude", "cwd": "/work/dross"});
    app.news(&mut ui, todo_list(vec![new_only]));
    pump(&mut ui, &mut app);
    choose_row(&mut ui, &app, "t:7");
    pump(&mut ui, &mut app);
    shot(&mut ui, locale, "todo-new-task");
    let start = ui.intl().format(&oscar_webb3::m::todos_start_task());
    let button = ui.describe().into_iter().find(|i| i.role == Role::Button && i.shown && bare(&i.name).contains(&start)).expect("the button");
    ui.invoke(button.id, Action::Activate);
    pump(&mut ui, &mut app);
    let dialog = ui.dialog_window().unwrap();
    dialog.frame().unwrap();
    save(dialog, locale, "start-chooser");
}

#[test]
#[ignore = "takes minutes: run it to read the pictures"]
fn every_kind_in_every_kind_of_language() {
    for locale in ["en", "en-XA", "ar-XB"] {
        scenes(locale);
    }
}

#[test]
fn nothing_is_said_to_be_on_screen_of_an_item_closed_under_the_user() {
    let (mut ui, mut app) = typing_an_answer();
    closed_under_them(&mut ui, &mut app);
    let answered = pump(&mut ui, &mut app);
    assert!(!answered.iter().any(|request| matches!(request, Request::Reply { .. })));
    assert!(!asked(&answered, &Api::MarkSeen(vec!["q".into()])));
}

#[test]
fn an_item_closed_under_a_page_in_another_section_is_there_on_coming_back() {
    let (mut ui, mut app) = typing_an_answer();
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    let requests = closed_under_them(&mut ui, &mut app);
    assert!(asked(&requests, &Api::InboxItem("q".into())), "{requests:?}");
    app.news(&mut ui, closed_question());
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Inbox(Some("q".into())));
    pump(&mut ui, &mut app);
    assert_eq!(value_of(&mut ui, "Your answer"), "Because of the");
    assert!(has_label(&mut ui, CLOSED_NOW));
}

#[test]
fn clearing_what_was_typed_for_something_closed_lets_it_go() {
    let files = Files::default();
    let (mut ui, mut app) = inbox_on(&files, need());
    type_into(&mut ui, &mut app, "Your reply", "L");
    app.news(&mut ui, lists(vec![], vec![]));
    pump(&mut ui, &mut app);
    press(&mut ui, Key::Backspace);
    pump(&mut ui, &mut app);
    app.finish();
    assert!(!stored(&files).contains("inbox:need"), "{}", stored(&files));
}

#[test]
fn what_was_sent_to_the_task_goes_from_the_draft_even_if_the_user_has_left() {
    let files = Files::default();
    let (mut ui, mut app) = opened();
    app.attach_store(&mut ui, Store::open(Box::new(files.clone())));
    app.news(&mut ui, lists_with(vec![their_task()], vec![need()], vec![], vec![]));
    app.go(&mut ui, Route::Inbox(None));
    app.open_inbox_item(&mut ui, "need");
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Your reply", "Left, I");
    app.news(&mut ui, lists_with(vec![their_task()], vec![], vec![], vec![]));
    pump(&mut ui, &mut app);
    click(&mut ui, "Send to task");
    let requests = pump(&mut ui, &mut app);
    let client_id = requests.iter().find_map(|request| match request {
        Request::Send { client_id, .. } => Some(client_id.clone()),
        _ => None,
    }).unwrap();
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Sent { session: "t1".into(), client_id });
    pump(&mut ui, &mut app);
    app.finish();
    assert!(!stored(&files).contains("Left, I"), "{}", stored(&files));
}

#[test]
fn the_page_stays_scrolled_where_it_was_when_it_closes() {
    let (mut ui, mut app) = opened_in("en", WIDTH, 420);
    app.news(&mut ui, lists_with(vec![their_task()], vec![question()], vec![], vec![]));
    app.go(&mut ui, Route::Inbox(Some("q".into())));
    pump(&mut ui, &mut app);
    type_into(&mut ui, &mut app, "Your answer", "Because");
    let before = control(&mut ui, Role::TextField, "Your answer").rect;
    app.news(&mut ui, lists_with(vec![their_task()], vec![], vec![], vec![]));
    pump(&mut ui, &mut app);
    assert_eq!(control(&mut ui, Role::TextField, "Your answer").rect.y, before.y);
}
