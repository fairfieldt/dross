use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{Action, BackendEvent, Event, Headless, Input, Key, Mods, Role, Scale, Ui, UiOptions};
use oscar_webb3::{
    App, Disk, HEIGHT, MIN_HEIGHT, MIN_WIDTH, News, Request, Store, WIDTH,
    api::{Command, InboxItem, Item, Machine, Page, Permission, Session},
    endpoints::{Answer, Api},
    route::Route,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn text() -> TextSystem {
    let mut system = TextSystem::new(1 << 20);
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for font in ["fonts/NotoSans-Regular.ttf", "fonts/NotoSans-Bold.ttf", "fonts/NotoSans-Italic.ttf", "fonts/NotoSansMono-Regular.ttf"] {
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
fn opened() -> (Ui<Headless>, App) {
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: Scale::ONE, text: text(), intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let app = App::build(&mut ui, random);
    ui.frame().unwrap();
    (ui, app)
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
/// A live task, its state from the group it's meant for.
fn session(id: &str, number: i64, title: &str, lifecycle: &str) -> Value {
    let state = match lifecycle {
        "waiting" => "awaitingInput",
        "working" => "running",
        _ => "idle",
    };
    json!({"id": id, "number": number, "title": title, "lifecycle": lifecycle, "state": state, "machineName": "m1", "project": "p",
           "createdAt": number, "headSeq": 5, "epoch": 1, "reviewed": true, "live": true, "harness": "claude",
           "control": {"can": {"send": true, "interrupt": true}}, "brandNew": {"field": 1}})
}
fn lists(sessions: Vec<Value>, inbox: Vec<Value>, permissions: Vec<Value>, machines: Vec<Value>) -> News {
    News::Lists {
        sessions: sessions.iter().filter_map(Session::parse).collect(),
        inbox: inbox.iter().filter_map(InboxItem::parse).collect(),
        permissions: permissions.iter().filter_map(Permission::parse).collect(),
        machines: machines.iter().filter_map(Machine::parse).collect(),
    }
}
fn agent(id: &str, ord: i64, text: &str) -> Item {
    Item::parse(&json!({"id": id, "ord": ord, "seq": ord, "kind": "agentMessage",
                        "content": [{"type": "text", "text": text}]})).unwrap()
}
fn page_of(session: &str, items: Vec<Item>) -> News {
    News::Page { session: session.into(), page: Page { epoch: 1, head_seq: 5, has_more: false, items, ..Page::default() }, older: false }
}
fn page(items: Vec<Item>, has_more: bool) -> News {
    News::Page { session: "a".into(), page: Page { epoch: 1, head_seq: 5, has_more, items, ..Page::default() }, older: false }
}
fn has_label(ui: &mut Ui<Headless>, name: &str) -> bool {
    ui.find(Role::Label, name).is_some()
}
/// The open transcript's text, a line per block.
fn transcript_text(ui: &mut Ui<Headless>) -> String {
    ui.frame().unwrap();
    let value = ui.describe().into_iter().find(|i| i.role == Role::Document).expect("a transcript").value;
    value.chars().filter(|c| !matches!(c, '\u{2068}' | '\u{2069}')).collect()
}
fn shows(ui: &mut Ui<Headless>, line: &str) -> bool {
    transcript_text(ui).lines().any(|l| l == line)
}
fn says(ui: &mut Ui<Headless>, words: &str) -> bool {
    transcript_text(ui).contains(words)
}
/// Uses what's named this in the transcript: a row, a link or a Copy button.
fn use_control(ui: &mut Ui<Headless>, app: &mut App, name: &str) -> Vec<Request> {
    ui.frame().unwrap();
    let info = ui.describe().into_iter().find(|i| i.role == Role::Document).unwrap();
    let controls = ui.get(app.transcript()).unwrap().controls();
    let at = controls.iter().position(|c| c.replace(['\u{2068}', '\u{2069}'], "") == name).unwrap_or_else(|| panic!("no {name} in {controls:?}"));
    ui.invoke(info.id, Action::Choose(at));
    pump(ui, app)
}
fn user(id: &str, ord: i64, text: &str, extra: Value) -> Item {
    let mut value = json!({"id": id, "ord": ord, "seq": ord, "kind": "userMessage", "origin": "human",
                           "content": [{"type": "text", "text": text}]});
    for (k, v) in extra.as_object().unwrap() {
        value[k] = v.clone();
    }
    Item::parse(&value).unwrap()
}
const BLOB: &str = "aa00000000000000000000000000000000000000000000000000000000000000";
const BLOB2: &str = "bb00000000000000000000000000000000000000000000000000000000000000";
fn small_picture() -> std::sync::Arc<oscar_ui::widgets::Picture> {
    std::sync::Arc::new(oscar_ui::widgets::Picture::new(4, 2, vec![0xff0000; 8]).unwrap())
}
fn with_picture(id: &str, ord: i64, part: Value) -> Item {
    Item::parse(&json!({"id": id, "ord": ord, "seq": ord, "kind": "agentMessage",
                        "content": [{"type": "text", "text": "Look:"}, part]})).unwrap()
}
fn shown_pictures(ui: &Ui<Headless>, app: &App) -> Vec<String> {
    ui.get(app.transcript()).unwrap().pictures().into_iter().map(|p| p.0).collect()
}
fn type_text(ui: &mut Ui<Headless>, text: &str) {
    ui.type_text(text);
}
fn click(ui: &mut Ui<Headless>, name: &str) {
    let button = ui.find(Role::Button, name).unwrap_or_else(|| panic!("no button {name}"));
    ui.invoke(button.id, Action::Activate);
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
/// Goes to a section by the sidebar.
fn nav(ui: &mut Ui<Headless>, name: &str) {
    ui.frame().unwrap();
    let sidebar = ui.describe().into_iter().find(|i| i.role == Role::Navigation && i.items.iter().any(|item| item.name == name)).expect(name);
    let at = sidebar.items.iter().position(|item| item.name == name).unwrap();
    ui.invoke(sidebar.id, Action::Choose(at));
}
fn one_task() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting")], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Open("a".into()), Request::Watch(Some("a".into())), Request::Api(Api::Commands("a".into()))]);
    (ui, app)
}

#[test]
fn tasks_are_grouped_and_a_bad_row_is_skipped() {
    let (mut ui, mut app) = opened();
    app.news(
        &mut ui,
        lists(
            vec![session("a", 1, "First", "done"), json!({"title": "no id"}), session("b", 2, "Second", "waiting"), session("c", 3, "Third", "waiting")],
            vec![],
            vec![],
            vec![],
        ),
    );
    ui.frame().unwrap();
    let list = ui.describe().into_iter().find(|i| i.role == Role::List && i.items.iter().any(|item| item.name.contains("First"))).unwrap();
    let want = ["Needs you", "#3 Third", "#2 Second", "Done", "#1 First"];
    let got: Vec<&str> = list.items.iter().map(|item| item.name.as_str()).collect();
    assert_eq!(got, want);
}

#[test]
fn a_task_shows_its_messages_with_no_marks_and_adds_live_ones() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i1", 1, "**Done**: see `main`\n```\nlet x = 1;\n```\nThat is all")], false));
    assert!(shows(&mut ui, "Agent"));
    assert!(shows(&mut ui, "Done: see main"));
    assert!(shows(&mut ui, "let x = 1;"));
    assert!(shows(&mut ui, "That is all"));
    app.news(&mut ui, News::Item("a".into(), agent("i2", 2, "Next")));
    assert!(shows(&mut ui, "Next"));
    // The same item again changes its text in place.
    app.news(&mut ui, News::Item("a".into(), agent("i2", 2, "Next, longer")));
    assert!(!shows(&mut ui, "Next"));
    assert!(shows(&mut ui, "Next, longer"));
    // A different task's item is ignored.
    app.news(&mut ui, News::Item("other".into(), agent("i3", 3, "Elsewhere")));
    assert!(!says(&mut ui, "Elsewhere"));
}

#[test]
fn harness_context_folds_away_and_terminal_codes_do_not_show() {
    let (mut ui, mut app) = one_task();
    let human = user("u", 1, "<system-reminder>secret\nstuff</system-reminder>Hello <b>there</b>", json!({}));
    let tool = Item::parse(&json!({"id": "t", "ord": 2, "seq": 2, "kind": "toolCall", "status": "failed",
        "call": {"tool": {"kind": "exec", "name": "Bash"}, "title": "\u{1b}[31mls\u{1b}[0m -l\nmore", "exitCode": 2,
                 "input": {"command": "ls -l"},
                 "output": {"parts": [{"type": "text", "text": "\u{1b}[31mx\u{1b}[0m"}]}}})).unwrap();
    app.news(&mut ui, page(vec![human, tool], false));
    assert!(shows(&mut ui, "Hello <b>there</b>"));
    assert!(shows(&mut ui, "System reminder secret"));
    assert!(!says(&mut ui, "stuff"));
    assert!(shows(&mut ui, "Run Failed ls -l"));
    assert!(!says(&mut ui, "Exit code"));
    use_control(&mut ui, &mut app, "Run Failed ls -l");
    assert!(shows(&mut ui, "Exit code 2"));
    assert!(shows(&mut ui, "x"));
    assert!(!says(&mut ui, "\u{1b}"));
    use_control(&mut ui, &mut app, "System reminder secret");
    assert!(says(&mut ui, "stuff"));
}

#[test]
fn a_tag_quoted_by_the_user_stays_their_words() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![], false));
    for (at, tag) in ["webb3-message", "webb3-task-notification", "webb3-nothing-known", "task-notification"].iter().enumerate() {
        let text = format!("Why did <{tag} name=\"x\">this</{tag}> show?");
        app.news(&mut ui, News::Item("a".into(), user(&format!("u{at}"), at as i64 + 1, &text, json!({}))));
        assert!(shows(&mut ui, &text), "{tag}: {}", transcript_text(&mut ui));
    }
    assert!(!says(&mut ui, "Event"));
}

#[test]
fn the_same_tag_from_webb3_is_read_as_webb3s() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![], false));
    let from = json!({"sender": "webb3", "origin": "peer"});
    let text = "<webb3-message name=\"Builder\" id=\"t9\" machine=\"m1\" harness=\"claude\">Please **review**</webb3-message>";
    app.news(&mut ui, News::Item("a".into(), user("u", 1, text, from)));
    assert!(!says(&mut ui, "webb3-message"));
    assert!(shows(&mut ui, "Message from Builder m1 · claude"));
    assert!(!says(&mut ui, "review"));
    use_control(&mut ui, &mut app, "Message from Builder m1 · claude");
    assert!(shows(&mut ui, "Please review"));
    // Its name leads to its task.
    let requests = use_control(&mut ui, &mut app, "Builder");
    assert!(requests.contains(&Request::Open("t9".into())));
}

#[test]
fn a_tag_this_client_does_not_know_is_an_event_with_its_text_behind_a_chevron() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![], false));
    let text = "<webb3-from-the-future level=\"9\">Something *new*</webb3-from-the-future>";
    app.news(&mut ui, News::Item("a".into(), user("u", 1, text, json!({"sender": "webb3"}))));
    assert!(shows(&mut ui, "Event"));
    assert!(!says(&mut ui, "webb3-from-the-future"));
    assert!(!says(&mut ui, "Something"));
    use_control(&mut ui, &mut app, "Event");
    assert!(shows(&mut ui, "Something new"));
}

#[test]
fn in_a_joined_message_only_the_composed_part_is_webb3s() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![], false));
    let quoted = "<webb3-wake>not really</webb3-wake> I typed this";
    let value = json!({"id": "u", "ord": 1, "seq": 1, "kind": "userMessage", "origin": "queued",
        "mergedClientMessageIds": ["x"], "composedParts": [{"part": 1, "sender": "webb3"}],
        "content": [{"type": "text", "text": quoted}, {"type": "text", "text": "<webb3-wake>hidden</webb3-wake>"}]});
    app.news(&mut ui, News::Item("a".into(), Item::parse(&value).unwrap()));
    assert!(shows(&mut ui, quoted));
    assert!(shows(&mut ui, "Wake-up"));
    assert!(!says(&mut ui, "hidden"));
}

#[test]
fn a_worktree_note_is_read_only_at_the_end_of_a_worktree_prompt() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![], false));
    let note = "<webb3-worktree path=\"/w\">Your branch</webb3-worktree>";
    let quoted = format!("About {note} here");
    app.news(&mut ui, News::Item("a".into(), user("u1", 1, &format!("{quoted}\n{note}"), json!({"worktree": true}))));
    assert!(says(&mut ui, &quoted));
    assert!(shows(&mut ui, "Worktree Your branch"));
    app.news(&mut ui, News::Item("a".into(), user("u2", 2, note, json!({}))));
    assert!(shows(&mut ui, note));
}

#[test]
fn a_tool_row_opens_on_what_it_did_and_stays_open_as_it_changes() {
    let (mut ui, mut app) = one_task();
    let call = |status: &str, output: &str| {
        Item::parse(&json!({"id": "t", "ord": 1, "seq": 1, "kind": "toolCall", "status": status,
            "call": {"tool": {"kind": "edit", "name": "Edit"}, "title": "Edit", "input": {"file_path": "/a/b.rs"},
                     "changes": [{"path": "/a/b.rs", "op": "update", "diff": "@@ -1 +1 @@\n-old\n+new"}],
                     "output": {"parts": [{"type": "text", "text": output}]}}})).unwrap()
    };
    app.news(&mut ui, page(vec![call("running", "partial")], false));
    assert!(shows(&mut ui, "Edit Running /a/b.rs"));
    assert!(!says(&mut ui, "partial"));
    use_control(&mut ui, &mut app, "Edit Running /a/b.rs");
    for line in ["/a/b.rs", "@@ -1 +1 @@", "-old", "+new", "partial"] {
        assert!(shows(&mut ui, line), "{line}: {}", transcript_text(&mut ui));
    }
    app.news(&mut ui, News::Item("a".into(), call("completed", "whole")));
    assert!(shows(&mut ui, "Edit /a/b.rs"));
    assert!(shows(&mut ui, "whole"));
    use_control(&mut ui, &mut app, "Edit /a/b.rs");
    assert!(!says(&mut ui, "whole"));
    // An extra tool row with no kind this client knows, and one from a server.
    app.news(&mut ui, News::Item("a".into(), Item::parse(&json!({"id": "n", "ord": 2, "seq": 2, "kind": "toolCall",
        "call": {"tool": {"kind": "brandNew", "name": "Thing"}, "title": "Thing", "input": {"query": "find it\nmore"}}})).unwrap()));
    assert!(shows(&mut ui, "Thing find it"));
    app.news(&mut ui, News::Item("a".into(), Item::parse(&json!({"id": "m", "ord": 3, "seq": 3, "kind": "toolCall",
        "call": {"tool": {"kind": "mcp", "name": "mcp__files__read", "server": "files"}, "title": "mcp__files__read", "input": {"path": "/x"}}})).unwrap()));
    assert!(shows(&mut ui, "files read /x"));
}

#[test]
fn a_tool_result_loses_its_wrapper_and_keeps_its_reminder_folded() {
    let (mut ui, mut app) = one_task();
    let text = "<tool_use_error>It failed</tool_use_error>\n<system-reminder>Be careful\nreally</system-reminder>";
    let tool = Item::parse(&json!({"id": "t", "ord": 1, "seq": 1, "kind": "toolCall",
        "call": {"tool": {"kind": "read", "name": "Read"}, "title": "Read file", "input": null,
                 "output": {"parts": [{"type": "text", "text": text}]}}})).unwrap();
    app.news(&mut ui, page(vec![tool], false));
    use_control(&mut ui, &mut app, "Read Read file");
    assert!(shows(&mut ui, "It failed"));
    assert!(shows(&mut ui, "System reminder Be careful"));
    assert!(!says(&mut ui, "really"));
    assert!(!says(&mut ui, "tool_use_error"));
}

#[test]
fn links_lead_to_tasks_and_others_are_copied() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i", 1, "[the other](#/s/b%3A2?item=x) and [the site](https://example.com/a) and [bad](javascript:alert(1))")], false));
    assert!(shows(&mut ui, "the other and the site and bad"));
    let controls = ui.get(app.transcript()).unwrap().controls();
    assert!(!controls.iter().any(|c| c == "bad"), "{controls:?}");
    use_control(&mut ui, &mut app, "the site");
    assert_eq!(ui.clipboard(), "https://example.com/a");
    assert!(has_label(&mut ui, "Link copied."));
    let requests = use_control(&mut ui, &mut app, "the other");
    assert!(requests.contains(&Request::OpenAt { session: "b:2".into(), item: "x".into() }), "{requests:?}");
}

#[test]
fn copy_gives_a_message_as_it_was_written() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i", 1, "**Bold** words\n\n```\ncode\n```")], false));
    use_control(&mut ui, &mut app, "Copy");
    assert_eq!(ui.clipboard(), "**Bold** words\n\n```\ncode\n```");
    let controls = ui.get(app.transcript()).unwrap().controls();
    assert_eq!(controls.iter().filter(|c| *c == "Copy").count(), 2);
    let info = ui.describe().into_iter().find(|i| i.role == Role::Document).unwrap();
    ui.invoke(info.id, Action::Choose(1));
    assert_eq!(ui.clipboard(), "code");
}

#[test]
fn earlier_messages_load_at_the_top() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i5", 5, "Later")], true));
    assert!(pump(&mut ui, &mut app).is_empty());
    assert_eq!(use_control(&mut ui, &mut app, "Earlier messages"), vec![Request::Older("a".into(), 5)]);
    app.news(
        &mut ui,
        News::Page { session: "a".into(), page: Page { epoch: 1, head_seq: 5, has_more: false, items: vec![agent("i1", 1, "Sooner")], ..Page::default() }, older: true },
    );
    assert!(shows(&mut ui, "Sooner") && shows(&mut ui, "Later"));
    let text = transcript_text(&mut ui);
    assert!(text.find("Sooner") < text.find("Later"));
    assert!(!says(&mut ui, "Earlier messages"));
}

#[test]
fn a_reopened_task_starts_with_nothing_open() {
    let (mut ui, mut app) = one_task();
    let notice = Item::parse(&json!({"id": "n", "ord": 1, "seq": 1, "kind": "notice", "level": "info", "code": "x", "text": "\u{1b}[1mHeads up\u{1b}[0m"})).unwrap();
    app.news(&mut ui, page(vec![notice], false));
    assert!(shows(&mut ui, "Heads up"));
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting"), session("b", 2, "Second", "waiting")], vec![], vec![], vec![]));
    app.open_task(&mut ui, "b");
    pump(&mut ui, &mut app);
    assert_eq!(transcript_text(&mut ui), "");
}

#[test]
fn a_failed_send_comes_back_and_keeps_its_id() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![], false));
    ui.frame().unwrap();
    type_text(&mut ui, "Hi there");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let first = pump(&mut ui, &mut app);
    let [Request::Send { session, text, client_id: first_id }] = first.as_slice() else { panic!("{first:?}") };
    assert_eq!((session.as_str(), text.as_str()), ("a", "Hi there"));
    // The words stay until it's known they arrived.
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "Hi there");

    app.news(&mut ui, News::SendFailed { session: "a".into(), client_id: first_id.clone(), why: "503".into() });
    ui.frame().unwrap();
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "Hi there");
    assert!(has_label(&mut ui, "Delivery isn't confirmed. Your draft is kept."));
    assert!(!ui.find(Role::Button, "Send").unwrap().enabled, "only Check delivery can send it again");
    click(&mut ui, "Check delivery");
    let second = pump(&mut ui, &mut app);
    let [Request::SendMessage { client_id: second_id, .. }] = second.as_slice() else { panic!("{second:?}") };
    assert_eq!(first_id, second_id);

    // Once sent, the same words are a new message.
    app.news(&mut ui, News::Sent { session: "a".into(), client_id: second_id.clone() });
    ui.frame().unwrap();
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "");
    type_text(&mut ui, "Hi there");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let third = pump(&mut ui, &mut app);
    let [Request::Send { client_id: third_id, .. }] = third.as_slice() else { panic!("{third:?}") };
    assert_ne!(first_id, third_id);
}

#[test]
fn stop_and_send_follow_what_the_task_allows() {
    let (mut ui, mut app) = one_task();
    let mut row = session("a", 1, "First", "working");
    row["control"]["can"]["send"] = json!(false);
    app.news(&mut ui, News::Session(Session::parse(&row).unwrap()));
    ui.frame().unwrap();
    assert!(ui.find(Role::Button, "Send").is_none());
    assert!(ui.find(Role::TextField, "Message").is_none());
    // Stop is only for what's going on.
    assert!(ui.find(Role::Button, "Stop").unwrap().enabled);
    click(&mut ui, "Stop");
    let requests = pump(&mut ui, &mut app);
    assert!(matches!(requests.as_slice(), [Request::Interrupt { session, .. }] if session == "a"));
}

#[test]
fn a_permission_is_answered_from_its_task() {
    let (mut ui, mut app) = opened();
    let permission = json!({"id": "p1", "sessionId": "a", "tool": "Bash", "summary": "rm -rf build", "options": [
        {"id": "1", "label": "Yes", "kind": "allowOnce"}, {"id": "2", "label": "Never", "kind": "deny"}]});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting")], vec![], vec![permission], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Permission: Bash"));
    click(&mut ui, "Never");
    let requests = pump(&mut ui, &mut app);
    assert!(matches!(requests.as_slice(), [Request::Permission { id, decision, .. }] if id == "p1" && decision == "deny"));
}

#[test]
fn a_question_needs_every_answer_before_it_is_sent() {
    let (mut ui, mut app) = opened();
    let item = json!({"id": "q", "kind": "question", "text": "Which?", "revision": 3, "questions": [
        {"id": "one", "question": "Colour?", "options": [{"label": "Red"}, {"label": "Blue"}]},
        {"id": "two", "question": "Why?", "other": true, "options": []}]});
    app.news(&mut ui, lists(vec![], vec![item], vec![], vec![]));
    app.open_inbox_item(&mut ui, "q");
    pump(&mut ui, &mut app);
    choose(&mut ui, "Blue");
    pump(&mut ui, &mut app);
    click(&mut ui, "Answer");
    assert!(pump(&mut ui, &mut app).is_empty());
    let answer = ui.find(Role::TextField, "Your answer").unwrap();
    ui.focus(answer.id);
    type_text(&mut ui, "Because");
    pump(&mut ui, &mut app);
    click(&mut ui, "Answer");
    let requests = pump(&mut ui, &mut app);
    let [Request::Reply { id, body }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(id, "q");
    assert_eq!(*body, json!({"action": "answer", "answers": {"one": ["Blue"], "two": ["Because"]}}));
    // Once replied, the page closes.
    app.news(&mut ui, News::Replied("q".into()));
    ui.frame().unwrap();
    assert!(ui.find(Role::Button, "Answer").is_none());
}

#[test]
fn messages_and_approvals_offer_what_the_server_accepts() {
    let (mut ui, mut app) = opened();
    let items = vec![
        json!({"id": "m", "kind": "message", "text": "FYI", "seenAt": 1}),
        json!({"id": "n", "kind": "message", "text": "Plug it in", "needs": "plug", "sessionId": "s", "seenAt": 1}),
        json!({"id": "a", "kind": "approval", "text": "Merge?", "seenAt": 1}),
    ];
    app.news(&mut ui, lists(vec![], items, vec![], vec![]));
    app.open_inbox_item(&mut ui, "m");
    click(&mut ui, "Complete");
    let requests = pump(&mut ui, &mut app);
    assert!(matches!(requests.as_slice(), [Request::Reply { id, body }] if id == "m" && body["action"] == "dismiss"));
    app.open_inbox_item(&mut ui, "a");
    click(&mut ui, "Allow");
    let requests = pump(&mut ui, &mut app);
    assert!(matches!(requests.as_slice(), [Request::Reply { body, .. }] if body["action"] == "approve"));
    app.open_inbox_item(&mut ui, "n");
    pump(&mut ui, &mut app);
    // Send says something, so it waits for words.
    assert!(!ui.find(Role::Button, "Send").unwrap().enabled);
    let answer = ui.find(Role::TextField, "Your reply").unwrap();
    ui.focus(answer.id);
    type_text(&mut ui, "Done");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    assert!(matches!(requests.as_slice(), [Request::Reply { body, .. }] if body["action"] == "reply" && body["text"] == "Done"));
}

#[test]
fn a_new_task_needs_a_machine_a_folder_and_a_prompt() {
    let (mut ui, mut app) = opened();
    let machines = vec![
        json!({"id": "m1", "name": "one", "connected": true, "harnesses": {"claude": "1", "codex": "2"}}),
        json!({"id": "m2", "name": "gone", "connected": false}),
    ];
    app.news(&mut ui, lists(vec![], vec![], vec![], machines));
    click(&mut ui, "New task");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Folders("m1".into())), "the one online is chosen: {requests:?}");
    assert!(!ui.find(Role::Button, "Start").unwrap().enabled);
    app.news(&mut ui, News::Folders("m1".into(), vec!["/src/x".into()]));
    ui.frame().unwrap();
    assert_eq!(ui.find(Role::TextField, "Folder").unwrap().value, "/src/x", "the likeliest folder");
    type_text(&mut ui, "Do it");
    pump(&mut ui, &mut app);
    click(&mut ui, "Start");
    let requests = pump(&mut ui, &mut app);
    let [Request::Api(Api::StartSession(new))] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(
        (new.machine.as_str(), new.harness.as_str(), new.folder.as_str(), new.prompt.as_str()),
        ("m1", "claude", "/src/x", "Do it")
    );
    let applied = json!({"id": "c", "kind": "startSession", "state": "applied", "sessionId": "new", "clientMessageId": new.client_id});
    app.news(&mut ui, News::Answer(Answer::Command(Command::parse(&applied).unwrap())));
    assert!(pump(&mut ui, &mut app).contains(&Request::Api(Api::Session("new".into()))));
    let row = Session::parse(&session("new", 7, "New", "working")).unwrap();
    app.news(&mut ui, News::Answer(Answer::Session(row)));
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Open("new".into())));
    assert!(requests.contains(&Request::Watch(Some("new".into()))));
}

#[test]
fn a_stale_stream_catches_up_once_at_a_time() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i1", 1, "One")], false));
    app.news(&mut ui, News::Answer(Answer::Commands { session: "a".into(), commands: vec![] }));
    app.news(&mut ui, News::TaskStale("a".into()));
    app.news(&mut ui, News::TaskStale("a".into()));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::CatchUp("a".into(), 5), Request::Api(Api::Commands("a".into()))]);
    app.news(
        &mut ui,
        News::CaughtUp { session: "a".into(), page: Page { epoch: 1, head_seq: 7, has_more: false, items: vec![agent("i7", 7, "Seven")], ..Page::default() }, count: 1 },
    );
    assert_eq!(pump(&mut ui, &mut app), vec![Request::CatchUp("a".into(), 7)]);
    // A replaced history reloads.
    app.news(&mut ui, News::CaughtUp { session: "a".into(), page: Page { epoch: 2, head_seq: 1, has_more: false, items: vec![], ..Page::default() }, count: 0 });
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Open("a".into())]);
}

#[test]
fn at_its_smallest_the_window_still_shows_what_is_open_and_its_buttons() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i1", 1, "Some words")], false));
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::Resize { width: MIN_WIDTH, height: MIN_HEIGHT });
    pump(&mut ui, &mut app);
    let send = ui.find(Role::Button, "Send").unwrap().rect;
    assert!(send.x > 0);
    assert!(send.x + send.w as i32 <= MIN_WIDTH as i32);
    assert!(send.y + send.h as i32 <= MIN_HEIGHT as i32);
    // Nothing is lost from the transcript.
    assert!(shows(&mut ui, "Some words"));
    // Back to the list, which has room for its buttons.
    click(&mut ui, "Back");
    pump(&mut ui, &mut app);
    let new_task = ui.find(Role::Button, "New task").unwrap().rect;
    assert!(new_task.x + new_task.w as i32 <= MIN_WIDTH as i32, "{new_task:?}");
    assert_eq!(list_rows(&mut ui), ["Needs you", "#1 First"]);
}

#[test]
fn a_picture_shows_its_name_until_it_comes() {
    let (mut ui, mut app) = one_task();
    let part = json!({"type": "file", "name": "shot.png", "mediaType": "image/png", "blob": BLOB});
    app.news(&mut ui, page(vec![with_picture("i", 1, part)], false));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Image(BLOB.into())]);
    assert!(shows(&mut ui, "shot.png"));
    assert!(shown_pictures(&ui, &app).is_empty());
    app.news(&mut ui, News::Image { blob: BLOB.into(), picture: Some(small_picture()) });
    ui.frame().unwrap();
    assert_eq!(shown_pictures(&ui, &app), ["shot.png"]);
    assert!(shows(&mut ui, "shot.png"), "and it stays what's named");
    // The same picture again isn't fetched again.
    app.news(&mut ui, News::Item("a".into(), with_picture("j", 2, json!({"type": "file", "name": "shot.png", "mediaType": "image/png", "blob": BLOB}))));
    assert!(pump(&mut ui, &mut app).is_empty());
    assert_eq!(shown_pictures(&ui, &app).len(), 2);
}

#[test]
fn a_picture_that_cannot_be_had_keeps_its_name_and_reports_nothing() {
    let (mut ui, mut app) = one_task();
    let part = json!({"type": "image", "mediaType": "image/jpeg", "blob": BLOB});
    app.news(&mut ui, page(vec![with_picture("i", 1, part)], false));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Image(BLOB.into())]);
    assert!(shows(&mut ui, "Image"));
    app.news(&mut ui, News::Image { blob: BLOB.into(), picture: None });
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(shows(&mut ui, "Image"));
    assert!(shown_pictures(&ui, &app).is_empty());
}

#[test]
fn formats_this_cannot_read_and_odd_blobs_are_never_fetched() {
    let (mut ui, mut app) = one_task();
    let items = vec![
        with_picture("a", 1, json!({"type": "image", "mediaType": "image/webp", "blob": BLOB})),
        with_picture("b", 2, json!({"type": "file", "name": "anim.gif", "mediaType": "image/gif", "blob": BLOB2})),
        with_picture("c", 3, json!({"type": "image", "mediaType": "image/png", "blob": "../../etc/passwd"})),
        with_picture("d", 4, json!({"type": "image", "mediaType": "image/png"})),
    ];
    app.news(&mut ui, page(items, false));
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(shows(&mut ui, "anim.gif · Download"));
}

#[test]
fn pictures_are_asked_for_oldest_first_so_the_newest_is_done_first() {
    let (mut ui, mut app) = one_task();
    let part = |blob: &str| json!({"type": "image", "mediaType": "image/png", "blob": blob});
    app.news(&mut ui, page(vec![with_picture("a", 1, part(BLOB)), with_picture("b", 2, part(BLOB2))], false));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Image(BLOB.into()), Request::Image(BLOB2.into())]);
}

#[test]
fn a_tool_shows_what_it_looked_at_without_opening() {
    let (mut ui, mut app) = one_task();
    let tool = Item::parse(&json!({"id": "t", "ord": 1, "seq": 1, "kind": "toolCall",
        "call": {"tool": {"kind": "read", "name": "Read"}, "title": "Read shot", "input": null,
                 "output": {"parts": [{"type": "text", "text": "secret words"}, {"type": "image", "mediaType": "image/png", "blob": BLOB}]}}})).unwrap();
    app.news(&mut ui, page(vec![tool], false));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Image(BLOB.into())]);
    app.news(&mut ui, News::Image { blob: BLOB.into(), picture: Some(small_picture()) });
    ui.frame().unwrap();
    assert_eq!(shown_pictures(&ui, &app).len(), 1);
    assert!(!says(&mut ui, "secret words"));
    // Opening it adds its text, and not the picture again.
    use_control(&mut ui, &mut app, "Read Read shot");
    assert!(says(&mut ui, "secret words"));
    assert_eq!(shown_pictures(&ui, &app).len(), 1);
}

#[test]
fn an_image_tag_shows_the_file_it_names_where_it_names_it() {
    let (mut ui, mut app) = one_task();
    let item = Item::parse(&json!({"id": "i", "ord": 1, "seq": 1, "kind": "agentMessage", "content": [
        {"type": "text", "text": "Before\n\n![The result](/tmp/a.png)\n\nAfter"},
        {"type": "file", "name": "a.png", "path": "/tmp/a.png", "mediaType": "image/png", "blob": BLOB}]})).unwrap();
    app.news(&mut ui, page(vec![item], false));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Image(BLOB.into())]);
    app.news(&mut ui, News::Image { blob: BLOB.into(), picture: Some(small_picture()) });
    ui.frame().unwrap();
    assert_eq!(shown_pictures(&ui, &app), ["The result"]);
    let text = transcript_text(&mut ui);
    assert!(text.contains("Before\nThe result\nAfter"), "{text}");
    assert!(!text.contains("a.png"), "it isn't listed again");
}

#[test]
fn leaving_a_task_forgets_its_pictures_and_a_late_one_is_ignored() {
    let (mut ui, mut app) = one_task();
    let part = json!({"type": "image", "mediaType": "image/png", "blob": BLOB});
    app.news(&mut ui, page(vec![with_picture("i", 1, part.clone())], false));
    pump(&mut ui, &mut app);
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting"), session("b", 2, "Second", "waiting")], vec![], vec![], vec![]));
    app.open_task(&mut ui, "b");
    assert!(pump(&mut ui, &mut app).contains(&Request::ForgetImages));
    app.news(&mut ui, News::Image { blob: BLOB.into(), picture: Some(small_picture()) });
    ui.frame().unwrap();
    assert!(shown_pictures(&ui, &app).is_empty());
    // And the same one in the task opened next is asked for anew.
    app.news(&mut ui, page_of("b", vec![with_picture("j", 1, part)]));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Image(BLOB.into())]);
}

#[test]
fn pictures_past_the_limit_show_by_name() {
    let (mut ui, mut app) = one_task();
    let side = 2048u32;
    let big = std::sync::Arc::new(oscar_ui::widgets::Picture::new(side, side, vec![0; (side * side) as usize]).unwrap());
    assert!(big.pixels().len() * 4 * 4 >= oscar_webb3::window::MAX_PICTURES);
    let blob = |n: usize| format!("{n:064x}");
    let items: Vec<Item> = (0..6).map(|n| with_picture(&format!("i{n}"), n as i64 + 1, json!({"type": "image", "mediaType": "image/png", "blob": blob(n)}))).collect();
    app.news(&mut ui, page(items, false));
    assert_eq!(pump(&mut ui, &mut app).len(), 6);
    for n in 0..6 {
        app.news(&mut ui, News::Image { blob: blob(n), picture: Some(big.clone()) });
    }
    ui.frame().unwrap();
    assert_eq!(shown_pictures(&ui, &app).len(), 4);
    assert!(says(&mut ui, "Image"));
}

#[test]
fn a_table_and_emoji_in_a_message_read_as_they_should() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i", 1, "Done ✅\n\n| Name | Result |\n|---|---|\n| one | ok → yes |\n")], false));
    let text = transcript_text(&mut ui);
    assert!(text.contains("Done ✅\nName\tResult\none\tok → yes\n"), "{text}");
    // Its rows touch, and it copies a row to a line.
    let info = ui.describe().into_iter().find(|i| i.role == Role::Document).unwrap();
    let document = ui.get(app.transcript()).unwrap();
    let (name, one) = (document.text_rect("Name").unwrap(), document.text_rect("one").unwrap());
    assert!(one.y - name.y <= 26, "{name:?} {one:?}");
    ui.focus(info.id);
    ui.input(Input::press(Key::Character('a'), Mods(Mods::CTRL)));
    ui.input(Input::press(Key::Character('c'), Mods(Mods::CTRL)));
    assert!(ui.clipboard().ends_with("Done ✅\n\nName\tResult\none\tok → yes"), "{:?}", ui.clipboard());
}

#[test]
fn each_section_keeps_what_was_open_in_it() {
    let (mut ui, mut app) = opened();
    let items = vec![json!({"id": "m", "kind": "message", "text": "FYI", "seenAt": 1})];
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting")], items, vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    nav(&mut ui, "Inbox");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("m".into())), "it opens on what's first, in a window this wide");
    // Back in Tasks the task is as it was, with nothing asked of the server.
    nav(&mut ui, "Tasks");
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    assert_eq!(app.route(), &Route::task("a"));
    // A section's button does nothing while it's showing.
    nav(&mut ui, "Tasks");
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    assert_eq!(app.route(), &Route::task("a"));
    nav(&mut ui, "Inbox");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("m".into())));
}

#[test]
fn back_and_forward_walk_where_the_window_has_been() {
    let (mut ui, mut app) = opened();
    let items = vec![json!({"id": "m", "kind": "message", "text": "FYI", "seenAt": 1})];
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting")], items, vec![], vec![]));
    app.open_task(&mut ui, "a");
    app.open_inbox_item(&mut ui, "m");
    let key = |key, mods| Event::UnhandledKey { key, mods: Mods(mods) };
    app.handle(&mut ui, key(Key::Left, Mods::ALT));
    assert_eq!(app.route(), &Route::task("a"));
    app.handle(&mut ui, key(Key::Right, Mods::ALT));
    assert_eq!(app.route(), &Route::Inbox(Some("m".into())));
}

#[test]
fn back_and_forward_get_past_the_box_being_typed_in_by_alt_and_by_the_mouse() {
    let (mut ui, mut app) = one_task();
    let items = vec![json!({"id": "m", "kind": "message", "text": "FYI", "seenAt": 1})];
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting")], items, vec![], vec![]));
    app.open_inbox_item(&mut ui, "m");
    pump(&mut ui, &mut app);
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let reply = ui.describe().into_iter().find(|i| i.role == Role::TextField && i.shown).expect("a reply box");
    ui.focus(reply.id);
    pump(&mut ui, &mut app);
    type_text(&mut ui, "draft");
    pump(&mut ui, &mut app);
    ui.input(Input::press(Key::Left, Mods(Mods::ALT)));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("m".into())));
    ui.input(Input::press(Key::Right, Mods(Mods::ALT)));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("a"));
    let reply = ui.describe().into_iter().find(|i| i.role == Role::TextField && i.shown).expect("a reply box");
    ui.focus(reply.id);
    pump(&mut ui, &mut app);
    ui.input(Input::press(Key::Back, Mods::default()));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(Some("m".into())));
    ui.input(Input::press(Key::Forward, Mods::default()));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("a"));
}

#[test]
fn closing_what_is_open_leaves_the_section_at_its_list() {
    let (mut ui, mut app) = opened();
    let items = vec![json!({"id": "m", "kind": "message", "text": "FYI", "seenAt": 1})];
    app.news(&mut ui, lists(vec![], items, vec![], vec![]));
    app.open_inbox_item(&mut ui, "m");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Replied("m".into()));
    assert_eq!(app.route(), &Route::Inbox(None));
}

/// The titles of the rows of the list beside the page.
fn list_rows(ui: &mut Ui<Headless>) -> Vec<String> {
    ui.frame().unwrap();
    let list = ui.describe().into_iter().find(|i| i.role == Role::List && i.rect.w != 0).unwrap();
    list.items.into_iter().map(|item| item.name).collect()
}
fn with(mut row: Value, fields: Value) -> Value {
    for (key, field) in fields.as_object().unwrap() {
        row[key] = field.clone();
    }
    row
}
fn live(row: Value) -> News {
    News::Session(Session::parse(&row).unwrap())
}
fn hours(hours: i64) -> i64 {
    hours * 3600 * 1000
}

#[test]
fn an_ended_task_can_be_messaged_and_says_it_will_resume() {
    let (mut ui, mut app) = opened();
    let ended = with(session("a", 1, "First", "done"), json!({"state": "ended", "live": false, "control": null}));
    app.news(&mut ui, lists(vec![ended], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Sending will resume this task."));
    assert!(ui.find(Role::TextField, "Message").unwrap().enabled);
    assert!(ui.find(Role::Button, "Stop").is_none());
    type_text(&mut ui, "Again");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    assert!(matches!(pump(&mut ui, &mut app).as_slice(), [Request::Send { session, text, .. }] if session == "a" && text == "Again"));
    // Once it's live it goes by what its machine allows, and the note goes.
    app.news(&mut ui, live(session("a", 1, "First", "working")));
    assert!(!has_label(&mut ui, "Sending will resume this task."));
}

#[test]
fn a_subagent_that_ended_cannot_be_messaged() {
    let (mut ui, mut app) = opened();
    let row = with(session("a", 1, "First", "done"), json!({"state": "ended", "live": false, "control": null, "relation": "subagent"}));
    app.news(&mut ui, lists(vec![row], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::Button, "Send").is_none());
}

#[test]
fn a_live_row_shows_only_if_it_belongs_in_the_list() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", 1, "First", "done")], vec![], vec![], vec![]));
    let base = |id: &str, number: i64| session(id, number, "Other", "done");
    for row in [
        with(base("sub", 2), json!({"parentId": "elsewhere"})),
        with(base("agent", 3), json!({"ext": {"agent": {"name": "webb"}}})),
        with(base("hidden", 4), json!({"machineDefaultHidden": true})),
        with(base("empty", 5), json!({"headSeq": 0})),
        with(base("old", 6), json!({"archived": true})),
    ] {
        app.news(&mut ui, live(row));
    }
    assert_eq!(list_rows(&mut ui), ["Done", "#1 First"]);
    app.news(&mut ui, live(base("new", 7)));
    assert_eq!(list_rows(&mut ui), ["Done", "#7 Other", "#1 First"]);
    // A task archived goes, even though the row's still known.
    app.news(&mut ui, live(with(base("new", 7), json!({"archived": true}))));
    assert_eq!(list_rows(&mut ui), ["Done", "#1 First"]);
}

#[test]
fn groups_go_by_the_rules_and_empty_ones_do_not_show() {
    let (mut ui, mut app) = opened();
    let sessions = vec![
        session("w", 1, "Waits", "waiting"),
        session("r", 2, "Runs", "working"),
        with(session("s", 3, "Stopped", "done"), json!({"replyOwed": true, "replyStopped": true})),
        session("d", 4, "Done", "done"),
        with(session("m", 5, "Made", "done"), json!({"launchedBy": "x"})),
    ];
    app.news(&mut ui, lists(sessions, vec![], vec![], vec![]));
    assert_eq!(list_rows(&mut ui), ["Needs you", "#1 Waits", "Working", "#2 Runs", "Stopped", "#3 Stopped", "Done", "#4 Done", "Agent-created tasks"]);
    app.news(&mut ui, lists(vec![session("d", 4, "Done", "done")], vec![], vec![], vec![]));
    assert_eq!(list_rows(&mut ui), ["Done", "#4 Done"]);
}

#[test]
fn a_parent_moves_up_for_what_is_under_it_and_shows_it() {
    let (mut ui, mut app) = opened();
    let parent = session("p", 1, "Parent", "done");
    let child = with(session("c", 2, "Child", "waiting"), json!({"parentId": "p"}));
    app.news(&mut ui, lists(vec![parent, child], vec![], vec![], vec![]));
    assert_eq!(list_rows(&mut ui), ["Needs you", "#1 Parent", "#2 Child"]);
    // The child is indented under it.
    assert_eq!(ui.get(app.list()).unwrap().row(2).unwrap().depth, 1);
    // Which it asks the server about, once.
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Api(Api::Children("p".into()))]);
    app.news(&mut ui, live(with(session("p", 1, "Parent", "done"), json!({"children": 1}))));
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    // Its answer is taken at its word.
    app.news(&mut ui, News::Answer(Answer::Children { parent: "p".into(), sessions: vec![] }));
    assert_eq!(list_rows(&mut ui), ["Done", "#1 Parent"]);
}

#[test]
fn a_live_row_during_a_refresh_is_not_undone_by_it() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, News::Stale);
    assert!(pump(&mut ui, &mut app).contains(&Request::Refresh(Default::default())));
    app.news(&mut ui, live(session("a", 1, "New", "working")));
    app.news(&mut ui, lists(vec![session("a", 1, "Old", "done"), session("b", 2, "Other", "done")], vec![], vec![], vec![]));
    assert_eq!(list_rows(&mut ui), ["Working", "#1 New", "Done", "#2 Other"]);
    // What came before a refresh began isn't newer than what it brings.
    app.news(&mut ui, News::Stale);
    pump(&mut ui, &mut app);
    app.news(&mut ui, lists(vec![session("a", 1, "Fresh", "done")], vec![], vec![], vec![]));
    assert_eq!(list_rows(&mut ui), ["Done", "#1 Fresh"]);
}

#[test]
fn a_draft_stays_with_its_task() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", 1, "First", "done"), session("b", 2, "Second", "done")], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "for a");
    pump(&mut ui, &mut app);
    app.open_task(&mut ui, "b");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "");
    type_text(&mut ui, "for b");
    pump(&mut ui, &mut app);
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "for a");
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { session, text, client_id }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!((session.as_str(), text.as_str()), ("a", "for a"));
    app.news(&mut ui, News::Sent { session: "a".into(), client_id: client_id.clone() });
    ui.frame().unwrap();
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "");
    app.open_task(&mut ui, "b");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "for b");
    // What was sent doesn't come back as a draft.
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "");
}

#[test]
fn a_failed_send_goes_back_to_its_own_task() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", 1, "First", "done"), session("b", 2, "Second", "done")], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "for a");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    app.open_task(&mut ui, "b");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::SendFailed { session: "a".into(), client_id: client_id.clone(), why: "503".into() });
    ui.frame().unwrap();
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "");
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "for a");
}

#[test]
fn a_link_to_a_task_no_list_has_asks_after_it() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i", 1, "[child](#/s/sub)")], false));
    let requests = use_control(&mut ui, &mut app, "child");
    assert!(requests.contains(&Request::Api(Api::Session("sub".into()))), "{requests:?}");
    assert!(ui.find(Role::Button, "Send").is_none());
    let row = with(session("sub", 9, "Sub", "done"), json!({"parentId": "a"}));
    app.news(&mut ui, News::Answer(Answer::Session(Session::parse(&row).unwrap())));
    ui.frame().unwrap();
    assert!(has_label(&mut ui, "#9 Sub"));
    assert!(ui.find(Role::Button, "Send").is_some());
    // A refresh that doesn't list it leaves the page as it is.
    app.news(&mut ui, lists(vec![session("a", 1, "First", "done")], vec![], vec![], vec![]));
    ui.frame().unwrap();
    assert!(has_label(&mut ui, "#9 Sub"));
    assert!(ui.find(Role::Button, "Send").is_some());
}

#[test]
fn permission_buttons_are_what_the_server_offers_and_send_its_kinds() {
    let (mut ui, mut app) = opened();
    let permission = json!({"id": "p1", "sessionId": "a", "tool": "Bash", "summary": "ls", "options": [
        {"id": "1", "label": "Just this once", "kind": "allowOnce"}, {"id": "2", "label": "Every time", "kind": "allowAlways"}, {"id": "3", "label": "Not this", "kind": "deny"}]});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting")], vec![], vec![permission], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::Button, "Allow once").is_none());
    click(&mut ui, "Every time");
    let requests = pump(&mut ui, &mut app);
    let [Request::Permission { id, decision, answers, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!((id.as_str(), decision.as_str()), ("p1", "allowAlways"));
    assert!(answers.is_empty());
}

#[test]
fn a_permission_with_no_options_says_where_to_answer_it() {
    let (mut ui, mut app) = opened();
    let permission = json!({"id": "p1", "sessionId": "a", "tool": "Site", "summary": "example.com", "options": []});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting")], vec![], vec![permission], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Answer in the Claude app."));
    assert!(ui.find(Role::Button, "Deny").is_none());
}

#[test]
fn a_permission_with_questions_sends_their_answers() {
    let (mut ui, mut app) = opened();
    let permission = json!({"id": "p1", "sessionId": "a", "tool": "Ask", "summary": "", "options": [
        {"id": "1", "label": "Submit", "kind": "allowOnce"}, {"id": "2", "label": "Refuse", "kind": "deny"}],
        "questions": [{"id": "q1", "question": "Which?", "options": [{"label": "Red"}, {"label": "Blue"}]}, {"id": "q2", "question": "Why?", "options": []}]});
    let list = |permission: &Value| lists(vec![session("a", 1, "First", "waiting")], vec![], vec![permission.clone()], vec![]);
    app.news(&mut ui, list(&permission));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    choose(&mut ui, "Blue");
    pump(&mut ui, &mut app);
    // Not without every answer.
    click(&mut ui, "Answer");
    assert!(pump(&mut ui, &mut app).is_empty());
    let answer = ui.find(Role::TextField, "Your answer").unwrap();
    ui.focus(answer.id);
    type_text(&mut ui, "Because");
    pump(&mut ui, &mut app);
    // A refresh leaves what's been typed.
    app.news(&mut ui, list(&permission));
    ui.frame().unwrap();
    assert_eq!(ui.find(Role::TextField, "Your answer").unwrap().value, "Because");
    click(&mut ui, "Answer");
    let requests = pump(&mut ui, &mut app);
    let [Request::Permission { decision, answers, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(decision, "allowOnce");
    assert_eq!(answers["q1"], ["Blue"]);
    assert_eq!(answers["q2"], ["Because"]);
    // Refusing doesn't need them.
    app.news(&mut ui, lists(vec![session("b", 2, "Second", "waiting")], vec![], vec![json!({"id": "p2", "sessionId": "b", "tool": "Ask", "options": [{"id": "2", "label": "Refuse", "kind": "deny"}], "questions": [{"id": "q", "question": "Why?", "options": []}]})], vec![]));
    app.open_task(&mut ui, "b");
    pump(&mut ui, &mut app);
    click(&mut ui, "Skip");
    assert!(matches!(pump(&mut ui, &mut app).as_slice(), [Request::Permission { decision, .. }] if decision == "deny"));
}

#[test]
fn a_message_is_completed_and_a_notification_is_marked_read() {
    let (mut ui, mut app) = opened();
    let items = vec![
        json!({"id": "m", "kind": "message", "state": "open", "text": "FYI", "seenAt": 1}),
        json!({"id": "n", "kind": "message", "state": "notified", "text": "Done", "revision": 4}),
    ];
    app.news(&mut ui, lists(vec![], items, vec![], vec![]));
    app.open_inbox_item(&mut ui, "m");
    ui.frame().unwrap();
    assert!(ui.find(Role::Button, "Mark read").is_none());
    assert!(ui.find(Role::Button, "Complete").is_some());
    app.open_inbox_item(&mut ui, "n");
    // Opening one isn't reading it: that's for the user to say.
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    assert!(ui.find(Role::Button, "Complete").is_none());
    click(&mut ui, "Mark read");
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Seen { id: "n".into(), revision: 4 }]);
}

#[test]
fn an_items_text_is_a_document_of_markdown_with_links_that_work() {
    let (mut ui, mut app) = opened();
    let item = json!({"id": "m", "kind": "message", "text": "**Bold** and [a task](#/s/t1) and `code`\n\n# Heading", "seenAt": 1});
    app.news(&mut ui, lists(vec![session("t1", 1, "First", "done")], vec![item], vec![], vec![]));
    app.open_inbox_item(&mut ui, "m");
    ui.frame().unwrap();
    let body = ui.describe().into_iter().find(|i| i.role == Role::Document && i.shown).unwrap();
    assert!(body.value.contains("Bold and a task and code"), "{}", body.value);
    assert!(!body.value.contains("**"), "{}", body.value);
    ui.invoke(body.id, Action::Choose(0));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("t1"));
}

#[test]
fn an_open_question_shows_its_questions_and_not_its_text() {
    let (mut ui, mut app) = opened();
    let item = json!({"id": "q", "kind": "question", "text": "The text repeats", "questions": [{"id": "a", "question": "**Which** one?", "options": [{"label": "Red", "description": "It's red"}]}]});
    app.news(&mut ui, lists(vec![], vec![item], vec![], vec![]));
    app.open_inbox_item(&mut ui, "q");
    ui.frame().unwrap();
    let shown: Vec<String> = ui.describe().into_iter().filter(|i| i.role == Role::Document && i.shown).map(|i| i.value).collect();
    assert!(shown.iter().any(|v| v.contains("Which one?")), "{shown:?}");
    assert!(!shown.iter().any(|v| v.contains("The text repeats")), "{shown:?}");
    let group = ui.describe().into_iter().find(|i| i.role == Role::RadioGroup).unwrap();
    assert_eq!((group.items[0].name.as_str(), group.items[0].value.as_str()), ("Red", "It's red"));
    assert!(ui.find(Role::TextField, "Your answer").is_none());
}

#[test]
fn a_secret_question_has_somewhere_to_answer_it() {
    let (mut ui, mut app) = opened();
    let item = json!({"id": "q", "kind": "question", "text": "Key?", "questions": [{"id": "key", "question": "The key?", "secret": true, "options": []}]});
    app.news(&mut ui, lists(vec![], vec![item], vec![], vec![]));
    app.open_inbox_item(&mut ui, "q");
    pump(&mut ui, &mut app);
    let field = ui.find(Role::TextField, "Your answer").expect("a field");
    assert!(field.enabled);
    ui.focus(field.id);
    type_text(&mut ui, "hunter2");
    pump(&mut ui, &mut app);
    click(&mut ui, "Answer");
    let requests = pump(&mut ui, &mut app);
    assert!(matches!(requests.as_slice(), [Request::Reply { body, .. }] if body["answers"]["key"][0] == "hunter2"), "{requests:?}");
}

#[test]
fn typing_replaces_a_single_choice_and_choosing_replaces_what_was_typed() {
    let (mut ui, mut app) = opened();
    let item = json!({"id": "q", "kind": "question", "text": "", "questions": [{"id": "a", "question": "Which?", "other": true, "options": [{"label": "Red"}]}]});
    app.news(&mut ui, lists(vec![], vec![item], vec![], vec![]));
    app.open_inbox_item(&mut ui, "q");
    pump(&mut ui, &mut app);
    choose(&mut ui, "Red");
    pump(&mut ui, &mut app);
    let field = ui.find(Role::TextField, "Another answer").unwrap();
    ui.focus(field.id);
    type_text(&mut ui, "Green");
    pump(&mut ui, &mut app);
    click(&mut ui, "Answer");
    assert!(matches!(pump(&mut ui, &mut app).as_slice(), [Request::Reply { body, .. }] if body["answers"]["a"] == json!(["Green"])));
    app.news(&mut ui, News::AnswerFailed { id: "q".into(), status: None, why: "Not yet".into() });
    choose(&mut ui, "Red");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Another answer").unwrap().value, "");
    click(&mut ui, "Answer");
    assert!(matches!(pump(&mut ui, &mut app).as_slice(), [Request::Reply { body, .. }] if body["answers"]["a"] == json!(["Red"])));
}

fn unseen_final(ui: &mut Ui<Headless>, app: &mut App) {
    let row = with(session("a", 1, "First", "done"), json!({"reviewed": false, "finalItemId": "i1"}));
    app.news(ui, lists(vec![row], vec![], vec![], vec![]));
    app.open_task(ui, "a");
    app.news(ui, page(vec![agent("i1", 1, "The answer")], false));
    pump(ui, app);
}
fn wait(ui: &mut Ui<Headless>, app: &mut App, millis: u64) -> Vec<Request> {
    let until = ui.backend().clock + millis * 1_000_000;
    while app.wake_at() <= until {
        ui.backend_mut().clock = app.wake_at().max(ui.backend().clock);
        app.handle(ui, Event::Timeout);
    }
    ui.backend_mut().clock = until;
    pump(ui, app)
}

#[test]
fn a_final_reply_is_seen_after_a_moment_with_the_window_in_front() {
    let (mut ui, mut app) = opened();
    unseen_final(&mut ui, &mut app);
    assert_eq!(wait(&mut ui, &mut app, 700), vec![], "not at once");
    assert_eq!(wait(&mut ui, &mut app, 200), vec![Request::Reviewed { session: "a".into(), item: "i1".into() }]);
    // Once is enough.
    assert_eq!(wait(&mut ui, &mut app, 2000), vec![]);
    assert_eq!(app.wake_at(), u64::MAX, "and nothing's left to look at");
}

#[test]
fn a_final_reply_is_not_seen_without_the_focus() {
    let (mut ui, mut app) = opened();
    unseen_final(&mut ui, &mut app);
    app.handle(&mut ui, Event::WindowFocus(false));
    assert_eq!(wait(&mut ui, &mut app, 5000), vec![]);
    // It takes the whole moment once the focus is back.
    app.handle(&mut ui, Event::WindowFocus(true));
    assert_eq!(wait(&mut ui, &mut app, 700), vec![]);
    assert_eq!(wait(&mut ui, &mut app, 300), vec![Request::Reviewed { session: "a".into(), item: "i1".into() }]);
}

#[test]
fn a_final_reply_is_not_seen_behind_another_section() {
    let (mut ui, mut app) = opened();
    unseen_final(&mut ui, &mut app);
    nav(&mut ui, "Inbox");
    pump(&mut ui, &mut app);
    assert_eq!(wait(&mut ui, &mut app, 5000), vec![]);
    nav(&mut ui, "Tasks");
    pump(&mut ui, &mut app);
    assert_eq!(wait(&mut ui, &mut app, 1100), vec![Request::Reviewed { session: "a".into(), item: "i1".into() }]);
}

#[test]
fn a_task_still_working_has_no_final_reply_to_see() {
    let (mut ui, mut app) = opened();
    let row = with(session("a", 1, "First", "working"), json!({"reviewed": false, "finalItemId": "i1"}));
    app.news(&mut ui, lists(vec![row], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    app.news(&mut ui, page(vec![agent("i1", 1, "The answer")], false));
    pump(&mut ui, &mut app);
    assert_eq!(wait(&mut ui, &mut app, 2000), vec![]);
}

#[test]
fn a_reply_scrolled_out_of_view_is_not_seen_until_it_comes_back() {
    let (mut ui, mut app) = opened();
    let row = with(session("a", 1, "First", "done"), json!({"reviewed": false, "finalItemId": "i1"}));
    app.news(&mut ui, lists(vec![row], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    let text = "A long reply.\n\n".repeat(200);
    app.news(&mut ui, page(vec![agent("i1", 1, &text)], false));
    pump(&mut ui, &mut app);
    ui.input(Input::press(Key::Home, Mods::default()));
    app.handle(&mut ui, Event::UnhandledKey { key: Key::PageUp, mods: Mods::default() });
    app.handle(&mut ui, Event::UnhandledKey { key: Key::PageUp, mods: Mods::default() });
    pump(&mut ui, &mut app);
    assert_eq!(wait(&mut ui, &mut app, 2000), vec![]);
    for _ in 0..200 {
        app.handle(&mut ui, Event::UnhandledKey { key: Key::PageDown, mods: Mods::default() });
    }
    ui.frame().unwrap();
    assert_eq!(wait(&mut ui, &mut app, 1100), vec![Request::Reviewed { session: "a".into(), item: "i1".into() }]);
}

fn projecting(items: Vec<Item>) -> News {
    News::Page { session: "a".into(), page: Page { epoch: 1, head_seq: 5, items, projecting: true, ..Page::default() }, older: false }
}

#[test]
fn while_history_is_rebuilt_what_is_there_stays_and_it_asks_again() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i1", 1, "Old words")], false));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::TaskReset("a".into()));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Open("a".into())]);
    app.news(&mut ui, projecting(vec![agent("i2", 2, "Partial")]));
    assert!(says(&mut ui, "Old words"), "it isn't replaced by a partial page");
    assert!(!says(&mut ui, "Partial"));
    assert!(says(&mut ui, "Loading history…"));
    assert_eq!(wait(&mut ui, &mut app, 1900), vec![]);
    assert_eq!(wait(&mut ui, &mut app, 200), vec![Request::Open("a".into())]);
    app.news(&mut ui, projecting(vec![]));
    assert_eq!(wait(&mut ui, &mut app, 2100), vec![Request::Open("a".into())]);
    app.news(&mut ui, page(vec![agent("i3", 3, "All of it")], false));
    assert!(says(&mut ui, "All of it"));
    assert!(!says(&mut ui, "Old words"));
    assert!(!says(&mut ui, "Loading history…"));
    assert_eq!(wait(&mut ui, &mut app, 5000), vec![]);
}

#[test]
fn with_nothing_on_show_a_partial_history_shows_but_counts_for_nothing() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, projecting(vec![agent("i1", 1, "So far")]));
    assert!(says(&mut ui, "So far"));
    assert!(says(&mut ui, "Loading history…"));
    // A live item isn't taken, nor a catch-up asked for: there's no place to go on from.
    app.news(&mut ui, News::Item("a".into(), agent("i2", 2, "Live")));
    assert!(!says(&mut ui, "Live"));
    app.news(&mut ui, News::TaskStale("a".into()));
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    app.news(&mut ui, page(vec![agent("i1", 1, "So far"), agent("i2", 2, "Live")], false));
    assert!(says(&mut ui, "Live"));
    assert!(!says(&mut ui, "Loading history…"));
    app.news(&mut ui, News::TaskStale("a".into()));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::CatchUp("a".into(), 5)]);
}

#[test]
fn a_catch_up_that_finds_it_being_rebuilt_reloads() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i1", 1, "One")], false));
    app.news(&mut ui, News::TaskStale("a".into()));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::CatchUp("a".into(), 5)]);
    app.news(&mut ui, News::CaughtUp { session: "a".into(), page: Page { epoch: 1, head_seq: 2, items: vec![], projecting: true, ..Page::default() }, count: 0 });
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Open("a".into())]);
}

#[test]
fn the_inbox_count_is_what_waits_or_is_new() {
    let (mut ui, mut app) = opened();
    let items = vec![
        json!({"id": "new", "kind": "message", "state": "open", "text": "New"}),
        json!({"id": "seen", "kind": "message", "state": "open", "text": "Seen", "seenAt": 1}),
        json!({"id": "q", "kind": "question", "state": "open", "text": "Q", "seenAt": 1}),
    ];
    let permission = json!({"id": "p", "sessionId": "x", "tool": "T", "state": "pending"});
    app.news(&mut ui, lists(vec![], items, vec![permission], vec![]));
    assert_eq!(ui.get(app.sidebar()).unwrap().row(0).unwrap().badge, Some(3));
}

#[test]
fn a_403_is_not_a_dead_key() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, News::Refused("no".into()));
    ui.frame().unwrap();
    assert!(has_label(&mut ui, "The server refused this request."));
    assert!(!has_label(&mut ui, "The server didn't accept the device key."));
}

fn clock_now() -> i64 {
    hours(24 * 365 * 50)
}

fn has_new_dot(ui: &Ui<Headless>, app: &App, row: usize) -> bool {
    matches!(ui.get(app.list()).unwrap().row(row).unwrap().mark, Some(oscar_ui::widgets::Mark::Dot(_)))
}

#[test]
fn a_row_says_what_it_is_doing_and_has_a_dot_for_what_is_new() {
    let (mut ui, mut app) = opened();
    app.set_clock(clock_now);
    let row = with(session("a", 1, "First", "working"), json!({"activity": "thinking", "lastActivityAt": clock_now() - 1}));
    let newer = with(session("b", 2, "Second", "done"), json!({"lastActivityAt": clock_now() + 1}));
    let reviewed = with(session("c", 3, "Third", "done"), json!({"reviewed": false, "lastActivityAt": clock_now() - hours(1)}));
    app.news(&mut ui, lists(vec![row, newer, reviewed], vec![], vec![], vec![]));
    ui.frame().unwrap();
    let list = ui.describe().into_iter().find(|i| i.role == Role::List && i.rect.w != 0).unwrap();
    let rows: Vec<&str> = list.items.iter().map(|item| item.name.as_str()).collect();
    assert_eq!(rows, ["Working", "#1 First", "Done", "#3 Third", "#2 Second"]);
    assert!(has_new_dot(&ui, &app, 3));
    assert!(has_new_dot(&ui, &app, 4));
    // Opening a task sees what it has done.
    app.open_task(&mut ui, "b");
    pump(&mut ui, &mut app);
    assert!(has_new_dot(&ui, &app, 3));
    assert!(!has_new_dot(&ui, &app, 4));
}

#[test]
fn without_a_clock_nothing_is_older_and_only_an_unseen_reply_has_a_dot() {
    let (mut ui, mut app) = opened();
    let row = with(session("a", 1, "First", "done"), json!({"lastActivityAt": 5}));
    app.news(&mut ui, lists(vec![row], vec![], vec![], vec![]));
    assert_eq!(list_rows(&mut ui), ["Done", "#1 First"]);
}

#[test]
fn with_a_clock_a_week_old_task_is_older() {
    let (mut ui, mut app) = opened();
    app.set_clock(clock_now);
    let row = with(session("a", 1, "First", "done"), json!({"createdAt": 1, "lastActivityAt": clock_now() - hours(24 * 8)}));
    app.news(&mut ui, lists(vec![row], vec![], vec![], vec![]));
    assert_eq!(list_rows(&mut ui), ["Older tasks"]);
}

/// A disk that's only memory, which outlasts a window.
#[derive(Clone, Default)]
struct Files(std::rc::Rc<std::cell::RefCell<std::collections::BTreeMap<String, Vec<u8>>>>);
impl Disk for Files {
    fn read(&mut self, name: &str, limit: usize) -> Option<Vec<u8>> {
        self.0.borrow().get(name).filter(|bytes| bytes.len() <= limit).cloned()
    }
    fn write(&mut self, name: &str, bytes: Vec<u8>) {
        self.0.borrow_mut().insert(name.to_string(), bytes);
    }
}
fn opened_on(files: &Files) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.set_clock(clock_now);
    app.attach_store(&mut ui, Store::open(Box::new(files.clone())));
    (ui, app)
}
fn two_tasks() -> News {
    lists(vec![session("a", 1, "First", "done"), session("b", 2, "Second", "done")], vec![], vec![], vec![])
}

#[test]
fn a_draft_comes_back_after_a_restart_and_a_sent_one_does_not() {
    let files = Files::default();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, two_tasks());
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "half a thought");
    pump(&mut ui, &mut app);
    assert_ne!(app.wake_at(), u64::MAX, "it means to save");
    wait(&mut ui, &mut app, 500);
    assert!(files.0.borrow().contains_key("drafts.json"));

    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, two_tasks());
    app.open_task(&mut ui, "b");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "", "it stays with its own task");
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "half a thought");
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    app.news(&mut ui, News::Sent { session: "a".into(), client_id: client_id.clone() });
    wait(&mut ui, &mut app, 500);

    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, two_tasks());
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "");
}

#[test]
fn closing_the_window_saves_what_is_waiting() {
    let files = Files::default();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, two_tasks());
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "words");
    pump(&mut ui, &mut app);
    app.finish();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, two_tasks());
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "words");
}

#[test]
fn it_opens_on_the_section_it_was_in_with_nothing_open() {
    let files = Files::default();
    let (mut ui, mut app) = opened_on(&files);
    assert_eq!(app.route(), &Route::Tasks);
    let items = vec![json!({"id": "m", "kind": "message", "text": "FYI", "seenAt": 1})];
    app.news(&mut ui, lists(vec![], items, vec![], vec![]));
    app.open_inbox_item(&mut ui, "m");
    pump(&mut ui, &mut app);
    wait(&mut ui, &mut app, 500);
    let (_ui, app) = opened_on(&files);
    assert_eq!(app.route(), &Route::Inbox(None));
}

#[test]
fn what_it_has_seen_lasts_and_the_install_keeps_its_first_day() {
    let files = Files::default();
    let (mut ui, mut app) = opened_on(&files);
    let row = |activity: i64| with(session("a", 1, "First", "done"), json!({"lastActivityAt": activity}));
    let at = clock_now() + 1;
    app.news(&mut ui, lists(vec![row(at)], vec![], vec![], vec![]));
    assert!(has_new_dot(&ui, &app, 1));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(!has_new_dot(&ui, &app, 1));
    app.finish();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![row(at)], vec![], vec![], vec![]));
    assert!(!has_new_dot(&ui, &app, 1), "seen, and so it stays");
    app.news(&mut ui, live(row(at + 1)));
    assert!(has_new_dot(&ui, &app, 1));
}

#[test]
fn new_tasks_form_comes_back_too_and_goes_once_it_starts() {
    let files = Files::default();
    let machines = || vec![json!({"id": "m1", "name": "one", "connected": true, "harnesses": {"claude": "1"}})];
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![], vec![], vec![], machines()));
    click(&mut ui, "New task");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "Do it");
    pump(&mut ui, &mut app);
    let folder = ui.find(Role::TextField, "Folder").unwrap();
    ui.focus(folder.id);
    type_text(&mut ui, "/src");
    pump(&mut ui, &mut app);
    wait(&mut ui, &mut app, 500);
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![], vec![], vec![], machines()));
    click(&mut ui, "New task");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "What should it do?").unwrap().value, "Do it");
    assert_eq!(ui.find(Role::TextField, "Folder").unwrap().value, "/src");
    assert!(ui.find(Role::Button, "Start").unwrap().enabled, "as ready as it was");
    click(&mut ui, "Start");
    let requests = pump(&mut ui, &mut app);
    let [Request::Api(Api::StartSession(new))] = requests.as_slice() else { panic!("{requests:?}") };
    let applied = json!({"id": "c", "kind": "startSession", "state": "applied", "sessionId": "new", "clientMessageId": new.client_id});
    app.news(&mut ui, News::Answer(Answer::Command(Command::parse(&applied).unwrap())));
    pump(&mut ui, &mut app);
    wait(&mut ui, &mut app, 500);
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![], vec![], vec![], machines()));
    click(&mut ui, "New task");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "What should it do?").unwrap().value, "");
    assert_eq!(ui.find(Role::TextField, "Folder").unwrap().value, "/src", "the folder is for next time");
}

#[test]
fn a_corrupt_store_is_no_trouble() {
    let files = Files::default();
    for name in ["drafts.json", "seen.json", "prefs.json"] {
        files.0.borrow_mut().insert(name.to_string(), b"{not json".to_vec());
    }
    let (mut ui, mut app) = opened_on(&files);
    assert_eq!(app.route(), &Route::Tasks);
    app.news(&mut ui, two_tasks());
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "");
}

#[test]
fn a_permission_opened_from_the_inbox_closes_once_answered() {
    let (mut ui, mut app) = opened();
    let permission = json!({"id": "p1", "sessionId": "a", "tool": "Bash", "options": [{"id": "1", "label": "Yes", "kind": "allowOnce"}]});
    let first = || session("a", 1, "First", "waiting");
    app.news(&mut ui, lists(vec![first()], vec![], vec![permission.clone()], vec![]));
    nav(&mut ui, "Inbox");
    let requests = pump(&mut ui, &mut app);
    assert!(!requests.contains(&Request::Open("a".into())), "it's answered where it is: {requests:?}");
    assert_eq!(app.route(), &Route::Permission("p1".into()));
    click(&mut ui, "Yes");
    pump(&mut ui, &mut app);
    app.news(&mut ui, lists(vec![first()], vec![], vec![], vec![]));
    assert_eq!(app.route(), &Route::Permission("p1".into()), "until its answer has been heard");
    app.news(&mut ui, News::PermissionAnswered("p1".into()));
    assert_eq!(app.route(), &Route::Inbox(None));
}

/// What a listener in front of the server answers for what it doesn't pass: a status, with no words.
fn refused(call: Api) -> News {
    News::ApiFailed { call, status: Some(404), why: String::new() }
}
const REFUSED: &str = "The server doesn't allow this here (404).";

fn rows_say(ui: &mut Ui<Headless>, app: &App, words: &str) -> bool {
    ui.frame().unwrap();
    let list = ui.get(app.list()).unwrap();
    (0..list.len()).filter_map(|at| list.row(at)).any(|row| row.title.replace(['\u{2068}', '\u{2069}'], "") == words)
}

#[test]
fn notes_refused_say_why_in_the_list() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Notes(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, refused(Api::Notes));
    assert!(rows_say(&mut ui, &app, REFUSED));
}

#[test]
fn todos_refused_say_why_and_stop_saying_loading() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Todos { id: None, create: false });
    pump(&mut ui, &mut app);
    assert!(rows_say(&mut ui, &app, "Loading…"));
    app.news(&mut ui, refused(Api::Todos { status: "open".into() }));
    assert!(rows_say(&mut ui, &app, REFUSED));
    assert!(!rows_say(&mut ui, &app, "Loading…"));
}

#[test]
fn the_board_refused_says_why_in_the_list() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Board(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, refused(Api::Board(String::new())));
    assert!(rows_say(&mut ui, &app, REFUSED));
    assert!(has_label(&mut ui, &format!("Couldn't load the board. {REFUSED}")));
}

#[test]
fn a_search_refused_says_why() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Search("fuses".into()));
    pump(&mut ui, &mut app);
    app.news(&mut ui, refused(Api::Search("fuses".into())));
    assert!(rows_say(&mut ui, &app, "Couldn't search."));
    assert!(rows_say(&mut ui, &app, REFUSED));
    assert!(rows_say(&mut ui, &app, "Try again"));
}

#[test]
fn webb_refused_says_why_and_trying_again_shows_loading() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, refused(Api::Webb));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, REFUSED));
    click(&mut ui, "Try again");
    let asked = pump(&mut ui, &mut app);
    assert!(asked.contains(&Request::Api(Api::Webb)), "{asked:?}");
    assert!(has_label(&mut ui, "Loading…"));
    assert!(ui.find(Role::Button, "Try again").is_none());
}

#[test]
fn a_setting_refused_says_why_in_place_of_nothing() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Settings(Some("connect".into())));
    pump(&mut ui, &mut app);
    app.news(&mut ui, refused(Api::Mcp));
    assert!(has_label(&mut ui, REFUSED));
}

#[test]
fn a_task_that_cant_be_archived_says_why() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, refused(Api::Archive { session: "a".into(), archived: true }));
    assert!(has_label(&mut ui, &format!("Couldn't archive the task. {REFUSED}")));
}

#[test]
fn auth_keys_refused_say_they_arent_available_here() {
    let (mut ui, mut app) = opened();
    app.set_origin("https://webb.example".into());
    app.go(&mut ui, Route::Settings(Some("auth-keys".into())));
    pump(&mut ui, &mut app);
    app.news(&mut ui, refused(Api::AuthKeys));
    assert!(has_label(&mut ui, "Auth keys aren't available on this server."));
}

#[test]
fn machines_refused_say_what_couldnt_be_had() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Machines);
    pump(&mut ui, &mut app);
    app.news(&mut ui, refused(Api::MachineRequests));
    assert!(has_label(&mut ui, &format!("Couldn't load machines asking to be added. {REFUSED}")));
}
