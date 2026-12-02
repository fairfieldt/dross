//! The message box and New task, driven through what the window reports, and the rules behind them.
use oscar_intl::{Intl, Msg};
use oscar_text::TextSystem;
use oscar_ui::{Action, Event, FileEntry, Headless, Input, Key, KeyState, Mods, Role, Scale, Ui, UiOptions};
use oscar_webb3::{
    App, Attached, Disk, FileProblem, HEIGHT, News, Request, Store, WIDTH, m,
    api::{AgentModels, Command, InboxItem, Machine, Permission, Session, WebbStatus},
    endpoints::{Answer, Api, OutPart, Paste},
    pastes::{self, Size},
    route::Route,
    start::{SavedStart, StartTracker, is_transient, start_refused},
    task_settings::{Settings, default_effort, match_model, patch, session_settings},
};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap, fs, path::Path, rc::Rc};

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
    opened_in("en", WIDTH, HEIGHT)
}
fn opened_in(locale: &str, width: u32, height: u32) -> (Ui<Headless>, App) {
    let options = UiOptions { width, height, scale: Scale::ONE, text: text(), intl: Intl::new(&[locale]) };
    let mut backend = Headless::default();
    backend.system_clipboard = Some(String::new());
    let mut ui = Ui::open(backend, options).unwrap();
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
/// Moves the clock on, as far as this, doing what falls due.
fn wait(ui: &mut Ui<Headless>, app: &mut App, millis: u64) -> Vec<Request> {
    let until = ui.backend().clock + millis * 1_000_000;
    while app.wake_at() <= until {
        ui.backend_mut().clock = app.wake_at().max(ui.backend().clock);
        app.handle(ui, Event::Timeout);
    }
    ui.backend_mut().clock = until;
    pump(ui, app)
}
fn type_text(ui: &mut Ui<Headless>, text: &str) {
    ui.type_text(text);
}
fn press(ui: &mut Ui<Headless>, key: Key) {
    ui.input(Input::press(key, Mods::default()));
}
/// A key still held, as a seat's timer says.
fn hold(ui: &mut Ui<Headless>, key: Key) {
    ui.input(Input::Key { usage: 0, logical: key, state: KeyState::Repeat, mods: Mods::default() });
}
fn click(ui: &mut Ui<Headless>, name: &str) {
    let button = ui.find(Role::Button, name).unwrap_or_else(|| panic!("no button {name}"));
    ui.invoke(button.id, Action::Activate);
}
fn field(ui: &mut Ui<Headless>, name: &str) -> String {
    ui.find(Role::TextField, name).unwrap_or_else(|| panic!("no field {name}")).value
}
/// The open task's text.
fn transcript(ui: &mut Ui<Headless>) -> String {
    ui.frame().unwrap();
    ui.describe().into_iter().find(|info| info.role == Role::Document).expect("a transcript").value
}
fn has_label(ui: &mut Ui<Headless>, name: &str) -> bool {
    ui.frame().unwrap();
    ui.find(Role::Label, name).is_some()
}
fn shown(ui: &mut Ui<Headless>, role: Role, name: &str) -> bool {
    ui.frame().unwrap();
    ui.find(role, name).is_some()
}
fn enabled(ui: &mut Ui<Headless>, name: &str) -> bool {
    ui.find(Role::Button, name).unwrap_or_else(|| panic!("no button {name}")).enabled
}
/// Pastes this, as Ctrl+V does.
fn paste(ui: &mut Ui<Headless>, app: &mut App, name: &str, words: &str) -> Vec<Request> {
    let info = ui.find(Role::TextField, name).unwrap();
    ui.focus(info.id);
    ui.backend_mut().system_clipboard = Some(words.to_string());
    ui.input(Input::press(Key::Character('v'), Mods(Mods::CTRL)));
    pump(ui, app)
}
/// The select of this name in the page: the list beside it may have one too, for filtering by the same thing.
fn select_named(ui: &mut Ui<Headless>, select: &str) -> Option<oscar_ui::Info> {
    ui.describe().into_iter().rev().find(|info| info.shown && info.role == Role::Select && info.name == select)
}
/// Chooses a select's option by what it says.
fn choose(ui: &mut Ui<Headless>, select: &str, option: &str) {
    let info = select_named(ui, select).unwrap_or_else(|| panic!("no select {select}"));
    let at = info.items.iter().position(|item| item.name.replace(['\u{2068}', '\u{2069}'], "") == option).unwrap_or_else(|| panic!("no {option} in {:?}", info.items));
    ui.invoke(info.id, Action::Choose(at));
}
fn options(ui: &mut Ui<Headless>, select: &str) -> Vec<(String, bool)> {
    let info = select_named(ui, select).unwrap_or_else(|| panic!("no select {select}"));
    info.items.iter().map(|item| (item.name.replace(['\u{2068}', '\u{2069}'], ""), item.enabled)).collect()
}
fn chosen(ui: &mut Ui<Headless>, select: &str) -> String {
    select_named(ui, select).unwrap_or_else(|| panic!("no select {select}")).value.replace(['\u{2068}', '\u{2069}'], "")
}

fn claude_models() -> Value {
    json!({
        "models": [
            {"id": "opus", "name": "Opus", "resolved": "claude-opus-5-5", "efforts": ["low", "high"], "defaultEffort": "high", "supportsFastMode": true},
            {"id": "sonnet", "name": "Sonnet", "efforts": ["medium"], "defaultEffort": "medium"},
        ],
        "defaultModel": "opus",
        "permissionModes": [{"id": "default", "name": "Ask"}, {"id": "full", "name": "Full access"}],
        "defaultPermissionMode": "default",
    })
}
fn machine(id: &str, name: &str) -> Value {
    json!({"id": id, "name": name, "connected": true, "harnesses": {"claude": "1", "codex": "2"}, "models": {"claude": claude_models(), "codex": {"models": [{"id": "gpt", "name": "GPT", "efforts": []}], "defaultModel": "gpt"}}})
}
fn session(id: &str, state: &str) -> Value {
    json!({"id": id, "number": 1, "title": "One", "lifecycle": "working", "state": state, "machineName": "m", "machineId": "m1", "project": "p",
           "createdAt": 1, "headSeq": 5, "epoch": 1, "reviewed": true, "live": true, "harness": "claude", "lastActivityAt": 100,
           "control": {"can": {"send": true, "interrupt": true, "configure": true, "configureFastMode": true}}})
}
fn lists(sessions: Vec<Value>, machines: Vec<Value>) -> News {
    News::Lists {
        sessions: sessions.iter().filter_map(Session::parse).collect(),
        inbox: Vec::<InboxItem>::new(),
        permissions: Vec::<Permission>::new(),
        machines: machines.iter().filter_map(Machine::parse).collect(),
    }
}
fn a_task() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![machine("m1", "one")]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    (ui, app)
}
fn command(value: Value) -> Command {
    Command::parse(&value).unwrap()
}
fn new_task_page(machines: Vec<Value>) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![], machines));
    app.go(&mut ui, Route::NewTask);
    pump(&mut ui, &mut app);
    (ui, app)
}
/// A form ready to start: a machine, a folder and a message.
fn filled_form() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = new_task_page(vec![machine("m1", "one")]);
    app.news(&mut ui, News::Folders("m1".into(), vec!["/src".into()]));
    type_text(&mut ui, "Do it");
    pump(&mut ui, &mut app);
    (ui, app)
}
fn started_request(requests: &[Request]) -> oscar_webb3::endpoints::NewSession {
    requests
        .iter()
        .find_map(|request| match request {
            Request::Api(Api::StartSession(new)) => Some((**new).clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no start in {requests:?}"))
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
fn opened_on(files: &Files) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.attach_store(&mut ui, Store::open(Box::new(files.clone())));
    (ui, app)
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(id, raw)| (id.to_string(), raw.to_string())).collect()
}
fn range(start: u64, end: u64, line_breaks: u64, name: &str) -> Paste {
    Paste { start, end, line_breaks, name: name.to_string() }
}
const RAW: &str = "first\r\nsecond 👩‍💻\r\nthird é\r\n\tfourth\r\n";

// The vectors of `Webb.Core.Tests/Program.cs`, which are the web's and Swift's too.

#[test]
fn a_paste_folds_past_800_characters_or_2_line_breaks() {
    assert!(!pastes::inspect(&"x".repeat(800)).should_fold);
    assert!(pastes::inspect(&"x".repeat(801)).should_fold);
    assert!(!pastes::inspect(&"😀".repeat(400)).should_fold);
    assert!(pastes::inspect(&("😀".repeat(400) + "x")).should_fold);
    for value in ["a\nb\nc", "a\rb\rc", "a\r\nb\r\nc"] {
        let found = pastes::inspect(value);
        assert!(!found.should_fold);
        assert_eq!((found.line_breaks, found.normalized_length), (2, 5));
    }
    for value in ["a\nb\nc\nd", "a\rb\rc\rd", "a\r\nb\r\nc\r\nd", "a\r\nb\rc\nd"] {
        let found = pastes::inspect(value);
        assert!(found.should_fold);
        assert_eq!(found.line_breaks, 3);
    }
    let crlf = "x".repeat(798) + "\r\ny";
    assert_eq!(pastes::inspect(&crlf).normalized_length, 800);
    assert!(!pastes::inspect(&crlf).should_fold);
}

#[test]
fn a_paste_over_a_million_units_is_refused_counting_each_unit() {
    assert!(!pastes::inspect(&"x".repeat(1_000_000)).too_large);
    let refused = pastes::inspect(&"x".repeat(1_000_001));
    assert!(refused.too_large && !refused.should_fold);
    let crlf = "\r\n".repeat(500_001);
    assert_eq!(pastes::inspect(&crlf).normalized_length, 500_001);
    assert!(pastes::inspect(&crlf).too_large);
}

#[test]
fn tokens_are_exact_and_each_paste_shows_once_in_order() {
    let pastes_held = map(&[("1", &"x".repeat(801)), ("5", RAW)]);
    let next = pastes::create("another", &pastes_held);
    assert_eq!((next.id.as_str(), next.token().as_str()), ("6", "[Pasted text #6]"));
    let text = "[Pasted text #5 +4 lines] then [Pasted text #1] and [Pasted text #5 +4 lines]";
    let ids: Vec<String> = pastes::present(text, &pastes_held).into_iter().map(|p| p.id).collect();
    assert_eq!(ids, ["5", "1"]);
    assert!(pastes::present("[Pasted text #5] [Pasted text #5 +5 lines] [Pasted text #999] [Pasted text #1 +0 lines]", &pastes_held).is_empty());
    assert_eq!(pastes::prune("[Pasted text #5 +4 lines]", &pastes_held).keys().collect::<Vec<_>>(), ["5"]);
    assert_eq!(pastes::normalize_line_breaks(RAW), "first\nsecond 👩‍💻\nthird é\n\tfourth\n");
}

#[test]
fn a_message_expands_once_and_is_trimmed_with_its_ranges_fitted() {
    let held = map(&[("1", &"x".repeat(801)), ("2", RAW)]);
    let chopped = RAW.strip_suffix("\r\n").unwrap();
    let expand = |text: &str, pastes_held: &BTreeMap<String, String>| pastes::expand(text, pastes_held).text;
    assert_eq!(expand(" Note: [Pasted text #2 +4 lines]\n", &held), format!("Note: {chopped}"));
    assert_eq!(expand("Before [Pasted text #1] middle [Pasted text #2 +4 lines] after", &held), format!("Before {} middle {RAW} after", held["1"]));
    assert_eq!(expand("  [Pasted text #2 +4 lines]  ", &held), chopped);
    assert_eq!(expand("[Pasted text #1]", &map(&[("1", "[Pasted text #1]")])), "[Pasted text #1]");
    assert_eq!(expand("[Pasted text #1] [Pasted text #2]", &map(&[("1", "[Pasted text #2]"), ("2", "x")])), "[Pasted text #2] x");
    assert_eq!(expand(" [Pasted text #1] ", &map(&[("1", "$1 $& $$ \\ raw")])), "$1 $& $$ \\ raw");
    assert_eq!(expand("\u{feff}[Pasted text #1 +2 lines]\u{a0}", &map(&[("1", " \r\nraw\r\n ")])), "raw");
    assert_eq!(expand(" [Pasted text #2 +99 lines] ", &held), "[Pasted text #2 +99 lines]");
}

#[test]
fn a_folded_paste_brings_its_line_break() {
    assert_eq!(pastes::insertion("[T]", "", 0), ("[T]\n".to_string(), 4));
    assert_eq!(pastes::insertion("[T]", "abcdef", 3), ("[T]\n".to_string(), 4));
    assert_eq!(pastes::insertion("[T]", "abc\ndef", 3), ("[T]".to_string(), 4));
    assert_eq!(pastes::insertion("[T]", "abc\rdef", 3), ("[T]".to_string(), 4));
    assert_eq!(pastes::insertion("[T]", "abc\r\ndef", 3), ("[T]".to_string(), 5));
    assert_eq!(pastes::insertion("[T]", "😀\n", 4), ("[T]".to_string(), 4));
    let plain = "x".repeat(801);
    let held = map(&[("1", &plain), ("2", RAW)]);
    let expanded = pastes::expand("[Pasted text #1]\rnext", &held);
    assert_eq!(expanded.text, format!("{plain}\rnext"));
    assert_eq!(expanded.ranges, [range(0, 801, 0, "Pasted text #1")]);
    let expanded = pastes::expand("Why?\r[Pasted text #2 +4 lines]\rnext", &held);
    assert_eq!(expanded.text, format!("Why?\r{RAW}next"));
    assert_eq!(expanded.ranges, [range(5, 44, 4, "Pasted text #2")]);
    assert_eq!(pastes::expand("[Pasted text #2 +4 lines]\r\rnext", &held).text, format!("{RAW}\rnext"));
    let expanded = pastes::expand("[Pasted text #1]\r[Pasted text #2 +4 lines]\r", &held);
    assert_eq!(expanded.text, format!("{plain}\r{}", RAW.strip_suffix("\r\n").unwrap()));
    assert_eq!(expanded.ranges, [range(0, 801, 0, "Pasted text #1"), range(802, 802 + 37, 3, "Pasted text #2")]);
    let emoji = "😀".repeat(401) + "\n";
    let expanded = pastes::expand("[Pasted text #1 +1 lines]\r🎉 done", &map(&[("1", &emoji)]));
    assert_eq!(expanded.text, format!("{emoji}🎉 done"));
    assert_eq!(expanded.ranges, [range(0, 803, 1, "Pasted text #1")]);
    assert_eq!(pastes::absorbed_break(RAW, "[T]\rx", 3), 1);
    assert_eq!(pastes::absorbed_break(&plain, "[T]\rx", 3), 0);
    assert_eq!(pastes::removed_break("[T]\rx", 0, 3), 1);
    assert_eq!(pastes::removed_break("a\r[T]\r\nx", 2, 5), 2);
    assert_eq!(pastes::removed_break("a [T]\rx", 2, 5), 0);
    assert_eq!(pastes::removed_break("[T]x", 0, 3), 0);
}

#[test]
fn a_paste_says_what_it_is() {
    let block = pastes::create(RAW, &BTreeMap::new());
    assert_eq!((block.token().as_str(), block.name().as_str()), ("[Pasted text #1 +4 lines]", "Pasted text #1"));
    assert_eq!((block.lines(), block.raw.len(), block.preview.as_str()), (5, 46, "first"));
    let emoji = pastes::create(&format!("\r\n\t\r\n {}  \n", "😀".repeat(61)), &BTreeMap::new());
    assert_eq!(emoji.preview, "😀".repeat(60) + "…");
    assert_eq!(Size::of(1023), Size::Bytes(1023));
    assert_eq!(Size::of(1024), Size::Kb(10));
    assert_eq!(Size::of(1280), Size::Kb(13));
    assert_eq!(Size::of(1024 * 1024), Size::Mb(10));
}

#[test]
fn sent_ranges_count_utf16_units_around_other_text() {
    let expanded = pastes::expand(" Why? [Pasted text #1 +4 lines] thanks\n", &map(&[("1", RAW)]));
    assert_eq!(expanded.text, format!("Why? {RAW} thanks"));
    assert_eq!(expanded.ranges, [range(5, 44, 4, "Pasted text #1")]);
    let (first, second) = ("A\r\nB\rC\nD", "👩‍💻 x");
    let held = map(&[("1", first), ("2", second)]);
    let expanded = pastes::expand("\u{feff}😀 Q [Pasted text #2] | [Pasted text #1 +3 lines] then [Pasted text #2] \n", &held);
    assert_eq!(expanded.text, format!("😀 Q {second} | {first} then {second}"));
    assert_eq!(expanded.ranges, [range(5, 12, 0, "Pasted text #2"), range(15, 23, 3, "Pasted text #1"), range(29, 36, 0, "Pasted text #2")]);
    let expanded = pastes::expand("[Pasted text #9] [Pasted text #1] [Pasted text #2 +9 lines]", &map(&[("1", "[Pasted text #2]"), ("2", "different")]));
    assert_eq!(expanded.text, "[Pasted text #9] [Pasted text #2] [Pasted text #2 +9 lines]");
    assert_eq!(expanded.ranges.len(), 1);
    assert!(pastes::expand("  ordinary text  ", &held).ranges.is_empty());
    let expanded = pastes::expand("\u{a0}[Pasted text #1 +2 lines]\u{feff}", &map(&[("1", " \r\nraw\r\n ")]));
    assert_eq!(expanded.text, "raw");
    assert_eq!(expanded.ranges, [range(0, 3, 0, "Pasted text #1")]);
}

#[test]
fn a_paste_that_ends_a_message_is_trimmed_as_javascript_does() {
    let held = map(&[("1", RAW)]);
    let expanded = pastes::expand(" Note: [Pasted text #1 +4 lines]\n", &held);
    assert_eq!(expanded.ranges, [range(6, 43, 3, "Pasted text #1")]);
    let expanded = pastes::expand("\u{feff}\u{a0}😀 [Pasted text #1 +4 lines]\u{a0}\n", &held);
    assert_eq!(expanded.text, format!("😀 {}", RAW.strip_suffix("\r\n").unwrap()));
    assert_eq!(expanded.ranges, [range(3, 40, 3, "Pasted text #1")]);
    let edge = map(&[("1", "\u{a0}\u{feff}\r\n😀\r\n")]);
    let expanded = pastes::expand(" \t[Pasted text #1 +2 lines]\u{feff}", &edge);
    assert_eq!(expanded.text, "😀");
    assert_eq!(expanded.ranges, [range(0, 2, 0, "Pasted text #1")]);
    let edge = map(&[("1", "\u{85}😀\u{85}")]);
    let expanded = pastes::expand("\u{feff}[Pasted text #1]\u{a0}", &edge);
    assert_eq!(expanded.text, edge["1"]);
    assert_eq!(expanded.ranges, [range(0, 4, 0, "Pasted text #1")]);
    let blank = map(&[("1", " \r\n\u{a0}\u{feff}\t"), ("2", "😀\r\nx\r\n")]);
    let expanded = pastes::expand("\u{a0}[Pasted text #1 +1 lines]\u{feff}", &blank);
    assert_eq!(expanded.text, "");
    assert!(expanded.ranges.is_empty());
    let expanded = pastes::expand("[Pasted text #1 +1 lines][Pasted text #2 +2 lines]", &blank);
    assert_eq!(expanded.text, "😀\r\nx");
    assert_eq!(expanded.ranges, [range(0, 5, 1, "Pasted text #2")]);
}

// The vectors of `Webb.Core.Tests/SettingsTests.cs`.

fn catalog() -> AgentModels {
    AgentModels::parse(&json!({
        "models": [{"id": "opus", "name": "Friendly name", "resolved": "claude-opus-5-5", "supportsFastMode": true}, {"id": "sonnet"}],
        "permissionModes": [{"id": "full", "name": "Full access"}],
    }))
}
fn settings(model: Option<&str>, effort: Option<&str>, permission: Option<&str>, fast: Option<bool>) -> Settings {
    Settings { model: model.map(String::from), effort: effort.map(String::from), permission_mode: permission.map(String::from), fast_mode: fast }
}

#[test]
fn a_full_model_name_finds_its_alias_and_an_unknown_one_stays() {
    assert_eq!(match_model(&catalog(), Some("claude-opus-5-5[1m]")).as_deref(), Some("opus"));
    assert_eq!(match_model(&catalog(), Some("unlisted-current")).as_deref(), Some("unlisted-current"));
}

#[test]
fn changing_settings_sends_only_what_differs() {
    let models = catalog();
    let same = settings(Some("unlisted-current"), Some("high"), Some("full"), Some(true));
    assert_eq!(patch(&models, &same, &same, true), Default::default());
    let changed = patch(&models, &settings(Some("claude-opus-5-5"), Some("high"), Some("full"), Some(true)), &settings(Some("sonnet"), Some("high"), Some("full"), Some(false)), true);
    assert_eq!((changed.model.as_deref(), changed.fast_mode, changed.effort, changed.permission_mode), (Some("sonnet"), Some(false), None, None));
    let old = patch(&models, &settings(Some("opus"), None, None, Some(false)), &settings(Some("opus"), None, None, Some(true)), false);
    assert_eq!(old, Default::default(), "an old worker never hears of fast mode");
    let offered = patch(&models, &settings(Some("unlisted-current"), None, None, None), &settings(Some("opus"), Some("high"), Some("full"), Some(true)), true);
    assert_eq!((offered.model.as_deref(), offered.fast_mode, offered.effort.as_deref(), offered.permission_mode.as_deref()), (Some("opus"), Some(true), Some("high"), Some("full")));
}

#[test]
fn the_default_effort_goes_with_the_default_model() {
    let models = |effort: Value, default: Value| {
        AgentModels::parse(&json!({
            "models": [{"id": "opus", "resolved": "claude-opus-5-5", "defaultEffort": "medium"}, {"id": "sonnet", "defaultEffort": "high"}],
            "defaultModel": default, "defaultEffort": effort,
        }))
    };
    let full = models(json!("max"), json!("claude-opus-5-5"));
    assert_eq!(default_effort(&full, None).as_deref(), Some("max"));
    assert_eq!(default_effort(&full, Some("opus")).as_deref(), Some("max"));
    assert_eq!(default_effort(&full, Some("claude-opus-5-5[1m]")).as_deref(), Some("max"));
    assert_eq!(default_effort(&full, Some("sonnet")).as_deref(), Some("high"));
    assert_eq!(default_effort(&full, Some("unknown")), None);
    assert_eq!(default_effort(&models(Value::Null, json!("claude-opus-5-5")), None).as_deref(), Some("medium"));
    assert_eq!(default_effort(&models(json!("max"), Value::Null), None).as_deref(), Some("max"));
    assert_eq!(default_effort(&AgentModels::parse(&json!({})), None), None);
}

#[test]
fn what_a_task_runs_with_comes_from_its_row_then_its_commands() {
    let row = Session::parse(&json!({"id": "a", "harness": "claude", "model": "opus", "lastActivityAt": 100, "ext": {"permissionMode": "manual", "effort": "low"}})).unwrap();
    let configure = |at: i64, state: &str, payload: Value| command(json!({"id": format!("c{at}"), "kind": "configure", "state": state, "createdAt": at, "payload": payload}));
    let got = session_settings(&row, &[]);
    assert_eq!((got.model.as_deref(), got.effort.as_deref(), got.permission_mode.as_deref()), (Some("opus"), Some("low"), Some("default")));
    // Newest first. What came before its last activity, its transcript has already shown.
    let got = session_settings(&row, &[configure(200, "applied", json!({"effort": "high"})), configure(50, "applied", json!({"model": "old"})), configure(300, "failed", json!({"model": "no"}))]);
    assert_eq!((got.model.as_deref(), got.effort.as_deref()), (Some("opus"), Some("high")));
    let codex = Session::parse(&json!({"id": "a", "harness": "codex", "ext": {"approvalPolicy": "never", "sandbox": "danger-full-access"}})).unwrap();
    assert_eq!(session_settings(&codex, &[]).permission_mode.as_deref(), Some("full-access"));
}

// The rules of `Webb.Core.Tests/TaskStartReconciliationTests.cs`.

fn tracked(state: &str) -> StartTracker {
    StartTracker::new(command(json!({"id": "original", "clientMessageId": "request", "kind": "startSession", "state": state})))
}

#[test]
fn only_the_original_command_settles_a_start_and_nothing_undoes_that() {
    let mut tracker = tracked("accepted");
    tracker.observe(command(json!({"id": "other", "kind": "startSession", "state": "applied", "sessionId": "wrong"})));
    tracker.observe(command(json!({"id": "original", "clientMessageId": "other", "state": "applied", "sessionId": "wrong"})));
    assert!(!tracker.finished());
    tracker.observe(command(json!({"id": "original", "clientMessageId": "request", "kind": "startSession", "state": "applied", "sessionId": "made"})));
    assert_eq!(tracker.session(), Some("made"));
    tracker.observe(command(json!({"id": "original", "state": "queued"})));
    tracker.observe(command(json!({"id": "original", "state": "failed"})));
    assert_eq!(tracker.session(), Some("made"), "a late snapshot erased it");
}

#[test]
fn a_definite_failure_finishes_a_start() {
    for state in ["failed", "expired", "canceled"] {
        assert!(tracked(state).finished(), "{state}");
    }
    assert!(!tracked("accepted").finished(), "accepted isn't a session");
    assert!(!tracked("queued").finished());
}

#[test]
fn an_older_read_does_not_erase_what_is_newer() {
    let hold = json!({"id": "original", "kind": "startSession", "state": "held", "result": "{\"claudeAuth\":{\"reason\":\"savedLogin\",\"account\":\"a@b\"}}"});
    let mut tracker = tracked("sent");
    let asked_at = tracker.revision();
    tracker.observe(command(hold.clone()));
    tracker.read_answered(asked_at, command(json!({"id": "original", "state": "accepted"})));
    assert_eq!(tracker.auth().map(|auth| auth.reason).as_deref(), Some("savedLogin"));
}

#[test]
fn only_a_held_start_with_a_known_reason_can_be_retried() {
    let hold = |value: Value| command(value).claude_auth();
    let start = |result: &str| json!({"id": "c", "kind": "startSession", "state": "held", "result": result});
    let held = hold(start("{\"claudeAuth\":{\"reason\":\"savedLogin\",\"account\":\"user@example.com\"}}")).unwrap();
    assert_eq!((held.reason.as_str(), held.account.as_deref()), ("savedLogin", Some("user@example.com")));
    let mut admitted = start("{\"claudeAuth\":{\"reason\":\"savedLogin\"}}");
    admitted["sessionId"] = json!("claude:started");
    assert_eq!(hold(admitted), None, "work that's admitted is past that");
    let mut failed = start("{\"claudeAuth\":{\"reason\":\"savedLogin\"}}");
    failed["state"] = json!("failed");
    assert_eq!(hold(failed), None);
    for result in ["not JSON", "{}", "{\"claudeAuth\":{\"reason\":\"unknown\"}}"] {
        assert_eq!(hold(start(result)), None, "{result}");
    }
}

#[test]
fn what_counts_as_trying_again_and_what_as_refused() {
    for transient in [None, Some(408), Some(429), Some(500), Some(503)] {
        assert!(is_transient(transient), "{transient:?}");
    }
    for definite in [Some(400), Some(403), Some(404)] {
        assert!(!is_transient(definite), "{definite:?}");
    }
    for refused in [400, 403, 404, 409, 422] {
        assert!(start_refused(Some(refused)));
    }
    assert!(!start_refused(Some(500)) && !start_refused(None));
}

#[test]
fn a_saved_start_comes_back_with_its_command() {
    let saved = SavedStart { client_id: "request".into(), command: Some("original".into()) };
    let back = SavedStart::parse(&saved.json()).unwrap();
    assert_eq!(back, saved);
    let tracker = back.tracker().unwrap();
    assert_eq!((tracker.command.id.as_str(), tracker.command.client_message_id.as_deref()), ("original", Some("request")));
    assert_eq!(SavedStart { client_id: "request".into(), command: None }.tracker(), None);
}

// What's kept with a draft.

#[test]
fn what_a_draft_has_besides_its_words_lasts_until_it_is_told_otherwise() {
    let files = Files::default();
    let mut store = Store::open(Box::new(files.clone()));
    store.set_draft_parts("t", Some(json!({"pastes": {"1": "x"}})));
    store.save_now();
    assert!(files.0.borrow().contains_key("draft-parts.json"), "at once, with nothing waiting");
    assert_eq!(store.wake_at(), None);
    let mut store = Store::open(Box::new(files.clone()));
    assert_eq!(store.draft_parts("t"), Some(&json!({"pastes": {"1": "x"}})));
    store.set_draft_parts("t", None);
    store.finish();
    assert_eq!(Store::open(Box::new(files.clone())).draft_parts("t"), None);
    // Words change often, and saving them doesn't write the parts again.
    files.0.borrow_mut().clear();
    let mut store = Store::open(Box::new(files.clone()));
    store.set_draft("t", "words");
    store.save_now();
    assert!(files.0.borrow().contains_key("drafts.json"));
    assert!(!files.0.borrow().contains_key("draft-parts.json"));
}

#[test]
fn the_oldest_draft_parts_go_past_their_limit_and_a_corrupt_file_counts_as_none() {
    let files = Files::default();
    let mut store = Store::open(Box::new(files.clone()));
    let large = || json!({"pastes": {"1": "x".repeat(3 << 20)}});
    for key in ["first", "second", "third"] {
        store.set_draft_parts(key, Some(large()));
    }
    assert_eq!(store.draft_parts("first"), None);
    assert!(store.draft_parts("second").is_some() && store.draft_parts("third").is_some());
    store.finish();
    files.0.borrow_mut().insert("draft-parts.json".into(), b"{not json".to_vec());
    assert_eq!(Store::open(Box::new(files)).draft_parts("second"), None);
}

// What a file is.

#[test]
fn a_files_type_comes_from_its_first_bytes_if_it_is_a_picture_and_otherwise_its_name() {
    use oscar_webb3::net::{is_inline_image, media_type};
    assert_eq!(media_type("a.bin", b"\x89PNG\r\n\x1a\nrest"), "image/png");
    assert_eq!(media_type("a.png", b"\xff\xd8\xffrest"), "image/jpeg");
    assert_eq!(media_type("a", b"GIF89a"), "image/gif");
    assert_eq!(media_type("a", b"RIFF....WEBPrest"), "image/webp");
    assert_eq!(media_type("a.png", b"words"), "application/octet-stream", "the server would refuse it as a picture");
    assert_eq!(media_type("NOTES.TXT", b""), "text/plain");
    assert_eq!(media_type("a.pdf", b""), "application/pdf");
    assert_eq!(media_type("a", b""), "application/octet-stream");
    assert!(is_inline_image("image/webp") && !is_inline_image("image/bmp"));
}

// The message box.

#[test]
fn enter_sends_and_shift_enter_makes_a_new_line() {
    let (mut ui, mut app) = a_task();
    type_text(&mut ui, "one");
    ui.input(Input::press(Key::Enter, Mods(Mods::SHIFT)));
    type_text(&mut ui, "two");
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Message"), "one\ntwo");
    press(&mut ui, Key::Enter);
    let requests = pump(&mut ui, &mut app);
    assert!(matches!(requests.as_slice(), [Request::Send { session, text, .. }] if session == "a" && text == "one\ntwo"), "{requests:?}");
}

#[test]
fn enter_held_down_sends_nothing() {
    let (mut ui, mut app) = a_task();
    type_text(&mut ui, "words");
    pump(&mut ui, &mut app);
    hold(&mut ui, Key::Enter);
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    assert_eq!(field(&mut ui, "Message"), "words");
}

#[test]
fn enter_held_down_starts_nothing() {
    let (mut ui, mut app) = filled_form();
    hold(&mut ui, Key::Enter);
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    assert_eq!(field(&mut ui, "What should it do?"), "Do it");
}

#[test]
fn while_a_message_goes_nothing_changes_and_enter_does_not_send_it_twice() {
    let (mut ui, mut app) = a_task();
    type_text(&mut ui, "once");
    pump(&mut ui, &mut app);
    press(&mut ui, Key::Enter);
    let requests = pump(&mut ui, &mut app);
    assert_eq!(requests.len(), 1);
    assert!(transcript(&mut ui).contains("Sending…"));
    type_text(&mut ui, " more");
    press(&mut ui, Key::Enter);
    assert_eq!(pump(&mut ui, &mut app), vec![], "it's on its way");
    assert_eq!(field(&mut ui, "Message"), "once");
    assert!(!enabled(&mut ui, "Send"));
}

#[test]
fn a_refused_send_gives_the_draft_back() {
    let (mut ui, mut app) = a_task();
    type_text(&mut ui, "words");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    let first = client_id.clone();
    app.news(&mut ui, News::SendRefused { session: "a".into(), client_id: first.clone(), why: "not now".into() });
    assert!(has_label(&mut ui, "not now"));
    assert!(!shown(&mut ui, Role::Button, "Check delivery"));
    assert_eq!(field(&mut ui, "Message"), "words");
    type_text(&mut ui, " again");
    pump(&mut ui, &mut app);
    assert!(!has_label(&mut ui, "not now"), "it was about the last try");
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { text, client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(text, "words again");
    assert_ne!(*client_id, first);
}

#[test]
fn an_unconfirmed_send_stays_locked_through_a_restart_and_goes_again_by_its_id() {
    let files = Files::default();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![machine("m1", "one")]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "maybe");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    let first = client_id.clone();
    assert!(files.0.borrow().contains_key("draft-parts.json"), "it's saved before it goes");
    // The program ends with no answer.
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![machine("m1", "one")]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Message"), "maybe");
    assert!(has_label(&mut ui, "Delivery isn't confirmed. Your draft is kept."));
    assert!(!enabled(&mut ui, "Send"));
    type_text(&mut ui, "x");
    assert_eq!(field(&mut ui, "Message"), "maybe", "locked");
    click(&mut ui, "Check delivery");
    let requests = pump(&mut ui, &mut app);
    let [Request::SendMessage { client_id, payload, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(*client_id, first);
    assert_eq!(payload["content"][0]["text"], "maybe");
    assert!(has_label(&mut ui, "Checking delivery…"));
    app.news(&mut ui, News::Sent { session: "a".into(), client_id: first });
    ui.frame().unwrap();
    assert_eq!(field(&mut ui, "Message"), "");
    app.finish();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![machine("m1", "one")]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Message"), "");
    assert!(!shown(&mut ui, Role::Button, "Check delivery"));
}

#[test]
fn letters_typed_into_a_locked_box_do_not_move_through_the_list() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", "idle"), session("b", "idle")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "words");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "jk");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("a"));
    assert_eq!(field(&mut ui, "Message"), "words");
}

#[test]
fn a_send_left_behind_finishes_while_another_task_is_open() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", "idle"), session("b", "idle")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "for a");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    app.open_task(&mut ui, "b");
    pump(&mut ui, &mut app);
    assert!(enabled(&mut ui, "Send") || field(&mut ui, "Message").is_empty());
    assert_eq!(field(&mut ui, "Message"), "");
    type_text(&mut ui, "for b");
    pump(&mut ui, &mut app);
    assert!(enabled(&mut ui, "Send"), "only that task's box waits");
    app.news(&mut ui, News::Sent { session: "a".into(), client_id: client_id.clone() });
    ui.frame().unwrap();
    assert_eq!(field(&mut ui, "Message"), "for b");
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Message"), "");
}

#[test]
fn stop_takes_sends_place_while_it_runs_with_nothing_written() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", "running")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(!shown(&mut ui, Role::Button, "Send"));
    assert!(enabled(&mut ui, "Stop"));
    type_text(&mut ui, "more");
    pump(&mut ui, &mut app);
    assert!(!shown(&mut ui, Role::Button, "Stop"));
    assert!(enabled(&mut ui, "Send"));
}

#[test]
fn a_double_press_does_not_stop_what_was_just_sent() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", "running")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "go on");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    app.news(&mut ui, News::Sent { session: "a".into(), client_id: client_id.clone() });
    ui.frame().unwrap();
    assert!(shown(&mut ui, Role::Button, "Stop"));
    assert!(!enabled(&mut ui, "Stop"));
    wait(&mut ui, &mut app, 700);
    assert!(enabled(&mut ui, "Stop"));
}

#[test]
fn stop_says_when_it_could_not_and_waits_while_it_is_trying() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", "running")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    click(&mut ui, "Stop");
    let requests = pump(&mut ui, &mut app);
    let [Request::Interrupt { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    wait(&mut ui, &mut app, 700);
    let stop = |state: &str| command(json!({"id": "s", "sessionId": "a", "kind": "interrupt", "state": state, "clientMessageId": client_id, "createdAt": 200, "error": "no"}));
    app.news(&mut ui, News::Command(stop("queued")));
    ui.frame().unwrap();
    assert!(!enabled(&mut ui, "Stop"));
    app.news(&mut ui, News::Command(stop("failed")));
    ui.frame().unwrap();
    assert!(enabled(&mut ui, "Stop"));
    assert!(has_label(&mut ui, "Couldn't stop: no"));
}

#[test]
fn a_draft_with_a_large_paste_comes_back_folded_and_sends_in_full() {
    let files = Files::default();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    type_text(&mut ui, "See: ");
    let long = "line\n".repeat(3) + "end";
    paste(&mut ui, &mut app, "Message", &long);
    assert_eq!(field(&mut ui, "Message"), "See: [Pasted text #1 +3 lines]\n", "the caret goes on the next line");
    type_text(&mut ui, "thanks");
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Message"), "See: [Pasted text #1 +3 lines]\nthanks");
    assert!(shown(&mut ui, Role::Button, "Edit in message"));
    app.finish();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Message"), "See: [Pasted text #1 +3 lines]\nthanks");
    assert!(shown(&mut ui, Role::Button, "Pasted text #1"));
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::SendMessage { payload, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(payload["content"][0]["text"], format!("See: {long}\nthanks"));
    assert_eq!(payload["pastes"], json!([{"start": 5, "end": 5 + long.len(), "lineBreaks": 3, "name": "Pasted text #1"}]));
    assert_eq!(payload["delivery"], "auto");
}

#[test]
fn a_small_paste_is_just_text_and_too_large_a_one_is_refused() {
    let (mut ui, mut app) = a_task();
    paste(&mut ui, &mut app, "Message", "a\nb");
    assert_eq!(field(&mut ui, "Message"), "a\nb");
    assert!(!shown(&mut ui, Role::Button, "Edit in message"));
    paste(&mut ui, &mut app, "Message", &"x".repeat(1_000_001));
    assert_eq!(field(&mut ui, "Message"), "a\nb");
    assert!(has_label(&mut ui, "Pasted text must be 1 MB or less."));
}

#[test]
fn a_paste_can_be_edited_in_the_message_removed_and_brought_back_by_undo() {
    let (mut ui, mut app) = a_task();
    let long = "x\ny\nz\nw";
    paste(&mut ui, &mut app, "Message", long);
    assert_eq!(field(&mut ui, "Message"), "[Pasted text #1 +3 lines]\n");
    click(&mut ui, "Edit in message");
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Message"), format!("{long}\n"), "the break after a paste with none of its own stays the message's");
    assert!(!shown(&mut ui, Role::Button, "Edit in message"));
    ui.input(Input::press(Key::Character('z'), Mods(Mods::CTRL)));
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Message"), "[Pasted text #1 +3 lines]\n");
    assert!(shown(&mut ui, Role::Button, "Edit in message"), "undo brings its row back");
    click(&mut ui, "Remove Pasted text #1");
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Message"), "");
    assert!(!shown(&mut ui, Role::Button, "Edit in message"));
}

#[test]
fn a_paste_opens_to_read_and_copy() {
    let (mut ui, mut app) = a_task();
    let long = "x\ny\nz\nw";
    paste(&mut ui, &mut app, "Message", long);
    click(&mut ui, "Pasted text #1");
    pump(&mut ui, &mut app);
    let window = ui.dialog_window().expect("a window over it");
    window.frame().unwrap();
    assert_eq!(window.find(Role::TextField, "Pasted text #1").unwrap().value, long);
    let copy = window.find(Role::Button, "Copy original").unwrap();
    window.invoke(copy.id, Action::Activate);
    pump(&mut ui, &mut app);
    assert_eq!(ui.backend().system_clipboard.as_deref(), Some(long));
    let window = ui.dialog_window().expect("still open");
    let close = window.find(Role::Button, "Close").unwrap();
    window.invoke(close.id, Action::Activate);
    pump(&mut ui, &mut app);
    assert!(ui.dialog_window().is_none());
}

/// Says a file has been looked at.
fn attached(owner: &str, path: &str, media_type: &str, size: u64, picture: bool) -> News {
    let picture = picture.then(|| std::sync::Arc::new(oscar_ui::widgets::Picture::new(4, 2, vec![0xff0000; 8]).unwrap()));
    News::Attached(Attached { owner: owner.into(), path: path.into(), media_type: media_type.into(), size, picture })
}

#[test]
fn what_is_sent_shows_at_once_and_goes_if_it_was_refused() {
    let (mut ui, mut app) = a_task();
    type_text(&mut ui, "on its way");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    assert!(transcript(&mut ui).contains("on its way"));
    app.news(&mut ui, News::SendRefused { session: "a".into(), client_id: client_id.clone(), why: "no".into() });
    assert!(!transcript(&mut ui).contains("on its way"));
}

#[test]
fn a_message_taken_back_brings_its_files_and_they_need_not_go_up_again() {
    let (mut ui, mut app) = opened();
    let mut row = session("a", "running");
    row["control"]["can"]["unsend"] = json!(true);
    app.news(&mut ui, lists(vec![row], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let send = |state: &str| command(json!({"id": "c", "sessionId": "a", "kind": "send", "state": state, "clientMessageId": "m", "createdAt": 200, "payload": {"delivery": "auto", "content": [
        {"type": "file", "blob": "b1", "mediaType": "application/pdf", "name": "b.pdf"}, {"type": "text", "text": "Take back"}]}}));
    app.news(&mut ui, News::Command(send("accepted")));
    ui.frame().unwrap();
    let info = ui.describe().into_iter().find(|info| info.role == Role::Document).unwrap();
    let controls = ui.get(app.transcript()).unwrap().controls();
    let at = controls.iter().position(|control| control == "Unsend").unwrap_or_else(|| panic!("{controls:?}"));
    ui.invoke(info.id, Action::Choose(at));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Command(send("canceled")));
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Message"), "Take back");
    assert!(has_label(&mut ui, "b.pdf"));
    assert!(has_label(&mut ui, "Attached"));
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::SendMessage { payload, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(payload["content"][0], json!({"type": "file", "blob": "b1", "mediaType": "application/pdf", "name": "b.pdf"}));
    assert_eq!(payload["content"][1]["text"], "Take back");
}

#[test]
fn a_file_is_chosen_and_looked_at_and_shows_with_its_size() {
    let (mut ui, mut app) = a_task();
    click(&mut ui, "Attach");
    pump(&mut ui, &mut app);
    let mut window = app.open_file_window(&mut ui).unwrap();
    assert_eq!(app.take_requests(), vec![Request::ListFiles(String::new())]);
    let entries = vec![FileEntry { name: "pics".into(), is_directory: true }, FileEntry { name: "a.png".into(), is_directory: false }];
    app.news(&mut ui, News::FilesListed { folder: String::new(), entries });
    app.sync_file_window(&mut window);
    window.frame().unwrap();
    let list = window.describe().into_iter().find(|info| info.role == Role::List).unwrap();
    window.invoke(list.id, Action::ActivateRow(1));
    let now = window.backend().clock;
    let mut open = true;
    loop {
        match window.wait(now).unwrap() {
            Event::Timeout => break,
            event => open = app.file_window_event(&mut ui, &mut window, event),
        }
    }
    assert!(!open);
    assert_eq!(app.take_requests(), vec![Request::Attach { owner: "a".into(), path: "a.png".into() }]);
    app.news(&mut ui, attached("a", "a.png", "image/png", 2048, true));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "a.png"));
    assert!(has_label(&mut ui, "2.0 KB"));
    assert!(shown(&mut ui, Role::Image, "a.png"));
    assert!(shown(&mut ui, Role::Button, "Remove a.png"));
    assert!(enabled(&mut ui, "Send"), "a file is enough to send");
}

#[test]
fn a_picture_opens_large_and_a_text_file_opens_to_read() {
    let (mut ui, mut app) = a_task();
    app.news(&mut ui, attached("a", "a.png", "image/png", 2048, true));
    pump(&mut ui, &mut app);
    click(&mut ui, "Open");
    pump(&mut ui, &mut app);
    let window = ui.dialog_window().expect("a window over it");
    window.frame().unwrap();
    assert!(window.find(Role::Image, "a.png").is_some());
    let close = window.find(Role::Button, "Close").unwrap();
    window.invoke(close.id, Action::Activate);
    pump(&mut ui, &mut app);
    click(&mut ui, "Remove a.png");
    pump(&mut ui, &mut app);
    app.news(&mut ui, attached("a", "b.txt", "text/plain", 5, false));
    pump(&mut ui, &mut app);
    click(&mut ui, "Open");
    let requests = pump(&mut ui, &mut app);
    assert_eq!(requests, vec![Request::ReadText { owner: "a".into(), path: "b.txt".into() }]);
    app.news(&mut ui, News::TextRead { owner: "a".into(), path: "b.txt".into(), text: "words".into() });
    let window = ui.dialog_window().expect("a window over it");
    window.frame().unwrap();
    assert_eq!(window.find(Role::TextField, "b.txt").unwrap().value, "words");
}

#[test]
fn a_file_with_nothing_to_show_has_no_open_button() {
    let (mut ui, mut app) = a_task();
    app.news(&mut ui, attached("a", "b.pdf", "application/pdf", 5, false));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "b.pdf"));
    assert!(!shown(&mut ui, Role::Button, "Open"));
}

#[test]
fn a_file_too_large_or_gone_says_so_and_a_message_has_a_limit() {
    let (mut ui, mut app) = a_task();
    app.news(&mut ui, News::AttachFailed { owner: "a".into(), path: "big.bin".into(), problem: FileProblem::TooLarge });
    assert!(has_label(&mut ui, "Each image can be up to 5 MB, each file up to 25 MB, and a message up to 50 MB."));
    app.news(&mut ui, News::AttachFailed { owner: "a".into(), path: "pics/gone.bin".into(), problem: FileProblem::Unreadable });
    assert!(has_label(&mut ui, "Couldn't read gone.bin."));
    for at in 0..2 {
        app.news(&mut ui, attached("a", &format!("{at}.bin"), "application/octet-stream", 25 << 20, false));
    }
    app.news(&mut ui, attached("a", "one-too-many.bin", "application/octet-stream", 1, false));
    assert!(!has_label(&mut ui, "one-too-many.bin"));
    assert!(has_label(&mut ui, "1.bin"));
}

#[test]
fn files_go_up_in_turn_then_the_message_goes_with_them() {
    let (mut ui, mut app) = a_task();
    app.news(&mut ui, attached("a", "pics/a.png", "image/png", 3000, true));
    app.news(&mut ui, attached("a", "b.pdf", "application/pdf", 1000, false));
    type_text(&mut ui, "Look");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    assert_eq!(requests, vec![Request::Upload { owner: "a".into(), path: "pics/a.png".into(), media_type: "image/png".into() }]);
    assert!(has_label(&mut ui, "Sending files…"));
    let bar = ui.describe().into_iter().find(|info| info.role == Role::ProgressBar && info.shown).expect("progress");
    assert_eq!(bar.value, "0/4000");
    app.news(&mut ui, News::Uploading { owner: "a".into(), path: "pics/a.png".into(), sent: 50, total: 100 });
    ui.frame().unwrap();
    let bar = ui.describe().into_iter().find(|info| info.role == Role::ProgressBar && info.shown).unwrap();
    assert_eq!(bar.value, "2000/4000");
    app.news(&mut ui, News::Uploaded { owner: "a".into(), path: "pics/a.png".into(), blob: "blob-a".into() });
    let requests = pump(&mut ui, &mut app);
    assert_eq!(requests, vec![Request::Upload { owner: "a".into(), path: "b.pdf".into(), media_type: "application/pdf".into() }]);
    app.news(&mut ui, News::Uploaded { owner: "a".into(), path: "b.pdf".into(), blob: "blob-b".into() });
    let requests = pump(&mut ui, &mut app);
    let [Request::SendMessage { session, payload, client_id }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(session, "a");
    assert_eq!(payload["content"], json!([
        {"type": "image", "blob": "blob-a", "mediaType": "image/png", "name": "a.png"},
        {"type": "file", "blob": "blob-b", "mediaType": "application/pdf", "name": "b.pdf"},
        {"type": "text", "text": "Look"},
    ]));
    app.news(&mut ui, News::Sent { session: "a".into(), client_id: client_id.clone() });
    ui.frame().unwrap();
    assert!(!has_label(&mut ui, "a.png"));
    assert_eq!(field(&mut ui, "Message"), "");
    assert!(ui.describe().into_iter().all(|info| info.role != Role::ProgressBar || !info.shown));
}

#[test]
fn a_file_that_will_not_go_up_leaves_the_draft_as_it_was() {
    let (mut ui, mut app) = a_task();
    app.news(&mut ui, attached("a", "b.pdf", "application/pdf", 1000, false));
    type_text(&mut ui, "Look");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::UploadFailed { owner: "a".into(), path: "b.pdf".into(), why: "too big".into() });
    assert!(has_label(&mut ui, "Couldn't send a file. Your draft is kept. too big"));
    assert_eq!(field(&mut ui, "Message"), "Look");
    assert!(has_label(&mut ui, "b.pdf"));
    assert!(enabled(&mut ui, "Send"));
    assert_eq!(pump(&mut ui, &mut app), vec![]);
}

#[test]
fn a_draft_keeps_where_its_files_are_and_reads_their_pictures_again() {
    let files = Files::default();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    app.news(&mut ui, attached("a", "a.png", "image/png", 2048, true));
    app.news(&mut ui, attached("a", "b.txt", "text/plain", 10, false));
    pump(&mut ui, &mut app);
    click(&mut ui, "Remove b.txt");
    pump(&mut ui, &mut app);
    assert!(!has_label(&mut ui, "b.txt"));
    app.finish();
    let saved: Value = serde_json::from_slice(&files.0.borrow()["draft-parts.json"]).unwrap();
    assert!(saved.to_string().contains("a.png"));
    assert!(!saved.to_string().contains("xrgb"), "no bytes: {saved}");
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![]));
    app.open_task(&mut ui, "a");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Attach { owner: "a".into(), path: "a.png".into() }), "{requests:?}");
    assert!(has_label(&mut ui, "a.png"));
    assert!(has_label(&mut ui, "2.0 KB"));
    assert!(!shown(&mut ui, Role::Image, "a.png"));
    app.news(&mut ui, attached("a", "a.png", "image/png", 2048, true));
    assert!(shown(&mut ui, Role::Image, "a.png"), "only one, with its picture");
}

#[test]
fn a_file_for_a_task_that_has_been_left_goes_with_it() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", "idle"), session("b", "idle")], vec![]));
    app.open_task(&mut ui, "b");
    pump(&mut ui, &mut app);
    app.news(&mut ui, attached("a", "a.png", "image/png", 2048, true));
    assert!(!has_label(&mut ui, "a.png"));
}

#[test]
fn the_pickers_are_what_the_machine_offers_and_show_what_the_task_runs_with() {
    let (mut ui, mut app) = opened();
    let mut row = session("a", "idle");
    row["model"] = json!("claude-opus-5-5[1m]");
    row["ext"] = json!({"permissionMode": "default", "effort": "high", "fastMode": true});
    app.news(&mut ui, lists(vec![row], vec![machine("m1", "one")]));
    app.open_task(&mut ui, "a");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Api(Api::Commands("a".into()))), "{requests:?}");
    assert_eq!(options(&mut ui, "Model"), [("Opus".to_string(), true), ("Sonnet".to_string(), true)]);
    assert_eq!(chosen(&mut ui, "Model"), "Opus");
    assert_eq!(options(&mut ui, "Effort"), [("low".to_string(), true), ("high".to_string(), true)]);
    assert_eq!(chosen(&mut ui, "Effort"), "high");
    assert_eq!(chosen(&mut ui, "Permissions"), "Ask");
    assert!(ui.find(Role::Checkbox, "Fast mode").unwrap().state.checked);
}

#[test]
fn a_setting_no_longer_offered_shows_but_cant_be_chosen_again() {
    let (mut ui, mut app) = opened();
    let mut row = session("a", "idle");
    row["model"] = json!("retired");
    app.news(&mut ui, lists(vec![row], vec![machine("m1", "one")]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(chosen(&mut ui, "Model"), "retired");
    assert_eq!(options(&mut ui, "Model").last(), Some(&("retired".to_string(), false)));
}

#[test]
fn choosing_a_setting_configures_the_task_with_only_that_change() {
    let (mut ui, mut app) = opened();
    let mut row = session("a", "idle");
    row["model"] = json!("opus");
    row["ext"] = json!({"permissionMode": "default", "effort": "high", "fastMode": true});
    app.news(&mut ui, lists(vec![row], vec![machine("m1", "one")]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    choose(&mut ui, "Effort", "low");
    let requests = pump(&mut ui, &mut app);
    let [Request::Api(Api::Configure { session, options: asked, client_id })] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!((session.as_str(), asked.effort.as_deref(), asked.model.as_ref()), ("a", Some("low"), None));
    // It shows while it goes, and nothing else can change until that's done.
    assert_eq!(chosen(&mut ui, "Effort"), "low");
    assert!(!select_named(&mut ui, "Model").unwrap().enabled);
    let accepted = command(json!({"id": "c", "sessionId": "a", "kind": "configure", "state": "queued", "createdAt": 200, "clientMessageId": client_id, "payload": {"effort": "low"}}));
    app.news(&mut ui, News::Answer(Answer::Command(accepted)));
    ui.frame().unwrap();
    assert!(select_named(&mut ui, "Model").unwrap().enabled);
    assert_eq!(chosen(&mut ui, "Effort"), "low", "what the command asks, until the transcript says");
    // A model without fast mode turns it off.
    choose(&mut ui, "Model", "Sonnet");
    let requests = pump(&mut ui, &mut app);
    let [Request::Api(Api::Configure { options: asked, .. })] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!((asked.model.as_deref(), asked.fast_mode), (Some("sonnet"), Some(false)));
}

#[test]
fn a_setting_that_did_not_change_says_so_and_goes_back() {
    let (mut ui, mut app) = opened();
    let mut row = session("a", "idle");
    row["model"] = json!("opus");
    row["ext"] = json!({"effort": "high"});
    app.news(&mut ui, lists(vec![row], vec![machine("m1", "one")]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    choose(&mut ui, "Effort", "low");
    let requests = pump(&mut ui, &mut app);
    let [Request::Api(call)] = requests.as_slice() else { panic!("{requests:?}") };
    app.news(&mut ui, News::ApiFailed { call: call.clone(), status: Some(500), why: "no".into() });
    ui.frame().unwrap();
    assert!(has_label(&mut ui, "Not changed: no"));
    assert_eq!(chosen(&mut ui, "Effort"), "high");
}

#[test]
fn a_task_that_cant_be_configured_has_no_pickers() {
    let (mut ui, mut app) = opened();
    let mut row = session("a", "idle");
    row["control"]["can"]["configure"] = json!(false);
    app.news(&mut ui, lists(vec![row], vec![machine("m1", "one")]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(select_named(&mut ui, "Model").is_none());
    // And a machine that hasn't said what it offers.
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(select_named(&mut ui, "Model").is_none());
}

#[test]
fn a_task_sent_as_a_peer_or_by_queue_says_how_it_arrives() {
    let (mut ui, mut app) = opened();
    let mut row = session("a", "idle");
    row["control"]["sendAs"] = json!("peer");
    app.news(&mut ui, lists(vec![row], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Claude sees this as a message from another session."));
    let mut row = session("a", "idle");
    row["control"]["via"] = json!("queue");
    app.news(&mut ui, News::Session(Session::parse(&row).unwrap()));
    assert!(has_label(&mut ui, "Delivered when this thread is open in Codex."));
}

// Where it sits.

#[test]
fn it_keeps_to_the_length_of_the_lines_above_it_in_a_wide_window() {
    let (mut ui, mut app) = opened_in("en", 1600, 800);
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let box_at = ui.find(Role::TextField, "Message").unwrap().rect;
    assert_eq!(box_at.w, 780);
    let page = ui.describe().into_iter().find(|info| info.role == Role::Document).unwrap().rect;
    let middle = page.x + page.w as i32 / 2;
    assert!((box_at.x + box_at.w as i32 / 2 - middle).abs() < 20, "{box_at:?} under {page:?}");
    // In a narrow one it takes what there is.
    let (mut ui, mut app) = opened_in("en", 700, 500);
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Message").unwrap().rect.w < 780);
}

/// Webb's chat, on show, with a session it can be sent to.
fn webb_chat() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    let mut row = session("webb:1", "idle");
    row["ext"] = json!({"agent": {"name": "webb"}});
    app.news(&mut ui, lists(vec![row], vec![machine("m1", "one")]));
    app.news(&mut ui, News::Answer(Answer::Webb(WebbStatus::parse(&json!({"configured": true, "online": true, "session": "webb:1"})))));
    app.go(&mut ui, Route::Webb(None));
    pump(&mut ui, &mut app);
    (ui, app)
}

#[test]
fn webbs_chat_has_the_message_box_and_what_it_sends_shows_as_on_its_way() {
    let (mut ui, mut app) = webb_chat();
    assert_eq!(app.route(), &Route::Webb(None));
    type_text(&mut ui, "hello Webb");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { session, text, client_id }] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!((session.as_str(), text.as_str()), ("webb:1", "hello Webb"));
    assert!(transcript(&mut ui).contains("hello Webb"), "on its way");
    app.news(&mut ui, News::Sent { session: "webb:1".into(), client_id: client_id.clone() });
    ui.frame().unwrap();
    assert_eq!(field(&mut ui, "Message"), "");
    // It keeps its draft like any task.
    type_text(&mut ui, "half a thought");
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Webb(None));
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Message"), "half a thought");
}

#[test]
fn webbs_chat_has_no_message_box_until_there_is_a_session() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Webb(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Webb(WebbStatus::parse(&json!({"configured": true, "online": true})))));
    pump(&mut ui, &mut app);
    assert!(shown(&mut ui, Role::Button, "Start Webb"), "{}", ui.summary());
    assert!(!shown(&mut ui, Role::TextField, "Message"));
}

#[test]
fn news_of_a_send_reaches_it_wherever_the_window_is() {
    let (mut ui, mut app) = a_task();
    type_text(&mut ui, "words");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    let client_id = client_id.clone();
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::SendRefused { session: "a".into(), client_id, why: "not now".into() });
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::task("a"));
    pump(&mut ui, &mut app);
    assert!(enabled(&mut ui, "Send"), "it's no longer on its way");
    assert_eq!(field(&mut ui, "Message"), "words");
}

// New task.

#[test]
fn the_new_task_button_goes_there_and_cancel_goes_back_by_the_section_it_is_in() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![machine("m1", "one")]));
    click(&mut ui, "New task");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::NewTask);
    click(&mut ui, "Cancel");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Tasks);
}

#[test]
fn offline_hidden_and_vm_machines_are_handled_and_the_vm_host_is_offered() {
    let mut offline = machine("m2", "gone");
    offline["connected"] = json!(false);
    let mut hidden = machine("m3", "hidden");
    hidden["defaultHidden"] = json!(true);
    let mut vm = machine("m4", "vm");
    vm["vm"] = json!({"host": "exe.dev", "state": "running"});
    let (mut ui, mut app) = new_task_page(vec![offline.clone(), machine("m1", "one"), hidden, vm]);
    assert_eq!(options(&mut ui, "Machine"), [("gone (offline)".to_string(), false), ("one".to_string(), true)]);
    assert_eq!(chosen(&mut ui, "Machine"), "one", "the first that can be used");
    app.news(&mut ui, News::Answer(Answer::VmHosts(vec!["exe.dev".into()])));
    pump(&mut ui, &mut app);
    assert_eq!(options(&mut ui, "Machine").last(), Some(&("exe.dev (new VM)".to_string(), true)));
    // An offline one can't be used.
    let row = select_named(&mut ui, "Machine").unwrap();
    ui.invoke(row.id, Action::Choose(0));
    pump(&mut ui, &mut app);
    assert_eq!(chosen(&mut ui, "Machine"), "one");
}

#[test]
fn with_nothing_online_it_says_what_to_do() {
    let mut offline = machine("m2", "gone");
    offline["connected"] = json!(false);
    let (mut ui, mut app) = new_task_page(vec![offline]);
    assert!(has_label(&mut ui, "No machines are online. Connect a machine to start a task."));
    assert!(!enabled(&mut ui, "Start"));
    pump(&mut ui, &mut app);
    // One comes online.
    app.news(&mut ui, lists(vec![], vec![machine("m1", "one")]));
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Folders("m1".into())));
    assert_eq!(chosen(&mut ui, "Machine"), "one");
    assert!(!has_label(&mut ui, "No machines are online. Connect a machine to start a task."));
}

#[test]
fn the_chosen_machine_going_away_says_so_and_starts_nothing() {
    let (mut ui, mut app) = filled_form();
    app.news(&mut ui, lists(vec![], vec![machine("m9", "other")]));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Choose a visible machine to start a task."));
    assert!(!enabled(&mut ui, "Start"));
    assert_eq!(field(&mut ui, "Folder"), "");
}

#[test]
fn the_agents_are_those_the_machine_has_and_each_remembers_its_settings() {
    let (mut ui, mut app) = filled_form();
    assert_eq!(options(&mut ui, "Agent"), [("Claude".to_string(), true), ("Codex".to_string(), true)]);
    assert_eq!(chosen(&mut ui, "Model"), "Opus", "the default");
    assert_eq!(chosen(&mut ui, "Effort"), "high");
    assert_eq!(chosen(&mut ui, "Permissions"), "Ask");
    choose(&mut ui, "Model", "Sonnet");
    pump(&mut ui, &mut app);
    assert_eq!(chosen(&mut ui, "Effort"), "medium", "that model's own");
    assert!(ui.find(Role::Checkbox, "Fast mode").is_none(), "it has none");
    choose(&mut ui, "Agent", "Codex");
    pump(&mut ui, &mut app);
    assert_eq!(chosen(&mut ui, "Model"), "GPT");
    assert!(select_named(&mut ui, "Effort").is_none());
    assert!(select_named(&mut ui, "Permissions").is_none());
    choose(&mut ui, "Agent", "Claude");
    pump(&mut ui, &mut app);
    assert_eq!(chosen(&mut ui, "Model"), "Sonnet", "as it was left");
}

#[test]
fn start_sends_what_is_chosen() {
    let (mut ui, mut app) = filled_form();
    choose(&mut ui, "Effort", "low");
    pump(&mut ui, &mut app);
    choose(&mut ui, "Permissions", "Full access");
    pump(&mut ui, &mut app);
    let fast = ui.find(Role::Checkbox, "Fast mode").unwrap();
    ui.invoke(fast.id, Action::Activate);
    pump(&mut ui, &mut app);
    let prompt = ui.find(Role::TextField, "What should it do?").unwrap();
    ui.focus(prompt.id);
    press(&mut ui, Key::Enter);
    let new = started_request(&pump(&mut ui, &mut app));
    assert_eq!((new.machine.as_str(), new.harness.as_str(), new.folder.as_str(), new.prompt.as_str()), ("m1", "claude", "/src", "Do it"));
    assert_eq!(new.options.model.as_deref(), Some("opus"));
    assert_eq!(new.options.effort.as_deref(), Some("low"));
    assert_eq!(new.options.permission_mode.as_deref(), Some("full"));
    assert_eq!(new.options.fast_mode, Some(true));
    assert_eq!(new.vm, None);
    assert!(!new.client_id.is_empty());
    assert!(has_label(&mut ui, "Starting task…"));
    assert!(!select_named(&mut ui, "Machine").unwrap().enabled, "nothing changes while it goes");
}

#[test]
fn a_new_vm_needs_no_folder_and_asks_for_its_git_url_and_termination() {
    let (mut ui, mut app) = new_task_page(vec![machine("m1", "one")]);
    app.news(&mut ui, News::Answer(Answer::VmHosts(vec!["exe.dev".into()])));
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Git URL").is_none());
    choose(&mut ui, "Machine", "exe.dev (new VM)");
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Folder").is_none());
    assert!(ui.find(Role::Checkbox, "Terminate VM when task is complete").is_some());
    assert_eq!(options(&mut ui, "Agent").len(), 3, "any agent, as nothing's installed yet");
    assert_eq!(chosen(&mut ui, "Model"), "Opus", "what a machine here offers");
    let git = ui.find(Role::TextField, "Git URL").unwrap();
    ui.focus(git.id);
    type_text(&mut ui, " https://example.invalid/r ");
    let terminate = ui.find(Role::Checkbox, "Terminate VM when task is complete").unwrap();
    ui.invoke(terminate.id, Action::Activate);
    pump(&mut ui, &mut app);
    let prompt = ui.find(Role::TextField, "What should it do?").unwrap();
    ui.focus(prompt.id);
    type_text(&mut ui, "Go");
    pump(&mut ui, &mut app);
    click(&mut ui, "Start");
    let new = started_request(&pump(&mut ui, &mut app));
    assert_eq!((new.machine.as_str(), new.folder.as_str()), ("", ""));
    let vm = new.vm.unwrap();
    assert_eq!((vm.host.as_str(), vm.git.as_str(), vm.terminate), ("exe.dev", "https://example.invalid/r", true));
}

#[test]
fn folders_are_suggested_while_editing_and_put_away_after() {
    let (mut ui, mut app) = new_task_page(vec![machine("m1", "one")]);
    app.news(&mut ui, News::Folders("m1".into(), vec!["/src/one".into(), "/work/two".into()]));
    ui.frame().unwrap();
    assert_eq!(field(&mut ui, "Folder"), "/src/one", "the most recent");
    let folder = ui.find(Role::TextField, "Folder").unwrap();
    ui.focus(folder.id);
    pump(&mut ui, &mut app);
    let list = suggestion_rows(&mut ui);
    assert_eq!(list, ["/src/one"], "those that start the same");
    for _ in "/src/one".chars() {
        press(&mut ui, Key::Backspace);
    }
    pump(&mut ui, &mut app);
    assert_eq!(suggestion_rows(&mut ui), ["/src/one", "/work/two"]);
    type_text(&mut ui, "/WO");
    let requests = pump(&mut ui, &mut app);
    assert_eq!(suggestion_rows(&mut ui), ["/work/two"], "in either case");
    assert_eq!(requests, [Request::Api(Api::Dirs { machine: "m1".into(), path: "/".into() })], "a folder is asked for once");
    // Escape puts them away and a lookup on its way doesn't bring them back.
    press(&mut ui, Key::Escape);
    pump(&mut ui, &mut app);
    assert_eq!(suggestion_rows(&mut ui), Vec::<String>::new());
    app.news(&mut ui, News::Answer(Answer::Dirs { machine: "m1".into(), dirs: oscar_webb3::api::TaskDirs { path: "/".into(), dirs: vec!["workshop".into()] } }));
    assert_eq!(suggestion_rows(&mut ui), Vec::<String>::new());
}

#[test]
fn escape_puts_suggestions_away_in_a_narrow_window_before_it_goes_back_to_the_list() {
    let (mut ui, mut app) = opened_in("en", oscar_webb3::MIN_WIDTH, oscar_webb3::MIN_HEIGHT);
    app.news(&mut ui, lists(vec![], vec![machine("m1", "one")]));
    app.go(&mut ui, Route::NewTask);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Folders("m1".into(), vec!["/src/one".into()]));
    let folder = ui.find(Role::TextField, "Folder").unwrap();
    ui.focus(folder.id);
    pump(&mut ui, &mut app);
    assert_eq!(suggestion_rows(&mut ui), ["/src/one"]);
    press(&mut ui, Key::Escape);
    pump(&mut ui, &mut app);
    assert_eq!(suggestion_rows(&mut ui), Vec::<String>::new());
    assert!(ui.find(Role::TextField, "Folder").is_some(), "still on the page");
    press(&mut ui, Key::Escape);
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Folder").is_none(), "and now back");
}

#[test]
fn a_folder_lists_what_is_in_it_after_a_slash() {
    let (mut ui, mut app) = new_task_page(vec![machine("m1", "one")]);
    let folder = ui.find(Role::TextField, "Folder").unwrap();
    ui.focus(folder.id);
    type_text(&mut ui, "~/d");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Api(Api::Dirs { machine: "m1".into(), path: "~/".into() })), "{requests:?}");
    app.news(&mut ui, News::Answer(Answer::Dirs { machine: "m1".into(), dirs: oscar_webb3::api::TaskDirs { path: "~/".into(), dirs: vec!["dev".into(), "docs".into(), "src".into()] } }));
    assert_eq!(suggestion_rows(&mut ui), ["~/dev", "~/docs"]);
    type_text(&mut ui, "e");
    assert_eq!(pump(&mut ui, &mut app), vec![], "it knows that folder");
    assert_eq!(suggestion_rows(&mut ui), ["~/dev"]);
    let list = ui.describe().into_iter().find(|info| info.role == Role::List && info.items.iter().any(|item| item.name == "~/dev")).unwrap();
    ui.invoke(list.id, Action::Choose(0));
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Folder"), "~/dev");
    assert_eq!(suggestion_rows(&mut ui), Vec::<String>::new());
    assert!(ui.find(Role::TextField, "What should it do?").unwrap().focused, "on to the message");
}

#[test]
fn a_lookup_failing_is_no_trouble_and_for_another_machine_means_nothing() {
    let (mut ui, mut app) = new_task_page(vec![machine("m1", "one"), machine("m2", "two")]);
    let folder = ui.find(Role::TextField, "Folder").unwrap();
    ui.focus(folder.id);
    type_text(&mut ui, "/x");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::Dirs { machine: "m1".into(), path: "/".into() }, status: Some(502), why: "away".into() });
    assert_eq!(suggestion_rows(&mut ui), Vec::<String>::new());
    assert_eq!(field(&mut ui, "Folder"), "/x");
    type_text(&mut ui, "/");
    pump(&mut ui, &mut app);
    choose(&mut ui, "Machine", "two");
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Dirs { machine: "m1".into(), dirs: oscar_webb3::api::TaskDirs { path: "/x/".into(), dirs: vec!["y".into()] } }));
    assert_eq!(suggestion_rows(&mut ui), Vec::<String>::new());
}

fn suggestion_rows(ui: &mut Ui<Headless>) -> Vec<String> {
    ui.frame().unwrap();
    // The list beside the page holds tasks, and the file window isn't here.
    ui.describe()
        .into_iter()
        .filter(|info| info.role == Role::List && info.shown && info.rect.h > 0 && info.rect.x > 200)
        .flat_map(|info| info.items.into_iter().map(|item| item.name))
        .collect()
}

#[test]
fn a_start_saved_before_it_goes_follows_its_command_to_the_task() {
    let (mut ui, mut app) = filled_form();
    click(&mut ui, "Start");
    let new = started_request(&pump(&mut ui, &mut app));
    let receipt = command(json!({"id": "c1", "kind": "startSession", "state": "queued", "clientMessageId": new.client_id}));
    app.news(&mut ui, News::Answer(Answer::Command(receipt)));
    // Accepted says nothing about which session it is.
    let requests = wait(&mut ui, &mut app, 600);
    assert_eq!(requests, [Request::Api(Api::Command("c1".into()))]);
    app.news(&mut ui, News::Answer(Answer::Command(command(json!({"id": "c1", "kind": "startSession", "state": "accepted", "clientMessageId": new.client_id})))));
    let requests = wait(&mut ui, &mut app, 600);
    assert_eq!(requests, [Request::Api(Api::Command("c1".into()))]);
    assert_eq!(field(&mut ui, "What should it do?"), "Do it", "the form stays until it's known");
    assert!(shown(&mut ui, Role::Button, "Check start"));
    assert!(!enabled(&mut ui, "Check start"));
    app.news(&mut ui, News::Answer(Answer::Command(command(json!({"id": "c1", "kind": "startSession", "state": "applied", "sessionId": "s1", "clientMessageId": new.client_id})))));
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Api(Api::Session("s1".into()))), "{requests:?}");
    assert_eq!(field(&mut ui, "What should it do?"), "");
    let row = Session::parse(&session("s1", "running")).unwrap();
    app.news(&mut ui, News::Answer(Answer::Session(row)));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("s1"));
}

#[test]
fn a_lost_connection_only_reads_and_never_sends_it_again() {
    let (mut ui, mut app) = filled_form();
    click(&mut ui, "Start");
    let new = started_request(&pump(&mut ui, &mut app));
    app.news(&mut ui, News::Answer(Answer::Command(command(json!({"id": "c1", "kind": "startSession", "state": "queued", "clientMessageId": new.client_id})))));
    assert_eq!(wait(&mut ui, &mut app, 600), [Request::Api(Api::Command("c1".into()))]);
    app.news(&mut ui, News::ApiFailed { call: Api::Command("c1".into()), status: None, why: "gone".into() });
    assert!(has_label(&mut ui, "Waiting to reconnect and confirm the task start."));
    assert_eq!(wait(&mut ui, &mut app, 1000), vec![], "it waits longer after a failure");
    assert_eq!(wait(&mut ui, &mut app, 2000), [Request::Api(Api::Command("c1".into()))]);
    app.news(&mut ui, News::ApiFailed { call: Api::Command("c1".into()), status: Some(503), why: "later".into() });
    assert_eq!(wait(&mut ui, &mut app, 3000), [Request::Api(Api::Command("c1".into()))]);
    // A definite answer ends the waiting, and what it had is kept.
    app.news(&mut ui, News::ApiFailed { call: Api::Command("c1".into()), status: Some(404), why: "missing".into() });
    assert!(has_label(&mut ui, "Couldn't confirm the task start. Check start checks the saved request."));
    assert_eq!(wait(&mut ui, &mut app, 5000), vec![]);
    assert!(enabled(&mut ui, "Check start"));
    click(&mut ui, "Check start");
    assert_eq!(pump(&mut ui, &mut app), [Request::Api(Api::Command("c1".into()))]);
}

#[test]
fn a_refused_start_gives_the_form_back() {
    for status in [400, 403, 404, 409, 422] {
        let (mut ui, mut app) = filled_form();
        click(&mut ui, "Start");
        let new = started_request(&pump(&mut ui, &mut app));
        app.news(&mut ui, News::ApiFailed { call: Api::StartSession(Box::new(new)), status: Some(status), why: "No.".into() });
        assert!(has_label(&mut ui, "No."));
        assert!(enabled(&mut ui, "Start"));
        assert!(!shown(&mut ui, Role::Button, "Check start"));
        assert_eq!(field(&mut ui, "What should it do?"), "Do it");
    }
}

#[test]
fn a_start_with_no_answer_is_looked_up_and_only_looked_up() {
    let (mut ui, mut app) = filled_form();
    click(&mut ui, "Start");
    let new = started_request(&pump(&mut ui, &mut app));
    let id = new.client_id.clone();
    app.news(&mut ui, News::ApiFailed { call: Api::StartSession(Box::new(new.clone())), status: None, why: "gone".into() });
    assert!(has_label(&mut ui, "Couldn't confirm the task start. Check start checks the saved request."));
    assert!(!enabled(&mut ui, "Start"));
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    click(&mut ui, "Check start");
    assert_eq!(pump(&mut ui, &mut app), [Request::Api(Api::StartRequest(id.clone()))]);
    // The server never had it. The form goes back, and the same request again is the same start.
    app.news(&mut ui, News::ApiFailed { call: Api::StartRequest(id.clone()), status: Some(404), why: "no".into() });
    assert!(has_label(&mut ui, "The task didn't start. Try again."));
    assert!(enabled(&mut ui, "Start"));
    click(&mut ui, "Start");
    let again = started_request(&pump(&mut ui, &mut app));
    assert_eq!(again.client_id, id);
}

#[test]
fn a_definite_failure_ends_a_start_with_what_the_server_said() {
    for state in ["failed", "expired", "canceled"] {
        let (mut ui, mut app) = filled_form();
        click(&mut ui, "Start");
        let new = started_request(&pump(&mut ui, &mut app));
        app.news(&mut ui, News::Answer(Answer::Command(command(json!({"id": "c1", "kind": "startSession", "state": state, "error": "Fixture refusal", "clientMessageId": new.client_id})))));
        assert!(has_label(&mut ui, "Fixture refusal"), "{state}");
        assert!(enabled(&mut ui, "Start"));
        assert_eq!(wait(&mut ui, &mut app, 2000), vec![]);
        // The server keeps that by its id, so another try is a new one.
        click(&mut ui, "Start");
        assert_ne!(started_request(&pump(&mut ui, &mut app)).client_id, new.client_id);
    }
}

#[test]
fn a_claude_sign_in_waits_and_only_the_button_tries_again() {
    let (mut ui, mut app) = filled_form();
    click(&mut ui, "Start");
    let new = started_request(&pump(&mut ui, &mut app));
    let held = json!({"id": "c1", "kind": "startSession", "state": "held", "clientMessageId": new.client_id, "error": "Sign in to continue",
                      "result": "{\"claudeAuth\":{\"reason\":\"savedLogin\",\"account\":\"user@example.invalid\"}}"});
    app.news(&mut ui, News::Answer(Answer::Command(command(held))));
    assert!(has_label(&mut ui, "Sign in to continue (user@example.invalid)"));
    assert!(enabled(&mut ui, "Use saved login"));
    assert_eq!(wait(&mut ui, &mut app, 5000), vec![], "nothing's read while it waits");
    click(&mut ui, "Use saved login");
    let requests = pump(&mut ui, &mut app);
    let [Request::Api(Api::RetryClaudeAuth { command: original, use_saved_login, .. })] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!((original.as_str(), *use_saved_login), ("c1", true));
    app.news(&mut ui, News::Answer(Answer::Command(command(json!({"id": "c1", "kind": "startSession", "state": "sent", "clientMessageId": new.client_id})))));
    assert_eq!(wait(&mut ui, &mut app, 600), [Request::Api(Api::Command("c1".into()))], "it follows again");
}

#[test]
fn a_sign_in_that_needs_the_user_says_retry() {
    let (mut ui, mut app) = filled_form();
    click(&mut ui, "Start");
    let new = started_request(&pump(&mut ui, &mut app));
    let held = json!({"id": "c1", "kind": "startSession", "state": "held", "clientMessageId": new.client_id, "result": "{\"claudeAuth\":{\"reason\":\"signIn\"}}"});
    app.news(&mut ui, News::Answer(Answer::Command(command(held))));
    assert!(has_label(&mut ui, "Claude Code needs attention."));
    click(&mut ui, "Retry");
    let requests = pump(&mut ui, &mut app);
    assert!(matches!(requests.as_slice(), [Request::Api(Api::RetryClaudeAuth { use_saved_login: false, .. })]), "{requests:?}");
    app.news(&mut ui, News::ApiFailed { call: Api::RetryClaudeAuth { command: "c1".into(), use_saved_login: false, client_id: "x".into() }, status: Some(400), why: "connect this machine, then retry".into() });
    assert!(has_label(&mut ui, "Couldn't confirm sign-in. connect this machine, then retry"));
    assert!(enabled(&mut ui, "Retry"));
}

#[test]
fn a_start_survives_a_restart_by_reading_and_offers_what_started() {
    let files = Files::default();
    let machines = || vec![machine("m1", "one")];
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![], machines()));
    app.go(&mut ui, Route::NewTask);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Folders("m1".into(), vec!["/src".into()]));
    type_text(&mut ui, "Do it");
    pump(&mut ui, &mut app);
    click(&mut ui, "Start");
    let new = started_request(&pump(&mut ui, &mut app));
    let saved: Value = serde_json::from_slice(&files.0.borrow()["prefs.json"]).unwrap();
    assert_eq!(saved["new-task-start"]["clientMessageId"], json!(new.client_id), "saved before the request goes");
    app.news(&mut ui, News::Answer(Answer::Command(command(json!({"id": "c1", "kind": "startSession", "state": "queued", "clientMessageId": new.client_id})))));
    pump(&mut ui, &mut app);
    let saved: Value = serde_json::from_slice(&files.0.borrow()["prefs.json"]).unwrap();
    assert_eq!(saved["new-task-start"]["commandId"], "c1");
    // The program ends. Coming back, it only reads.
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![], machines()));
    app.go(&mut ui, Route::NewTask);
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Api(Api::Command("c1".into()))), "{requests:?}");
    assert!(!requests.iter().any(|request| matches!(request, Request::Api(Api::StartSession(_)))));
    assert!(!enabled(&mut ui, "Start"));
    app.news(&mut ui, News::Answer(Answer::Command(command(json!({"id": "c1", "kind": "startSession", "state": "applied", "sessionId": "s1", "clientMessageId": new.client_id})))));
    assert!(has_label(&mut ui, "Task already started."));
    assert_eq!(app.route(), &Route::NewTask, "it doesn't take the user anywhere");
    assert_eq!(field(&mut ui, "What should it do?"), "Do it", "the form stays");
    assert!(enabled(&mut ui, "Start"));
    click(&mut ui, "Open task");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Api(Api::Session("s1".into()))));
    app.news(&mut ui, News::Answer(Answer::Session(Session::parse(&session("s1", "running")).unwrap())));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("s1"));
}

#[test]
fn a_start_with_no_receipt_comes_back_by_its_own_id() {
    let files = Files::default();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![], vec![machine("m1", "one")]));
    app.go(&mut ui, Route::NewTask);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Folders("m1".into(), vec!["/src".into()]));
    type_text(&mut ui, "Do it");
    pump(&mut ui, &mut app);
    click(&mut ui, "Start");
    let new = started_request(&pump(&mut ui, &mut app));
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![], vec![machine("m1", "one")]));
    app.go(&mut ui, Route::NewTask);
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Api(Api::StartRequest(new.client_id.clone()))), "{requests:?}");
    assert!(!requests.iter().any(|request| matches!(request, Request::Api(Api::StartSession(_)))));
    app.news(&mut ui, News::Answer(Answer::Command(command(json!({"id": "c1", "kind": "startSession", "state": "sent", "clientMessageId": new.client_id})))));
    assert_eq!(wait(&mut ui, &mut app, 600), [Request::Api(Api::Command("c1".into()))]);
}

#[test]
fn a_started_task_may_take_a_moment_to_read_and_is_not_forced_on_someone_gone_elsewhere() {
    let (mut ui, mut app) = filled_form();
    click(&mut ui, "Start");
    let new = started_request(&pump(&mut ui, &mut app));
    app.news(&mut ui, News::Answer(Answer::Command(command(json!({"id": "c1", "kind": "startSession", "state": "applied", "sessionId": "s1", "clientMessageId": new.client_id})))));
    assert!(pump(&mut ui, &mut app).contains(&Request::Api(Api::Session("s1".into()))));
    let missing = || News::ApiFailed { call: Api::Session("s1".into()), status: Some(404), why: "not found".into() };
    app.news(&mut ui, missing());
    assert_eq!(wait(&mut ui, &mut app, 150), [Request::Api(Api::Session("s1".into()))]);
    app.news(&mut ui, missing());
    assert_eq!(wait(&mut ui, &mut app, 250), [Request::Api(Api::Session("s1".into()))]);
    // Five seconds is enough. It's there, whatever this says, so Open task tries again.
    ui.backend_mut().clock += 6_000_000_000;
    app.news(&mut ui, missing());
    assert!(has_label(&mut ui, "Task started. Open task to try loading it again."));
    assert!(shown(&mut ui, Role::Button, "Open task"));
    click(&mut ui, "Open task");
    assert!(pump(&mut ui, &mut app).contains(&Request::Api(Api::Session("s1".into()))));
    // Someone who's gone elsewhere stays there.
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Session(Session::parse(&session("s1", "running")).unwrap())));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Tasks);
}

#[test]
fn a_new_tasks_files_go_up_before_it_starts_and_go_with_the_prompt_after_the_text() {
    let (mut ui, mut app) = filled_form();
    app.news(&mut ui, attached("new-task:prompt", "a.png", "image/png", 2000, true));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "a.png"));
    click(&mut ui, "Start");
    let requests = pump(&mut ui, &mut app);
    assert_eq!(requests, vec![Request::Upload { owner: "new-task:prompt".into(), path: "a.png".into(), media_type: "image/png".into() }]);
    assert!(has_label(&mut ui, "Sending files…"));
    app.news(&mut ui, News::Uploaded { owner: "new-task:prompt".into(), path: "a.png".into(), blob: "b".into() });
    let new = started_request(&pump(&mut ui, &mut app));
    assert_eq!(new.prompt, "");
    assert_eq!(new.content, [OutPart::Text("Do it".into()), OutPart::Image { blob: "b".into(), media_type: "image/png".into(), name: Some("a.png".into()) }]);
}

#[test]
fn a_new_tasks_upload_shows_how_far_along_it_is_and_a_failure_gives_the_form_back() {
    let (mut ui, mut app) = filled_form();
    app.news(&mut ui, attached("new-task:prompt", "a.png", "image/png", 2000, true));
    pump(&mut ui, &mut app);
    click(&mut ui, "Start");
    pump(&mut ui, &mut app);
    let bar = |ui: &mut Ui<Headless>| ui.describe().into_iter().find(|info| info.role == Role::ProgressBar && info.shown).map(|info| info.value);
    assert_eq!(bar(&mut ui).as_deref(), Some("0/2000"));
    app.news(&mut ui, News::Uploading { owner: "new-task:prompt".into(), path: "a.png".into(), sent: 1, total: 2 });
    ui.frame().unwrap();
    assert_eq!(bar(&mut ui).as_deref(), Some("1000/2000"));
    app.news(&mut ui, News::UploadFailed { owner: "new-task:prompt".into(), path: "a.png".into(), why: "no room".into() });
    ui.frame().unwrap();
    assert_eq!(bar(&mut ui), None);
    assert!(has_label(&mut ui, "Couldn't send a file. Your draft is kept. no room"));
    assert!(enabled(&mut ui, "Start"));
    assert_eq!(field(&mut ui, "What should it do?"), "Do it");
}

#[test]
fn a_new_task_can_be_only_a_file() {
    let (mut ui, mut app) = new_task_page(vec![machine("m1", "one")]);
    app.news(&mut ui, News::Folders("m1".into(), vec!["/src".into()]));
    assert!(!enabled(&mut ui, "Start"));
    app.news(&mut ui, attached("new-task:prompt", "b.pdf", "application/pdf", 100, false));
    pump(&mut ui, &mut app);
    assert!(enabled(&mut ui, "Start"));
}

#[test]
fn a_paste_in_a_new_task_folds_too_and_its_range_goes_with_the_prompt() {
    let (mut ui, mut app) = filled_form();
    let long = "1\n2\n3\n4";
    paste(&mut ui, &mut app, "What should it do?", long);
    assert_eq!(field(&mut ui, "What should it do?"), "Do it[Pasted text #1 +3 lines]\n");
    click(&mut ui, "Start");
    let new = started_request(&pump(&mut ui, &mut app));
    assert_eq!(new.prompt, format!("Do it{long}"));
    assert_eq!(new.pastes, [range(5, 12, 3, "Pasted text #1")]);
}

#[test]
fn a_machine_list_that_comes_after_the_page_still_finds_the_last_machine() {
    let files = Files::default();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![], vec![machine("m1", "one"), machine("m2", "two")]));
    app.go(&mut ui, Route::NewTask);
    pump(&mut ui, &mut app);
    choose(&mut ui, "Machine", "two");
    pump(&mut ui, &mut app);
    app.finish();
    let (mut ui, mut app) = opened_on(&files);
    app.go(&mut ui, Route::NewTask);
    pump(&mut ui, &mut app);
    app.news(&mut ui, lists(vec![], vec![machine("m1", "one"), machine("m2", "two")]));
    pump(&mut ui, &mut app);
    assert_eq!(chosen(&mut ui, "Machine"), "two");
}

#[test]
fn a_new_vm_comes_back_too_once_the_hosts_are_known() {
    let files = Files::default();
    let machines = || vec![machine("m1", "one")];
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![], machines()));
    app.go(&mut ui, Route::NewTask);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::VmHosts(vec!["exe.dev".into()])));
    pump(&mut ui, &mut app);
    choose(&mut ui, "Machine", "exe.dev (new VM)");
    pump(&mut ui, &mut app);
    let terminate = ui.find(Role::Checkbox, "Terminate VM when task is complete").unwrap();
    ui.invoke(terminate.id, Action::Activate);
    pump(&mut ui, &mut app);
    app.finish();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![], machines()));
    app.go(&mut ui, Route::NewTask);
    pump(&mut ui, &mut app);
    assert_eq!(chosen(&mut ui, "Machine"), "one", "for now");
    app.news(&mut ui, News::Answer(Answer::VmHosts(vec!["exe.dev".into()])));
    pump(&mut ui, &mut app);
    assert_eq!(chosen(&mut ui, "Machine"), "exe.dev (new VM)");
    assert!(ui.find(Role::Checkbox, "Terminate VM when task is complete").unwrap().state.checked);
}

#[test]
fn the_form_and_its_settings_come_back_per_machine() {
    let files = Files::default();
    let machines = || vec![machine("m1", "one"), machine("m2", "two")];
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![], machines()));
    app.go(&mut ui, Route::NewTask);
    pump(&mut ui, &mut app);
    choose(&mut ui, "Machine", "two");
    pump(&mut ui, &mut app);
    choose(&mut ui, "Model", "Sonnet");
    pump(&mut ui, &mut app);
    let folder = ui.find(Role::TextField, "Folder").unwrap();
    ui.focus(folder.id);
    type_text(&mut ui, "/two");
    pump(&mut ui, &mut app);
    app.finish();
    let (mut ui, mut app) = opened_on(&files);
    app.news(&mut ui, lists(vec![], machines()));
    app.go(&mut ui, Route::NewTask);
    pump(&mut ui, &mut app);
    assert_eq!(chosen(&mut ui, "Machine"), "two");
    assert_eq!(chosen(&mut ui, "Model"), "Sonnet");
    assert_eq!(field(&mut ui, "Folder"), "/two");
    choose(&mut ui, "Machine", "one");
    pump(&mut ui, &mut app);
    assert_eq!(chosen(&mut ui, "Model"), "Opus");
    assert_eq!(field(&mut ui, "Folder"), "");
}

// Pictures, to look at: `cargo test -p oscar-webb3 --test composer -- --ignored pictures`, then `target/webb3-shots`. Each
// locale shows what's hard to see in the others: `en-XA` what's cut off or hardcoded, and `ar-XB` what doesn't mirror.

fn write_png(ui: &mut Ui<Headless>, name: &str) {
    ui.frame().unwrap();
    let canvas = ui.canvas();
    let (width, height) = (canvas.width(), canvas.height());
    let bytes: Vec<u8> = canvas.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("target/webb3-shots");
    fs::create_dir_all(&directory).unwrap();
    let file = fs::File::create(directory.join(format!("{name}.png"))).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
}

/// A little picture with some colors in it.
fn sample_picture() -> std::sync::Arc<oscar_ui::widgets::Picture> {
    let pixels = (0..64 * 48).map(|at| if at % 64 < 32 { 0x3070c0 } else { 0xd09030 }).collect();
    std::sync::Arc::new(oscar_ui::widgets::Picture::new(64, 48, pixels).unwrap())
}

/// What a message says here, ignoring the marks that isolate values.
fn say(ui: &Ui<Headless>, message: Msg) -> String {
    ui.intl().format(&message).replace(['\u{2068}', '\u{2069}'], "")
}

#[test]
#[ignore = "it writes pictures for a person to look at"]
fn pictures_of_the_message_box_and_new_task() {
    let wide = (1400, 800);
    for (locale, size) in [("en", (WIDTH, HEIGHT)), ("en-XA", (WIDTH, HEIGHT)), ("ar-XB", (WIDTH, HEIGHT)), ("en", (oscar_webb3::MIN_WIDTH, oscar_webb3::MIN_HEIGHT)), ("en", wide)] {
        let tag = if size.0 == WIDTH { locale.to_string() } else if size == wide { format!("{locale}-wide") } else { format!("{locale}-small") };
        // A task with everything showing.
        let (mut ui, mut app) = opened_in(locale, size.0, size.1);
        let mut row = session("a", "idle");
        row["model"] = json!("opus");
        row["ext"] = json!({"permissionMode": "default", "effort": "high", "fastMode": true});
        app.news(&mut ui, lists(vec![row, session("b", "running")], vec![machine("m1", "one")]));
        app.open_task(&mut ui, "a");
        pump(&mut ui, &mut app);
        write_png(&mut ui, &format!("{tag}-task-empty"));
        let message = say(&ui, m::message());
        paste(&mut ui, &mut app, &message, "first line\nsecond\nthird\nfourth");
        type_text(&mut ui, "Please look at these.");
        app.news(&mut ui, News::Attached(Attached { owner: "a".into(), path: "pics/screenshot.png".into(), media_type: "image/png".into(), size: 48_000, picture: Some(sample_picture()) }));
        app.news(&mut ui, News::Attached(Attached { owner: "a".into(), path: "notes with a rather long name for its file.txt".into(), media_type: "text/plain".into(), size: 900, picture: None }));
        pump(&mut ui, &mut app);
        write_png(&mut ui, &format!("{tag}-task-draft"));
        // What it shows in full.
        for (name, shot) in [(say(&ui, m::composer_open()), "picture"), (say(&ui, m::composer_paste_label("1")), "paste")] {
            click(&mut ui, &name);
            pump(&mut ui, &mut app);
            let window = ui.dialog_window().expect("a window over it");
            write_png(window, &format!("{tag}-viewer-{shot}"));
            let close = say(window, m::composer_close());
            let close = window.find(Role::Button, &close).unwrap();
            window.invoke(close.id, Action::Activate);
            pump(&mut ui, &mut app);
        }
        let send = say(&ui, m::send());
        click(&mut ui, &send);
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::Uploading { owner: "a".into(), path: "pics/screenshot.png".into(), sent: 50, total: 100 });
        write_png(&mut ui, &format!("{tag}-task-uploading"));
        // A send with no answer.
        app.open_task(&mut ui, "b");
        pump(&mut ui, &mut app);
        write_png(&mut ui, &format!("{tag}-task-running"));
        type_text(&mut ui, "Are you there?");
        pump(&mut ui, &mut app);
        click(&mut ui, &send);
        let requests = pump(&mut ui, &mut app);
        let client_id = requests.iter().find_map(|r| match r { Request::Send { client_id, .. } => Some(client_id.clone()), _ => None }).unwrap();
        app.news(&mut ui, News::SendFailed { session: "b".into(), client_id, why: "503".into() });
        write_png(&mut ui, &format!("{tag}-task-unconfirmed"));

        // Webb's chat.
        let (mut ui, mut app) = opened_in(locale, size.0, size.1);
        let mut row = session("webb:1", "idle");
        row["ext"] = json!({"agent": {"name": "webb"}});
        app.news(&mut ui, lists(vec![row, session("a", "running")], vec![machine("m1", "one")]));
        app.news(&mut ui, News::Answer(Answer::Webb(WebbStatus::parse(&json!({"configured": true, "online": true, "session": "webb:1"})))));
        app.go(&mut ui, Route::Webb(None));
        pump(&mut ui, &mut app);
        write_png(&mut ui, &format!("{tag}-webb-chat"));
        type_text(&mut ui, "Morning. What's on today?");
        pump(&mut ui, &mut app);
        let send = say(&ui, m::send());
        click(&mut ui, &send);
        pump(&mut ui, &mut app);
        write_png(&mut ui, &format!("{tag}-webb-sending"));

        // New task.
        let mut offline = machine("m2", "offline-box");
        offline["connected"] = json!(false);
        let (mut ui, mut app) = opened_in(locale, size.0, size.1);
        app.news(&mut ui, lists(vec![], vec![machine("m1", "voyage"), offline]));
        app.go(&mut ui, Route::NewTask);
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::Answer(Answer::VmHosts(vec!["exe.dev".into()])));
        app.news(&mut ui, News::Folders("m1".into(), vec!["/home/tom/dev/dross".into(), "/home/tom/dev/webb3".into(), "/srv/models".into()]));
        pump(&mut ui, &mut app);
        write_png(&mut ui, &format!("{tag}-new-task"));
        let folder = say(&ui, m::folder());
        let folder = ui.find(Role::TextField, &folder).unwrap();
        ui.focus(folder.id);
        for _ in 0..16 {
            press(&mut ui, Key::Backspace);
        }
        pump(&mut ui, &mut app);
        write_png(&mut ui, &format!("{tag}-new-task-suggestions"));
        press(&mut ui, Key::Escape);
        pump(&mut ui, &mut app);
        let prompt = say(&ui, m::prompt());
        let prompt = ui.find(Role::TextField, &prompt).unwrap();
        ui.focus(prompt.id);
        type_text(&mut ui, "Fix the bug where the window closes.");
        ui.backend_mut().system_clipboard = Some("first\nsecond\nthird\nfourth".to_string());
        ui.input(Input::press(Key::Character('v'), Mods(Mods::CTRL)));
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::Attached(Attached { owner: "new-task:prompt".into(), path: "pics/screenshot.png".into(), media_type: "image/png".into(), size: 48_000, picture: Some(sample_picture()) }));
        pump(&mut ui, &mut app);
        write_png(&mut ui, &format!("{tag}-new-task-draft"));
        let (mut ui, mut app) = opened_in(locale, size.0, size.1);
        app.news(&mut ui, lists(vec![], vec![machine("m1", "voyage")]));
        app.go(&mut ui, Route::NewTask);
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::Answer(Answer::VmHosts(vec!["exe.dev".into()])));
        let machines = say(&ui, m::machine());
        let select = select_named(&mut ui, &machines).unwrap();
        ui.invoke(select.id, Action::Choose(select.items.len() - 1));
        pump(&mut ui, &mut app);
        write_png(&mut ui, &format!("{tag}-new-task-vm"));
        let (mut ui, mut app) = opened_in(locale, size.0, size.1);
        app.news(&mut ui, lists(vec![], vec![machine("m1", "voyage")]));
        app.go(&mut ui, Route::NewTask);
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::Folders("m1".into(), vec!["/home/tom/dev/dross".into()]));
        type_text(&mut ui, "Do it");
        pump(&mut ui, &mut app);
        let start = say(&ui, m::start());
        click(&mut ui, &start);
        let new = started_request(&pump(&mut ui, &mut app));
        let held = json!({"id": "c1", "kind": "startSession", "state": "held", "clientMessageId": new.client_id, "error": "Sign in to Claude Code to continue",
                          "result": "{\"claudeAuth\":{\"reason\":\"savedLogin\",\"account\":\"tom@example.invalid\"}}"});
        app.news(&mut ui, News::Answer(Answer::Command(command(held))));
        write_png(&mut ui, &format!("{tag}-new-task-held"));
    }
}

/// What's drawn at this place in the window.
fn drawn(ui: &Ui<Headless>, rect: oscar_ui::Rect) -> Vec<u32> {
    let width = ui.canvas().width() as usize;
    let pixels = ui.canvas().pixels();
    (rect.y as usize..rect.y as usize + rect.h as usize).flat_map(|y| pixels[y * width + rect.x as usize..y * width + rect.x as usize + rect.w as usize].to_vec()).collect()
}

#[test]
fn a_message_being_written_comes_back_as_it_left() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", "idle")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let field = ui.find(Role::TextField, "Message").unwrap();
    ui.focus(field.id);
    ui.type_text("my words that I typed on one line in the input box");
    pump(&mut ui, &mut app);
    // With the keyboard elsewhere, so that no caret blinks.
    ui.focus(app.list());
    pump(&mut ui, &mut app);
    let rect = ui.find(Role::TextField, "Message").unwrap().rect;
    let before = drawn(&ui, rect);
    for route in [Route::Inbox(None), Route::Webb(None), Route::Files(None), Route::Settings(None)] {
        app.go(&mut ui, route);
        pump(&mut ui, &mut app);
        app.open_task(&mut ui, "a");
        pump(&mut ui, &mut app);
        ui.focus(app.list());
        pump(&mut ui, &mut app);
        let now = ui.find(Role::TextField, "Message").unwrap();
        assert_eq!(now.value, "my words that I typed on one line in the input box");
        assert_eq!(now.rect, rect);
        assert!(drawn(&ui, rect) == before, "it comes back drawn as it left");
    }
}

/// A task with a message being written in it, with the keyboard in it.
fn writing_to_a_task(fields: Value) -> (Ui<Headless>, App, oscar_ui::AnyId) {
    let (mut ui, mut app) = opened();
    let row = fields.as_object().unwrap().iter().fold(session("a", "idle"), |mut row, (key, value)| {
        row[key] = value.clone();
        row
    });
    app.news(&mut ui, lists(vec![row], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let field = ui.find(Role::TextField, "Message").unwrap().id;
    ui.focus(field);
    ui.type_text("half a thought");
    pump(&mut ui, &mut app);
    (ui, app, field)
}
fn the_message_is_still_there(ui: &mut Ui<Headless>, field: oscar_ui::AnyId) {
    let shown = ui.find(Role::TextField, "Message").expect("the message box");
    assert_eq!(shown.value, "half a thought");
    assert_eq!(ui.describe().into_iter().find(|info| info.focused).map(|info| info.id), Some(field));
}

#[test]
fn a_task_that_stops_taking_messages_keeps_what_is_being_written() {
    let (mut ui, mut app, field) = writing_to_a_task(json!({}));
    let mut row = session("a", "idle");
    row["control"] = json!({"can": {}});
    app.news(&mut ui, News::Session(Session::parse(&row).unwrap()));
    pump(&mut ui, &mut app);
    the_message_is_still_there(&mut ui, field);
    assert!(!ui.find(Role::Button, "Send").unwrap().enabled, "it can't go");
    press(&mut ui, Key::Enter);
    let requests = pump(&mut ui, &mut app);
    assert!(!requests.iter().any(|request| matches!(request, Request::Send { .. } | Request::SendMessage { .. })), "{requests:?}");
    // And it's there to go when it can.
    app.news(&mut ui, News::Session(Session::parse(&session("a", "idle")).unwrap()));
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::Button, "Send").unwrap().enabled);
}

#[test]
fn a_task_with_nothing_being_written_has_no_box_when_it_cant_take_messages() {
    let (mut ui, mut app) = opened();
    let mut row = session("a", "idle");
    row["control"] = json!({"can": {}});
    app.news(&mut ui, lists(vec![row], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Message").is_none());
}

#[test]
fn a_task_archived_elsewhere_keeps_what_is_being_written() {
    let (mut ui, mut app, field) = writing_to_a_task(json!({}));
    let mut row = session("a", "idle");
    row["archived"] = json!(true);
    app.news(&mut ui, News::Session(Session::parse(&row).unwrap()));
    pump(&mut ui, &mut app);
    the_message_is_still_there(&mut ui, field);
    assert_eq!(app.route(), &Route::task("a"));
}

#[test]
fn a_task_gone_from_the_lists_keeps_what_is_being_written() {
    let (mut ui, mut app, field) = writing_to_a_task(json!({}));
    app.news(&mut ui, lists(vec![], vec![]));
    pump(&mut ui, &mut app);
    the_message_is_still_there(&mut ui, field);
    assert_eq!(app.route(), &Route::task("a"));
}
