use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{Action, BackendEvent, Event, Headless, Input, Key, Mods, Role, Ui, UiOptions};
use oscar_webb3::{
    App, HEIGHT, MIN_HEIGHT, MIN_WIDTH, News, Request, WIDTH,
    api::{InboxItem, Item, Machine, Page, Permission, Session},
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn text() -> TextSystem {
    let mut system = TextSystem::new(1 << 20);
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for font in ["fonts/NotoSans-Regular.ttf", "fonts/NotoSansMono-Regular.ttf"] {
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
fn page(items: Vec<Item>, has_more: bool) -> News {
    News::Page { session: "a".into(), page: Page { epoch: 1, head_seq: 5, has_more, items }, older: false }
}
fn has_label(ui: &mut Ui<Headless>, name: &str) -> bool {
    ui.find(Role::Label, name).is_some()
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
    ui.frame().unwrap();
    assert!(has_label(&mut ui, "Done: see main"));
    assert!(has_label(&mut ui, "let x = 1;"));
    assert!(has_label(&mut ui, "That is all"));
    app.news(&mut ui, News::Item("a".into(), agent("i2", 2, "Next")));
    ui.frame().unwrap();
    assert!(has_label(&mut ui, "Next"));
    // The same item again changes its text in place.
    app.news(&mut ui, News::Item("a".into(), agent("i2", 2, "Next, longer")));
    ui.frame().unwrap();
    assert!(!has_label(&mut ui, "Next"));
    assert!(has_label(&mut ui, "Next, longer"));
    // A different task's item is ignored.
    app.news(&mut ui, News::Item("other".into(), agent("i3", 3, "Elsewhere")));
    ui.frame().unwrap();
    assert!(!has_label(&mut ui, "Elsewhere"));
}

#[test]
fn harness_tags_and_terminal_codes_do_not_show() {
    let (mut ui, mut app) = one_task();
    let user = Item::parse(&json!({"id": "u", "ord": 1, "seq": 1, "kind": "userMessage", "content": [
        {"type": "text", "text": "<system-reminder>secret\nstuff</system-reminder>Hello <b>there</b>"}]})).unwrap();
    let tool = Item::parse(&json!({"id": "t", "ord": 2, "seq": 2, "kind": "toolCall",
        "call": {"tool": {"name": "Bash"}, "title": "\u{1b}[31mls\u{1b}[0m -l\nmore", "exitCode": 2,
                 "output": {"parts": [{"type": "text", "text": "x"}]}}})).unwrap();
    app.news(&mut ui, page(vec![user, tool], false));
    ui.frame().unwrap();
    assert!(has_label(&mut ui, "Hello <b>there</b>"));
    assert!(has_label(&mut ui, "ls -l"));
    assert!(has_label(&mut ui, "Tool: Bash (exit 2)"));
}

#[test]
fn earlier_messages_load_at_the_top() {
    let (mut ui, mut app) = one_task();
    app.news(&mut ui, page(vec![agent("i5", 5, "Later")], true));
    assert!(pump(&mut ui, &mut app).is_empty());
    click(&mut ui, "Earlier messages");
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Older("a".into(), 5)]);
    app.news(
        &mut ui,
        News::Page { session: "a".into(), page: Page { epoch: 1, head_seq: 5, has_more: false, items: vec![agent("i1", 1, "Sooner")] }, older: true },
    );
    ui.frame().unwrap();
    assert!(has_label(&mut ui, "Sooner") && has_label(&mut ui, "Later"));
    assert!(ui.find(Role::Button, "Earlier messages").is_none());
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
    assert!(matches!(requests.as_slice(), [Request::Permission { id, decision: "deny", .. }] if id == "p1"));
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
    click(&mut ui, "Complete");
    assert!(pump(&mut ui, &mut app).is_empty());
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
    let [Request::Start { machine, harness, folder, prompt, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(
        (machine.as_str(), harness.as_str(), folder.as_str(), prompt.as_str()),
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
        News::CaughtUp { session: "a".into(), page: Page { epoch: 1, head_seq: 7, has_more: false, items: vec![agent("i7", 7, "Seven")] }, count: 1 },
    );
    assert_eq!(pump(&mut ui, &mut app), vec![Request::CatchUp("a".into(), 7)]);
    // A replaced history reloads.
    app.news(&mut ui, News::CaughtUp { session: "a".into(), page: Page { epoch: 2, head_seq: 1, has_more: false, items: vec![] }, count: 0 });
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
    assert!(has_label(&mut ui, "Some words"));
}
