//! Settings, driven as the user would through semantics, with the server's answers made up. PARITY.md section 4.
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{Action, Event, Headless, Info, Input, Key, Mods, Role, Scale, Ui, UiOptions};
use oscar_webb3::{
    App, Disk, HEIGHT, MIN_HEIGHT, MIN_WIDTH, News, Request, ServerList, Store, WIDTH,
    api::{AuthKeys, CallSettings, DeviceList, InboxItem, Item, Machine, MachineRequest, McpInfo, NotifySettings, Page, Permission, Session, WebbDisplay},
    endpoints::{Answer, Api},
    route::Route,
    servers::{Address, AddressError, Server, key_is_whole, origin_of, parse_address},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

const ORIGIN: &str = "https://webb3.example";
/// Well after every time in the fixtures.
const NOW: i64 = 1_800_000_000_000;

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
fn random() -> [u8; 16] {
    [7; 16]
}
fn clock() -> i64 {
    NOW
}
fn opened_in(locale: &str, origin: &str) -> (Ui<Headless>, App) {
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: Scale::ONE, text: text(), intl: Intl::new(&[locale]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let mut app = App::build(&mut ui, random);
    app.set_clock(clock);
    app.set_origin(origin.to_string());
    ui.frame().unwrap();
    (ui, app)
}
fn opened() -> (Ui<Headless>, App) {
    opened_in("en", ORIGIN)
}
/// Takes every event the window has, and says what it asked of the server.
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
fn go(ui: &mut Ui<Headless>, app: &mut App, hash: &str) -> Vec<Request> {
    app.go(ui, Route::parse(hash));
    pump(ui, app)
}
fn hear(ui: &mut Ui<Headless>, app: &mut App, news: News) -> Vec<Request> {
    app.news(ui, news);
    pump(ui, app)
}
fn failed(call: Api, status: Option<u16>, why: &str) -> News {
    News::ApiFailed { call, status, why: why.to_string() }
}
fn api(request: &Api) -> Request {
    Request::Api(request.clone())
}
/// Without what keeps a value's direction apart from the words around it.
fn plain(text: &str) -> String {
    text.chars().filter(|c| !matches!(c, '\u{2068}' | '\u{2069}')).collect()
}
/// What's on show, as this role and name.
fn shown(ui: &mut Ui<Headless>, role: Role, name: &str) -> Option<Info> {
    ui.describe().into_iter().find(|info| info.role == role && info.shown && plain(&info.name) == name)
}
fn says(ui: &mut Ui<Headless>, name: &str) -> bool {
    ui.frame().unwrap();
    shown(ui, Role::Label, name).is_some()
}
fn control(ui: &mut Ui<Headless>, role: Role, name: &str) -> Info {
    ui.frame().unwrap();
    shown(ui, role, name).unwrap_or_else(|| panic!("no {role:?} {name:?} in\n{}", ui.summary()))
}
fn click(ui: &mut Ui<Headless>, name: &str) {
    let button = control(ui, Role::Button, name);
    assert!(button.enabled, "{name} is disabled");
    ui.invoke(button.id, Action::Activate);
}
fn toggle(ui: &mut Ui<Headless>, name: &str) {
    let check = control(ui, Role::Checkbox, name);
    assert!(check.enabled, "{name} is disabled");
    ui.invoke(check.id, Action::Activate);
}
fn checked(ui: &mut Ui<Headless>, name: &str) -> bool {
    control(ui, Role::Checkbox, name).state.checked
}
fn enabled(ui: &mut Ui<Headless>, role: Role, name: &str) -> bool {
    control(ui, role, name).enabled
}
fn choose(ui: &mut Ui<Headless>, name: &str, row: usize) {
    let select = control(ui, Role::Select, name);
    ui.invoke(select.id, Action::Choose(row));
}
fn choice(ui: &mut Ui<Headless>, name: &str) -> String {
    control(ui, Role::Select, name).value
}
fn fill(ui: &mut Ui<Headless>, name: &str, text: &str) {
    let field = control(ui, Role::TextField, name);
    ui.focus(field.id);
    ui.invoke(field.id, Action::SetValue(text.to_string()));
}
fn field_text(ui: &mut Ui<Headless>, name: &str) -> String {
    control(ui, Role::TextField, name).value
}
/// Presses a key. Every test's keys come through here, as how they're sent is about to change.
fn press(ui: &mut Ui<Headless>, key: Key) {
    ui.input(Input::press(key, Mods::default()));
}
/// Uses a button of the alert or dialog on show.
fn answer_dialog(ui: &mut Ui<Headless>, name: &str) {
    ui.frame().unwrap();
    let window = ui.dialog_window().expect("a dialog");
    let info = window.describe().into_iter().find(|info| info.role == Role::Button && plain(&info.name) == name);
    let info = info.unwrap_or_else(|| panic!("no {name} in\n{}", window.summary()));
    window.invoke(info.id, Action::Activate);
}
fn focused(ui: &mut Ui<Headless>) -> Option<String> {
    ui.frame().unwrap();
    ui.describe().into_iter().find(|info| info.focused).map(|info| plain(&info.name))
}

/// Which row of a time's select says this, with no other time among them.
fn time_row(option: &str) -> usize {
    let times: Vec<String> = std::iter::once(String::from("Off")).chain((0..48).map(|half| format!("{:02}:{:02}", half / 2, half % 2 * 30))).collect();
    times.iter().position(|time| time == option).unwrap()
}

// What the server says.
fn display(value: Value) -> WebbDisplay {
    WebbDisplay::parse(&value)
}
fn machine(id: &str, name: &str, extra: Value) -> Value {
    let mut value = json!({"id": id, "name": name, "connected": true, "color": "blue", "os": "linux", "daemonVersion": "1.4",
                           "harnesses": {"claude": "2.1", "codex": "1.0"}});
    for (key, field) in extra.as_object().unwrap() {
        value[key] = field.clone();
    }
    value
}
fn machines(ui: &mut Ui<Headless>, app: &mut App, list: Vec<Value>) -> Vec<Request> {
    hear(ui, app, News::Lists {
        sessions: Vec::<Session>::new(),
        inbox: Vec::<InboxItem>::new(),
        permissions: Vec::<Permission>::new(),
        machines: list.iter().filter_map(Machine::parse).collect(),
    })
}
fn request(code: &str, name: &str, state: &str) -> MachineRequest {
    MachineRequest::parse(&json!({"code": code, "name": name, "os": "linux", "arch": "x86_64", "state": state, "replaces": false})).unwrap()
}
fn notify(value: Value) -> NotifySettings {
    NotifySettings::parse(&value)
}
fn devices(value: Value) -> DeviceList {
    DeviceList::parse(&value)
}
fn one_device() -> DeviceList {
    devices(json!({"sending": true, "devices": [{"id": "d1", "name": "Tom's iPhone", "platform": "ios", "alerts": true, "calls": true, "lastSeenAt": NOW - 300_000}]}))
}
fn calls(value: Value) -> CallSettings {
    CallSettings::parse(&value)
}
fn fast_calls() -> CallSettings {
    calls(json!({"answerer": "fast", "model": "gpt-5", "effort": "low", "fastMode": false, "calls": true, "efforts": ["low", "medium", "high"]}))
}
fn mcp(grants: Value) -> McpInfo {
    McpInfo::parse(&json!({"mcpUrl": "https://webb3.example/mcp", "public": true, "instructions": "Use webb3.", "grants": grants}))
}
fn keys(codex: Value) -> AuthKeys {
    let off = json!({"configured": false, "fallbackAvailable": false});
    AuthKeys::parse(&json!({"ownerId": "owner-1", "storageAvailable": true, "codex": codex, "claude": off, "github": off})).unwrap()
}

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

/// Each page with what the server might say, in each pseudo-locale, to look at: `target/webb3-shots`.
#[test]
fn pictures_of_each_page() {
    for locale in ["en", "en-XA", "ar-XB"] {
        let (mut ui, mut app) = opened_in(locale, ORIGIN);
        let ui = &mut ui;
        let app = &mut app;
        machines(ui, app, vec![
            machine("m1", "pinkerton", json!({})),
            machine("m2", "voyage", json!({"connected": false, "lastSeenAt": NOW - 300_000, "color": "green", "defaultHidden": false})),
            machine("m3", "task-vm-7", json!({"connected": false, "color": "#336699", "harnesses": {}, "vm": {"state": "starting", "error": "No room on the host."}})),
        ]);
        go(ui, app, "#/machines");
        hear(ui, app, News::Answer(Answer::MachineRequests(vec![request("ABC", "indite", "pending")])));
        write_png(ui, &format!("machines-{locale}"));

        go(ui, app, "#/add/ABC");
        hear(ui, app, News::Answer(Answer::MachineRequest(request("ABC", "indite", "pending"))));
        write_png(ui, &format!("add-machine-{locale}"));

        go(ui, app, "#/phone");
        hear(ui, app, News::Answer(Answer::Devices(one_device())));
        hear(ui, app, News::Answer(Answer::Notify(notify(json!({"quietStart": "22:00", "quietEnd": "07:30", "timezone": "America/New_York", "preview": "full"})))));
        write_png(ui, &format!("devices-{locale}"));

        go(ui, app, "#/settings/webb");
        hear(ui, app, News::Answer(Answer::WebbDisplay(display(json!({"internal": true, "categories": {"reports": false}})))));
        write_png(ui, &format!("webb-{locale}"));

        go(ui, app, "#/settings/calls");
        hear(ui, app, News::Answer(Answer::Calls(fast_calls())));
        write_png(ui, &format!("calls-{locale}"));

        go(ui, app, "#/connect");
        hear(ui, app, News::Answer(Answer::Mcp(mcp(json!([{"id": "g1", "name": "ChatGPT", "kind": "app", "scope": "read control", "lastUsedAt": NOW - 60_000 * 7}])))));
        write_png(ui, &format!("connect-{locale}"));

        go(ui, app, "#/settings/auth-keys");
        hear(ui, app, News::Answer(Answer::AuthKeys(keys(json!({"configured": true, "expiresAt": NOW + 86_400_000, "fallbackAvailable": true})))));
        write_png(ui, &format!("auth-keys-{locale}"));

        go(ui, app, "#/settings/device");
        write_png(ui, &format!("device-{locale}"));

        app.set_servers(ServerList::in_memory(), Some(ORIGIN), true);
        go(ui, app, "#/settings/servers");
        write_png(ui, &format!("servers-{locale}"));
    }
}

/// The states worth seeing that a page isn't in when it's first opened.
#[test]
fn pictures_of_other_states() {
    let (mut ui, mut app) = opened();
    let (ui, app) = (&mut ui, &mut app);
    let list = vec![machine("m1", "pinkerton", json!({"displayName": "pinkerton"})), machine("m2", "voyage", json!({"color": "#336699"}))];
    machines(ui, app, list.clone());
    go(ui, app, "#/machines");
    click(ui, "pinkerton");
    pump(ui, app);
    fill(ui, "Display name", "A name with <markup>");
    click(ui, "Save");
    pump(ui, app);
    hear(ui, app, failed(Api::MachineDisplayName { machine: "m1".into(), name: String::new() }, Some(400), "Use up to 80 characters without markup or control characters."));
    write_png(ui, "machines-renaming");
    click(ui, "Cancel");
    pump(ui, app);

    for (name, shot) in [("voyage", "machines-color"), ("pinkerton", "machines-color-preset")] {
        click(ui, &format!("Change color for {name}"));
        pump(ui, app);
        let dialog = ui.dialog_window().unwrap();
        dialog.frame().unwrap();
        write_png(dialog, shot);
        answer_dialog(ui, "Cancel");
        pump(ui, app);
    }

    machines(ui, app, vec![]);
    write_png(ui, "machines-none");

    go(ui, app, "#/settings/webb");
    write_png(ui, "webb-loading");
    hear(ui, app, failed(Api::WebbDisplay, None, "Can't reach the server."));
    write_png(ui, "webb-failed");
    hear(ui, app, News::Answer(Answer::WebbDisplay(display(json!({"internal": false})))));
    write_png(ui, "webb-off");

    go(ui, app, "#/settings/calls");
    hear(ui, app, News::Answer(Answer::Calls(webb_calls())));
    write_png(ui, "calls-webb");

    go(ui, app, "#/phone");
    hear(ui, app, News::Answer(Answer::Devices(devices(json!({"sending": false, "devices": []})))));
    hear(ui, app, News::Answer(Answer::Notify(notify(json!({"timezone": "UTC"})))));
    write_png(ui, "devices-none");

    go(ui, app, "#/connect");
    hear(ui, app, News::Answer(Answer::Mcp(one_grant())));
    fill(ui, "Name", "CI");
    pump(ui, app);
    hear(ui, app, News::Answer(Answer::McpToken { id: "t".into(), token: "webb3_6d1f0c7a9be24483b6f2a1c0de57f3a8".into() }));
    let body = ui.describe().into_iter().find(|info| info.role == Role::ScrollArea && info.shown && info.rect.x > 200).unwrap();
    ui.input(Input::Wheel { x: body.rect.x + 40, y: body.rect.y + 40, delta: -40 });
    pump(ui, app);
    write_png(ui, "connect-token");

    go(ui, app, "#/settings/auth-keys");
    hear(ui, app, News::Answer(Answer::AuthKeys(keys(json!({"configured": false, "fallbackAvailable": false})))));
    fill(ui, "Claude Code", "a-credential");
    pump(ui, app);
    write_png(ui, "auth-keys-typed");

    app.set_servers(ServerList::in_memory(), Some(ORIGIN), true);
    go(ui, app, "#/settings/servers");
    add_server(ui, app, "http://nope", "k");
    write_png(ui, "servers-error");
}

/// As narrow as the window goes.
#[test]
fn pictures_at_the_smallest_size() {
    let options = UiOptions { width: MIN_WIDTH, height: MIN_HEIGHT, scale: Scale::ONE, text: text(), intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let mut app = App::build(&mut ui, random);
    app.set_clock(clock);
    app.set_origin(ORIGIN.to_string());
    let (ui, app) = (&mut ui, &mut app);
    machines(ui, app, vec![
        machine("m1", "pinkerton.tdf.sh", json!({})),
        machine("m2", "voyage", json!({"connected": false, "lastSeenAt": NOW - 300_000})),
    ]);
    go(ui, app, "#/machines");
    hear(ui, app, News::Answer(Answer::MachineRequests(vec![])));
    write_png(ui, "small-machines");
    go(ui, app, "#/settings/webb");
    hear(ui, app, News::Answer(Answer::WebbDisplay(display(json!({"internal": true})))));
    write_png(ui, "small-webb");
    go(ui, app, "#/phone");
    hear(ui, app, News::Answer(Answer::Devices(one_device())));
    hear(ui, app, News::Answer(Answer::Notify(notify(json!({"quietStart": "22:00", "quietEnd": "07:30", "timezone": "UTC"})))));
    write_png(ui, "small-devices");
    go(ui, app, "#/settings/auth-keys");
    hear(ui, app, News::Answer(Answer::AuthKeys(keys(json!({"configured": true, "fallbackAvailable": false})))));
    write_png(ui, "small-auth-keys");
}

fn list_rows(ui: &mut Ui<Headless>) -> Vec<(String, bool)> {
    ui.frame().unwrap();
    let list = ui.describe().into_iter().find(|info| info.role == Role::List && info.shown && info.items.iter().any(|item| item.name == "Machines")).expect("the list of pages");
    list.items.iter().map(|item| (item.name.clone(), item.state.selected)).collect()
}
fn selected_page(ui: &mut Ui<Headless>) -> Option<String> {
    list_rows(ui).into_iter().find(|(_, selected)| *selected).map(|(name, _)| name)
}

// The shell.

#[test]
fn the_list_has_every_page_in_windows_order() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "#/settings");
    let names: Vec<String> = list_rows(&mut ui).into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["Servers", "Machines", "Devices", "Webb", "Calls", "Connect", "Auth keys", "This device"]);
}

#[test]
fn settings_opens_on_machines() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "#/settings");
    assert_eq!(selected_page(&mut ui).as_deref(), Some("Machines"));
    assert!(enabled(&mut ui, Role::Checkbox, "Show hidden machines"));
}

#[test]
fn each_route_shows_its_page() {
    let (mut ui, mut app) = opened();
    for (hash, row) in [
        ("#/machines", "Machines"),
        ("#/add/CODE", "Machines"),
        ("#/phone", "Devices"),
        ("#/settings/webb", "Webb"),
        ("#/settings/calls", "Calls"),
        ("#/connect", "Connect"),
        ("#/settings/auth-keys", "Auth keys"),
        ("#/settings/device", "This device"),
        ("#/settings/about", "This device"),
        ("#/settings/servers", "Servers"),
        ("#/settings/phone", "Devices"),
        ("#/settings/nothing", "Machines"),
    ] {
        go(&mut ui, &mut app, hash);
        assert_eq!(selected_page(&mut ui).as_deref(), Some(row), "{hash}");
    }
}

#[test]
fn choosing_a_row_goes_to_its_page() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "#/settings");
    ui.frame().unwrap();
    let list = ui.describe().into_iter().find(|info| info.role == Role::List && info.items.iter().any(|item| item.name == "Calls")).unwrap();
    let row = list.items.iter().position(|item| item.name == "Calls").unwrap();
    ui.invoke(list.id, Action::Choose(row));
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::Calls)]);
    assert_eq!(app.route(), &Route::parse("#/settings/calls"));
}

#[test]
fn the_sidebar_opens_the_section() {
    let (mut ui, mut app) = opened();
    ui.frame().unwrap();
    let sidebar = ui.describe().into_iter().find(|info| info.role == Role::Navigation && info.items.iter().any(|item| item.name == "Settings")).unwrap();
    ui.invoke(sidebar.id, Action::Choose(0));
    pump(&mut ui, &mut app);
    assert_eq!(selected_page(&mut ui).as_deref(), Some("Machines"));
}

// Webb.

fn webb_page() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    assert_eq!(go(&mut ui, &mut app, "#/settings/webb"), vec![api(&Api::WebbDisplay)]);
    (ui, app)
}
fn webb_loaded(value: Value) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = webb_page();
    hear(&mut ui, &mut app, News::Answer(Answer::WebbDisplay(display(value))));
    (ui, app)
}
const MASTER: &str = "Show Webb's internal actions";

#[test]
fn webb_nothing_can_be_changed_until_it_has_loaded() {
    let (mut ui, mut app) = webb_page();
    assert!(says(&mut ui, "Loading…"));
    assert!(!enabled(&mut ui, Role::Checkbox, MASTER));
    assert!(!enabled(&mut ui, Role::Checkbox, "Tool calls"));
    hear(&mut ui, &mut app, News::Answer(Answer::WebbDisplay(display(json!({"internal": true})))));
    assert!(!says(&mut ui, "Loading…"));
    assert!(enabled(&mut ui, Role::Checkbox, MASTER));
    assert!(checked(&mut ui, "Tool calls"));
}

#[test]
fn webb_a_failed_load_offers_another_try_and_writes_nothing() {
    let (mut ui, mut app) = webb_page();
    let requests = hear(&mut ui, &mut app, failed(Api::WebbDisplay, Some(500), "It broke."));
    assert!(requests.is_empty());
    assert!(says(&mut ui, "It broke."));
    assert!(!enabled(&mut ui, Role::Checkbox, MASTER));
    click(&mut ui, "Try again");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::WebbDisplay)]);
    assert!(says(&mut ui, "Loading…"));
    assert!(shown(&mut ui, Role::Button, "Try again").is_none());
}

#[test]
fn webb_loading_doesnt_come_back_as_a_change() {
    let (mut ui, mut app) = webb_page();
    let requests = hear(&mut ui, &mut app, News::Answer(Answer::WebbDisplay(display(json!({"internal": false, "categories": {"tools": false}})))));
    assert!(requests.is_empty());
}

#[test]
fn webb_the_master_writes_one_field() {
    let (mut ui, mut app) = webb_loaded(json!({"internal": true}));
    toggle(&mut ui, MASTER);
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::SetWebbDisplay(json!({"internal": false})))]);
}

#[test]
fn webb_a_category_writes_one_field() {
    let (mut ui, mut app) = webb_loaded(json!({"internal": true}));
    toggle(&mut ui, "Thinking");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::SetWebbDisplay(json!({"categories": {"thinking": false}})))]);
}

#[test]
fn webb_with_the_master_off_categories_look_clear_and_the_server_keeps_them() {
    let (mut ui, mut app) = webb_loaded(json!({"internal": false, "categories": {"reports": false}}));
    assert!(!checked(&mut ui, "Tool calls"));
    assert!(!enabled(&mut ui, Role::Checkbox, "Tool calls"));
    hear(&mut ui, &mut app, News::Answer(Answer::WebbDisplay(display(json!({"internal": true, "categories": {"reports": false}})))));
    assert!(checked(&mut ui, "Tool calls"));
    assert!(!checked(&mut ui, "Task and Scout reports"));
}

#[test]
fn webb_everything_waits_for_a_write_and_the_keyboard_comes_back() {
    let (mut ui, mut app) = webb_loaded(json!({"internal": true}));
    let check = control(&mut ui, Role::Checkbox, "Thinking");
    ui.focus(check.id);
    toggle(&mut ui, "Thinking");
    pump(&mut ui, &mut app);
    assert!(!enabled(&mut ui, Role::Checkbox, MASTER));
    assert!(!enabled(&mut ui, Role::Checkbox, "Thinking"));
    assert!(!checked(&mut ui, "Thinking"), "stays as the user left it");
    hear(&mut ui, &mut app, News::Answer(Answer::WebbDisplay(display(json!({"internal": true, "categories": {"thinking": false}})))));
    assert!(enabled(&mut ui, Role::Checkbox, "Thinking"));
    assert_eq!(focused(&mut ui).as_deref(), Some("Thinking"));
}

#[test]
fn webb_a_failed_write_goes_back_to_what_the_server_has() {
    let (mut ui, mut app) = webb_loaded(json!({"internal": true}));
    toggle(&mut ui, "Thinking");
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, failed(Api::SetWebbDisplay(json!({"categories": {"thinking": false}})), Some(500), "No."));
    assert!(says(&mut ui, "No."));
    assert!(checked(&mut ui, "Thinking"));
    assert!(enabled(&mut ui, Role::Checkbox, "Thinking"));
}

#[test]
fn webb_a_settings_event_reloads_but_reading_webb_doesnt() {
    let (mut ui, mut app) = webb_loaded(json!({"internal": true}));
    assert_eq!(hear(&mut ui, &mut app, News::Settings("webb-display".into())), vec![api(&Api::WebbDisplay)]);
    assert!(!hear(&mut ui, &mut app, News::Settings("webb-read".into())).contains(&api(&Api::WebbDisplay)));
}

#[test]
fn webb_a_reload_during_a_write_comes_out_right() {
    let (mut ui, mut app) = webb_loaded(json!({"internal": true}));
    toggle(&mut ui, "Thinking");
    pump(&mut ui, &mut app);
    assert_eq!(hear(&mut ui, &mut app, News::Settings("webb-display".into())), vec![api(&Api::WebbDisplay)]);
    // The write's answer comes first, and only the reload's lets go.
    let off = json!({"internal": true, "categories": {"thinking": false}});
    hear(&mut ui, &mut app, News::Answer(Answer::WebbDisplay(display(off.clone()))));
    assert!(enabled(&mut ui, Role::Checkbox, "Thinking"));
    hear(&mut ui, &mut app, News::Answer(Answer::WebbDisplay(display(off))));
    assert!(!checked(&mut ui, "Thinking"));
}

#[test]
fn webb_a_new_connection_reloads() {
    let (mut ui, mut app) = webb_loaded(json!({"internal": true}));
    let requests = hear(&mut ui, &mut app, News::Stale);
    assert!(requests.contains(&api(&Api::WebbDisplay)), "{requests:?}");
}

#[test]
fn nothing_asks_about_webbs_display_until_something_wants_it() {
    let (mut ui, mut app) = opened();
    assert!(!hear(&mut ui, &mut app, News::Stale).contains(&api(&Api::WebbDisplay)));
    assert!(hear(&mut ui, &mut app, News::Settings("webb-display".into())).is_empty());
}

// Machines.

fn machines_page(list: Vec<Value>) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    machines(&mut ui, &mut app, list);
    go(&mut ui, &mut app, "#/machines");
    (ui, app)
}

#[test]
fn machines_opening_asks_for_machines_and_requests() {
    let (mut ui, mut app) = opened();
    assert_eq!(go(&mut ui, &mut app, "#/machines"), vec![Request::Refresh(Default::default()), api(&Api::MachineRequests)]);
    assert!(says(&mut ui, "Loading…"));
    hear(&mut ui, &mut app, News::Answer(Answer::MachineRequests(vec![])));
    assert!(!says(&mut ui, "Loading…"));
}

#[test]
fn machines_a_row_says_what_the_server_said() {
    let (mut ui, _app) = machines_page(vec![machine("m1", "one", json!({"displayName": "Mine"}))]);
    assert!(shown(&mut ui, Role::Button, "Mine").is_some());
    assert!(says(&mut ui, "Connected"));
    assert!(says(&mut ui, "claude 2.1, codex 1.0"));
    assert!(says(&mut ui, "linux · daemon 1.4"));
}

#[test]
fn machines_status_says_when_it_was_last_seen() {
    for (extra, words) in [
        (json!({"connected": false}), "Never connected"),
        (json!({"connected": false, "lastSeenAt": NOW - 1000}), "Last seen just now"),
        (json!({"connected": false, "lastSeenAt": NOW - 300_000}), "Last seen 5m ago"),
    ] {
        let (mut ui, _app) = machines_page(vec![machine("m1", "one", extra)]);
        assert!(says(&mut ui, words), "{words}\n{}", ui.summary());
    }
}

#[test]
fn machines_a_machine_with_no_agents_says_so() {
    let (mut ui, _app) = machines_page(vec![machine("m1", "one", json!({"harnesses": {}}))]);
    assert!(says(&mut ui, "None reported"));
}

#[test]
fn machines_a_task_vm_says_its_state_and_error() {
    let (mut ui, _app) = machines_page(vec![machine("m1", "one", json!({"vm": {"state": "starting", "error": "No room."}}))]);
    assert!(says(&mut ui, "Task VM · starting"));
    assert!(says(&mut ui, "No room."));
}

#[test]
fn machines_a_deleted_vm_never_shows() {
    let (mut ui, _app) = machines_page(vec![machine("m1", "one", json!({"vm": {"state": "deleted"}}))]);
    toggle(&mut ui, "Show hidden machines");
    let mut app = _app;
    pump(&mut ui, &mut app);
    assert!(shown(&mut ui, Role::Button, "one").is_none());
}

#[test]
fn machines_hidden_ones_show_only_when_asked() {
    let (mut ui, mut app) = machines_page(vec![machine("m1", "one", json!({})), machine("m2", "two", json!({"defaultHidden": true}))]);
    assert!(shown(&mut ui, Role::Button, "two").is_none());
    toggle(&mut ui, "Show hidden machines");
    assert!(pump(&mut ui, &mut app).is_empty(), "it's only local");
    assert!(shown(&mut ui, Role::Button, "two").is_some());
}

#[test]
fn machines_a_new_list_reloads_requests_only_while_showing() {
    let (mut ui, mut app) = machines_page(vec![]);
    assert_eq!(machines(&mut ui, &mut app, vec![]), vec![api(&Api::MachineRequests)]);
    go(&mut ui, &mut app, "#/connect");
    assert!(machines(&mut ui, &mut app, vec![]).is_empty());
}

#[test]
fn machines_refresh_asks_again() {
    let (mut ui, mut app) = machines_page(vec![]);
    pump(&mut ui, &mut app);
    click(&mut ui, "Refresh");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&api(&Api::MachineRequests)), "{requests:?}");
}

#[test]
fn machines_a_request_can_be_answered() {
    let (mut ui, mut app) = machines_page(vec![]);
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, News::Answer(Answer::MachineRequests(vec![request("ABC", "indite", "pending")])));
    assert!(says(&mut ui, "indite wants to be added"));
    assert!(says(&mut ui, "linux · x86_64"));
    click(&mut ui, "Add");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::DecideMachine { code: "ABC".into(), add: true })]);
    assert!(!enabled(&mut ui, Role::Button, "Don't add"));
    let requests = hear(&mut ui, &mut app, News::Answer(Answer::Done(Api::DecideMachine { code: "ABC".into(), add: true })));
    assert!(requests.contains(&api(&Api::MachineRequests)), "{requests:?}");
    hear(&mut ui, &mut app, News::Answer(Answer::MachineRequests(vec![])));
    assert!(!says(&mut ui, "indite wants to be added"));
}

#[test]
fn machines_a_request_can_be_refused() {
    let (mut ui, mut app) = machines_page(vec![]);
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, News::Answer(Answer::MachineRequests(vec![request("ABC", "indite", "pending")])));
    click(&mut ui, "Don't add");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::DecideMachine { code: "ABC".into(), add: false })]);
}

#[test]
fn machines_a_failed_decision_lets_the_user_try_again() {
    let (mut ui, mut app) = machines_page(vec![]);
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, News::Answer(Answer::MachineRequests(vec![request("ABC", "indite", "pending")])));
    click(&mut ui, "Add");
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, failed(Api::DecideMachine { code: "ABC".into(), add: true }, Some(409), "This request has expired."));
    assert!(says(&mut ui, "This request has expired."));
    assert!(enabled(&mut ui, Role::Button, "Add"));
}

#[test]
fn machines_hiding_saves_and_a_list_doesnt_echo() {
    let (mut ui, mut app) = machines_page(vec![machine("m1", "one", json!({}))]);
    pump(&mut ui, &mut app);
    toggle(&mut ui, "Hide by default");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::MachineVisibility { machine: "m1".into(), default_hidden: true })]);
    assert!(!enabled(&mut ui, Role::Checkbox, "Hide by default"));
    // A list that was already on its way doesn't undo the box, and asks for nothing about it.
    let requests = machines(&mut ui, &mut app, vec![machine("m1", "one", json!({}))]);
    assert_eq!(requests, vec![api(&Api::MachineRequests)]);
    assert!(checked(&mut ui, "Hide by default"));
}

#[test]
fn machines_a_failed_hide_goes_back_and_says_so() {
    let (mut ui, mut app) = machines_page(vec![machine("m1", "one", json!({}))]);
    pump(&mut ui, &mut app);
    toggle(&mut ui, "Hide by default");
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, failed(Api::MachineVisibility { machine: "m1".into(), default_hidden: true }, None, "Offline"));
    assert!(says(&mut ui, "Couldn't save visibility. Try again. Offline"));
    assert!(!checked(&mut ui, "Hide by default"));
    assert!(enabled(&mut ui, Role::Checkbox, "Hide by default"));
}

fn renaming() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = machines_page(vec![machine("m1", "one", json!({"displayName": "Mine"}))]);
    pump(&mut ui, &mut app);
    click(&mut ui, "Mine");
    pump(&mut ui, &mut app);
    (ui, app)
}

#[test]
fn machines_renaming_starts_from_the_display_name() {
    let (mut ui, _app) = renaming();
    assert_eq!(field_text(&mut ui, "Display name"), "Mine");
    assert_eq!(focused(&mut ui).as_deref(), Some("Display name"));
    assert!(shown(&mut ui, Role::Button, "Mine").is_none(), "the editor replaces the row");
}

#[test]
fn machines_save_sends_the_name_trimmed() {
    let (mut ui, mut app) = renaming();
    fill(&mut ui, "Display name", "  New name ");
    click(&mut ui, "Save");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::MachineDisplayName { machine: "m1".into(), name: "New name".into() })]);
    assert!(!enabled(&mut ui, Role::Button, "Save"));
}

#[test]
fn machines_enter_saves_the_name() {
    let (mut ui, mut app) = renaming();
    press(&mut ui, Key::Enter);
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::MachineDisplayName { machine: "m1".into(), name: "Mine".into() })]);
}

#[test]
fn machines_escape_cancels_the_name() {
    let (mut ui, mut app) = renaming();
    press(&mut ui, Key::Escape);
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(shown(&mut ui, Role::TextField, "Display name").is_none());
    assert_eq!(focused(&mut ui).as_deref(), Some("Mine"));
}

#[test]
fn machines_use_registered_name_clears_the_field() {
    let (mut ui, mut app) = renaming();
    click(&mut ui, "Use registered name");
    assert!(pump(&mut ui, &mut app).is_empty());
    assert_eq!(field_text(&mut ui, "Display name"), "");
    click(&mut ui, "Save");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::MachineDisplayName { machine: "m1".into(), name: "".into() })]);
}

#[test]
fn machines_a_saved_name_closes_the_editor() {
    let (mut ui, mut app) = renaming();
    machines(&mut ui, &mut app, vec![machine("m1", "one", json!({"displayName": "Mine"}))]);
    click(&mut ui, "Save");
    pump(&mut ui, &mut app);
    let requests = hear(&mut ui, &mut app, News::Answer(Answer::Done(Api::MachineDisplayName { machine: "m1".into(), name: "Mine".into() })));
    assert!(requests.contains(&Request::Refresh(Default::default())), "{requests:?}");
    assert!(shown(&mut ui, Role::TextField, "Display name").is_none());
}

#[test]
fn machines_a_refused_name_shows_the_servers_words_and_keeps_what_was_typed() {
    let (mut ui, mut app) = renaming();
    fill(&mut ui, "Display name", "<bad>");
    click(&mut ui, "Save");
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, failed(Api::MachineDisplayName { machine: "m1".into(), name: "<bad>".into() }, Some(400), "Use up to 80 characters without markup or control characters."));
    assert!(says(&mut ui, "Use up to 80 characters without markup or control characters."));
    assert_eq!(field_text(&mut ui, "Display name"), "<bad>");
    assert!(enabled(&mut ui, Role::Button, "Save"));
}

#[test]
fn machines_a_name_that_cant_reach_the_server_says_try_again() {
    let (mut ui, mut app) = renaming();
    click(&mut ui, "Save");
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, failed(Api::MachineDisplayName { machine: "m1".into(), name: "Mine".into() }, None, "connection reset"));
    assert!(says(&mut ui, "Couldn't save name. Try again. connection reset"));
}

#[test]
fn machines_a_name_being_typed_survives_a_refresh() {
    let (mut ui, mut app) = renaming();
    fill(&mut ui, "Display name", "half typ");
    machines(&mut ui, &mut app, vec![machine("m1", "one", json!({"displayName": "Mine"}))]);
    assert_eq!(field_text(&mut ui, "Display name"), "half typ");
    assert_eq!(focused(&mut ui).as_deref(), Some("Display name"));
}

#[test]
fn machines_a_name_being_typed_survives_the_list_changing() {
    let (mut ui, mut app) = renaming();
    fill(&mut ui, "Display name", "half typ");
    machines(&mut ui, &mut app, vec![machine("m0", "zero", json!({})), machine("m1", "one", json!({"displayName": "Mine"}))]);
    assert_eq!(field_text(&mut ui, "Display name"), "half typ");
    assert!(shown(&mut ui, Role::Button, "zero").is_some());
    assert_eq!(focused(&mut ui).as_deref(), Some("Display name"));
}

fn choosing_color(extra: Value) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = machines_page(vec![machine("m1", "one", extra)]);
    pump(&mut ui, &mut app);
    click(&mut ui, "Change color for one");
    pump(&mut ui, &mut app);
    (ui, app)
}
fn dialog_control(ui: &mut Ui<Headless>, role: Role, name: &str) -> Info {
    ui.frame().unwrap();
    let window = ui.dialog_window().expect("a dialog");
    let found = window.describe().into_iter().find(|info| info.role == role && plain(&info.name) == name);
    found.unwrap_or_else(|| panic!("no {name} in\n{}", window.summary()))
}

#[test]
fn machines_a_preset_is_saved_by_its_name() {
    let (mut ui, mut app) = choosing_color(json!({"color": "blue"}));
    assert_eq!(dialog_control(&mut ui, Role::TextField, "Hex color").value, "#1d4ed8");
    assert!(dialog_control(&mut ui, Role::Button, "Blue").state.selected);
    let green = dialog_control(&mut ui, Role::Button, "Green");
    ui.dialog_window().unwrap().invoke(green.id, Action::Activate);
    assert!(pump(&mut ui, &mut app).is_empty());
    assert_eq!(dialog_control(&mut ui, Role::TextField, "Hex color").value, "#15803d");
    assert!(dialog_control(&mut ui, Role::Button, "Green").state.selected);
    assert!(!dialog_control(&mut ui, Role::Button, "Blue").state.selected);
    answer_dialog(&mut ui, "Save");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::MachineColor { machine: "m1".into(), color: "green".into() })]);
    assert!(ui.dialog_window().is_none());
}

#[test]
fn machines_a_typed_color_is_saved_as_hex() {
    let (mut ui, mut app) = choosing_color(json!({}));
    let hex = dialog_control(&mut ui, Role::TextField, "Hex color");
    ui.dialog_window().unwrap().invoke(hex.id, Action::SetValue("  336699".into()));
    pump(&mut ui, &mut app);
    answer_dialog(&mut ui, "Save");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::MachineColor { machine: "m1".into(), color: "#336699".into() })]);
}

#[test]
fn machines_a_typed_preset_is_saved_by_its_name() {
    let (mut ui, mut app) = choosing_color(json!({}));
    let hex = dialog_control(&mut ui, Role::TextField, "Hex color");
    ui.dialog_window().unwrap().invoke(hex.id, Action::SetValue("#B91C1C".into()));
    pump(&mut ui, &mut app);
    assert!(dialog_control(&mut ui, Role::Button, "Red").state.selected);
    answer_dialog(&mut ui, "Save");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::MachineColor { machine: "m1".into(), color: "red".into() })]);
}

#[test]
fn machines_a_color_that_isnt_one_is_refused() {
    let (mut ui, mut app) = choosing_color(json!({}));
    let hex = dialog_control(&mut ui, Role::TextField, "Hex color");
    ui.dialog_window().unwrap().invoke(hex.id, Action::SetValue("#12".into()));
    pump(&mut ui, &mut app);
    answer_dialog(&mut ui, "Save");
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(ui.dialog_window().is_some());
    dialog_control(&mut ui, Role::Label, "Enter a color as #rrggbb.");
}

#[test]
fn machines_cancel_leaves_the_color() {
    let (mut ui, mut app) = choosing_color(json!({}));
    answer_dialog(&mut ui, "Cancel");
    assert!(pump(&mut ui, &mut app).is_empty());
    assert!(ui.dialog_window().is_none());
}

#[test]
fn machines_a_failed_color_says_so() {
    let (mut ui, mut app) = machines_page(vec![machine("m1", "one", json!({}))]);
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, failed(Api::MachineColor { machine: "m1".into(), color: "red".into() }, Some(400), "No."));
    assert!(says(&mut ui, "Couldn't save color. Try again. No."));
}

#[test]
fn machines_commands_use_this_servers_address_and_can_be_copied() {
    let (mut ui, mut app) = machines_page(vec![]);
    pump(&mut ui, &mut app);
    let command = "claude plugin install webb3 --marketplace https://webb3.example/plugins";
    assert!(says(&mut ui, command));
    assert!(says(&mut ui, "curl -fsSL https://webb3.example/install.sh | sh"));
    assert!(says(&mut ui, "webb3-daemon connect https://webb3.example"));
    let copy = ui.describe().into_iter().find(|info| info.role == Role::Button && info.name == "Copy").unwrap();
    ui.invoke(copy.id, Action::Activate);
    pump(&mut ui, &mut app);
    assert_eq!(ui.clipboard(), command);
}

// A machine asking by link.

#[test]
fn add_says_who_is_asking() {
    let (mut ui, mut app) = opened();
    assert_eq!(go(&mut ui, &mut app, "#/add/abc"), vec![api(&Api::MachineRequest("abc".into()))]);
    assert!(says(&mut ui, "Loading…"));
    hear(&mut ui, &mut app, News::Answer(Answer::MachineRequest(request("ABC", "indite", "pending"))));
    assert!(says(&mut ui, "Add indite?"));
    assert!(says(&mut ui, "linux · x86_64"));
    click(&mut ui, "Add");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::DecideMachine { code: "abc".into(), add: true })]);
    let requests = hear(&mut ui, &mut app, News::Answer(Answer::Done(Api::DecideMachine { code: "abc".into(), add: true })));
    assert!(requests.contains(&api(&Api::MachineRequest("abc".into()))), "{requests:?}");
    hear(&mut ui, &mut app, News::Answer(Answer::MachineRequest(request("ABC", "indite", "approved"))));
    assert!(says(&mut ui, "indite added"));
    assert!(shown(&mut ui, Role::Button, "Add").is_none());
}

#[test]
fn add_says_how_it_ended() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "#/add/ABC");
    hear(&mut ui, &mut app, News::Answer(Answer::MachineRequest(request("ABC", "indite", "denied"))));
    assert!(says(&mut ui, "indite not added"));
    hear(&mut ui, &mut app, News::Answer(Answer::MachineRequest(request("ABC", "indite", "expired"))));
    assert!(says(&mut ui, "This link has expired"));
    assert!(says(&mut ui, "Connect the machine again for a new one."));
}

#[test]
fn add_says_when_nothing_is_asking() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "#/add/ABC");
    hear(&mut ui, &mut app, failed(Api::MachineRequest("ABC".into()), Some(404), "Not found"));
    assert!(says(&mut ui, "No machine is asking to be added with this link."));
    assert!(!says(&mut ui, "Not found"));
}

#[test]
fn add_shows_other_failures_plainly() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "#/add/ABC");
    hear(&mut ui, &mut app, failed(Api::MachineRequest("ABC".into()), None, "offline"));
    assert!(says(&mut ui, "offline"));
}

#[test]
fn add_has_a_way_back() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "#/add/ABC");
    click(&mut ui, "Machines");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Machines);
}

#[test]
fn add_escape_goes_back() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "#/add/ABC");
    press(&mut ui, Key::Escape);
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Machines);
}

// Devices.

fn devices_loaded(list: DeviceList, settings: Value) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    assert_eq!(go(&mut ui, &mut app, "#/phone"), vec![api(&Api::Devices), api(&Api::Notify)]);
    hear(&mut ui, &mut app, News::Answer(Answer::Devices(list)));
    hear(&mut ui, &mut app, News::Answer(Answer::Notify(notify(settings))));
    (ui, app)
}
fn quiet_settings() -> Value {
    json!({"quietStart": "22:00", "quietEnd": "07:30", "timezone": "America/New_York", "delaySeconds": 30, "preview": "task"})
}

#[test]
fn devices_are_listed_with_what_they_get() {
    let (mut ui, _app) = devices_loaded(one_device(), quiet_settings());
    assert!(says(&mut ui, "Tom's iPhone"));
    assert!(says(&mut ui, "Notifications · Calls · Last seen 5m ago"));
}

#[test]
fn devices_say_when_notifications_arent_set_up() {
    let (mut ui, _app) = devices_loaded(devices(json!({"sending": false, "devices": []})), quiet_settings());
    assert!(says(&mut ui, "Notifications aren't set up on this server."));
    assert!(says(&mut ui, "Sign in to the Webb app on your device to get notifications here."));
    assert!(shown(&mut ui, Role::Button, "Send a test notification").is_none());
}

#[test]
fn devices_a_test_says_how_far_it_got() {
    let (mut ui, mut app) = devices_loaded(one_device(), quiet_settings());
    click(&mut ui, "Send a test notification");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::TestPush)]);
    for (count, words) in [(0, "No device received it."), (1, "Sent to 1 device."), (3, "Sent to 3 devices.")] {
        hear(&mut ui, &mut app, News::Answer(Answer::PushSent(count)));
        assert!(says(&mut ui, words), "{words}");
    }
}

#[test]
fn devices_removing_asks_first() {
    let (mut ui, mut app) = devices_loaded(one_device(), quiet_settings());
    click(&mut ui, "Remove");
    assert!(pump(&mut ui, &mut app).is_empty());
    answer_dialog(&mut ui, "Cancel");
    assert!(pump(&mut ui, &mut app).is_empty());
    click(&mut ui, "Remove");
    pump(&mut ui, &mut app);
    answer_dialog(&mut ui, "Remove");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::RemoveDevice("d1".into()))]);
    assert_eq!(hear(&mut ui, &mut app, News::Answer(Answer::Done(Api::RemoveDevice("d1".into())))), vec![api(&Api::Devices)]);
}

#[test]
fn quiet_hours_show_what_the_server_has() {
    let (mut ui, _app) = devices_loaded(one_device(), quiet_settings());
    assert_eq!(choice(&mut ui, "From"), "22:00");
    assert_eq!(choice(&mut ui, "To"), "07:30");
    assert!(says(&mut ui, "Time zone: America/New_York"));
}

#[test]
fn quiet_hours_off_the_half_hour_are_still_offered() {
    let (mut ui, _app) = devices_loaded(one_device(), json!({"quietStart": "22:10", "quietEnd": "06:45", "timezone": "UTC"}));
    assert_eq!(choice(&mut ui, "From"), "22:10");
    assert_eq!(choice(&mut ui, "To"), "06:45");
}

#[test]
fn quiet_hours_save_only_what_changed_and_never_the_zone() {
    let (mut ui, mut app) = devices_loaded(one_device(), quiet_settings());
    let row = time_row("23:00");
    choose(&mut ui, "From", row);
    assert!(pump(&mut ui, &mut app).is_empty(), "nothing's saved until Save");
    assert_eq!(choice(&mut ui, "From"), "23:00");
    click(&mut ui, "Save");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::SetNotify(json!({"quietStart": "23:00"})))]);
    hear(&mut ui, &mut app, News::Answer(Answer::Notify(notify(json!({"quietStart": "23:00", "quietEnd": "07:30", "timezone": "America/New_York"})))));
    assert!(says(&mut ui, "Saved."));
}

#[test]
fn quiet_hours_clear_blanks_without_saving() {
    let (mut ui, mut app) = devices_loaded(one_device(), quiet_settings());
    click(&mut ui, "Clear");
    assert!(pump(&mut ui, &mut app).is_empty());
    assert_eq!(choice(&mut ui, "From"), "Off");
    assert_eq!(choice(&mut ui, "To"), "Off");
    click(&mut ui, "Save");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::SetNotify(json!({"quietStart": null, "quietEnd": null})))]);
}

#[test]
fn quiet_hours_unsaved_edits_survive_a_refresh() {
    let (mut ui, mut app) = devices_loaded(one_device(), quiet_settings());
    let row = time_row("23:00");
    choose(&mut ui, "From", row);
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, News::Answer(Answer::Notify(notify(quiet_settings()))));
    assert_eq!(choice(&mut ui, "From"), "23:00");
}

#[test]
fn quiet_hours_a_failed_save_keeps_the_edits_and_says_why() {
    let (mut ui, mut app) = devices_loaded(one_device(), quiet_settings());
    click(&mut ui, "Clear");
    let row = time_row("23:00");
    choose(&mut ui, "From", row);
    pump(&mut ui, &mut app);
    click(&mut ui, "Save");
    let requests = pump(&mut ui, &mut app);
    let Request::Api(call) = requests[0].clone() else { panic!() };
    hear(&mut ui, &mut app, failed(call, Some(400), "Quiet hours need a start and an end."));
    assert!(says(&mut ui, "Quiet hours need a start and an end."));
    assert_eq!(choice(&mut ui, "From"), "23:00");
    assert_eq!(choice(&mut ui, "To"), "Off");
    assert!(enabled(&mut ui, Role::Button, "Save"));
}

#[test]
fn notification_text_saves_at_once() {
    let (mut ui, mut app) = devices_loaded(one_device(), quiet_settings());
    assert_eq!(choice(&mut ui, "Show"), "Task name");
    choose(&mut ui, "Show", 2);
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::SetNotify(json!({"preview": "hidden"})))]);
    assert_eq!(choice(&mut ui, "Show"), "Hidden");
    assert!(!enabled(&mut ui, Role::Select, "Show"));
    hear(&mut ui, &mut app, News::Answer(Answer::Notify(notify(json!({"preview": "hidden", "timezone": "UTC"})))));
    assert!(enabled(&mut ui, Role::Select, "Show"));
    assert_eq!(choice(&mut ui, "Show"), "Hidden");
}

#[test]
fn notification_text_choosing_the_same_sends_nothing() {
    let (mut ui, mut app) = devices_loaded(one_device(), quiet_settings());
    choose(&mut ui, "Show", 0);
    assert!(pump(&mut ui, &mut app).is_empty());
}

#[test]
fn notification_text_a_failed_save_goes_back() {
    let (mut ui, mut app) = devices_loaded(one_device(), quiet_settings());
    choose(&mut ui, "Show", 1);
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, failed(Api::SetNotify(json!({"preview": "full"})), Some(500), "No."));
    assert!(says(&mut ui, "No."));
    assert_eq!(choice(&mut ui, "Show"), "Task name");
    assert!(enabled(&mut ui, Role::Select, "Show"));
}

#[test]
fn devices_a_failed_load_stays_said_when_the_other_half_comes() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "#/phone");
    hear(&mut ui, &mut app, failed(Api::Devices, Some(500), "No devices."));
    hear(&mut ui, &mut app, News::Answer(Answer::Notify(notify(quiet_settings()))));
    assert!(says(&mut ui, "No devices."));
}

#[test]
fn devices_reload_on_settings_only_while_showing() {
    let (mut ui, mut app) = devices_loaded(one_device(), quiet_settings());
    assert_eq!(hear(&mut ui, &mut app, News::Settings("notify".into())), vec![api(&Api::Devices), api(&Api::Notify)]);
    assert!(!hear(&mut ui, &mut app, News::Settings("webb-read".into())).contains(&api(&Api::Devices)));
    go(&mut ui, &mut app, "#/settings/device");
    assert!(hear(&mut ui, &mut app, News::Settings("notify".into())).is_empty());
}

// Calls.

fn calls_loaded(settings: CallSettings) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    assert_eq!(go(&mut ui, &mut app, "#/settings/calls"), vec![api(&Api::Calls)]);
    assert!(says(&mut ui, "Loading…"));
    assert!(shown(&mut ui, Role::Select, "Who answers").is_none());
    hear(&mut ui, &mut app, News::Answer(Answer::Calls(settings)));
    (ui, app)
}
fn webb_calls() -> CallSettings {
    calls(json!({"answerer": "webb", "model": "gpt-5", "effort": "low", "fastMode": false, "calls": true, "efforts": ["low", "high"]}))
}

#[test]
fn calls_say_they_happen_elsewhere() {
    let (mut ui, _app) = calls_loaded(webb_calls());
    assert!(says(&mut ui, "Calls happen in the Webb app on your phone. Changes apply from the next call."));
}

#[test]
fn calls_the_fast_assistant_can_only_be_changed_when_it_answers() {
    let (mut ui, _app) = calls_loaded(webb_calls());
    assert_eq!(choice(&mut ui, "Who answers"), "Webb");
    assert!(!enabled(&mut ui, Role::TextField, "Model"));
    assert!(!enabled(&mut ui, Role::Checkbox, "Fast mode"));
    let (mut ui, _app) = calls_loaded(fast_calls());
    assert_eq!(choice(&mut ui, "Who answers"), "Fast assistant");
    assert!(enabled(&mut ui, Role::TextField, "Model"));
    assert_eq!(choice(&mut ui, "Reasoning"), "low");
}

#[test]
fn calls_who_answers_saves_at_once() {
    let (mut ui, mut app) = calls_loaded(webb_calls());
    choose(&mut ui, "Who answers", 1);
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::SetCalls(json!({"answerer": "fast"})))]);
    assert!(!enabled(&mut ui, Role::Select, "Who answers"));
    hear(&mut ui, &mut app, News::Answer(Answer::Calls(fast_calls())));
    assert!(enabled(&mut ui, Role::Select, "Who answers"));
    assert!(enabled(&mut ui, Role::TextField, "Model"));
}

#[test]
fn calls_a_failed_save_goes_back_and_says_why() {
    let (mut ui, mut app) = calls_loaded(webb_calls());
    choose(&mut ui, "Who answers", 1);
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, failed(Api::SetCalls(json!({"answerer": "fast"})), Some(500), "No."));
    assert!(says(&mut ui, "No."));
    assert_eq!(choice(&mut ui, "Who answers"), "Webb");
    assert!(enabled(&mut ui, Role::Select, "Who answers"));
}

#[test]
fn calls_a_blank_or_unchanged_model_isnt_saved() {
    let (mut ui, mut app) = calls_loaded(fast_calls());
    click(&mut ui, "Save model");
    assert!(pump(&mut ui, &mut app).is_empty());
    fill(&mut ui, "Model", "   ");
    click(&mut ui, "Save model");
    assert!(pump(&mut ui, &mut app).is_empty());
    assert_eq!(field_text(&mut ui, "Model"), "gpt-5");
}

#[test]
fn calls_a_new_model_is_saved_trimmed() {
    let (mut ui, mut app) = calls_loaded(fast_calls());
    fill(&mut ui, "Model", " gpt-6 ");
    click(&mut ui, "Save model");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::SetCalls(json!({"model": "gpt-6"})))]);
}

#[test]
fn calls_a_model_being_typed_survives_a_reload() {
    let (mut ui, mut app) = calls_loaded(fast_calls());
    fill(&mut ui, "Model", "half typ");
    assert_eq!(hear(&mut ui, &mut app, News::Settings("calls".into())), vec![api(&Api::Calls)]);
    assert_eq!(focused(&mut ui).as_deref(), Some("Model"));
    hear(&mut ui, &mut app, News::Answer(Answer::Calls(fast_calls())));
    assert_eq!(field_text(&mut ui, "Model"), "half typ");
    assert_eq!(focused(&mut ui).as_deref(), Some("Model"));
}

#[test]
fn calls_reasoning_and_fast_mode_save_at_once() {
    let (mut ui, mut app) = calls_loaded(fast_calls());
    choose(&mut ui, "Reasoning", 2);
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::SetCalls(json!({"effort": "high"})))]);
    hear(&mut ui, &mut app, News::Answer(Answer::Calls(fast_calls())));
    toggle(&mut ui, "Fast mode");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::SetCalls(json!({"fastMode": true})))]);
}

#[test]
fn calls_loading_doesnt_come_back_as_a_change() {
    let (mut ui, mut app) = calls_loaded(fast_calls());
    let on = calls(json!({"answerer": "webb", "model": "m", "effort": "high", "fastMode": true, "calls": true, "efforts": ["low", "high"]}));
    assert!(hear(&mut ui, &mut app, News::Answer(Answer::Calls(on))).is_empty());
    assert!(checked(&mut ui, "Fast mode"));
    assert_eq!(choice(&mut ui, "Who answers"), "Webb");
}

#[test]
fn calls_say_when_they_arent_available() {
    let (mut ui, _app) = calls_loaded(calls(json!({"answerer": "webb", "calls": false, "efforts": []})));
    assert!(says(&mut ui, "Calls aren't set up on this server."));
    let (mut ui, _app) = calls_loaded(calls(json!({"answerer": "fast", "calls": true, "unavailable": "No API key.", "efforts": [], "lastError": {"at": 1, "message": "Busy."}})));
    assert!(says(&mut ui, "No API key."));
    assert!(says(&mut ui, "Busy."));
}

// Connect.

fn connect_loaded(info: McpInfo) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    assert_eq!(go(&mut ui, &mut app, "#/connect"), vec![api(&Api::Mcp)]);
    hear(&mut ui, &mut app, News::Answer(Answer::Mcp(info)));
    (ui, app)
}
fn one_grant() -> McpInfo {
    mcp(json!([{"id": "g1", "name": "ChatGPT", "kind": "app", "scope": "read control", "lastUsedAt": NOW - 300_000}]))
}

#[test]
fn connect_shows_the_address_and_copies_it() {
    let (mut ui, mut app) = connect_loaded(mcp(json!([])));
    assert!(says(&mut ui, "https://webb3.example/mcp"));
    assert!(!says(&mut ui, "ChatGPT and Claude need a public URL: set mcp.public_url in the server config."));
    let copy = ui.describe().into_iter().find(|info| info.role == Role::Button && info.name == "Copy").unwrap();
    ui.invoke(copy.id, Action::Activate);
    pump(&mut ui, &mut app);
    assert_eq!(ui.clipboard(), "https://webb3.example/mcp");
}

#[test]
fn connect_copies_the_instructions() {
    let (mut ui, mut app) = connect_loaded(mcp(json!([])));
    click(&mut ui, "Copy instructions");
    pump(&mut ui, &mut app);
    assert_eq!(ui.clipboard(), "Use webb3.");
}

#[test]
fn connect_says_when_the_address_isnt_public() {
    let info = McpInfo::parse(&json!({"mcpUrl": "http://x/mcp", "public": false, "instructions": "", "grants": []}));
    let (mut ui, _app) = connect_loaded(info);
    assert!(says(&mut ui, "ChatGPT and Claude need a public URL: set mcp.public_url in the server config."));
}

#[test]
fn connect_links_to_machines() {
    let (mut ui, mut app) = connect_loaded(mcp(json!([])));
    click(&mut ui, "Machines");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Machines);
}

#[test]
fn connect_a_token_needs_a_name() {
    let (mut ui, mut app) = connect_loaded(mcp(json!([])));
    assert!(!enabled(&mut ui, Role::Button, "New token"));
    fill(&mut ui, "Name", "  ");
    pump(&mut ui, &mut app);
    assert!(!enabled(&mut ui, Role::Button, "New token"));
    fill(&mut ui, "Name", " CI ");
    pump(&mut ui, &mut app);
    assert!(enabled(&mut ui, Role::Button, "New token"));
    click(&mut ui, "New token");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::NewMcpToken { name: "CI".into(), read_only: false })]);
    assert!(!enabled(&mut ui, Role::Button, "New token"), "not twice");
}

#[test]
fn connect_a_token_can_be_read_only() {
    let (mut ui, mut app) = connect_loaded(mcp(json!([])));
    fill(&mut ui, "Name", "CI");
    toggle(&mut ui, "Read only");
    pump(&mut ui, &mut app);
    click(&mut ui, "New token");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::NewMcpToken { name: "CI".into(), read_only: true })]);
}

#[test]
fn connect_a_new_token_shows_once_and_can_be_copied() {
    let (mut ui, mut app) = connect_loaded(mcp(json!([])));
    assert!(!says(&mut ui, "Shown once."));
    fill(&mut ui, "Name", "CI");
    pump(&mut ui, &mut app);
    click(&mut ui, "New token");
    pump(&mut ui, &mut app);
    let requests = hear(&mut ui, &mut app, News::Answer(Answer::McpToken { id: "t".into(), token: "secret-token".into() }));
    assert_eq!(requests, vec![api(&Api::Mcp)]);
    assert!(says(&mut ui, "secret-token"));
    assert!(says(&mut ui, "Shown once."));
    assert_eq!(field_text(&mut ui, "Name"), "");
    let copies: Vec<Info> = ui.describe().into_iter().filter(|info| info.role == Role::Button && info.name == "Copy" && info.shown).collect();
    ui.invoke(copies.last().unwrap().id, Action::Activate);
    pump(&mut ui, &mut app);
    assert_eq!(ui.clipboard(), "secret-token");
}

#[test]
fn connect_a_failed_token_says_why_and_can_be_tried_again() {
    let (mut ui, mut app) = connect_loaded(mcp(json!([])));
    fill(&mut ui, "Name", "CI");
    pump(&mut ui, &mut app);
    click(&mut ui, "New token");
    pump(&mut ui, &mut app);
    hear(&mut ui, &mut app, failed(Api::NewMcpToken { name: "CI".into(), read_only: false }, Some(500), "No."));
    assert!(says(&mut ui, "No."));
    assert_eq!(field_text(&mut ui, "Name"), "CI");
    assert!(enabled(&mut ui, Role::Button, "New token"));
}

#[test]
fn connect_says_what_has_connected() {
    let (mut ui, mut app) = connect_loaded(mcp(json!([])));
    assert!(says(&mut ui, "Nothing yet."));
    hear(&mut ui, &mut app, News::Answer(Answer::Mcp(one_grant())));
    assert!(!says(&mut ui, "Nothing yet."));
    assert!(says(&mut ui, "ChatGPT"));
    assert!(says(&mut ui, "App · Read and control · Used 5m ago"));
    hear(&mut ui, &mut app, News::Answer(Answer::Mcp(mcp(json!([{"id": "g2", "name": "CI", "kind": "token", "scope": "read"}])))));
    assert!(says(&mut ui, "Token · Read only · Not used yet"));
}

#[test]
fn connect_revoking_asks_first_and_then_reloads() {
    let (mut ui, mut app) = connect_loaded(one_grant());
    click(&mut ui, "Revoke");
    assert!(pump(&mut ui, &mut app).is_empty());
    answer_dialog(&mut ui, "Revoke");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::RevokeMcpGrant("g1".into()))]);
    assert_eq!(hear(&mut ui, &mut app, News::Answer(Answer::Done(Api::RevokeMcpGrant("g1".into())))), vec![api(&Api::Mcp)]);
}

#[test]
fn connect_a_failed_load_shows_plainly() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "#/connect");
    hear(&mut ui, &mut app, failed(Api::Mcp, None, "offline"));
    assert!(says(&mut ui, "offline"));
}

// Auth keys.

fn keys_loaded() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    assert_eq!(go(&mut ui, &mut app, "#/settings/auth-keys"), vec![api(&Api::AuthKeys)]);
    hear(&mut ui, &mut app, News::Answer(Answer::AuthKeys(keys(json!({"configured": false, "fallbackAvailable": false})))));
    (ui, app)
}
fn save_call(provider: &str, credential: &str) -> Api {
    Api::SaveAuthKey { provider: provider.into(), owner: "owner-1".into(), credential: credential.into() }
}
/// The Save, Cancel or Remove button of the nth provider: all three say the same.
fn nth_button(ui: &mut Ui<Headless>, name: &str, at: usize) -> Info {
    ui.frame().unwrap();
    ui.describe().into_iter().filter(|info| info.role == Role::Button && info.shown && info.name == name).nth(at).unwrap()
}

#[test]
fn keys_arent_asked_for_over_plain_http() {
    let (mut ui, mut app) = opened_in("en", "http://webb3.example:8000");
    assert!(go(&mut ui, &mut app, "#/settings/auth-keys").is_empty());
    assert!(says(&mut ui, "Auth keys need an HTTPS server."));
    assert!(!enabled(&mut ui, Role::TextField, "Codex"));
}

#[test]
fn keys_work_over_plain_http_to_this_machine_only() {
    for origin in ["http://localhost:8000", "http://127.0.0.1", "http://[::1]:8000"] {
        let (mut ui, mut app) = opened_in("en", origin);
        assert_eq!(go(&mut ui, &mut app, "#/settings/auth-keys"), vec![api(&Api::AuthKeys)], "{origin}");
    }
    let (mut ui, mut app) = opened_in("en", "http://localhost.example");
    assert!(go(&mut ui, &mut app, "#/settings/auth-keys").is_empty());
}

#[test]
fn keys_say_what_is_saved() {
    let (mut ui, mut app) = keys_loaded();
    assert!(says(&mut ui, "Not saved"));
    hear(&mut ui, &mut app, News::Answer(Answer::AuthKeys(keys(json!({"configured": true, "expiresAt": NOW + 86_400_000, "fallbackAvailable": true})))));
    assert!(says(&mut ui, "Saved · Expires 2027-01-16 08:00 UTC · Server fallback available"));
    assert!(shown(&mut ui, Role::Button, "Replace").is_some());
    hear(&mut ui, &mut app, News::Answer(Answer::AuthKeys(keys(json!({"configured": true, "expiresAt": NOW - 86_400_000, "fallbackAvailable": false})))));
    assert!(says(&mut ui, "Saved · Expired 2027-01-14 08:00 UTC"));
}

#[test]
fn keys_save_sends_the_owner_and_clears_the_field() {
    let (mut ui, mut app) = keys_loaded();
    assert!(!nth_button(&mut ui, "Save", 1).enabled);
    fill(&mut ui, "Claude Code", "tok");
    pump(&mut ui, &mut app);
    let save = nth_button(&mut ui, "Save", 1);
    assert!(save.enabled);
    ui.invoke(save.id, Action::Activate);
    assert_eq!(pump(&mut ui, &mut app), vec![api(&save_call("claude", "tok"))]);
    assert!(!enabled(&mut ui, Role::TextField, "Claude Code"), "held while it's on its way");
    hear(&mut ui, &mut app, News::Answer(Answer::AuthKeys(keys(json!({"configured": false, "fallbackAvailable": false})))));
    assert_eq!(field_text(&mut ui, "Claude Code"), "");
    assert!(enabled(&mut ui, Role::TextField, "Claude Code"));
}

#[test]
fn keys_cancel_clears_the_field() {
    let (mut ui, mut app) = keys_loaded();
    fill(&mut ui, "GitHub", "tok");
    pump(&mut ui, &mut app);
    let cancel = nth_button(&mut ui, "Cancel", 2);
    assert!(cancel.enabled);
    ui.invoke(cancel.id, Action::Activate);
    assert!(pump(&mut ui, &mut app).is_empty());
    assert_eq!(field_text(&mut ui, "GitHub"), "");
}

#[test]
fn keys_removing_asks_first() {
    let (mut ui, mut app) = keys_loaded();
    assert!(!nth_button(&mut ui, "Remove", 0).enabled);
    hear(&mut ui, &mut app, News::Answer(Answer::AuthKeys(keys(json!({"configured": true, "fallbackAvailable": false})))));
    click(&mut ui, "Remove");
    assert!(pump(&mut ui, &mut app).is_empty());
    answer_dialog(&mut ui, "Remove");
    assert_eq!(pump(&mut ui, &mut app), vec![api(&Api::RemoveAuthKey { provider: "codex".into(), owner: "owner-1".into() })]);
}

/// The Auth keys page with this on the clipboard, and the keyboard in the Codex field.
fn keys_with_clipboard(text: &str) -> (Ui<Headless>, App) {
    let mut backend = Headless::default();
    backend.system_clipboard = Some(text.to_string());
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: Scale::ONE, text: self::text(), intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(backend, options).unwrap();
    let mut app = App::build(&mut ui, random);
    app.set_origin(ORIGIN.to_string());
    go(&mut ui, &mut app, "#/settings/auth-keys");
    hear(&mut ui, &mut app, News::Answer(Answer::AuthKeys(keys(json!({"configured": false, "fallbackAvailable": false})))));
    let field = control(&mut ui, Role::TextField, "Codex");
    ui.focus(field.id);
    (ui, app)
}
/// Pastes into the field with the keyboard's focus. Every test's keys come through `press` and here.
fn paste(ui: &mut Ui<Headless>) {
    ui.input(Input::press(Key::Character('v'), Mods(Mods::CTRL)));
}

#[test]
fn keys_a_formatted_codex_file_goes_in_as_one_line() {
    let (mut ui, mut app) = keys_with_clipboard("{\n  \"a\": 1,\n  \"b\": \"two words\"\n}\n");
    paste(&mut ui);
    pump(&mut ui, &mut app);
    let save = nth_button(&mut ui, "Save", 0);
    ui.invoke(save.id, Action::Activate);
    assert_eq!(pump(&mut ui, &mut app), vec![api(&save_call("codex", "{\"a\":1,\"b\":\"two words\"}"))]);
}

#[test]
fn keys_a_codex_paste_that_isnt_json_is_refused() {
    let (mut ui, mut app) = keys_with_clipboard("not json");
    paste(&mut ui);
    pump(&mut ui, &mut app);
    assert!(says(&mut ui, "Paste the full Codex auth.json file."));
    assert_eq!(field_text(&mut ui, "Codex"), "");
}

#[test]
fn keys_a_changed_owner_clears_everything_and_reloads() {
    let (mut ui, mut app) = keys_loaded();
    fill(&mut ui, "Claude Code", "tok");
    fill(&mut ui, "GitHub", "other");
    pump(&mut ui, &mut app);
    let save = nth_button(&mut ui, "Save", 1);
    ui.invoke(save.id, Action::Activate);
    pump(&mut ui, &mut app);
    let requests = hear(&mut ui, &mut app, failed(save_call("claude", ""), Some(428), "Owner changed"));
    assert_eq!(requests, vec![api(&Api::AuthKeys)]);
    assert_eq!(field_text(&mut ui, "Claude Code"), "");
    assert_eq!(field_text(&mut ui, "GitHub"), "");
    assert!(says(&mut ui, "Refresh Auth keys and try again."));
    assert!(!says(&mut ui, "Owner changed"));
}

#[test]
fn keys_failures_are_said_in_our_words_not_the_servers() {
    for (status, words) in [
        (Some(401), "The server didn't accept the device key."),
        (Some(403), "This account cannot manage auth keys."),
        (Some(404), "Auth keys aren't available on this server."),
        (Some(503), "Auth keys aren't available on this server."),
        (Some(400), "Check the credential format and size, then try again."),
        (Some(413), "Check the credential format and size, then try again."),
        (Some(500), "Couldn't update auth keys. Try again."),
        (None, "Couldn't update auth keys. Try again."),
    ] {
        let (mut ui, mut app) = keys_loaded();
        fill(&mut ui, "GitHub", "tok");
        pump(&mut ui, &mut app);
        let save = nth_button(&mut ui, "Save", 2);
        ui.invoke(save.id, Action::Activate);
        pump(&mut ui, &mut app);
        hear(&mut ui, &mut app, failed(save_call("github", ""), status, "the secret was bad"));
        assert!(says(&mut ui, words), "{status:?}");
        assert!(!says(&mut ui, "the secret was bad"));
        assert_eq!(field_text(&mut ui, "GitHub"), "•••", "what's typed stays for another try");
    }
}

#[test]
fn keys_unavailable_on_the_server_stop_there() {
    let (mut ui, mut app) = keys_loaded();
    hear(&mut ui, &mut app, failed(Api::AuthKeys, Some(404), "Not found"));
    assert!(!enabled(&mut ui, Role::TextField, "Codex"));
}

#[test]
fn keys_with_no_storage_cant_be_typed() {
    let (mut ui, mut app) = keys_loaded();
    let off = json!({"configured": false, "fallbackAvailable": false});
    let status = AuthKeys::parse(&json!({"ownerId": "o", "storageAvailable": false, "codex": off, "claude": off})).unwrap();
    hear(&mut ui, &mut app, News::Answer(Answer::AuthKeys(status)));
    assert!(says(&mut ui, "Saving auth keys isn't available on this server."));
    assert!(!enabled(&mut ui, Role::TextField, "Codex"));
}

#[test]
fn keys_leaving_clears_what_was_typed() {
    let (mut ui, mut app) = keys_loaded();
    fill(&mut ui, "Codex", "secret");
    pump(&mut ui, &mut app);
    go(&mut ui, &mut app, "#/settings/calls");
    assert_eq!(go(&mut ui, &mut app, "#/settings/auth-keys"), vec![api(&Api::AuthKeys)]);
    assert_eq!(field_text(&mut ui, "Codex"), "");
}

#[test]
fn keys_leaving_the_section_clears_what_was_typed() {
    let (mut ui, mut app) = keys_loaded();
    fill(&mut ui, "Codex", "secret");
    pump(&mut ui, &mut app);
    go(&mut ui, &mut app, "#/tasks");
    go(&mut ui, &mut app, "#/settings/auth-keys");
    assert_eq!(field_text(&mut ui, "Codex"), "");
}

#[test]
fn a_credential_isnt_kept_in_the_news_of_a_failure() {
    let call = save_call("claude", "the credential");
    assert_eq!(call.step().body, Some(json!({"credential": "the credential"})));
    assert!(call.step().headers.contains(&("X-Webb3-Auth-Owner", "owner-1".to_string())));
}

// This device.

#[test]
fn this_device_says_which_server_and_version() {
    let (mut ui, mut app) = opened();
    assert!(go(&mut ui, &mut app, "#/settings/device").is_empty());
    assert!(says(&mut ui, ORIGIN));
    assert!(says(&mut ui, env!("CARGO_PKG_VERSION")));
    assert!(says(&mut ui, "Alt+Left, mouse back button"));
}

#[test]
fn nowhere_offers_to_sign_out() {
    let (mut ui, mut app) = opened();
    for hash in ["#/settings/device", "#/settings/servers", "#/machines"] {
        go(&mut ui, &mut app, hash);
        assert!(shown(&mut ui, Role::Button, "Sign out").is_none(), "{hash}");
    }
}

// Servers.

const BOOT: &str = "https://boot.example:8789";

/// A disk that's memory, and stays to be looked at.
#[derive(Clone, Default)]
struct FakeDisk(Arc<Mutex<HashMap<String, Vec<u8>>>>);
impl Disk for FakeDisk {
    fn read(&mut self, name: &str, limit: usize) -> Option<Vec<u8>> {
        self.0.lock().unwrap().get(name).filter(|bytes| bytes.len() <= limit).cloned()
    }
    fn write(&mut self, name: &str, bytes: Vec<u8>) {
        self.0.lock().unwrap().insert(name.to_string(), bytes);
    }
}
impl FakeDisk {
    fn file(&self, name: &str) -> Option<Value> {
        self.0.lock().unwrap().get(name).map(|bytes| serde_json::from_slice(bytes).unwrap())
    }
}
fn servers_page(disk: &FakeDisk) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened_in("en", BOOT);
    app.set_servers(ServerList::open(Box::new(disk.clone())), Some(BOOT), true);
    assert!(go(&mut ui, &mut app, "#/settings/servers").is_empty());
    (ui, app)
}
fn add_server(ui: &mut Ui<Headless>, app: &mut App, address: &str, key: &str) {
    fill(ui, "Server", address);
    fill(ui, "Key", key);
    pump(ui, app);
    click(ui, "Add server");
    pump(ui, app);
}
fn saved(origin: &str, host_port: &str, key: &str) -> Server {
    Server { origin: origin.into(), host_port: host_port.into(), key: key.into() }
}

#[test]
fn an_address_is_an_https_origin() {
    let ok = |origin: &str, host_port: &str| Ok(Address { origin: origin.into(), host_port: host_port.into() });
    assert_eq!(parse_address(" https://Webb.Example/ "), ok("https://webb.example", "webb.example:443"));
    assert_eq!(parse_address("https://webb.example:8789"), ok("https://webb.example:8789", "webb.example:8789"));
    assert_eq!(parse_address("HTTPS://webb.example:443"), ok("https://webb.example", "webb.example:443"));
    for bad in ["", "webb.example", "http://webb.example", "https://", "https://me@webb.example", "https://webb.example:port", "https://webb.example:0", "https://we bb.example", "https://[::1]"] {
        assert_eq!(parse_address(bad), Err(AddressError::NotHttps), "{bad}");
    }
    for more in ["https://webb.example/page", "https://webb.example?v=1", "https://webb.example/#/tasks"] {
        assert_eq!(parse_address(more), Err(AddressError::OnlyAddress("https://webb.example".into())), "{more}");
    }
}

#[test]
fn a_key_goes_into_a_header_as_it_is() {
    assert!(key_is_whole("abc-DEF_123.xyz"));
    for bad in ["", "two words", "a;b", "a,b", "a\nb", "a\"b", "caf\u{e9}"] {
        assert!(!key_is_whole(bad), "{bad}");
    }
}

#[test]
fn a_server_has_an_origin() {
    assert_eq!(origin_of("webb3.tdf.sh:8789", true), "https://webb3.tdf.sh:8789");
    assert_eq!(origin_of("webb3.tdf.sh:443", true), "https://webb3.tdf.sh");
    assert_eq!(origin_of("10.0.2.2:80", false), "http://10.0.2.2");
    assert_eq!(origin_of("10.0.2.2:8000", false), "http://10.0.2.2:8000");
}

#[test]
fn the_list_comes_back_from_the_disk() {
    let disk = FakeDisk::default();
    let mut list = ServerList::open(Box::new(disk.clone()));
    assert!(list.current().is_none());
    let one = saved("https://one.example", "one.example:443", "k1");
    list.add(one.clone());
    list.add(saved("https://two.example", "two.example:443", "k2"));
    list.select(Some("https://one.example"));
    let list = ServerList::open(Box::new(disk.clone()));
    assert_eq!(list.saved().len(), 2);
    assert_eq!(list.current(), Some(&one));
}

#[test]
fn a_corrupt_list_counts_as_empty() {
    let disk = FakeDisk::default();
    disk.0.lock().unwrap().insert("servers.json".into(), b"{not json".to_vec());
    assert!(ServerList::open(Box::new(disk.clone())).saved().is_empty());
    disk.0.lock().unwrap().insert("servers.json".into(), br#"{"current":"https://gone.example","servers":[{"origin":"http://plain.example","key":"k"},{"origin":"https://bad.example","key":"two words"},{"origin":"https://ok.example","key":"k"}]}"#.to_vec());
    let list = ServerList::open(Box::new(disk));
    assert_eq!(list.saved(), &[saved("https://ok.example", "ok.example:443", "k")], "only what can be used");
    assert!(list.current().is_none());
}

#[test]
fn the_boot_server_is_in_use_and_cant_be_removed_or_signed_out_of() {
    let (mut ui, _app) = servers_page(&FakeDisk::default());
    assert!(says(&mut ui, BOOT));
    assert!(says(&mut ui, "In use"));
    assert!(shown(&mut ui, Role::Button, "Remove").is_none());
    assert!(shown(&mut ui, Role::Button, "Sign out").is_none());
    assert!(shown(&mut ui, Role::Button, "Switch").is_none());
}

#[test]
fn adding_a_server_keeps_its_key_and_goes_there() {
    let disk = FakeDisk::default();
    let (mut ui, mut app) = servers_page(&disk);
    add_server(&mut ui, &mut app, "https://new.example/", "the-key");
    assert!(app.take_switch());
    assert_eq!(app.take_servers().current(), Some(&saved("https://new.example", "new.example:443", "the-key")));
    assert_eq!(disk.file("servers.json").unwrap(), json!({"current": "https://new.example", "servers": [{"origin": "https://new.example", "key": "the-key"}]}));
    assert_eq!(field_text(&mut ui, "Key"), "");
    assert_eq!(field_text(&mut ui, "Server"), "");
}

#[test]
fn adding_says_whats_wrong_with_what_was_typed() {
    for (address, key, words) in [
        ("http://new.example", "k", "Enter an HTTPS server address."),
        ("https://new.example/page", "k", "Use only the server address: https://new.example"),
        ("https://new.example", "", "Paste a key for this server."),
        ("https://new.example", "two words", "Paste the whole key, with no spaces."),
    ] {
        let disk = FakeDisk::default();
        let (mut ui, mut app) = servers_page(&disk);
        add_server(&mut ui, &mut app, address, key);
        assert!(says(&mut ui, words), "{words}");
        assert!(!app.take_switch());
        assert!(disk.file("servers.json").is_none(), "{words}");
    }
}

#[test]
fn a_machine_without_certificates_cant_add_a_server() {
    let (mut ui, mut app) = opened_in("en", "http://boot.example:8000");
    app.set_servers(ServerList::in_memory(), Some("http://boot.example:8000"), false);
    go(&mut ui, &mut app, "#/settings/servers");
    add_server(&mut ui, &mut app, "https://new.example", "k");
    assert!(says(&mut ui, "This machine has no certificates for HTTPS servers."));
    assert!(!app.take_switch());
}

#[test]
fn a_key_typed_and_not_added_is_forgotten_on_leaving() {
    let (mut ui, mut app) = servers_page(&FakeDisk::default());
    fill(&mut ui, "Key", "half");
    pump(&mut ui, &mut app);
    go(&mut ui, &mut app, "#/settings/calls");
    go(&mut ui, &mut app, "#/settings/servers");
    assert_eq!(field_text(&mut ui, "Key"), "");
}

fn with_one_saved(in_use: &str) -> (FakeDisk, Ui<Headless>, App) {
    let disk = FakeDisk::default();
    let mut list = ServerList::open(Box::new(disk.clone()));
    list.add(saved("https://new.example", "new.example:443", "k"));
    list.select(None);
    let (mut ui, mut app) = opened_in("en", in_use);
    app.set_servers(list, Some(BOOT), true);
    go(&mut ui, &mut app, "#/settings/servers");
    (disk, ui, app)
}

#[test]
fn switching_goes_to_a_saved_server_and_is_remembered() {
    let (disk, mut ui, mut app) = with_one_saved(BOOT);
    click(&mut ui, "Switch");
    pump(&mut ui, &mut app);
    assert!(app.take_switch());
    assert_eq!(disk.file("servers.json").unwrap()["current"], "https://new.example");
    assert_eq!(app.take_servers().current(), Some(&saved("https://new.example", "new.example:443", "k")));
}

#[test]
fn switching_back_goes_to_the_boot_server() {
    let (disk, mut ui, mut app) = with_one_saved("https://new.example");
    click(&mut ui, "Switch");
    pump(&mut ui, &mut app);
    assert!(app.take_switch());
    assert_eq!(disk.file("servers.json").unwrap()["current"], Value::Null);
}

#[test]
fn removing_asks_first_and_forgets_the_key() {
    let (disk, mut ui, mut app) = with_one_saved(BOOT);
    click(&mut ui, "Remove");
    assert!(pump(&mut ui, &mut app).is_empty());
    answer_dialog(&mut ui, "Cancel");
    pump(&mut ui, &mut app);
    assert_eq!(disk.file("servers.json").unwrap()["servers"].as_array().unwrap().len(), 1);
    click(&mut ui, "Remove");
    pump(&mut ui, &mut app);
    answer_dialog(&mut ui, "Remove");
    assert!(pump(&mut ui, &mut app).is_empty(), "the server keeps the key for whatever else uses it");
    assert_eq!(disk.file("servers.json").unwrap()["servers"], json!([]));
    assert!(!app.take_switch());
    assert!(!says(&mut ui, "https://new.example"));
}

#[test]
fn removing_the_server_in_use_goes_to_the_boot_server() {
    let (_disk, mut ui, mut app) = with_one_saved("https://new.example");
    click(&mut ui, "Remove");
    pump(&mut ui, &mut app);
    answer_dialog(&mut ui, "Remove");
    pump(&mut ui, &mut app);
    assert!(app.take_switch());
    assert!(app.take_servers().current().is_none());
}

#[test]
fn a_key_for_the_boot_server_goes_in_front_of_the_boot_key() {
    let disk = FakeDisk::default();
    let (mut ui, mut app) = servers_page(&disk);
    add_server(&mut ui, &mut app, BOOT, "newer-key");
    assert!(app.take_switch());
    go(&mut ui, &mut app, "#/settings/device");
    go(&mut ui, &mut app, "#/settings/servers");
    let rows = ui.describe().into_iter().filter(|info| info.role == Role::Label && info.shown && info.name == BOOT).count();
    assert_eq!(rows, 1);
    assert!(shown(&mut ui, Role::Button, "Remove").is_some(), "forgetting it brings back the boot key");
}

#[test]
fn the_window_can_be_built_again_for_another_server() {
    let (mut ui, mut app) = opened();
    go(&mut ui, &mut app, "#/settings/device");
    app.dismantle(&mut ui);
    let mut app = App::build(&mut ui, random);
    app.set_origin("https://other.example".to_string());
    assert!(go(&mut ui, &mut app, "#/settings/device").is_empty());
    assert!(says(&mut ui, "https://other.example"));
    assert!(!says(&mut ui, ORIGIN));
}

// What the Webb section uses.

#[test]
fn the_last_display_choice_is_kept() {
    let disk = FakeDisk::default();
    let (mut ui, mut app) = opened();
    app.attach_store(&mut ui, Store::open(Box::new(disk.clone())));
    go(&mut ui, &mut app, "#/settings/webb");
    hear(&mut ui, &mut app, News::Answer(Answer::WebbDisplay(display(json!({"internal": false, "categories": {"tools": false}})))));
    app.finish();
    assert_eq!(disk.file("prefs.json").unwrap()["webb-display"], json!({"internal": false, "categories": {"tools": false}}));
}

// Links.

#[test]
fn a_link_in_a_task_opens_a_settings_page() {
    let (mut ui, mut app) = opened();
    let task = json!({"id": "a", "number": 1, "title": "T", "lifecycle": "done", "state": "idle", "createdAt": 1});
    hear(&mut ui, &mut app, News::Lists { sessions: vec![Session::parse(&task).unwrap()], inbox: vec![], permissions: vec![], machines: vec![] });
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let item = Item::parse(&json!({"id": "i", "ord": 1, "seq": 1, "kind": "agentMessage", "content": [{"type": "text", "text": "[it](#/phone)"}]})).unwrap();
    hear(&mut ui, &mut app, News::Page { session: "a".into(), page: Page { epoch: 1, head_seq: 5, has_more: false, items: vec![item], ..Page::default() }, older: false });
    let info = ui.describe().into_iter().find(|info| info.role == Role::Document).unwrap();
    let controls = ui.get(app.transcript()).unwrap().controls();
    let at = controls.iter().position(|control| plain(control) == "it").unwrap();
    ui.invoke(info.id, Action::Choose(at));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Phone);
}
