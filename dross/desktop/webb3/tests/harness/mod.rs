//! A window of the client with no window server, driven as a user would, through what it reports.
#![allow(dead_code)]
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{Action, Event, Headless, Input, Key, Mods, Role, Ui, UiOptions};
use oscar_webb3::{
    App, HEIGHT, News, Request, WIDTH,
    api::{InboxItem, Item, Machine, Page, Permission, Session},
    endpoints::Api,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

pub fn text() -> TextSystem {
    let mut system = TextSystem::new(1 << 20);
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for font in ["fonts/NotoSans-Regular.ttf", "fonts/NotoSans-Bold.ttf", "fonts/NotoSans-Italic.ttf", "fonts/NotoSansMono-Regular.ttf"] {
        let bytes = fs::read(desktop.join(font)).unwrap();
        system.register(Box::leak(bytes.into_boxed_slice()));
    }
    system
}
pub fn random() -> [u8; 16] {
    use std::sync::atomic::{AtomicU8, Ordering};
    static NEXT: AtomicU8 = AtomicU8::new(1);
    [NEXT.fetch_add(1, Ordering::Relaxed); 16]
}
pub fn opened() -> (Ui<Headless>, App) {
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: 1, text: text(), intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let app = App::build(&mut ui, random);
    ui.frame().unwrap();
    (ui, app)
}
/// Runs what's waiting, and returns what was asked of the server.
pub fn pump(ui: &mut Ui<Headless>, app: &mut App) -> Vec<Request> {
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
/// Moves the clock on, and lets what was waiting for it happen.
pub fn wait(ui: &mut Ui<Headless>, app: &mut App, ms: u64) -> Vec<Request> {
    ui.backend_mut().clock += ms * 1_000_000;
    pump(ui, app);
    app.handle(ui, Event::Timeout);
    pump(ui, app)
}
pub fn session(id: &str, number: i64, title: &str, state: &str, fields: Value) -> Value {
    let mut row = json!({"id": id, "number": number, "title": title, "state": state, "machineName": "m1", "project": "p", "createdAt": number,
                         "headSeq": 5, "epoch": 1, "reviewed": true, "live": true, "harness": "claude",
                         "control": {"can": {"send": true, "interrupt": true, "unsend": true, "sendNow": true}}});
    for (key, value) in fields.as_object().unwrap() {
        row[key] = value.clone();
    }
    row
}
pub fn lists(sessions: Vec<Value>, inbox: Vec<Value>, permissions: Vec<Value>, machines: Vec<Value>) -> News {
    News::Lists {
        sessions: sessions.iter().filter_map(Session::parse).collect(),
        inbox: inbox.iter().filter_map(InboxItem::parse).collect(),
        permissions: permissions.iter().filter_map(Permission::parse).collect(),
        machines: machines.iter().filter_map(Machine::parse).collect(),
    }
}
pub fn live(row: Value) -> News {
    News::Session(Session::parse(&row).unwrap())
}
pub fn item(fields: Value) -> Item {
    Item::parse(&fields).unwrap()
}
pub fn agent(id: &str, ord: i64, text: &str) -> Item {
    item(json!({"id": id, "ord": ord, "seq": ord, "kind": "agentMessage", "status": "completed", "content": [{"type": "text", "text": text}]}))
}
pub fn user(id: &str, ord: i64, text: &str) -> Item {
    item(json!({"id": id, "ord": ord, "seq": ord, "kind": "userMessage", "origin": "human", "status": "completed", "content": [{"type": "text", "text": text}]}))
}
pub fn tool(id: &str, ord: i64, status: &str) -> Item {
    item(json!({"id": id, "ord": ord, "seq": ord, "kind": "toolCall", "status": status,
                "call": {"callId": format!("call-{id}"), "tool": {"kind": "exec", "name": "Bash"}, "title": format!("run {id}"), "input": {"command": "ls"}}}))
}
/// A call to one of webb3's own tools, as its data says it went.
pub fn webb3_tool(id: &str, name: &str, status: &str, input: Value, data: Value) -> Item {
    item(json!({"id": id, "ord": 3, "seq": 3, "kind": "toolCall", "status": status,
                "call": {"callId": id, "tool": {"kind": "mcp", "name": format!("mcp__plugin_webb3_webb3__{name}"), "server": "plugin_webb3_webb3"},
                         "title": name, "input": input, "data": data}}))
}
pub fn page(items: Vec<Item>, has_more: bool) -> News {
    News::Page { session: "a".into(), page: Page { epoch: 1, head_seq: 5, has_more, items, ..Page::default() }, older: false }
}
pub fn one_task(row: Value) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![row], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    (ui, app)
}
/// A running task, with what it has said so far.
pub fn working(items: Vec<Item>) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = one_task(session("a", 1, "First", "running", json!({"activity": "thinking"})));
    app.news(&mut ui, page(items, false));
    pump(&mut ui, &mut app);
    (ui, app)
}
pub fn idle(items: Vec<Item>) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = one_task(session("a", 1, "First", "idle", json!({})));
    app.news(&mut ui, page(items, false));
    pump(&mut ui, &mut app);
    (ui, app)
}
/// The open conversation's text, a line per block.
pub fn transcript_text(ui: &mut Ui<Headless>) -> String {
    ui.frame().unwrap();
    let value = ui.describe().into_iter().find(|i| i.role == Role::Document).expect("a transcript").value;
    value.chars().filter(|c| !matches!(c, '\u{2068}' | '\u{2069}')).collect()
}
pub fn shows(ui: &mut Ui<Headless>, line: &str) -> bool {
    transcript_text(ui).lines().any(|l| l == line)
}
pub fn says(ui: &mut Ui<Headless>, words: &str) -> bool {
    transcript_text(ui).contains(words)
}
pub fn has_label(ui: &mut Ui<Headless>, name: &str) -> bool {
    ui.find(Role::Label, name).is_some()
}
/// Uses what's named this in the transcript: a row, a link or a Copy button.
pub fn use_control(ui: &mut Ui<Headless>, app: &mut App, name: &str) -> Vec<Request> {
    ui.frame().unwrap();
    let info = ui.describe().into_iter().find(|i| i.role == Role::Document).unwrap();
    let controls = ui.get(app.transcript()).unwrap().controls();
    let at = controls.iter().position(|c| c.replace(['\u{2068}', '\u{2069}'], "") == name).unwrap_or_else(|| panic!("no {name} in {controls:?}"));
    ui.invoke(info.id, Action::Choose(at));
    pump(ui, app)
}
pub fn controls(ui: &mut Ui<Headless>, app: &App) -> Vec<String> {
    ui.frame().unwrap();
    ui.get(app.transcript()).unwrap().controls().iter().map(|c| c.replace(['\u{2068}', '\u{2069}'], "")).collect()
}
pub fn type_text(ui: &mut Ui<Headless>, text: &str) {
    for c in text.chars() {
        ui.input(Input::Key { key: Key::Character(c), mods: Mods::default() });
    }
}
pub fn click(ui: &mut Ui<Headless>, name: &str) {
    let button = ui.find(Role::Button, name).unwrap_or_else(|| panic!("no button {name}"));
    ui.invoke(button.id, Action::Activate);
}
pub fn delta(stream: &str, kind: &str, text: &str, off: Option<i64>) -> News {
    let mut value = json!({"session": "a", "stream": stream, "kind": kind, "text": text});
    if let Some(off) = off {
        value["off"] = json!(off);
    }
    News::Delta(oscar_webb3::api::Delta::parse(&value).unwrap())
}
pub fn command(id: &str, client_id: &str, state: &str, text: &str) -> oscar_webb3::api::Command {
    oscar_webb3::api::Command::parse(&json!({"id": id, "sessionId": "a", "kind": "send", "state": state, "clientMessageId": client_id, "createdAt": 1000,
        "payload": {"content": [{"type": "text", "text": text}], "delivery": "auto"}})).unwrap()
}
pub fn asks(requests: &[Request], wanted: impl Fn(&Api) -> bool) -> bool {
    requests.iter().any(|r| matches!(r, Request::Api(call) if wanted(call)))
}
pub const CLOCK_NOW: i64 = 1_800_000_000_000;
pub fn clock_now() -> i64 {
    CLOCK_NOW
}
