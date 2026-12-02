//! The sidebar and the task list, driven through semantics: PARITY.md sections 2.1, 2.2 and 5.
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{Action, BackendEvent, Event, Headless, Info, Input, Key, Mods, Role, Scale, Ui, UiOptions, widgets::{ListRow, Mark, RowKind}};
use oscar_webb3::{
    App, Disk, HEIGHT, MIN_HEIGHT, MIN_WIDTH, News, Request, Store, WIDTH,
    api::{InboxItem, Machine, Session, WebbUnread},
    endpoints::{Answer, Api, LIST_LIMIT, sessions_path},
    route::Route,
    rules::{Mode, TaskFilter, readable_on},
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn desktop() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
}
fn text() -> TextSystem {
    let mut system = TextSystem::new(1 << 20);
    for font in ["fonts/NotoSans-Regular.ttf", "fonts/NotoSans-Bold.ttf", "fonts/NotoSans-Italic.ttf", "fonts/NotoSansMono-Regular.ttf"] {
        let bytes = fs::read(desktop().join(font)).unwrap();
        system.register(Box::leak(bytes.into_boxed_slice()));
    }
    system
}
fn opened_in(locale: &str, width: u32, height: u32) -> (Ui<Headless>, App) {
    let options = UiOptions { width, height, scale: Scale::ONE, text: text(), intl: Intl::new(&[locale]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let app = App::build(&mut ui, || [7; 16]);
    ui.frame().unwrap();
    (ui, app)
}
fn opened() -> (Ui<Headless>, App) {
    opened_in("en", WIDTH, HEIGHT)
}
/// What's asked of the server, once what's waiting has been handled.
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
/// As `pump`, with this much time passing.
fn wait(ui: &mut Ui<Headless>, app: &mut App, millis: u64) -> Vec<Request> {
    let until = ui.backend().clock + millis * 1_000_000;
    while app.wake_at() <= until {
        ui.backend_mut().clock = app.wake_at().max(ui.backend().clock);
        app.handle(ui, Event::Timeout);
    }
    ui.backend_mut().clock = until;
    pump(ui, app)
}
/// The only places these tests send keys from.
fn press(ui: &mut Ui<Headless>, key: Key, mods: u8) {
    ui.input(Input::press(key, Mods(mods)));
}
fn typed(ui: &mut Ui<Headless>, text: &str) {
    ui.type_text(text);
}

fn task(id: &str, number: i64, title: &str, state: &str, extra: Value) -> Value {
    let mut row = json!({"id": id, "number": number, "title": title, "state": state, "machineName": "m1", "project": "p",
           "createdAt": number, "headSeq": 5, "epoch": 1, "reviewed": true, "live": true, "harness": "claude",
           "control": {"can": {"send": true, "interrupt": true}}});
    for (key, field) in extra.as_object().unwrap() {
        row[key] = field.clone();
    }
    row
}
fn idle(id: &str, number: i64, title: &str) -> Value {
    task(id, number, title, "idle", json!({}))
}
fn parsed(row: &Value) -> Session {
    Session::parse(row).unwrap()
}
fn lists(sessions: Vec<Value>, machines: Vec<Value>) -> News {
    News::Lists {
        sessions: sessions.iter().map(parsed).collect(),
        inbox: vec![],
        permissions: vec![],
        machines: machines.iter().filter_map(Machine::parse).collect(),
    }
}
fn live(row: Value) -> News {
    News::Session(parsed(&row))
}
fn machine(id: &str, name: &str, color: &str, connected: bool) -> Value {
    json!({"id": id, "name": name, "color": color, "connected": connected})
}

/// The list beside the page.
fn the_list(ui: &mut Ui<Headless>, app: &App) -> Info {
    ui.frame().unwrap();
    let id = app.list();
    ui.describe().into_iter().find(|info| info.id == id).unwrap()
}
fn names(ui: &mut Ui<Headless>, app: &App) -> Vec<String> {
    the_list(ui, app).items.into_iter().map(|item| item.name).collect()
}
fn row<'a>(ui: &'a Ui<Headless>, app: &App, title: &str) -> &'a ListRow {
    let list = ui.get(app.list()).unwrap();
    (0..list.len()).filter_map(|at| list.row(at)).find(|row| row.title == title).unwrap_or_else(|| panic!("no row {title}"))
}
fn row_index(ui: &mut Ui<Headless>, app: &App, title: &str) -> usize {
    names(ui, app).iter().position(|name| name == title).unwrap_or_else(|| panic!("no row {title}"))
}
/// Clicks a row, away from its chevron.
fn choose(ui: &mut Ui<Headless>, app: &mut App, title: &str) -> Vec<Request> {
    let at = row_index(ui, app, title);
    ui.invoke(app.list().into(), Action::Choose(at));
    pump(ui, app)
}
/// Uses a row's chevron.
fn toggle(ui: &mut Ui<Headless>, app: &mut App, title: &str) -> Vec<Request> {
    let at = row_index(ui, app, title);
    ui.invoke(app.list().into(), Action::ToggleRow(at));
    pump(ui, app)
}
/// Uses a row that does something.
fn activate(ui: &mut Ui<Headless>, app: &mut App, title: &str) -> Vec<Request> {
    let at = row_index(ui, app, title);
    ui.invoke(app.list().into(), Action::ActivateRow(at));
    pump(ui, app)
}
/// A row of the sidebar, wherever it is.
fn sidebar_row(ui: &mut Ui<Headless>, name: &str) -> (Info, usize) {
    ui.frame().unwrap();
    for info in ui.describe() {
        if info.role == Role::Navigation
            && let Some(at) = info.items.iter().position(|item| item.name == name)
        {
            return (info, at);
        }
    }
    panic!("no {name} in the sidebar");
}
fn go(ui: &mut Ui<Headless>, app: &mut App, name: &str) -> Vec<Request> {
    let (info, at) = sidebar_row(ui, name);
    ui.invoke(info.id, Action::Choose(at));
    pump(ui, app)
}

/// Text without the marks that keep it in order.
fn plain(text: &str) -> String {
    text.replace(['\u{2068}', '\u{2069}', '\u{200f}'], "")
}

/// Writes the window to `target/webb3-shots/NAME.png`, to look at.
fn write_png(ui: &Ui<Headless>, name: &str) {
    let canvas = ui.canvas();
    let (width, height) = (canvas.width(), canvas.height());
    let bytes: Vec<u8> = canvas.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    let directory = desktop().join("target/webb3-shots");
    fs::create_dir_all(&directory).unwrap();
    let file = fs::File::create(directory.join(format!("{name}.png"))).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
}

fn clock_now() -> i64 {
    1_794_000_000_000
}
fn ago(minutes: i64) -> i64 {
    clock_now() - minutes * 60_000
}
fn a_full_list() -> (Vec<Value>, Vec<Value>) {
    let machines = vec![machine("m1", "indite", "teal", true), machine("m2", "voyage", "purple", true), machine("m3", "pinkerton", "#ffe066", false)];
    let on = |id: &str| json!({"machineId": id, "cwd": "/home/tom/dev/dross", "project": "dross"});
    let with = |base: Value, extra: Value| {
        let mut row = base;
        for (key, field) in extra.as_object().unwrap() {
            row[key] = field.clone();
        }
        row
    };
    let sessions = vec![
        with(task("a", 1840, "Merge the toolkit streams and test them on hardware", "awaitingApproval", on("m1")), json!({"createdAt": 900, "lastActivityAt": ago(3), "pendingPermissions": 1})),
        with(task("b", 1902, "Why does the window flicker when a list refreshes?", "awaitingInput", on("m2")), json!({"createdAt": 880, "lastActivityAt": ago(12), "harness": "codex"})),
        with(task("c", 1911, "Port the sidebar", "running", on("m1")), json!({"createdAt": 870, "lastActivityAt": ago(1), "activity": "thinking", "children": 3})),
        with(task("c1", 1912, "Read the Windows client", "running", on("m1")), json!({"createdAt": 871, "lastActivityAt": ago(1), "parentId": "c", "activity": "responding"})),
        with(task("c2", 1913, "Measure a long list", "idle", on("m1")), json!({"createdAt": 872, "lastActivityAt": ago(30), "parentId": "c"})),
        with(task("c3", 1914, "Check the golden pictures", "idle", on("m2")), json!({"createdAt": 873, "lastActivityAt": ago(40), "parentId": "c"})),
        with(task("d", 1920, "Find why USB stops after suspend", "running", on("m2")), json!({"createdAt": 860, "lastActivityAt": ago(2), "tasksRunning": 2, "harness": "pi"})),
        with(task("e", 1930, "Fix the race in the scheduler", "idle", on("m3")), json!({"createdAt": 850, "lastActivityAt": ago(95), "replyOwed": true, "replyStopped": true})),
        with(task("f", 1931, "Update the fonts", "idle", on("m1")), json!({"createdAt": 840, "lastActivityAt": ago(5), "reviewed": false})),
        with(task("g", 1932, "Write the release notes", "idle", on("m2")), json!({"createdAt": 830, "lastActivityAt": ago(200)})),
        with(task("h", 1933, "A task that failed", "error", on("m2")), json!({"createdAt": 829, "lastActivityAt": ago(300)})),
        with(task("i", 1500, "An old task", "idle", on("m1")), json!({"createdAt": 800, "promptedAt": ago(60 * 24 * 30), "lastActivityAt": ago(60 * 24 * 30)})),
        with(task("j", 1501, "An older task", "idle", on("m1")), json!({"createdAt": 790, "promptedAt": ago(60 * 24 * 90), "lastActivityAt": ago(60 * 24 * 90)})),
        with(task("k", 1600, "Started by an agent", "idle", on("m1")), json!({"createdAt": 780, "lastActivityAt": ago(60), "launchedBy": "z", "reviewed": false})),
    ];
    (sessions, machines)
}

/// The whole title of the row that starts this way.
fn titled(ui: &Ui<Headless>, app: &App, start: &str) -> String {
    let list = ui.get(app.list()).unwrap();
    (0..list.len()).filter_map(|at| list.row(at)).find(|row| row.title.starts_with(start)).unwrap().title.clone()
}

#[test]
fn the_window_in_three_languages() {
    for (locale, name) in [("en", "en"), ("en-XA", "en-xa"), ("ar-XB", "ar-xb")] {
        let (mut ui, mut app) = opened_in(locale, WIDTH, HEIGHT);
        app.set_clock(clock_now);
        let (sessions, machines) = a_full_list();
        let inbox = [json!({"id": "n", "kind": "question", "state": "open", "text": "Which?"}), json!({"id": "o", "kind": "message", "state": "open", "text": "Done"})];
        app.news(&mut ui, News::Lists {
            sessions: sessions.iter().map(parsed).collect(),
            inbox: inbox.iter().filter_map(InboxItem::parse).collect(),
            permissions: vec![],
            machines: machines.iter().filter_map(Machine::parse).collect(),
        });
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{name}-tasks"));

        // A task open, with what's under another task and the closed groups open.
        let parent = titled(&ui, &app, "#1911");
        toggle(&mut ui, &mut app, &parent);
        app.news(&mut ui, News::Answer(Answer::Children { parent: "c".into(), sessions: sessions.iter().map(parsed).filter(|s| s.parent_id.as_deref() == Some("c")).collect() }));
        pump(&mut ui, &mut app);
        let completed = names(&mut ui, &app).into_iter().find(|name| !name.starts_with('#') && row(&ui, &app, name).depth == 1).unwrap();
        toggle(&mut ui, &mut app, &completed);
        let old = names(&mut ui, &app).into_iter().filter(|name| matches!(row(&ui, &app, name).kind, RowKind::Disclosure { chevron_only: false, .. }) && row(&ui, &app, name).depth == 0).collect::<Vec<_>>();
        for group in old {
            toggle(&mut ui, &mut app, &group);
        }
        let open = titled(&ui, &app, "#1912");
        choose(&mut ui, &mut app, &open);
        app.news(&mut ui, News::Page { session: "c1".into(), page: oscar_webb3::api::Page { epoch: 1, head_seq: 5, has_more: false, items: vec![], ..Default::default() }, older: false });
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{name}-open"));

        // A row's menu.
        let list = the_list(&mut ui, &app);
        let at = list.items[row_index(&mut ui, &app, &parent)].rect;
        ui.input(Input::SecondaryPress { x: at.x + 40, y: at.y + 8 });
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{name}-menu"));
        press(&mut ui, Key::Escape, 0);
        pump(&mut ui, &mut app);

        // The Inbox, with Webb folded.
        let inbox_name = ui.intl().format(&oscar_webb3::m::inbox());
        go(&mut ui, &mut app, &inbox_name);
        let webb_name = ui.intl().format(&oscar_webb3::m::sidebar_webb());
        let (info, at) = sidebar_row(&mut ui, &webb_name);
        ui.invoke(info.id, Action::ToggleRow(at));
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{name}-inbox"));

        // Nothing to show.
        let (mut ui, mut app) = opened_in(locale, WIDTH, HEIGHT);
        write_png(&ui, &format!("{name}-loading"));
        app.news(&mut ui, lists(vec![], vec![]));
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{name}-empty"));

        // A narrow window.
        let (mut ui, mut app) = opened_in(locale, 600, 480);
        app.set_clock(clock_now);
        let (sessions, machines) = a_full_list();
        app.news(&mut ui, lists(sessions, machines));
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{name}-narrow"));
        let first = titled(&ui, &app, "#1840");
        choose(&mut ui, &mut app, &first);
        write_png(&ui, &format!("{name}-narrow-open"));
    }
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

fn sidebar_names(ui: &mut Ui<Headless>) -> Vec<String> {
    ui.frame().unwrap();
    let lists = ui.describe().into_iter().filter(|info| info.role == Role::Navigation);
    lists.flat_map(|info| info.items).map(|item| item.name).collect()
}
fn sidebar_selected(ui: &mut Ui<Headless>) -> Vec<String> {
    ui.frame().unwrap();
    let lists = ui.describe().into_iter().filter(|info| info.role == Role::Navigation);
    lists.flat_map(|info| info.items).filter(|item| item.state.selected).map(|item| item.name).collect()
}
fn sidebar_badge(ui: &Ui<Headless>, app: &App, row: usize) -> Option<u32> {
    ui.get(app.sidebar()).unwrap().row(row).unwrap().badge
}
fn fold_webb(ui: &mut Ui<Headless>, app: &mut App) {
    let (info, at) = sidebar_row(ui, "Webb");
    ui.invoke(info.id, Action::ToggleRow(at));
    pump(ui, app);
}

#[test]
fn the_sidebar_has_each_section_with_settings_at_the_bottom() {
    let (mut ui, _app) = opened();
    assert_eq!(sidebar_names(&mut ui), ["Inbox", "Webb", "Notes", "Scouts", "Tasks", "Files", "Settings"]);
    let (settings, _) = sidebar_row(&mut ui, "Settings");
    assert!(settings.rect.y + settings.rect.h as i32 > HEIGHT as i32 - 60, "{:?}", settings.rect);
    let (list, _) = sidebar_row(&mut ui, "Files");
    assert!(list.rect.y < settings.rect.y);
}

#[test]
fn the_sidebar_selects_the_section_on_show_and_goes_to_its_place() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    assert_eq!(sidebar_selected(&mut ui), ["Tasks"]);
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    go(&mut ui, &mut app, "Files");
    assert_eq!(app.route(), &Route::Files(None));
    assert_eq!(sidebar_selected(&mut ui), ["Files"]);
    go(&mut ui, &mut app, "Settings");
    assert_eq!(app.route(), &Route::Settings(None));
    assert_eq!(sidebar_selected(&mut ui), ["Settings"]);
    go(&mut ui, &mut app, "Tasks");
    assert_eq!(app.route(), &Route::task("a"), "where it was left");
    assert_eq!(sidebar_selected(&mut ui), ["Tasks"]);
}

#[test]
fn back_and_forward_follow_the_sidebar() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "Inbox");
    go(&mut ui, &mut app, "Files");
    press(&mut ui, Key::Left, Mods::ALT);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(None));
    assert_eq!(sidebar_selected(&mut ui), ["Inbox"]);
    press(&mut ui, Key::Right, Mods::ALT);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Files(None));
    assert_eq!(sidebar_selected(&mut ui), ["Files"]);
}

#[test]
fn the_sidebars_counts_are_hidden_at_nothing() {
    let (mut ui, mut app) = opened();
    assert_eq!(sidebar_badge(&ui, &app, 0), None);
    assert_eq!(sidebar_badge(&ui, &app, 1), None);
    let items = [json!({"id": "n", "kind": "message", "state": "open", "text": "New"})];
    app.news(&mut ui, News::Lists { sessions: vec![], inbox: items.iter().filter_map(InboxItem::parse).collect(), permissions: vec![], machines: vec![] });
    assert_eq!(sidebar_badge(&ui, &app, 0), Some(1));
    let unread = WebbUnread { session: "w".into(), count: 4, up_to: 9 };
    app.news(&mut ui, News::Answer(Answer::WebbUnread(Some(unread))));
    assert_eq!(sidebar_badge(&ui, &app, 1), Some(4));
    app.news(&mut ui, News::Answer(Answer::WebbUnread(None)));
    assert_eq!(sidebar_badge(&ui, &app, 1), None);
    app.news(&mut ui, lists(vec![], vec![]));
    assert_eq!(sidebar_badge(&ui, &app, 0), None);
}

#[test]
fn only_the_chevron_folds_webb_and_the_fold_is_remembered() {
    let files = Files::default();
    let (mut ui, mut app) = opened_on(&files);
    go(&mut ui, &mut app, "Webb");
    assert_eq!(app.route(), &Route::Webb(None));
    assert!(sidebar_names(&mut ui).contains(&"Notes".to_string()), "opening Webb leaves the fold as it was");
    fold_webb(&mut ui, &mut app);
    assert_eq!(sidebar_names(&mut ui), ["Inbox", "Webb", "Tasks", "Files", "Settings"]);
    assert_eq!(app.route(), &Route::Webb(None), "folding goes nowhere");
    wait(&mut ui, &mut app, 500);
    let (mut ui, _app) = opened_on(&files);
    assert_eq!(sidebar_names(&mut ui), ["Inbox", "Webb", "Tasks", "Files", "Settings"]);
}

#[test]
fn going_to_a_section_under_webb_unfolds_it() {
    let (mut ui, mut app) = opened();
    fold_webb(&mut ui, &mut app);
    app.go(&mut ui, Route::Notes(None));
    pump(&mut ui, &mut app);
    assert_eq!(sidebar_selected(&mut ui), ["Notes"]);
    assert!(sidebar_names(&mut ui).contains(&"Scouts".to_string()));
}

#[test]
fn what_is_folded_away_shows_as_webb() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "Scouts");
    fold_webb(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Scouts(None));
    assert_eq!(sidebar_selected(&mut ui), ["Webb"]);
}

fn split_named(ui: &mut Ui<Headless>, name: &str) -> Info {
    ui.frame().unwrap();
    ui.describe().into_iter().find(|info| info.role == Role::Splitter && info.name == name).unwrap_or_else(|| panic!("no {name}"))
}

#[test]
fn the_sidebars_and_the_lists_widths_are_kept() {
    let files = Files::default();
    let (mut ui, mut app) = opened_on(&files);
    let bar = split_named(&mut ui, "Sidebar width");
    ui.invoke(bar.id, Action::SetValue("200".into()));
    pump(&mut ui, &mut app);
    let bar = split_named(&mut ui, "List width");
    ui.invoke(bar.id, Action::SetValue("300".into()));
    pump(&mut ui, &mut app);
    assert_eq!(split_named(&mut ui, "Sidebar width").value, "200");
    wait(&mut ui, &mut app, 500);
    let (mut ui, _app) = opened_on(&files);
    assert_eq!(split_named(&mut ui, "Sidebar width").value, "200");
    assert_eq!(split_named(&mut ui, "List width").value, "300");
}

#[test]
fn a_saved_width_past_the_limits_is_brought_within_them() {
    let files = Files::default();
    files.0.borrow_mut().insert("prefs.json".into(), br#"{"sidebar-width": 100000, "list-width": "wide"}"#.to_vec());
    let (mut ui, _app) = opened_on(&files);
    assert_eq!(split_named(&mut ui, "Sidebar width").value, "260");
    assert_eq!(split_named(&mut ui, "List width").value, "340");
}

#[test]
fn a_moved_bar_stays_as_the_window_goes_elsewhere() {
    let (mut ui, mut app) = opened();
    let bar = split_named(&mut ui, "List width");
    ui.invoke(bar.id, Action::SetValue("460".into()));
    pump(&mut ui, &mut app);
    go(&mut ui, &mut app, "Inbox");
    assert_eq!(split_named(&mut ui, "List width").value, "460");
}

#[test]
fn a_small_window_gives_the_list_less_and_a_large_one_gives_it_back() {
    let (mut ui, mut app) = opened();
    assert_eq!(split_named(&mut ui, "List width").value, "340");
    resized(&mut ui, &mut app, 800, HEIGHT);
    assert_eq!(split_named(&mut ui, "List width").value, "280");
    resized(&mut ui, &mut app, WIDTH, HEIGHT);
    assert_eq!(split_named(&mut ui, "List width").value, "340");
}

#[test]
fn webbs_page_has_no_list_beside_it() {
    let (mut ui, mut app) = opened();
    assert!(the_list(&mut ui, &app).shown);
    go(&mut ui, &mut app, "Webb");
    assert!(!the_list(&mut ui, &app).shown);
    go(&mut ui, &mut app, "Scouts");
    assert!(the_list(&mut ui, &app).shown);
}

fn resized(ui: &mut Ui<Headless>, app: &mut App, width: u32, height: u32) {
    ui.backend_mut().pending.push_back(BackendEvent::Resize { width, height });
    pump(ui, app);
}

#[test]
fn a_narrow_window_shows_the_list_or_what_is_open_with_a_way_back() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    assert!(ui.find(Role::Button, "Back").is_none(), "a wide window has room for both");
    resized(&mut ui, &mut app, MIN_WIDTH, MIN_HEIGHT);
    assert!(the_list(&mut ui, &app).shown, "with nothing open, the list");
    assert!(ui.find(Role::Button, "Back").is_none());
    choose(&mut ui, &mut app, "#1 First");
    assert!(!the_list(&mut ui, &app).shown);
    assert!(ui.find(Role::TextField, "Message").is_some());
    let back = ui.find(Role::Button, "Back").unwrap();
    ui.invoke(back.id, Action::Activate);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Tasks);
    assert!(the_list(&mut ui, &app).shown);
    assert!(the_list(&mut ui, &app).focused);
    assert!(ui.find(Role::Button, "Back").is_none());
    press(&mut ui, Key::Left, Mods::ALT);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("a"), "going back was a visit like any other");
    resized(&mut ui, &mut app, WIDTH, HEIGHT);
    assert!(the_list(&mut ui, &app).shown);
    assert!(ui.find(Role::Button, "Back").is_none());
}

#[test]
fn escape_in_a_narrow_window_goes_back_to_the_list() {
    let (mut ui, mut app) = opened_in("en", MIN_WIDTH, MIN_HEIGHT);
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    press(&mut ui, Key::Escape, 0);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Tasks, "with nothing open, it stays");
    choose(&mut ui, &mut app, "#1 First");
    press(&mut ui, Key::Escape, 0);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Tasks);
    assert!(the_list(&mut ui, &app).shown);
}

#[test]
fn a_narrow_window_shows_a_sections_list_until_something_in_it_opens() {
    let (mut ui, mut app) = opened_in("en", MIN_WIDTH, MIN_HEIGHT);
    go(&mut ui, &mut app, "Files");
    assert!(the_list(&mut ui, &app).shown);
    assert!(ui.find(Role::Button, "Back").is_none());
    app.go(&mut ui, Route::Files(Some("f".into())));
    pump(&mut ui, &mut app);
    assert!(!the_list(&mut ui, &app).shown);
    assert!(ui.find(Role::Button, "Back").is_some());
}

#[test]
fn the_open_task_is_in_the_windows_title() {
    let (mut ui, mut app) = opened();
    assert_eq!(ui.backend().title, "webb3");
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(ui.backend().title, "#1 First – webb3");
    go(&mut ui, &mut app, "Files");
    assert_eq!(ui.backend().title, "webb3");
}

/// Chooses an option of one of the controls that narrow the list.
fn select(ui: &mut Ui<Headless>, app: &mut App, name: &str, option: &str) -> Vec<Request> {
    ui.frame().unwrap();
    let info = ui.find(Role::Select, name).unwrap_or_else(|| panic!("no {name}"));
    let id = app.task_filters().into_iter().find(|id| info.id == *id).unwrap();
    let at = ui.get(id).unwrap().options().iter().position(|text| plain(text) == option).unwrap_or_else(|| panic!("no {option}"));
    ui.invoke(info.id, Action::Choose(at));
    pump(ui, app)
}
fn filter_field(ui: &mut Ui<Headless>) -> Info {
    ui.frame().unwrap();
    ui.find(Role::TextField, "Filter tasks").unwrap()
}

#[test]
fn each_mode_asks_for_its_own_list() {
    let (mut ui, mut app) = opened();
    let asked = select(&mut ui, &mut app, "Task list", "Agents");
    assert_eq!(asked, vec![Request::Refresh(TaskFilter { mode: Mode::Agents, ..TaskFilter::default() })]);
    assert_eq!(names(&mut ui, &app), ["Loading…"]);
    let agent = task("w", 1, "Webb", "idle", json!({"ext": {"agent": "webb"}}));
    app.news(&mut ui, lists(vec![agent, idle("a", 2, "A task")], vec![]));
    assert_eq!(names(&mut ui, &app), ["Done", "#1 Webb"]);
    let asked = select(&mut ui, &mut app, "Task list", "Archived");
    assert_eq!(asked, vec![Request::Refresh(TaskFilter { mode: Mode::Archived, ..TaskFilter::default() })]);
    app.news(&mut ui, lists(vec![task("x", 3, "Old", "idle", json!({"archived": true}))], vec![]));
    assert_eq!(names(&mut ui, &app), ["Done", "#3 Old"]);
}

#[test]
fn the_machine_filter_offers_each_machine_and_asks_for_its_tasks() {
    let (mut ui, mut app) = opened();
    let machines = vec![machine("m1", "indite", "teal", true), machine("m2", "voyage", "blue", false), json!({"id": "m3", "name": "gone", "vm": {"state": "deleted"}})];
    let on = |id: &str, m: &str, n: i64| task(id, n, id, "idle", json!({"machineId": m}));
    app.news(&mut ui, lists(vec![on("a", "m1", 1), on("b", "m2", 2)], machines.clone()));
    let asked = select(&mut ui, &mut app, "Machine", "voyage (offline)");
    assert_eq!(asked, vec![Request::Refresh(TaskFilter { machine: "m2".into(), ..TaskFilter::default() })]);
    assert_eq!(names(&mut ui, &app), ["Done", "#2 b"], "what's here narrows at once");
    // It stays chosen as the list of machines changes, and goes if the machine does.
    app.news(&mut ui, lists(vec![on("b", "m2", 2)], machines.clone()));
    assert_eq!(plain(&ui.find(Role::Select, "Machine").unwrap().value), "voyage (offline)");
    app.news(&mut ui, lists(vec![on("a", "m1", 1)], vec![machines[0].clone()]));
    assert_eq!(ui.find(Role::Select, "Machine").unwrap().value, "All machines");
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Refresh(TaskFilter::default())]);
}

#[test]
fn the_harness_filter_asks_for_that_harnesss_tasks() {
    let (mut ui, mut app) = opened();
    let row = |id: &str, n: i64, harness: &str| task(id, n, id, "idle", json!({"harness": harness}));
    app.news(&mut ui, lists(vec![row("a", 1, "claude"), row("b", 2, "codex")], vec![]));
    let asked = select(&mut ui, &mut app, "Harness", "Codex");
    assert_eq!(asked, vec![Request::Refresh(TaskFilter { harness: "codex".into(), ..TaskFilter::default() })]);
    assert_eq!(names(&mut ui, &app), ["Done", "#2 b"]);
}

#[test]
fn what_is_typed_narrows_at_once_and_goes_to_the_server_after_a_pause() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "Fix it"), idle("b", 2, "Other")], vec![]));
    let field = filter_field(&mut ui);
    ui.focus(field.id);
    typed(&mut ui, "fi");
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    assert_eq!(names(&mut ui, &app), ["Done", "#1 Fix it"]);
    assert_eq!(wait(&mut ui, &mut app, 150), vec![]);
    typed(&mut ui, "x");
    pump(&mut ui, &mut app);
    assert_eq!(wait(&mut ui, &mut app, 150), vec![], "another key starts the wait again");
    assert_eq!(wait(&mut ui, &mut app, 50), vec![Request::Refresh(TaskFilter { query: "fix".into(), ..TaskFilter::default() })]);
}

#[test]
fn the_filter_finds_tasks_by_number_on_the_server_too() {
    let filter = TaskFilter { query: "#12".into(), machine: "m 1".into(), harness: "pi".into(), mode: Mode::Tasks };
    assert_eq!(sessions_path(&filter), "/api/sessions?archived=false&kind=tasks&limit=200&machine=m%201&harness=pi&q=%2312");
}

#[test]
fn a_refresh_for_a_filter_goes_after_the_one_on_its_way() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, News::Stale);
    assert!(pump(&mut ui, &mut app).contains(&Request::Refresh(TaskFilter::default())));
    let field = filter_field(&mut ui);
    ui.focus(field.id);
    typed(&mut ui, "x");
    pump(&mut ui, &mut app);
    assert_eq!(wait(&mut ui, &mut app, 200), vec![]);
    app.news(&mut ui, lists(vec![], vec![]));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Refresh(TaskFilter { query: "x".into(), ..TaskFilter::default() })]);
    assert_eq!(names(&mut ui, &app), ["Loading…"], "the answer for what was before isn't the answer");
    app.news(&mut ui, lists(vec![], vec![]));
    assert_eq!(names(&mut ui, &app), ["No matching tasks."]);
}

#[test]
fn a_refresh_that_fails_says_so_and_can_be_tried_again() {
    let (mut ui, mut app) = opened();
    assert_eq!(names(&mut ui, &app), ["Loading…"]);
    app.news(&mut ui, News::Stale);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Failed("500 no".into()));
    assert_eq!(names(&mut ui, &app), ["Couldn't load tasks.", "Try again"]);
    assert_eq!(activate(&mut ui, &mut app, "Try again"), vec![Request::Refresh(TaskFilter::default())]);
    assert_eq!(names(&mut ui, &app), ["Loading…"]);
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    assert_eq!(names(&mut ui, &app), ["Done", "#1 First"]);
}

#[test]
fn an_empty_list_says_so_plainly() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![], vec![]));
    assert_eq!(names(&mut ui, &app), ["No tasks."]);
    select(&mut ui, &mut app, "Task list", "Agents");
    app.news(&mut ui, lists(vec![], vec![]));
    assert_eq!(names(&mut ui, &app), ["No agents."]);
    select(&mut ui, &mut app, "Task list", "Archived");
    app.news(&mut ui, lists(vec![], vec![]));
    assert_eq!(names(&mut ui, &app), ["No archived tasks."]);
    select(&mut ui, &mut app, "Task list", "Tasks");
    select(&mut ui, &mut app, "Harness", "Pi");
    // One for the mode, then one for this.
    app.news(&mut ui, lists(vec![], vec![]));
    app.news(&mut ui, lists(vec![], vec![]));
    assert_eq!(names(&mut ui, &app), ["No matching tasks."]);
}

#[test]
fn a_filter_leaves_the_open_task_alone() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First"), idle("b", 2, "Second")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let field = filter_field(&mut ui);
    ui.focus(field.id);
    typed(&mut ui, "second");
    pump(&mut ui, &mut app);
    wait(&mut ui, &mut app, 200);
    // The server's answer doesn't have the open task, whose row it needs.
    app.news(&mut ui, lists(vec![idle("b", 2, "Second")], vec![]));
    assert_eq!(names(&mut ui, &app), ["Done", "#2 Second"]);
    assert_eq!(app.route(), &Route::task("a"));
    assert!(ui.find(Role::Label, "#1 First").is_some(), "its heading");
    assert!(ui.find(Role::TextField, "Message").unwrap().enabled, "and its message box");
    // The filter gone, it's the selected row again.
    let field = filter_field(&mut ui);
    ui.focus(field.id);
    press(&mut ui, Key::Escape, 0);
    pump(&mut ui, &mut app);
    let list = the_list(&mut ui, &app);
    assert!(list.items.iter().any(|item| item.name == "#1 First" && item.state.selected));
}

#[test]
fn ctrl_f_goes_to_the_filter_and_escape_clears_it_then_leaves_it() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    let field = filter_field(&mut ui);
    assert!(!field.focused);
    press(&mut ui, Key::Character('f'), Mods::CTRL);
    pump(&mut ui, &mut app);
    assert!(filter_field(&mut ui).focused);
    typed(&mut ui, "zzz");
    pump(&mut ui, &mut app);
    // It selects what's there, so that typing replaces it.
    press(&mut ui, Key::Character('f'), Mods::CTRL);
    pump(&mut ui, &mut app);
    typed(&mut ui, "fir");
    pump(&mut ui, &mut app);
    assert_eq!(filter_field(&mut ui).value, "fir");
    press(&mut ui, Key::Escape, 0);
    pump(&mut ui, &mut app);
    assert_eq!(filter_field(&mut ui).value, "");
    assert!(filter_field(&mut ui).focused);
    assert_eq!(names(&mut ui, &app), ["Done", "#1 First"]);
    press(&mut ui, Key::Escape, 0);
    pump(&mut ui, &mut app);
    assert!(!filter_field(&mut ui).focused);
    assert!(the_list(&mut ui, &app).focused);
}

#[test]
fn ctrl_f_in_a_narrow_window_calls_up_the_list_over_the_open_task() {
    let (mut ui, mut app) = opened_in("en", MIN_WIDTH, MIN_HEIGHT);
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(!the_list(&mut ui, &app).shown);
    // The conversation has the keyboard's find while the keyboard is in it.
    let sidebar = app.sidebar();
    ui.focus(sidebar);
    press(&mut ui, Key::Character('f'), Mods::CTRL);
    pump(&mut ui, &mut app);
    assert!(the_list(&mut ui, &app).shown);
    assert!(filter_field(&mut ui).focused);
    assert_eq!(app.route(), &Route::task("a"), "it stays open");
    press(&mut ui, Key::Escape, 0);
    pump(&mut ui, &mut app);
    assert!(!the_list(&mut ui, &app).shown);
}

#[test]
fn ctrl_f_in_a_conversation_finds_in_it_and_anywhere_else_goes_to_the_filter() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Message").unwrap().focused);
    press(&mut ui, Key::Character('f'), Mods::CTRL);
    pump(&mut ui, &mut app);
    assert!(!filter_field(&mut ui).focused);
    ui.focus(app.list());
    press(&mut ui, Key::Character('f'), Mods::CTRL);
    pump(&mut ui, &mut app);
    assert!(filter_field(&mut ui).focused);
}

fn old(id: &str, number: i64, title: &str) -> Value {
    task(id, number, title, "idle", json!({"createdAt": number, "lastActivityAt": ago(60 * 24 * 8)}))
}
fn agent_made(id: &str, number: i64, title: &str) -> Value {
    task(id, number, title, "idle", json!({"launchedBy": "someone"}))
}

#[test]
fn older_tasks_and_agent_created_tasks_are_closed_and_say_how_many() {
    let (mut ui, mut app) = opened();
    app.set_clock(clock_now);
    app.news(&mut ui, lists(vec![old("a", 1, "Old"), old("b", 2, "Older"), agent_made("c", 3, "Made")], vec![]));
    assert_eq!(names(&mut ui, &app), ["Older tasks", "Agent-created tasks"]);
    assert_eq!(row(&ui, &app, "Older tasks").trailing, "2");
    assert_eq!(row(&ui, &app, "Agent-created tasks").trailing, "1");
    toggle(&mut ui, &mut app, "Older tasks");
    assert_eq!(names(&mut ui, &app), ["Older tasks", "#2 Older", "#1 Old", "Agent-created tasks"]);
    toggle(&mut ui, &mut app, "Agent-created tasks");
    assert_eq!(names(&mut ui, &app), ["Older tasks", "#2 Older", "#1 Old", "Agent-created tasks", "#3 Made"]);
    toggle(&mut ui, &mut app, "Older tasks");
    assert_eq!(names(&mut ui, &app), ["Older tasks", "Agent-created tasks", "#3 Made"]);
}

#[test]
fn a_closed_group_still_lists_the_open_task() {
    let (mut ui, mut app) = opened();
    app.set_clock(clock_now);
    app.news(&mut ui, lists(vec![old("a", 1, "Old"), old("b", 2, "Older")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(names(&mut ui, &app), ["Older tasks", "#1 Old"]);
}

#[test]
fn a_closed_group_with_news_in_it_has_a_dot() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![agent_made("c", 3, "Made")], vec![]));
    assert_eq!(row(&ui, &app, "Agent-created tasks").mark, None);
    app.news(&mut ui, lists(vec![task("c", 3, "Made", "idle", json!({"launchedBy": "x", "reviewed": false}))], vec![]));
    assert!(matches!(row(&ui, &app, "Agent-created tasks").mark, Some(Mark::Dot(_))));
    toggle(&mut ui, &mut app, "Agent-created tasks");
    assert_eq!(row(&ui, &app, "Agent-created tasks").mark, None, "open, the row has it");
}

#[test]
fn filtering_opens_agent_created_tasks() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![agent_made("c", 3, "Made")], vec![]));
    let field = filter_field(&mut ui);
    ui.focus(field.id);
    typed(&mut ui, "made");
    pump(&mut ui, &mut app);
    assert_eq!(names(&mut ui, &app), ["Agent-created tasks", "#3 Made"]);
    assert_eq!(row(&ui, &app, "Agent-created tasks").kind, RowKind::Heading);
}

fn family() -> Vec<Value> {
    vec![
        task("p", 1, "Parent", "idle", json!({"children": 3})),
        task("r", 2, "Runs", "running", json!({"parentId": "p", "createdAt": 3})),
        task("q", 3, "Past", "idle", json!({"parentId": "p", "createdAt": 1})),
        task("s", 4, "Past too", "idle", json!({"parentId": "p", "createdAt": 2})),
    ]
}

#[test]
fn a_tasks_chevron_shows_what_is_under_it_and_asks_the_server() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![task("p", 1, "Parent", "idle", json!({"children": 2}))], vec![]));
    assert_eq!(names(&mut ui, &app), ["Done", "#1 Parent"]);
    assert_eq!(row(&ui, &app, "#1 Parent").kind, RowKind::Disclosure { open: false, chevron_only: true });
    assert_eq!(toggle(&mut ui, &mut app, "#1 Parent"), vec![Request::Api(Api::Children("p".into()))]);
    assert_eq!(names(&mut ui, &app), ["Done", "#1 Parent", "Loading…"]);
    assert_eq!(row(&ui, &app, "Loading…").depth, 1);
    let children = vec![parsed(&family()[1]), parsed(&family()[2]), parsed(&family()[3])];
    app.news(&mut ui, News::Answer(Answer::Children { parent: "p".into(), sessions: children }));
    assert_eq!(names(&mut ui, &app), ["Working", "#1 Parent", "#2 Runs", "Completed"]);
    assert_eq!(row(&ui, &app, "#2 Runs").depth, 1);
    assert_eq!(row(&ui, &app, "Completed").depth, 1);
    assert_eq!(row(&ui, &app, "Completed").trailing, "2");
    toggle(&mut ui, &mut app, "Completed");
    assert_eq!(names(&mut ui, &app), ["Working", "#1 Parent", "#2 Runs", "Completed", "#3 Past", "#4 Past too"]);
    toggle(&mut ui, &mut app, "Completed");
    assert_eq!(names(&mut ui, &app), ["Working", "#1 Parent", "#2 Runs", "Completed"]);
    // Closed by hand, it stays closed, however the task under it is.
    assert_eq!(toggle(&mut ui, &mut app, "#1 Parent"), vec![]);
    assert_eq!(names(&mut ui, &app), ["Working", "#1 Parent"]);
    app.news(&mut ui, live(task("r", 2, "Runs", "awaitingInput", json!({"parentId": "p", "createdAt": 3}))));
    assert_eq!(names(&mut ui, &app), ["Needs you", "#1 Parent"]);
}

#[test]
fn choosing_a_row_with_a_chevron_opens_the_task_and_leaves_what_is_under_it() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![task("p", 1, "Parent", "idle", json!({"children": 2}))], vec![]));
    let requests = choose(&mut ui, &mut app, "#1 Parent");
    assert!(requests.contains(&Request::Open("p".into())), "{requests:?}");
    assert_eq!(app.route(), &Route::task("p"));
    assert_eq!(names(&mut ui, &app), ["Done", "#1 Parent"]);
}

#[test]
fn a_task_that_fails_to_load_its_children_says_so_and_stops_asking() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![task("p", 1, "Parent", "idle", json!({"children": 2}))], vec![]));
    toggle(&mut ui, &mut app, "#1 Parent");
    app.news(&mut ui, News::ApiFailed { call: Api::Children("p".into()), status: Some(500), why: "no".into() });
    assert!(ui.find(Role::Label, "Couldn't load subagents. no").is_some());
    app.news(&mut ui, live(task("p", 1, "Parent", "idle", json!({"children": 2}))));
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    assert_eq!(names(&mut ui, &app), ["Done", "#1 Parent"], "and it isn't still loading");
}

#[test]
fn opening_a_task_opens_what_it_is_under() {
    let (mut ui, mut app) = opened();
    let rows = vec![task("p", 1, "Parent", "idle", json!({})), task("a", 2, "Middle", "idle", json!({"parentId": "p"})), task("b", 3, "Deep", "idle", json!({"parentId": "a"}))];
    app.news(&mut ui, lists(rows, vec![]));
    assert_eq!(names(&mut ui, &app), ["Done", "#1 Parent"]);
    app.open_task(&mut ui, "b");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Api(Api::Children("a".into()))), "{requests:?}");
    assert!(requests.contains(&Request::Api(Api::Children("p".into()))), "{requests:?}");
    assert_eq!(names(&mut ui, &app), ["Done", "#1 Parent", "#2 Middle", "#3 Deep"]);
    let selected: Vec<String> = the_list(&mut ui, &app).items.into_iter().filter(|item| item.state.selected).map(|item| item.name).collect();
    assert_eq!(selected, ["#3 Deep"]);
}

#[test]
fn an_ancestor_nobody_has_heard_of_is_asked_for() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![task("b", 3, "Deep", "idle", json!({"parentId": "a"}))], vec![]));
    app.open_task(&mut ui, "b");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Api(Api::Session("a".into()))), "{requests:?}");
    assert!(requests.contains(&Request::Api(Api::Children("a".into()))), "{requests:?}");
    app.news(&mut ui, News::Answer(Answer::Session(parsed(&task("a", 2, "Middle", "idle", json!({}))))));
    pump(&mut ui, &mut app);
    assert_eq!(names(&mut ui, &app), ["Done", "#2 Middle", "#3 Deep"]);
}

#[test]
fn a_task_only_a_link_knows_opens_what_it_is_under_once_it_is_known() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "Parent")], vec![]));
    app.go(&mut ui, Route::task("b"));
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::Api(Api::Session("b".into()))), "{requests:?}");
    app.news(&mut ui, News::Answer(Answer::Session(parsed(&task("b", 2, "Child", "idle", json!({"parentId": "a"}))))));
    assert!(pump(&mut ui, &mut app).contains(&Request::Api(Api::Children("a".into()))));
    assert_eq!(names(&mut ui, &app), ["Done", "#1 Parent", "#2 Child"]);
}

fn detail_of(ui: &Ui<Headless>, app: &App, title: &str) -> String {
    plain(&row(ui, app, title).detail[0].text)
}

#[test]
fn a_row_says_where_it_runs_and_what_it_is_doing_in_color() {
    let (mut ui, mut app) = opened();
    app.set_clock(clock_now);
    let machines = vec![machine("m1", "fresh name", "teal", true)];
    let row_value = task("a", 1, "First", "running", json!({"machineId": "m1", "machineName": "old name", "project": "dross", "activity": "thinking", "lastActivityAt": ago(5)}));
    app.news(&mut ui, lists(vec![row_value], machines));
    assert_eq!(detail_of(&ui, &app, "#1 First"), "dross · fresh name · Claude · Thinking");
    let line = &row(&ui, &app, "#1 First").detail[0];
    let spoken = |span: &oscar_text::Span| line.text[span.range.clone()].to_string();
    let colors: Vec<(String, Option<u32>)> = line.spans.iter().map(|span| (spoken(span), span.color)).collect();
    let paper = ui.theme().paper;
    let green = Some(readable_on(0x15803d, paper));
    assert_eq!(colors, [("fresh name".to_string(), Some(0x0f766e)), ("Thinking".to_string(), green)]);
    assert_eq!(plain(&row(&ui, &app, "#1 First").trailing), "5m");
}

#[test]
fn a_machines_color_is_made_readable_and_a_row_with_no_machine_says_less() {
    let (mut ui, mut app) = opened();
    let machines = vec![machine("m1", "pale", "#fff8d0", true)];
    let rows = vec![task("a", 1, "First", "idle", json!({"machineId": "m1"})), task("b", 2, "Second", "idle", json!({"machineName": null, "project": "", "harness": null}))];
    app.news(&mut ui, lists(rows, machines));
    let line = &row(&ui, &app, "#1 First").detail[0];
    let color = line.spans[0].color.unwrap();
    assert_ne!(color, 0xfff8d0);
    assert!(((color >> 16) & 0xff) < 0x90, "{color:06x}");
    assert_eq!(detail_of(&ui, &app, "#2 Second"), "");
}

#[test]
fn a_row_with_tasks_under_it_says_how_many() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![task("p", 1, "Parent", "idle", json!({"children": 2}))], vec![]));
    assert!(detail_of(&ui, &app, "#1 Parent").ends_with("2 subagents"), "{}", detail_of(&ui, &app, "#1 Parent"));
}

#[test]
fn a_rows_tooltip_has_its_folder_and_when_in_utc() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![task("a", 1, "First", "idle", json!({"cwd": "/src/x", "lastActivityAt": 86_400_000 + 3_600_000}))], vec![]));
    assert_eq!(row(&ui, &app, "#1 First").tooltip, "/src/x · 1970-01-02 01:00 UTC");
}

#[test]
fn a_mark_says_what_matters_most_about_a_task() {
    let (mut ui, mut app) = opened();
    let rows = vec![
        task("a", 1, "Asks", "awaitingInput", json!({"reviewed": false})),
        task("b", 2, "Runs", "running", json!({})),
        task("c", 3, "Failed", "error", json!({})),
        task("d", 4, "New", "idle", json!({"reviewed": false})),
        task("e", 5, "Read", "idle", json!({})),
    ];
    app.news(&mut ui, lists(rows, vec![]));
    assert_eq!(row(&ui, &app, "#1 Asks").mark, Some(Mark::Dot(0xa16207)));
    assert_eq!(row(&ui, &app, "#2 Runs").mark, Some(Mark::Dot(0x15803d)));
    assert_eq!(row(&ui, &app, "#3 Failed").mark, Some(Mark::Dot(0xb91c1c)));
    assert_eq!(row(&ui, &app, "#4 New").mark, Some(Mark::Dot(0x1d4ed8)));
    assert_eq!(row(&ui, &app, "#5 Read").mark, Some(Mark::NoDot), "it lines up with the rest");
}

/// The other mouse button on a row, and then a line of the menu that opens.
fn menu_on(ui: &mut Ui<Headless>, app: &mut App, title: &str) -> Vec<String> {
    let list = the_list(ui, app);
    let at = list.items[row_index(ui, app, title)].rect;
    ui.input(Input::SecondaryPress { x: at.x + 40, y: at.y + 8 });
    pump(ui, app);
    let menu = ui.describe().into_iter().find(|info| info.role == Role::Menu).expect("a menu");
    menu.items.into_iter().map(|item| item.name).collect()
}
fn menu_choose(ui: &mut Ui<Headless>, app: &mut App, line: &str) -> Vec<Request> {
    let menu = ui.describe().into_iter().find(|info| info.role == Role::Menu).expect("a menu");
    let at = menu.items.iter().position(|item| item.name == line).unwrap_or_else(|| panic!("no {line}"));
    let place = menu.items[at].rect;
    ui.input(Input::Pointer { x: place.x + 4, y: place.y + 2, down: true });
    ui.input(Input::Pointer { x: place.x + 4, y: place.y + 2, down: false });
    pump(ui, app)
}

#[test]
fn a_rows_menu_copies_its_link() {
    let (mut ui, mut app) = opened();
    app.set_origin("https://webb3.example:8789".into());
    app.news(&mut ui, lists(vec![idle("a:1", 1, "First")], vec![]));
    assert_eq!(menu_on(&mut ui, &mut app, "#1 First"), ["Copy link", "Archive"]);
    menu_choose(&mut ui, &mut app, "Copy link");
    assert_eq!(ui.clipboard(), "https://webb3.example:8789#/s/a%3A1");
    assert!(ui.find(Role::Label, "Link copied.").is_some());
}

#[test]
fn the_menu_key_opens_the_selected_rows_menu() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    press(&mut ui, Key::Menu, 0);
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(!ui.describe().iter().any(|info| info.role == Role::Menu), "with no row selected, there's nothing to ask about");
    choose(&mut ui, &mut app, "#1 First");
    press(&mut ui, Key::Menu, 0);
    pump(&mut ui, &mut app);
    let menu = ui.describe().into_iter().find(|info| info.role == Role::Menu).expect("a menu");
    assert_eq!(menu.items[0].name, "Copy link");
    press(&mut ui, Key::Escape, 0);
    press(&mut ui, Key::Function(10), Mods::SHIFT);
    pump(&mut ui, &mut app);
    assert!(ui.describe().iter().any(|info| info.role == Role::Menu), "as Shift+F10 does");
}

#[test]
fn a_rows_menu_shows_and_hides_what_is_under_it() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![task("p", 1, "Parent", "idle", json!({"children": 2}))], vec![]));
    assert_eq!(menu_on(&mut ui, &mut app, "#1 Parent"), ["Copy link", "Show subagents", "Archive"]);
    assert_eq!(menu_choose(&mut ui, &mut app, "Show subagents"), vec![Request::Api(Api::Children("p".into()))]);
    assert_eq!(menu_on(&mut ui, &mut app, "#1 Parent"), ["Copy link", "Hide subagents", "Archive"]);
    menu_choose(&mut ui, &mut app, "Hide subagents");
    assert_eq!(row(&ui, &app, "#1 Parent").kind, RowKind::Disclosure { open: false, chevron_only: true });
}

#[test]
fn archiving_takes_a_task_out_of_the_list_and_unarchiving_brings_it_back() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    menu_on(&mut ui, &mut app, "#1 First");
    let asked = menu_choose(&mut ui, &mut app, "Archive");
    assert_eq!(asked, vec![Request::Api(Api::Archive { session: "a".into(), archived: true })]);
    let archived = task("a", 1, "First", "idle", json!({"archived": true}));
    app.news(&mut ui, News::Answer(Answer::Session(parsed(&archived))));
    assert_eq!(names(&mut ui, &app), ["No tasks."]);
    select(&mut ui, &mut app, "Task list", "Archived");
    app.news(&mut ui, lists(vec![archived], vec![]));
    assert_eq!(menu_on(&mut ui, &mut app, "#1 First"), ["Copy link", "Unarchive"]);
    let asked = menu_choose(&mut ui, &mut app, "Unarchive");
    assert_eq!(asked, vec![Request::Api(Api::Archive { session: "a".into(), archived: false })]);
}

#[test]
fn archiving_that_fails_says_so() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, News::ApiFailed { call: Api::Archive { session: "a".into(), archived: true }, status: Some(500), why: "no".into() });
    assert!(ui.find(Role::Label, "Couldn't archive the task. no").is_some());
    app.news(&mut ui, News::ApiFailed { call: Api::Archive { session: "a".into(), archived: false }, status: Some(500), why: "no".into() });
    assert!(ui.find(Role::Label, "Couldn't unarchive the task. no").is_some());
}

/// A window with a task on a VM of its own, whose menu has been asked to archive it.
fn asked_about_vm() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    let vm = json!({"id": "v", "name": "vm", "connected": true, "vm": {"state": "ready"}});
    app.news(&mut ui, lists(vec![task("a", 1, "First", "idle", json!({"machineId": "v"}))], vec![vm]));
    menu_on(&mut ui, &mut app, "#1 First");
    assert_eq!(menu_choose(&mut ui, &mut app, "Archive"), vec![], "not yet");
    (ui, app)
}

#[test]
fn archiving_a_task_on_a_vm_asks_first() {
    let (mut ui, mut app) = asked_about_vm();
    let window = ui.dialog_window().expect("it asks");
    assert!(window.find(Role::Label, "Archiving this task deletes its VM.").is_some());
    let button = window.find(Role::Button, "Archive").unwrap();
    window.invoke(button.id, Action::Activate);
    let asked = pump(&mut ui, &mut app);
    assert_eq!(asked, vec![Request::Api(Api::Archive { session: "a".into(), archived: true })]);
    assert!(ui.dialog_window().is_none());
}

#[test]
fn saying_no_to_archiving_a_vm_leaves_it() {
    let (mut ui, mut app) = asked_about_vm();
    let window = ui.dialog_window().expect("it asks");
    let button = window.find(Role::Button, "Cancel").unwrap();
    window.invoke(button.id, Action::Activate);
    assert_eq!(pump(&mut ui, &mut app), vec![]);
}

fn many(count: usize, start: i64) -> Vec<Value> {
    (0..count).map(|n| {
        let number = start - n as i64;
        task(&format!("t{number}"), number, &format!("Task {number}"), "idle", json!({"createdAt": number}))
    }).collect()
}

#[test]
fn a_full_page_offers_more_and_more_comes_after_the_oldest() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(many(LIST_LIMIT, 1000), vec![]));
    assert_eq!(names(&mut ui, &app).last().unwrap(), "Show more");
    let oldest = 1000 - LIST_LIMIT as i64 + 1;
    let asked = activate(&mut ui, &mut app, "Show more");
    assert_eq!(asked, vec![Request::Api(Api::SessionsBefore { filter: TaskFilter::default(), before: oldest })]);
    assert_eq!(names(&mut ui, &app).last().unwrap(), "Loading…");
    let page: Vec<Session> = many(10, oldest - 1).iter().map(parsed).collect();
    app.news(&mut ui, News::Answer(Answer::MoreSessions(page)));
    let shown = names(&mut ui, &app);
    assert_eq!(shown.last().unwrap(), &format!("#{} Task {}", oldest - 10, oldest - 10), "and no more to show");
    assert_eq!(shown.len(), 1 + LIST_LIMIT + 10);
    // A refresh keeps it, and knows there's no more.
    app.news(&mut ui, lists(many(LIST_LIMIT, 1000), vec![]));
    assert_eq!(names(&mut ui, &app).len(), 1 + LIST_LIMIT + 10);
}

#[test]
fn more_goes_on_from_where_it_got_to_after_a_refresh() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(many(LIST_LIMIT, 1000), vec![]));
    activate(&mut ui, &mut app, "Show more");
    let page: Vec<Session> = many(LIST_LIMIT, 800).iter().map(parsed).collect();
    app.news(&mut ui, News::Answer(Answer::MoreSessions(page)));
    app.news(&mut ui, lists(many(LIST_LIMIT, 1000), vec![]));
    let asked = activate(&mut ui, &mut app, "Show more");
    assert_eq!(asked, vec![Request::Api(Api::SessionsBefore { filter: TaskFilter::default(), before: 601 })]);
}

#[test]
fn a_page_for_another_filter_is_not_added() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(many(LIST_LIMIT, 1000), vec![]));
    activate(&mut ui, &mut app, "Show more");
    select(&mut ui, &mut app, "Harness", "Pi");
    let page: Vec<Session> = many(1, 5).iter().map(parsed).collect();
    app.news(&mut ui, News::Answer(Answer::MoreSessions(page)));
    assert!(!names(&mut ui, &app).iter().any(|name| name.starts_with("#5 ")));
}

#[test]
fn more_that_fails_can_be_asked_for_again() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(many(LIST_LIMIT, 1000), vec![]));
    activate(&mut ui, &mut app, "Show more");
    let call = Api::SessionsBefore { filter: TaskFilter::default(), before: 801 };
    app.news(&mut ui, News::ApiFailed { call, status: None, why: "no".into() });
    assert!(ui.find(Role::Label, "Couldn't load more tasks. no").is_some());
    assert_eq!(names(&mut ui, &app).last().unwrap(), "Show more");
}

#[test]
fn a_short_page_has_nothing_more_to_show() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(many(LIST_LIMIT - 1, 1000), vec![]));
    assert_ne!(names(&mut ui, &app).last().unwrap(), "Show more");
}

#[test]
fn the_selected_row_stays_selected_across_a_refresh() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First"), idle("b", 2, "Second")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let moved = task("a", 1, "First", "running", json!({}));
    app.news(&mut ui, lists(vec![moved, idle("b", 2, "Second")], vec![]));
    let list = the_list(&mut ui, &app);
    let selected: Vec<&str> = list.items.iter().filter(|item| item.state.selected).map(|item| item.name.as_str()).collect();
    assert_eq!(selected, ["#1 First"]);
}

#[test]
fn what_is_at_the_top_of_the_list_stays_there_as_rows_move() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(many(100, 100), vec![]));
    let list = app.list();
    ui.update(list, |list, cx| list.ensure_visible(cx, "s:t50"));
    pump(&mut ui, &mut app);
    let place = |ui: &mut Ui<Headless>, app: &App, title: &str| {
        let at = names(ui, app).iter().position(|name| name == title).unwrap();
        the_list(ui, app).items[at].rect.y
    };
    let before = place(&mut ui, &app, "#50 Task 50");
    assert!(before > 0 && before < HEIGHT as i32);
    // Above where the list is looking, a task starts working, which moves everything.
    app.news(&mut ui, live(task("t99", 99, "Task 99", "running", json!({"createdAt": 99}))));
    pump(&mut ui, &mut app);
    assert_eq!(place(&mut ui, &app, "#50 Task 50"), before);
}

#[test]
fn each_mode_keeps_its_place_in_its_list() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(many(100, 100), vec![]));
    ui.update(app.list(), |list, cx| list.ensure_visible(cx, "s:t10"));
    pump(&mut ui, &mut app);
    let top = |ui: &mut Ui<Headless>, app: &App| ui.get(app.list()).unwrap().visible_keys().first().map(|key| key.to_string());
    let was = top(&mut ui, &app);
    assert_ne!(was.as_deref(), Some("heading Done"));
    select(&mut ui, &mut app, "Task list", "Archived");
    app.news(&mut ui, lists(vec![task("x", 3, "Old", "idle", json!({"archived": true}))], vec![]));
    pump(&mut ui, &mut app);
    select(&mut ui, &mut app, "Task list", "Tasks");
    app.news(&mut ui, lists(many(100, 100), vec![]));
    pump(&mut ui, &mut app);
    assert_eq!(top(&mut ui, &app), was);
}

#[test]
fn each_section_keeps_its_place_in_its_list() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(many(100, 100), vec![]));
    ui.update(app.list(), |list, cx| list.ensure_visible(cx, "s:t10"));
    pump(&mut ui, &mut app);
    let top = |ui: &Ui<Headless>, app: &App| ui.get(app.list()).unwrap().visible_keys().first().map(|key| key.to_string());
    let was = top(&ui, &app);
    go(&mut ui, &mut app, "Inbox");
    go(&mut ui, &mut app, "Tasks");
    assert_eq!(top(&ui, &app), was);
}

#[test]
fn j_and_k_go_through_the_rows_and_stop_at_the_ends() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![task("a", 3, "Asks", "awaitingInput", json!({})), idle("b", 2, "Second"), idle("c", 1, "Third")], vec![]));
    typed(&mut ui, "j");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("a"), "starting at the first row, and past the heading");
    assert!(the_list(&mut ui, &app).focused, "so that the next one isn't typed");
    typed(&mut ui, "j");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("b"), "past the next heading");
    typed(&mut ui, "j");
    pump(&mut ui, &mut app);
    typed(&mut ui, "j");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("c"), "stopping at the end");
    typed(&mut ui, "k");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("b"));
    typed(&mut ui, "k");
    typed(&mut ui, "k");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("a"), "and at the start");
}

#[test]
fn the_mouses_back_and_forward_buttons_go_back_and_forward() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "Inbox");
    go(&mut ui, &mut app, "Files");
    press(&mut ui, Key::Back, 0);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Inbox(None));
    press(&mut ui, Key::Forward, 0);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Files(None));
}

#[test]
fn j_and_k_are_only_letters_in_a_text_field() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    let field = filter_field(&mut ui);
    ui.focus(field.id);
    typed(&mut ui, "jk");
    pump(&mut ui, &mut app);
    assert_eq!(filter_field(&mut ui).value, "jk");
    assert_eq!(app.route(), &Route::Tasks);
}

#[test]
fn arrow_keys_keep_the_keyboard_in_the_list() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 2, "First"), idle("b", 1, "Second")], vec![]));
    ui.focus(app.list());
    press(&mut ui, Key::Down, 0);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("a"));
    press(&mut ui, Key::Down, 0);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("b"));
    assert!(the_list(&mut ui, &app).focused);
}

#[test]
fn enter_on_a_row_goes_on_to_its_message_box() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    ui.focus(app.list());
    press(&mut ui, Key::Down, 0);
    pump(&mut ui, &mut app);
    assert!(the_list(&mut ui, &app).focused);
    press(&mut ui, Key::Enter, 0);
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Message").unwrap().focused);
}

#[test]
fn arrow_keys_go_through_the_sections_and_keep_the_keyboard() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let sidebar = app.sidebar();
    ui.focus(sidebar);
    press(&mut ui, Key::Up, 0);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Scouts(None));
    press(&mut ui, Key::Down, 0);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("a"), "the place it left");
    press(&mut ui, Key::Down, 0);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Files(None));
    let focused = ui.describe().into_iter().find(|info| info.focused).unwrap();
    assert_eq!(focused.role, Role::Navigation);
}

#[test]
fn a_click_on_a_row_goes_on_to_its_message_box() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    choose(&mut ui, &mut app, "#1 First");
    ui.frame().unwrap();
    assert!(ui.find(Role::TextField, "Message").unwrap().focused);
}

#[test]
fn what_arrives_together_shows_together() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First"), idle("b", 2, "Second")], vec![]));
    pump(&mut ui, &mut app);
    app.hear(&mut ui, live(task("a", 1, "First", "running", json!({}))));
    app.hear(&mut ui, live(task("b", 2, "Second", "running", json!({}))));
    assert_eq!(names(&mut ui, &app), ["Done", "#2 Second", "#1 First"], "not yet");
    wait(&mut ui, &mut app, 100);
    app.heard(&mut ui);
    assert_eq!(names(&mut ui, &app), ["Working", "#2 Second", "#1 First"]);
}

#[test]
fn a_busy_stream_shows_at_most_ten_times_a_second() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First"), idle("b", 2, "Second")], vec![]));
    wait(&mut ui, &mut app, 100);
    // After a quiet spell, at once.
    app.hear(&mut ui, live(task("a", 1, "First", "running", json!({}))));
    app.heard(&mut ui);
    assert_eq!(names(&mut ui, &app), ["Working", "#1 First", "Done", "#2 Second"]);
    // Then not until its turn, which comes by itself.
    app.hear(&mut ui, live(task("b", 2, "Second", "running", json!({}))));
    app.heard(&mut ui);
    assert_eq!(names(&mut ui, &app), ["Working", "#1 First", "Done", "#2 Second"]);
    wait(&mut ui, &mut app, 99);
    assert_eq!(names(&mut ui, &app), ["Working", "#1 First", "Done", "#2 Second"]);
    wait(&mut ui, &mut app, 1);
    assert_eq!(names(&mut ui, &app), ["Working", "#2 Second", "#1 First"]);
}

#[test]
fn what_the_user_does_shows_at_once_however_busy_the_stream() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First"), idle("b", 2, "Second")], vec![]));
    app.hear(&mut ui, live(task("a", 1, "First", "running", json!({}))));
    app.heard(&mut ui);
    let field = filter_field(&mut ui);
    ui.focus(field.id);
    typed(&mut ui, "sec");
    pump(&mut ui, &mut app);
    assert_eq!(names(&mut ui, &app), ["Done", "#2 Second"]);
}

#[test]
fn news_that_changes_no_row_draws_nothing() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    pump(&mut ui, &mut app);
    assert!(ui.is_clean());
    let hidden = task("x", 9, "Somebody's subagent", "running", json!({"parentId": "elsewhere"}));
    app.news(&mut ui, live(hidden));
    assert!(ui.is_clean());
}

#[test]
fn news_of_another_task_leaves_the_open_one_as_it_is() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![idle("a", 1, "First")], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(ui.is_clean());
    let hidden = task("x", 9, "Somebody's subagent", "running", json!({"parentId": "elsewhere"}));
    app.news(&mut ui, live(hidden));
    assert!(ui.is_clean());
}

#[test]
fn a_long_tree_comes_to_its_rows_and_only_shapes_what_shows() {
    let (mut ui, mut app) = opened();
    let rows = vec![task("p", 1, "Parent", "idle", json!({"children": 600}))];
    let children: Vec<Value> = (0..600).map(|n| {
        let state = if n % 3 == 0 { "running" } else { "idle" };
        task(&format!("c{n}"), n + 2, &format!("Child {n}"), state, json!({"parentId": "p", "createdAt": n}))
    }).collect();
    app.news(&mut ui, lists(rows, vec![]));
    toggle(&mut ui, &mut app, "#1 Parent");
    app.news(&mut ui, News::Answer(Answer::Children { parent: "p".into(), sessions: children.iter().map(parsed).collect() }));
    // The heading, the parent, 200 running and "Completed".
    assert_eq!(names(&mut ui, &app).len(), 1 + 202);
    let list = ui.get(app.list()).unwrap();
    assert!(list.shaped() < 40, "{}", list.shaped());
}

#[test]
fn ages_come_up_to_date_by_themselves() {
    use std::sync::atomic::{AtomicI64, Ordering};
    static NOW: AtomicI64 = AtomicI64::new(1_794_000_000_000);
    let (mut ui, mut app) = opened();
    app.set_clock(|| NOW.load(Ordering::Relaxed));
    let at = NOW.load(Ordering::Relaxed) - 120_000;
    app.news(&mut ui, lists(vec![task("a", 1, "First", "idle", json!({"lastActivityAt": at}))], vec![]));
    assert_eq!(plain(&row(&ui, &app, "#1 First").trailing), "2m");
    NOW.fetch_add(120_000, Ordering::Relaxed);
    wait(&mut ui, &mut app, 31_000);
    assert_eq!(plain(&row(&ui, &app, "#1 First").trailing), "4m");
}
