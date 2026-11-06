use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{Action, BackendEvent, Event, Headless, Input, Key, Mods, Role, Ui, UiOptions};
use oscar_webb3::{
    App, HEIGHT, MIN_HEIGHT, MIN_WIDTH, News, Request, WIDTH,
    api::{InboxItem, Item, Machine, Page, Permission, Session},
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
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: 1, text: text(), intl: Intl::new(&["en"]) };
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
fn session(id: &str, number: i64, title: &str, lifecycle: &str) -> Value {
    json!({"id": id, "number": number, "title": title, "lifecycle": lifecycle, "machineName": "m1", "project": "p",
           "createdAt": number, "headSeq": 5, "epoch": 1, "reviewed": true,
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
    for c in text.chars() {
        ui.input(Input::Key { key: Key::Character(c), mods: Mods::default() });
    }
}
fn menu_with(ui: &mut Ui<Headless>, row: &str) -> oscar_ui::AnyId {
    ui.describe().into_iter().find(|i| i.role == Role::Menu && i.name.lines().any(|l| l == row)).expect(row).id
}
fn click(ui: &mut Ui<Headless>, name: &str) {
    let button = ui.find(Role::Button, name).unwrap_or_else(|| panic!("no button {name}"));
    ui.invoke(button.id, Action::Activate);
}
fn one_task() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting")], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Open("a".into()), Request::Watch(Some("a".into()))]);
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
    let list = ui.describe().into_iter().find(|i| i.role == Role::Menu && i.name.contains("First")).unwrap().name;
    let want = ["Waiting on you", "#3 Third", "#2 Second", "Done", "#1 First"];
    let got: Vec<&str> = list.lines().collect();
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
    assert!(requests.contains(&Request::Open("b:2".into())), "{requests:?}");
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
    let field = ui.find(Role::TextField, "Message").unwrap();
    assert_eq!(field.value, "");

    app.news(&mut ui, News::SendFailed("503".into()));
    ui.frame().unwrap();
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "Hi there");
    assert!(has_label(&mut ui, "503"));
    click(&mut ui, "Send");
    let second = pump(&mut ui, &mut app);
    let [Request::Send { client_id: second_id, .. }] = second.as_slice() else { panic!("{second:?}") };
    assert_eq!(first_id, second_id);

    // Once sent, the same words are a new message.
    app.news(&mut ui, News::Sent);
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
    assert!(!ui.find(Role::Button, "Send").unwrap().enabled);
    click(&mut ui, "Stop");
    let requests = pump(&mut ui, &mut app);
    assert!(matches!(requests.as_slice(), [Request::Interrupt { session, .. }] if session == "a"));
}

#[test]
fn a_permission_is_answered_from_its_task() {
    let (mut ui, mut app) = opened();
    let permission = json!({"id": "p1", "sessionId": "a", "tool": "Bash", "summary": "rm -rf build"});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting")], vec![], vec![permission], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Permission: Bash"));
    click(&mut ui, "Deny");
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
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Seen { id: "q".into(), revision: 3 }]);
    click(&mut ui, "Blue");
    pump(&mut ui, &mut app);
    click(&mut ui, "Complete");
    assert!(pump(&mut ui, &mut app).is_empty());
    let answer = ui.find(Role::TextField, "Your answer").unwrap();
    ui.focus(answer.id);
    type_text(&mut ui, "Because");
    pump(&mut ui, &mut app);
    click(&mut ui, "Complete");
    let requests = pump(&mut ui, &mut app);
    let [Request::Reply { id, body }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(id, "q");
    assert_eq!(*body, json!({"action": "answer", "answers": {"one": ["Blue"], "two": ["Because"]}}));
    // Once replied, the page closes.
    app.news(&mut ui, News::Replied);
    ui.frame().unwrap();
    assert!(ui.find(Role::Button, "Complete").is_none());
}

#[test]
fn messages_and_approvals_offer_what_the_server_accepts() {
    let (mut ui, mut app) = opened();
    let items = vec![
        json!({"id": "m", "kind": "message", "text": "FYI", "seenAt": 1}),
        json!({"id": "n", "kind": "message", "text": "Plug it in", "needs": "plug", "seenAt": 1}),
        json!({"id": "a", "kind": "approval", "text": "Merge?", "seenAt": 1}),
    ];
    app.news(&mut ui, lists(vec![], items, vec![], vec![]));
    app.open_inbox_item(&mut ui, "m");
    click(&mut ui, "Mark read");
    let requests = pump(&mut ui, &mut app);
    assert!(matches!(requests.as_slice(), [Request::Reply { id, body }] if id == "m" && body["action"] == "dismiss"));
    app.open_inbox_item(&mut ui, "a");
    click(&mut ui, "Approve");
    let requests = pump(&mut ui, &mut app);
    assert!(matches!(requests.as_slice(), [Request::Reply { body, .. }] if body["action"] == "approve"));
    app.open_inbox_item(&mut ui, "n");
    pump(&mut ui, &mut app);
    // Reply says something, so it waits for words.
    click(&mut ui, "Reply");
    assert!(pump(&mut ui, &mut app).is_empty());
    let answer = ui.find(Role::TextField, "Your answer").unwrap();
    ui.focus(answer.id);
    type_text(&mut ui, "Done");
    pump(&mut ui, &mut app);
    click(&mut ui, "Reply");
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
    pump(&mut ui, &mut app);
    assert!(!ui.find(Role::Button, "Start").unwrap().enabled);
    let machine_list = menu_with(&mut ui, "one");
    ui.invoke(machine_list, Action::Choose(0));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Folders("m1".into())]);
    app.news(&mut ui, News::Folders("m1".into(), vec!["/src/x".into()]));
    ui.frame().unwrap();
    let folder_list = menu_with(&mut ui, "/src/x");
    ui.invoke(folder_list, Action::Choose(0));
    pump(&mut ui, &mut app);
    let prompt = ui.find(Role::TextField, "What should it do?").unwrap();
    ui.focus(prompt.id);
    type_text(&mut ui, "Do it");
    pump(&mut ui, &mut app);
    click(&mut ui, "Start");
    let requests = pump(&mut ui, &mut app);
    let [Request::Start(new)] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(
        (new.machine.as_str(), new.harness.as_str(), new.folder.as_str(), new.prompt.as_str()),
        ("m1", "claude", "/src/x", "Do it")
    );
    app.news(&mut ui, News::Started("new".into()));
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Open("new".into())));
    assert!(requests.contains(&Request::Watch(Some("new".into()))));
}

#[test]
fn a_stale_stream_catches_up_once_at_a_time() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i1", 1, "One")], false));
    app.news(&mut ui, News::TaskStale("a".into()));
    app.news(&mut ui, News::TaskStale("a".into()));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::CatchUp("a".into(), 5)]);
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
fn at_its_smallest_the_window_still_shows_its_buttons_and_list() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i1", 1, "Some words")], false));
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::Resize { width: MIN_WIDTH, height: MIN_HEIGHT });
    pump(&mut ui, &mut app);
    let new_task = ui.find(Role::Button, "New task").unwrap().rect;
    let list = ui.describe().into_iter().find(|i| i.role == Role::Menu && i.rect.w != 0).unwrap().rect;
    // The list has a scroll bar beside it, as wide as the frame's remainder.
    assert!(new_task.x + new_task.w as i32 <= list.x + list.w as i32 + 24, "{new_task:?} in {list:?}");
    let send = ui.find(Role::Button, "Send").unwrap().rect;
    let stop = ui.find(Role::Button, "Stop").unwrap().rect;
    assert!(send.x > list.x + list.w as i32);
    assert!(stop.x + stop.w as i32 <= MIN_WIDTH as i32);
    assert!(stop.y + stop.h as i32 <= MIN_HEIGHT as i32);
    // Nothing is lost from the transcript.
    assert!(shows(&mut ui, "Some words"));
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
    assert!(shows(&mut ui, "anim.gif"));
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
    ui.input(Input::Key { key: Key::Character('a'), mods: Mods(Mods::CTRL) });
    ui.input(Input::Key { key: Key::Character('c'), mods: Mods(Mods::CTRL) });
    assert!(ui.clipboard().ends_with("Done ✅\n\nName\tResult\none\tok → yes"), "{:?}", ui.clipboard());
}

#[test]
fn each_section_keeps_what_was_open_in_it() {
    let (mut ui, mut app) = opened();
    let items = vec![json!({"id": "m", "kind": "message", "text": "FYI", "seenAt": 1})];
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting")], items, vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    click(&mut ui, "Inbox (1)");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(None));
    app.open_inbox_item(&mut ui, "m");
    pump(&mut ui, &mut app);
    // Back in Tasks the task is as it was, with nothing asked of the server.
    click(&mut ui, "Tasks");
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    assert_eq!(app.route(), &Route::task("a"));
    // A section's button does nothing while it's showing.
    click(&mut ui, "Tasks");
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    assert_eq!(app.route(), &Route::task("a"));
    click(&mut ui, "Inbox (1)");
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
fn closing_what_is_open_leaves_the_section_at_its_list() {
    let (mut ui, mut app) = opened();
    let items = vec![json!({"id": "m", "kind": "message", "text": "FYI", "seenAt": 1})];
    app.news(&mut ui, lists(vec![], items, vec![], vec![]));
    app.open_inbox_item(&mut ui, "m");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Replied);
    assert_eq!(app.route(), &Route::Inbox(None));
}

#[test]
fn a_link_to_a_section_not_built_yet_is_copied() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i", 1, "[settings](#/settings/webb)")], false));
    use_control(&mut ui, &mut app, "settings");
    assert_eq!(ui.clipboard(), "#/settings/webb");
    assert_eq!(app.route(), &Route::task("a"));
}
