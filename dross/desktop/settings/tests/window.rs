//! The Settings window headless, against stand-in services: the Bluetooth service's fake backend, and settingsd's
//! own request handling over owners that take or refuse what they're given. What a person reads, and what the
//! controls ask.
use oscar_bluetooth_control::{
    Description, DiscoverRequest, Readiness, Status,
    fake::Fake,
    service::{Authority as BluetoothAuthority, Controller},
    wire::{Reply, Request as Wire},
};
use oscar_intl::Intl;
use oscar_settings::{Given, Machine, Page, ROW, Request, Search, Settings};
use oscar_settingsd::{
    keys::Key as SettingKey,
    service::{Authority, Keeper, Owners, Service},
    store::{Permissions, Settings as Store},
    wire::{self, Described, Message, op, status},
};
use oscar_text::TextSystem;
use oscar_ui::{Action, Event, Headless, Info, Input, Key, Mods, Role, Ui, UiOptions};
use std::{fs, path::Path};

fn window(width: u32, height: u32) -> Ui<Headless> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut text = TextSystem::new(1 << 20);
    text.register(Box::leak(fs::read(dir.join("fonts/NotoSans-Regular.ttf")).unwrap().into_boxed_slice()));
    let options = UiOptions { width, height, scale: 1, text, intl: Intl::new(&["en"]) };
    Ui::open(Headless::default(), options).unwrap()
}
fn opened(width: u32, height: u32, given: Given) -> (Ui<Headless>, Settings) {
    let mut ui = window(width, height);
    let settings = Settings::build(&mut ui, given, width);
    ui.frame().unwrap();
    (ui, settings)
}
fn with_settings() -> Given {
    Given { settings: true, ..Given::default() }
}

/// Everything shown, without the marks that keep a name's direction to itself.
fn shown(ui: &mut Ui<Headless>) -> Vec<Info> {
    ui.frame().unwrap();
    let mut all: Vec<Info> = ui.describe().into_iter().filter(|i| i.shown).collect();
    for info in &mut all {
        info.name.retain(|c| !matches!(c, '\u{2068}' | '\u{2069}'));
        info.value.retain(|c| !matches!(c, '\u{2068}' | '\u{2069}'));
    }
    all
}
/// Every word on the page showing, in order: not the search field or the list beside it.
fn words(ui: &mut Ui<Headless>) -> Vec<String> {
    shown(ui)
        .into_iter()
        .filter(|i| !i.name.is_empty() && i.role != Role::Navigation && !(i.role == Role::TextField && i.name == "Search"))
        .map(|i| i.name)
        .collect()
}
/// The list beside the page: its rows' titles, while it shows.
fn rows(ui: &mut Ui<Headless>) -> Vec<String> {
    shown(ui).into_iter().find(|i| i.role == Role::Navigation).map(|list| list.items.into_iter().map(|i| i.name).collect()).unwrap_or_default()
}
fn find(ui: &mut Ui<Headless>, role: Role, name: &str) -> Info {
    shown(ui).into_iter().find(|i| i.role == role && i.name == name).unwrap_or_else(|| panic!("no {role:?} {name}"))
}
/// What the window asks, from everything waiting.
fn drain(ui: &mut Ui<Headless>, settings: &mut Settings) -> Vec<Request> {
    let now = ui.backend().clock;
    let mut asked = Vec::new();
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return asked,
            event => asked.extend(settings.handle(ui, event, None, now)),
        }
    }
}
/// Whether an item is in a scroll area that fits the window, where what's below it is scrolled to.
fn scrolls(item: &Info, all: &[Info], height: u32) -> bool {
    all.iter().any(|area| {
        area.role == Role::ScrollArea
            && area.rect.y + area.rect.h as i32 <= height as i32
            && item.rect.y >= area.rect.y
            && item.rect.x >= area.rect.x
            && item.rect.x + item.rect.w as i32 <= area.rect.x + area.rect.w as i32
    })
}
fn click(ui: &mut Ui<Headless>, info: &Info) {
    let (x, y) = (info.rect.x + info.rect.w as i32 / 2, info.rect.y + info.rect.h as i32 / 2);
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Pointer { x, y, down: false });
}
fn press(ui: &mut Ui<Headless>, settings: &mut Settings, name: &str) -> Option<Request> {
    let button = find(ui, Role::Button, name);
    assert!(button.enabled, "{name}");
    click(ui, &button);
    drain(ui, settings).into_iter().next()
}
fn act(ui: &mut Ui<Headless>, settings: &mut Settings, role: Role, name: &str, action: Action) -> Vec<Request> {
    let control = find(ui, role, name);
    ui.invoke(control.id, action);
    drain(ui, settings)
}
/// Chooses a row of the list beside the page by its title, as a press does.
fn choose(ui: &mut Ui<Headless>, settings: &mut Settings, title: &str) {
    let list = shown(ui).into_iter().find(|i| i.role == Role::Navigation).expect("the list shows");
    let row = list.items.iter().position(|i| i.name == title).unwrap_or_else(|| panic!("no row {title}"));
    ui.invoke(list.id, Action::Choose(row));
    drain(ui, settings);
}
fn search(ui: &mut Ui<Headless>, settings: &mut Settings, text: &str) {
    ui.input(Input::press(Key::Character('f'), Mods(Mods::CTRL)));
    drain(ui, settings);
    let field = find(ui, Role::TextField, "Search");
    assert!(field.focused, "Ctrl-F goes to the search field");
    ui.invoke(field.id, Action::SetValue(text.to_string()));
    drain(ui, settings);
}

/// settingsd's owners, as the stand-in machine has them.
#[derive(Default)]
struct Machine_ {
    /// Keys whose owner isn't on this machine.
    absent: Vec<&'static str>,
    refuse: Vec<&'static str>,
}
impl Owners for Machine_ {
    fn present(&self, key: &SettingKey) -> bool {
        !self.absent.contains(&key.name)
    }
    fn apply(&mut self, key: &'static SettingKey, _: &Keeper) -> bool {
        !self.refuse.contains(&key.name)
    }
}
fn settingsd(saved: &str, absent: &[&'static str]) -> Service<Machine_> {
    let keeper = Keeper::new(Store::parse(saved), Permissions::default(), |_| None);
    let mut service = Service::new(keeper, Machine_ { absent: absent.to_vec(), refuse: Vec::new() });
    service.keeper.report("brightness", "60");
    service
}
fn describe(service: &mut Service<Machine_>) -> Vec<Described> {
    let reply = service.handle(Authority::Change, &Message::request(op::DESCRIBE, 1, ""));
    wire::described(&reply.body)
}
/// Does what the program does with a request to settingsd, and shows the answer.
fn carry(ui: &mut Ui<Headless>, settings: &mut Settings, service: &mut Service<Machine_>, request: &Request) {
    match request {
        Request::Set(key, value) => {
            let reply = service.handle(Authority::Change, &Message::request(op::SET, 1, &format!("{key} {value}")));
            if reply.word == status::DONE {
                settings.changed(ui, key, &reply.body);
            } else {
                settings.refused(ui, key, Some(&reply.body).filter(|b| !b.is_empty()).map(String::as_str));
            }
        }
        Request::Reset(_) | Request::ResetAll => {
            let body = match request {
                Request::Reset(key) => key.as_str(),
                _ => "all",
            };
            service.handle(Authority::Change, &Message::request(op::RESET, 1, body));
            let described = describe(service);
            settings.show_settings(ui, Some(&described));
        }
        other => panic!("not settingsd's: {other:?}"),
    }
}
/// The window with every key settingsd describes for a machine with a battery.
fn everything(width: u32, height: u32) -> (Ui<Headless>, Settings, Service<Machine_>) {
    let (mut ui, mut settings) = opened(width, height, with_settings());
    let mut service = settingsd("", &[]);
    let described = describe(&mut service);
    settings.show_settings(&mut ui, Some(&described));
    (ui, settings, service)
}

// The list and which pages it has.

#[test]
fn a_page_is_listed_only_for_what_this_machine_has() {
    let (mut ui, _) = opened(720, 480, Given::default());
    assert_eq!(rows(&mut ui), ["About"]);

    let (mut ui, mut settings, _) = everything(720, 480);
    assert_eq!(
        rows(&mut ui),
        ["Sound", "Display", "Keyboard", "Pointer", "Date & Time", "Accessibility", "Permissions", "About", "Advanced", "All Settings"]
    );
    assert_eq!(words(&mut ui)[0], "Sound", "the first page shows");

    // No audio and no display owner: no Sound, no Display.
    let mut service = settingsd("", &["volume", "mute", "background", "brightness", "display-off-battery", "display-off-charger"]);
    let described = describe(&mut service);
    settings.show_settings(&mut ui, Some(&described));
    assert_eq!(rows(&mut ui), ["Keyboard", "Pointer", "Date & Time", "Accessibility", "Permissions", "About", "Advanced", "All Settings"]);
    assert_eq!(words(&mut ui)[0], "Keyboard", "a page that went shows the first that's left");

    let (mut ui, _) = opened(720, 480, Given { wifi: Some(0), bluetooth: true, ..with_settings() });
    assert_eq!(&rows(&mut ui)[..2], ["Wi-Fi", "Bluetooth"]);
}

#[test]
fn a_service_that_stops_answering_leaves_its_pages_listed_and_disabled() {
    let (mut ui, mut settings, _) = everything(720, 480);
    choose(&mut ui, &mut settings, "Display");
    settings.show_settings(&mut ui, None);
    let shown = words(&mut ui);
    assert_eq!(&shown[..2], ["Display", "Display isn't responding."]);
    assert!(!find(&mut ui, Role::Slider, "Brightness").enabled);
    assert!(rows(&mut ui).contains(&"Display".to_string()));
    // Back again, it can be used.
    let mut service = settingsd("", &[]);
    let described = describe(&mut service);
    settings.show_settings(&mut ui, Some(&described));
    assert_eq!(words(&mut ui)[1], "Brightness");
    assert!(find(&mut ui, Role::Slider, "Brightness").enabled);
}

// Each page.

#[test]
fn sound_sets_the_volume_and_mute() {
    let (mut ui, mut settings, mut service) = everything(720, 480);
    choose(&mut ui, &mut settings, "Sound");
    assert_eq!(words(&mut ui), ["Sound", "Volume", "Volume", "Mute"]);
    assert_eq!(find(&mut ui, Role::Slider, "Volume").value, "50");
    let asked = act(&mut ui, &mut settings, Role::Slider, "Volume", Action::SetValue("70".into()));
    assert_eq!(asked, [Request::Set("volume".into(), "70".into())]);
    carry(&mut ui, &mut settings, &mut service, &asked[0]);
    let asked = act(&mut ui, &mut settings, Role::Checkbox, "Mute", Action::Activate);
    assert_eq!(asked, [Request::Set("mute".into(), "1".into())]);
    // A change made elsewhere shows.
    assert!(settings.show_value(&mut ui, "volume", "20"));
    assert_eq!(find(&mut ui, Role::Slider, "Volume").value, "20");
}

#[test]
fn display_has_two_turn_off_times_with_a_battery_and_one_without() {
    let (mut ui, mut settings, mut service) = everything(720, 480);
    choose(&mut ui, &mut settings, "Display");
    assert_eq!(words(&mut ui), ["Display", "Brightness", "Brightness", "Desktop background", "Desktop background", "Turn display off", "On battery", "On battery", "On charger", "On charger"]);
    assert_eq!(find(&mut ui, Role::Select, "On battery").value, "2 minutes");
    assert_eq!(find(&mut ui, Role::Select, "On charger").value, "10 minutes");
    let select = find(&mut ui, Role::Select, "On battery");
    let asked = settings.handle(&mut ui, Event::RowChosen(select.id, 6), None, 0);
    assert_eq!(asked, Some(Request::Set("display-off-battery".into(), "never".into())));
    carry(&mut ui, &mut settings, &mut service, asked.as_ref().unwrap());
    assert_eq!(find(&mut ui, Role::Select, "On battery").value, "Never");
    let asked = act(&mut ui, &mut settings, Role::Slider, "Brightness", Action::SetValue("1".into()));
    assert_eq!(asked, [Request::Set("brightness".into(), "1".into())]);

    // No battery: settingsd doesn't describe its time, and one row sets the charger's.
    let mut service = settingsd("", &["display-off-battery"]);
    let described = describe(&mut service);
    settings.show_settings(&mut ui, Some(&described));
    assert_eq!(words(&mut ui), ["Display", "Brightness", "Brightness", "Desktop background", "Desktop background", "Turn display off after", "On charger"]);
    let select = find(&mut ui, Role::Select, "On charger");
    let asked = settings.handle(&mut ui, Event::RowChosen(select.id, 0), None, 0);
    assert_eq!(asked, Some(Request::Set("display-off-charger".into(), "60".into())));
    // A battery found later: its key arrives as a Watch event before any Describe has it.
    assert!(!settings.show_value(&mut ui, "display-off-battery", "120"));
}

#[test]
fn a_refused_change_goes_back_with_a_line_saying_so() {
    let (mut ui, mut settings, mut service) = everything(720, 480);
    choose(&mut ui, &mut settings, "Display");
    service.owners.refuse.push("brightness");
    let asked = act(&mut ui, &mut settings, Role::Slider, "Brightness", Action::SetValue("90".into()));
    assert_eq!(find(&mut ui, Role::Slider, "Brightness").value, "90");
    carry(&mut ui, &mut settings, &mut service, &asked[0]);
    assert_eq!(find(&mut ui, Role::Slider, "Brightness").value, "60", "back to settingsd's value");
    assert_eq!(words(&mut ui)[1], "Couldn't change Brightness.");
    // The next change that goes through clears it.
    service.owners.refuse.clear();
    let asked = act(&mut ui, &mut settings, Role::Slider, "Brightness", Action::SetValue("80".into()));
    carry(&mut ui, &mut settings, &mut service, &asked[0]);
    assert_eq!(words(&mut ui)[1], "Brightness");
}

#[test]
fn keyboard_keeps_one_layout_and_says_how_to_switch_between_more() {
    let (mut ui, mut settings, mut service) = everything(720, 480);
    choose(&mut ui, &mut settings, "Keyboard");
    assert_eq!(words(&mut ui), ["Keyboard", "Layouts", "U.S.", "U.S. International", "Arabic", "Delay before repeat", "Delay before repeat", "Repeat speed", "Repeat speed"]);
    let us = find(&mut ui, Role::Checkbox, "U.S.");
    assert!(us.state.checked && !us.enabled, "the only one stays checked");
    let asked = act(&mut ui, &mut settings, Role::Checkbox, "Arabic", Action::Activate);
    assert_eq!(asked, [Request::Set("layout".into(), "us,ar".into())]);
    carry(&mut ui, &mut settings, &mut service, &asked[0]);
    assert!(words(&mut ui).contains(&"Press Cmd+Shift+Space to switch.".to_string()), "{:?}", words(&mut ui));
    assert!(find(&mut ui, Role::Checkbox, "U.S.").enabled);
    let asked = act(&mut ui, &mut settings, Role::Checkbox, "U.S.", Action::Activate);
    assert_eq!(asked, [Request::Set("layout".into(), "ar".into())]);
    let asked = act(&mut ui, &mut settings, Role::Slider, "Delay before repeat", Action::SetValue("350".into()));
    assert_eq!(asked, [Request::Set("key-repeat-delay".into(), "350".into())]);
    let asked = act(&mut ui, &mut settings, Role::Slider, "Repeat speed", Action::SetValue("40".into()));
    assert_eq!(asked, [Request::Set("key-repeat-rate".into(), "40".into())]);
}

#[test]
fn pointer_and_date_and_time() {
    let (mut ui, mut settings, _) = everything(720, 480);
    choose(&mut ui, &mut settings, "Pointer");
    assert_eq!(words(&mut ui), ["Pointer", "Pointer speed", "Pointer speed", "Natural scrolling"]);
    let natural = find(&mut ui, Role::Checkbox, "Natural scrolling");
    assert!(!natural.state.checked);
    assert_eq!(act(&mut ui, &mut settings, Role::Checkbox, "Natural scrolling", Action::Activate), [Request::Set("natural-scroll".into(), "1".into())]);
    assert_eq!(act(&mut ui, &mut settings, Role::Slider, "Pointer speed", Action::SetValue("8".into())), [Request::Set("pointer-speed".into(), "8".into())]);

    choose(&mut ui, &mut settings, "Date & Time");
    let shown = words(&mut ui);
    assert_eq!(&shown[..3], ["Date & Time", "24-hour clock", "Time zone"]);
    assert!(find(&mut ui, Role::Checkbox, "24-hour clock").state.checked);
    assert_eq!(act(&mut ui, &mut settings, Role::Checkbox, "24-hour clock", Action::Activate), [Request::Set("clock".into(), "12".into())]);
    let zones = find(&mut ui, Role::List, "Time zones");
    assert_eq!(zones.value, "America/Los Angeles");
    let tokyo = zones.items.iter().position(|i| i.value == "Asia/Tokyo").unwrap();
    ui.invoke(zones.id, Action::Choose(tokyo));
    drain(&mut ui, &mut settings);
    assert_eq!(press(&mut ui, &mut settings, "Set"), Some(Request::Set("timezone".into(), "Asia/Tokyo".into())));
    // A zone set elsewhere is chosen here.
    settings.show_value(&mut ui, "timezone", "Europe/Paris");
    assert_eq!(find(&mut ui, Role::List, "Time zones").value, "Europe/Paris");
}

#[test]
fn permissions_list_what_shell_programs_may_use_with_remove() {
    let (mut ui, mut settings, _) = everything(720, 480);
    choose(&mut ui, &mut settings, "Permissions");
    assert_eq!(words(&mut ui), ["Permissions", "Nothing allowed."]);
    let lines = ["shell microphone allow".to_string(), "shell camera allow".to_string(), "shell bluetooth allow".to_string(),
                 "shell wifi allow".to_string()];
    settings.show_grants(&mut ui, Some(&lines));
    assert_eq!(words(&mut ui), ["Permissions", "Programs started from a shell can use:", "Microphone", "Remove", "camera", "Remove", "Bluetooth", "Remove",
                                "Wi-Fi", "Remove"]);
    assert_eq!(press(&mut ui, &mut settings, "Remove"), Some(Request::Revoke("shell microphone allow".into())));
}

#[test]
fn about_shows_what_is_known_and_copies_it() {
    let machine = Machine {
        version: oscar_settings::pages::about::version(Some("9173a864d"), Some(1_794_657_600)),
        model: Some(oscar_settings::pages::about::model("apple,j413")),
        chip: oscar_settings::pages::about::chip(33042),
        processors: Some(8),
        memory: Some(16 << 30),
        storage: Some((4_000_000_000, 600_000_000)),
    };
    let (mut ui, mut settings) = opened(720, 480, Given { machine, ..Given::default() });
    assert_eq!(
        words(&mut ui),
        ["About", "Version", "9173a864d, 2026-11-14", "Model", "MacBook Air (M2, 2022)", "Chip", "Apple M2", "Processors", "8", "Memory", "16 GB", "Storage used", "3 GB", "Storage free", "600 MB", "Copy"]
    );
    press(&mut ui, &mut settings, "Copy");
    assert_eq!(
        ui.clipboard(),
        "Version: 9173a864d, 2026-11-14\nModel: MacBook Air (M2, 2022)\nChip: Apple M2\nProcessors: 8\nMemory: 16 GB\nStorage used: 3 GB\nStorage free: 600 MB\n"
    );
    // Only what's known.
    let (mut ui, _) = opened(720, 480, Given { machine: Machine { processors: Some(4), ..Machine::default() }, ..Given::default() });
    assert_eq!(words(&mut ui), ["About", "Processors", "4", "Copy"]);
}

#[test]
fn all_settings_lists_every_key_and_edits_the_one_chosen() {
    let (mut ui, mut settings) = opened(720, 480, with_settings());
    let mut service = settingsd("key-repeat-delay 350\n", &[]);
    let described = describe(&mut service);
    settings.show_settings(&mut ui, Some(&described));
    choose(&mut ui, &mut settings, "All Settings");
    let list = find(&mut ui, Role::List, "All Settings");
    let names: Vec<&str> = list.items.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, described.iter().map(|d| d.name.as_str()).collect::<Vec<_>>());
    let delay = list.items.iter().position(|i| i.name == "key-repeat-delay").unwrap();
    ui.invoke(list.id, Action::Choose(delay));
    drain(&mut ui, &mut settings);
    let shown = words(&mut ui);
    assert!(shown.ends_with(&["key-repeat-delay".into(), "key-repeat-delay".into(), "Default 500".into(), "Reset".into()]), "{shown:?}");
    assert_eq!(find(&mut ui, Role::NumberField, "key-repeat-delay").value, "350");
    // Only a whole value in range is sent: typing 350 passes through 3 and 35.
    let field = find(&mut ui, Role::NumberField, "key-repeat-delay");
    click(&mut ui, &field);
    ui.input(Input::press(Key::Character('a'), Mods(Mods::CTRL)));
    ui.type_text("3");
    ui.type_text("5");
    assert!(drain(&mut ui, &mut settings).is_empty());
    ui.type_text("0");
    assert_eq!(drain(&mut ui, &mut settings), [Request::Set("key-repeat-delay".into(), "350".into())]);
    let asked = act(&mut ui, &mut settings, Role::NumberField, "key-repeat-delay", Action::SetValue("400".into()));
    assert_eq!(asked, [Request::Set("key-repeat-delay".into(), "400".into())]);
    assert_eq!(press(&mut ui, &mut settings, "Reset"), Some(Request::Reset("key-repeat-delay".into())));
    carry(&mut ui, &mut settings, &mut service, &Request::Reset("key-repeat-delay".into()));
    assert!(!find(&mut ui, Role::Button, "Reset").enabled, "nothing to reset");

    // A flag is a checkbox.
    let list = find(&mut ui, Role::List, "All Settings");
    let mute = list.items.iter().position(|i| i.name == "mute").unwrap();
    ui.invoke(list.id, Action::Choose(mute));
    drain(&mut ui, &mut settings);
    assert_eq!(act(&mut ui, &mut settings, Role::Checkbox, "mute", Action::Activate), [Request::Set("mute".into(), "1".into())]);

    // Reset All asks first, and Cancel is what Enter does.
    assert_eq!(press(&mut ui, &mut settings, "Reset All…"), None);
    let question = settings.reset_all_question().cloned().expect("it asks");
    let asked = ui.describe_dialog(question.id());
    assert!(asked.iter().any(|i| i.name == "Reset all settings?" || i.name == "Every setting returns to its default."), "{asked:?}");
    let dialog = ui.dialog_window().unwrap();
    assert!(dialog.find(Role::Button, "Cancel").unwrap().focused);
    dialog.input(Input::press(Key::Enter, Mods::default()));
    assert!(drain(&mut ui, &mut settings).is_empty());
    assert!(ui.dialog_window().is_none());
    press(&mut ui, &mut settings, "Reset All…");
    let dialog = ui.dialog_window().unwrap();
    let reset = dialog.find(Role::Button, "Reset").unwrap();
    click(dialog, &reset);
    assert_eq!(drain(&mut ui, &mut settings), [Request::ResetAll]);
}

// The narrow layout and search.

#[test]
fn a_narrow_window_takes_turns_with_back_and_escape() {
    let (mut ui, mut settings, _) = everything(354, 673);
    assert_eq!(settings.showing(), None, "it opens on the list");
    assert!(words(&mut ui).is_empty());
    choose(&mut ui, &mut settings, "Display");
    assert_eq!(settings.showing(), Some(Page::Display));
    assert!(rows(&mut ui).is_empty(), "the list makes way");
    assert_eq!(&words(&mut ui)[..3], ["Back", "Display", "Brightness"]);
    press(&mut ui, &mut settings, "Back");
    assert_eq!(settings.showing(), None);
    choose(&mut ui, &mut settings, "Keyboard");
    ui.input(Input::press(Key::Escape, Mods::default()));
    drain(&mut ui, &mut settings);
    assert_eq!(settings.showing(), None);
    assert!(!rows(&mut ui).is_empty());
    // Widened, both show.
    choose(&mut ui, &mut settings, "Pointer");
    settings.handle(&mut ui, Event::Resized { width: 720, height: 480 }, None, 0);
    assert!(!rows(&mut ui).is_empty());
    assert_eq!(words(&mut ui)[0], "Pointer");
}

#[test]
fn a_narrow_window_puts_labels_above_their_controls() {
    // Where the pointer speed's label is, against its slider: beside it, or above it.
    let above = |ui: &mut Ui<Headless>| {
        let label = find(ui, Role::Label, "Pointer speed");
        let slider = find(ui, Role::Slider, "Pointer speed");
        let natural = find(ui, Role::Checkbox, "Natural scrolling");
        // A control that names itself has no empty line above it.
        assert!(natural.rect.y - (slider.rect.y + slider.rect.h as i32) < 2 * ROW as i32, "{natural:?} after {slider:?}");
        if label.rect.y + label.rect.h as i32 <= slider.rect.y {
            assert!(slider.rect.x <= label.rect.x + 1, "under it, from the same edge");
            true
        } else {
            assert!(slider.rect.x > label.rect.x + label.rect.w as i32, "beside it");
            false
        }
    };
    let (mut ui, mut settings, _) = everything(720, 480);
    choose(&mut ui, &mut settings, "Pointer");
    assert!(!above(&mut ui));
    settings.handle(&mut ui, Event::Resized { width: 400, height: 480 }, None, 0);
    assert!(above(&mut ui), "narrowed, the label goes above");
    settings.handle(&mut ui, Event::Resized { width: 720, height: 480 }, None, 0);
    assert!(!above(&mut ui), "widened, beside again");
    let (mut ui, mut settings, _) = everything(354, 673);
    choose(&mut ui, &mut settings, "Pointer");
    assert!(above(&mut ui), "a phone");
}

#[test]
fn search_finds_pages_and_settings_and_the_app_itself() {
    let (mut ui, mut settings, _) = everything(720, 480);
    search(&mut ui, &mut settings, "bright");
    let list = shown(&mut ui).into_iter().find(|i| i.role == Role::Navigation).unwrap();
    assert_eq!(list.items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["Brightness"]);
    choose(&mut ui, &mut settings, "Brightness");
    assert_eq!(settings.showing(), Some(Page::Display));
    assert!(find(&mut ui, Role::Slider, "Brightness").focused);

    search(&mut ui, &mut settings, "KEY");
    assert_eq!(rows(&mut ui), ["Keyboard", "High-contrast keyboard focus"]);
    search(&mut ui, &mut settings, "repeat");
    assert_eq!(rows(&mut ui), ["Delay before repeat", "Repeat speed"]);
    search(&mut ui, &mut settings, "system pref");
    assert_eq!(rows(&mut ui).len(), 10, "every page");
    search(&mut ui, &mut settings, "Preferences");
    assert!(rows(&mut ui).contains(&"Sound".to_string()));
    search(&mut ui, &mut settings, "zzz");
    assert_eq!(rows(&mut ui), ["No results"]);
    // Escape clears it.
    ui.input(Input::press(Key::Escape, Mods::default()));
    drain(&mut ui, &mut settings);
    assert_eq!(rows(&mut ui).len(), 10);
}

#[test]
fn a_setting_found_opens_its_page() {
    let (mut ui, mut settings, _) = everything(720, 480);
    search(&mut ui, &mut settings, "time zone");
    assert_eq!(rows(&mut ui), ["Time zone"]);
    choose(&mut ui, &mut settings, "Time zone");
    assert_eq!(settings.showing(), Some(Page::DateTime));
}

// Sizes.

#[test]
fn every_page_fits_a_desk_a_small_window_and_a_phone_with_rows_a_finger_can_press() {
    for (width, height) in [(720, 480), (520, 480), (354, 673)] {
        let given = Given { bluetooth: true, wifi: Some(oscar_wifi_control::capability::SET_RADIO), ..with_settings() };
        let (mut ui, mut settings) = opened(width, height, given);
        let mut service = settingsd("layout us,ar\n", &[]);
        let described = describe(&mut service);
        settings.show_settings(&mut ui, Some(&described));
        settings.show_grants(&mut ui, Some(&["shell microphone allow".to_string()]));
        let mut bluetooth = Controller::new(Fake::default());
        let description = describe_bluetooth(&mut bluetooth);
        let on = bluetooth_status(&mut bluetooth, Wire::Status);
        settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
        for page in settings.listed() {
            settings.open(&mut ui, page);
            let all = shown(&mut ui);
            for item in &all {
                if matches!(item.role, Role::Button | Role::Checkbox | Role::Select | Role::Slider) {
                    assert!(item.rect.h >= ROW, "{} on {page:?} at {width} is {} high", item.name, item.rect.h);
                }
                if matches!(item.role, Role::List | Role::Navigation) {
                    for row in item.items.iter().filter(|r| r.role == Role::ListItem) {
                        assert!(row.rect.h >= ROW, "{} in {} at {width}", row.name, item.name);
                    }
                    continue;
                }
                if item.name.is_empty() || item.role == Role::ScrollArea {
                    continue;
                }
                assert!(item.rect.x >= 0 && item.rect.x + item.rect.w as i32 <= width as i32, "{} on {page:?} at {width}", item.name);
                assert!(item.rect.y + item.rect.h as i32 <= height as i32 || scrolls(item, &all, height), "{} on {page:?} is cut off at {width}x{height}", item.name);
            }
        }
    }
}

// Bluetooth, as before it had a page of its own.

fn ask(service: &mut Controller<Fake>, request: Wire) -> Reply {
    service.handle(BluetoothAuthority::Manage, request, 0).unwrap()
}
fn describe_bluetooth(service: &mut Controller<Fake>) -> Description {
    match ask(service, Wire::Describe) {
        Reply::Describe(d) => d,
        other => panic!("{other:?}"),
    }
}
fn bluetooth_status(service: &mut Controller<Fake>, request: Wire) -> Status {
    match ask(service, request) {
        Reply::Status(s) => s,
        other => panic!("{other:?}"),
    }
}
fn bluetooth(width: u32, height: u32) -> (Ui<Headless>, Settings) {
    let (mut ui, mut settings) = opened(width, height, Given { bluetooth: true, ..Given::default() });
    settings.open(&mut ui, Page::Bluetooth);
    (ui, settings)
}
/// The Bluetooth page's words, after the Back button a narrow window has.
fn page_words(ui: &mut Ui<Headless>) -> Vec<String> {
    words(ui).into_iter().skip_while(|w| w == "Back").collect()
}

#[test]
fn power_and_a_search_list_what_was_found_on_the_window() {
    let (mut ui, mut settings) = bluetooth(340, 420);
    let mut service = Controller::new(Fake::default());
    let description = describe_bluetooth(&mut service);
    bluetooth_status(&mut service, Wire::SetPower(false));
    let off = bluetooth_status(&mut service, Wire::Status);
    settings.show_bluetooth(&mut ui, Some(description), Some(off), false);
    assert_eq!(page_words(&mut ui), ["Bluetooth", "Off", "Turn On", "Search for Devices"]);
    let search = find(&mut ui, Role::Button, "Search for Devices");
    assert!(!search.enabled, "nothing to search with while it's off");

    assert_eq!(press(&mut ui, &mut settings, "Turn On"), Some(Request::Power(true)));
    let on = bluetooth_status(&mut service, Wire::SetPower(true));
    settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
    assert_eq!(page_words(&mut ui), ["Bluetooth", "On", "Turn Off", "Search for Devices"]);

    assert_eq!(press(&mut ui, &mut settings, "Search for Devices"), Some(Request::Search));
    let Reply::Discover(page) = ask(&mut service, Wire::Discover(DiscoverRequest { generation: 0, cursor: 0 })) else { panic!() };
    settings.show_found(&mut ui, Some(Search::Running), &page.entries[..2]);
    assert!(settings.searching());
    assert_eq!(page_words(&mut ui), ["Bluetooth", "On", "Turn Off", "Search for Devices", "Searching", "Fake Keyboard", "Pair", "Fake Mouse", "Pair"]);
    settings.show_found(&mut ui, Some(Search::from(page.state)), &page.entries);
    assert!(!settings.searching());
    let shown = page_words(&mut ui);
    // Pair where a device can be: connectable ones.
    for name in ["Fake Keyboard", "Fake Mouse", "Fake Phone", "Unnamed device"] {
        assert!(shown.contains(&name.to_string()), "{name} in {shown:?}");
    }
    let pairs = shown.iter().filter(|w| *w == "Pair").count();
    let connectable = page.entries.iter().filter(|d| d.flags & oscar_bluetooth_control::flag::CONNECTABLE != 0).count();
    assert_eq!(pairs, connectable);

    // Off, what was found goes from the window.
    assert_eq!(press(&mut ui, &mut settings, "Turn Off"), Some(Request::Power(false)));
    let off = bluetooth_status(&mut service, Wire::SetPower(false));
    settings.show_bluetooth(&mut ui, Some(description), Some(off), false);
    assert_eq!(page_words(&mut ui), ["Bluetooth", "Off", "Turn On", "Search for Devices"]);
}

#[test]
fn a_power_change_holds_its_button_until_it_is_done() {
    let (mut ui, mut settings) = bluetooth(340, 420);
    let mut service = Controller::new(Fake::default());
    let description = describe_bluetooth(&mut service);
    let on = bluetooth_status(&mut service, Wire::Status);
    settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
    assert_eq!(press(&mut ui, &mut settings, "Turn Off"), Some(Request::Power(false)));
    // Still on while the controller shuts down.
    settings.show_bluetooth(&mut ui, Some(description), Some(on), true);
    assert!(!find(&mut ui, Role::Button, "Turn Off").enabled);
}

#[test]
fn not_responding_when_describe_says_so_or_the_service_has_gone() {
    let (mut ui, mut settings) = bluetooth(340, 420);
    assert_eq!(page_words(&mut ui), ["Bluetooth", "Bluetooth isn't responding."]);
    let mut service = Controller::new(Fake::default());
    let description = Description { readiness: Readiness::Unavailable, ..describe_bluetooth(&mut service) };
    let on = bluetooth_status(&mut service, Wire::Status);
    settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
    assert_eq!(page_words(&mut ui), ["Bluetooth", "Bluetooth isn't responding."]);
    // What Describe leaves out isn't offered: a controller that can only switch on and off has no search.
    let description = Description { operations: oscar_bluetooth_control::operation::POWER, ..describe_bluetooth(&mut service) };
    settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
    assert_eq!(page_words(&mut ui), ["Bluetooth", "On", "Turn Off"]);
}

#[test]
fn the_bluetooth_page_fits_a_desk_and_a_phone_with_buttons_a_finger_can_press() {
    for (width, height) in [(340, 420), (354, 673), (354, 643), (720, 480)] {
        let (mut ui, mut settings) = bluetooth(width, height);
        let mut service = Controller::new(Fake::default());
        let description = describe_bluetooth(&mut service);
        let on = bluetooth_status(&mut service, Wire::Status);
        settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
        let Reply::Discover(page) = ask(&mut service, Wire::Discover(DiscoverRequest { generation: 0, cursor: 0 })) else { panic!() };
        settings.show_found(&mut ui, Some(Search::Complete), &page.entries);
        let all = shown(&mut ui);
        let pane = if width < oscar_settings::NARROW_BELOW { width } else { find(&mut ui, Role::Button, "Turn Off").rect.w + 24 };
        for button in all.iter().filter(|i| i.role == Role::Button) {
            // The page's own buttons span it; a device row's are at least a finger square.
            let row = matches!(button.name.as_str(), "Pair" | "Back");
            assert!(button.rect.h >= ROW && button.rect.w >= if row { ROW } else { pane - 24 }, "{} {:?}", button.name, button.rect);
        }
        for item in all.iter().filter(|i| !i.name.is_empty() && i.role != Role::ScrollArea) {
            assert!(item.rect.x >= 0 && item.rect.x + item.rect.w as i32 <= width as i32, "{} at {width}", item.name);
            if item.role != Role::Navigation {
                assert!(item.rect.y + item.rect.h as i32 <= height as i32 || scrolls(item, &all, height), "{} is cut off at {width}x{height}", item.name);
            }
        }
    }
}

#[test]
fn pairing_shows_the_passkey_and_a_paired_device_can_be_connected_and_forgotten() {
    use oscar_bluetooth_control::{Pairing, PairingState};
    let (mut ui, mut settings) = bluetooth(340, 420);
    let mut service = Controller::new(Fake::default());
    let description = describe_bluetooth(&mut service);
    let on = bluetooth_status(&mut service, Wire::Status);
    settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
    let Reply::Discover(page) = ask(&mut service, Wire::Discover(DiscoverRequest { generation: 0, cursor: 0 })) else { panic!() };
    settings.show_found(&mut ui, Some(Search::Complete), &page.entries);
    let keyboard = page.entries.iter().find(|d| d.name.as_str() == "Fake Keyboard").unwrap().id;
    // The first Pair is the keyboard's.
    assert_eq!(press(&mut ui, &mut settings, "Pair"), Some(Request::Pair(keyboard)));

    settings.show_pairing(&mut ui, Pairing { state: PairingState::DisplayPasskey, device: Some(keyboard), passkey: Some(42) });
    let shown = page_words(&mut ui);
    assert!(shown.iter().any(|w| w.starts_with("Type") && w.contains("000042") && w.ends_with("then press Return")), "{shown:?}");
    // No second pairing meanwhile.
    assert!(self::shown(&mut ui).into_iter().filter(|i| i.name == "Pair").all(|i| !i.enabled));

    settings.show_pairing(&mut ui, Pairing { state: PairingState::Paired, device: Some(keyboard), passkey: None });
    let mut paired = page.entries.iter().find(|d| d.id == keyboard).copied().unwrap();
    paired.flags |= oscar_bluetooth_control::flag::PAIRED | oscar_bluetooth_control::flag::CONNECTED;
    settings.show_paired(&mut ui, &[paired]);
    let shown = page_words(&mut ui);
    assert_eq!(&shown[4..8], ["Paired Devices", "Fake Keyboard", "Disconnect", "Forget"]);
    assert!(shown.contains(&"Paired".to_string()));
    // Away, it comes back by itself: nothing to press but Forget.
    let mut away = paired;
    away.flags = (away.flags & !oscar_bluetooth_control::flag::CONNECTED) | oscar_bluetooth_control::flag::RECONNECTS;
    settings.show_paired(&mut ui, &[away]);
    assert_eq!(&page_words(&mut ui)[4..7], ["Paired Devices", "Fake Keyboard", "Forget"]);
    settings.show_paired(&mut ui, &[paired]);
    assert_eq!(press(&mut ui, &mut settings, "Disconnect"), Some(Request::Disconnect(keyboard)));
    // Disconnected on purpose: Connect brings it back.
    paired.flags &= !oscar_bluetooth_control::flag::CONNECTED;
    settings.show_paired(&mut ui, &[paired]);
    assert_eq!(press(&mut ui, &mut settings, "Connect"), Some(Request::Connect(keyboard)));
    assert_eq!(press(&mut ui, &mut settings, "Forget"), Some(Request::Forget(keyboard)));
    settings.show_paired(&mut ui, &[]);
    assert!(!page_words(&mut ui).contains(&"Paired Devices".to_string()));

    settings.show_pairing(&mut ui, Pairing { state: PairingState::Failed, device: Some(keyboard), passkey: None });
    assert!(page_words(&mut ui).contains(&"Pairing failed".to_string()));
}

/// aarch64/phone.py's check taps Wi-Fi and Bluetooth by where they are in the 6T's window (348 by 752): the list's
/// first row (Wi-Fi), the page's Back, the second row (Bluetooth), then that page's two buttons. Their middles, from
/// the top of the window's content, are those it uses.
#[test]
fn the_phone_check_finds_bluetooth_where_it_taps() {
    let given = Given { wifi: Some(oscar_wifi_control::capability::ALL), bluetooth: true, settings: true, ..Given::default() };
    let (mut ui, mut settings) = opened(348, 752, given);
    let middle = |rect: oscar_ui::Rect| rect.y + rect.h as i32 / 2;
    let list = find(&mut ui, Role::Navigation, "Settings");
    assert_eq!((list.items[0].name.as_str(), middle(list.items[0].rect)), ("Wi-Fi", 80));
    assert_eq!((list.items[1].name.as_str(), middle(list.items[1].rect)), ("Bluetooth", 80 + ROW as i32));
    settings.open(&mut ui, Page::Wifi);
    assert_eq!(middle(find(&mut ui, Role::Button, "Back").rect), 30);
    settings.open(&mut ui, Page::Bluetooth);
    let mut service = Controller::new(Fake::default());
    let description = describe_bluetooth(&mut service);
    let on = bluetooth_status(&mut service, Wire::Status);
    settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
    assert_eq!(middle(find(&mut ui, Role::Button, "Turn Off").rect), 154);
    assert_eq!(middle(find(&mut ui, Role::Button, "Search for Devices").rect), 206);
}

#[test]
fn apps_uses_the_installed_catalog_and_remembers_a_default_editor() {
    let (mut ui, mut settings,mut store)=everything(720,600);
    let entries = ["oscar-notepad\tNotepad\tfiles", "oscar-scrawl\tScrawl\tfiles",
        "oscar-gps\tGPS\tlocation", "oscar-camera-view\tCamera\tcamera\tfolder:Pictures"]
        .into_iter().filter_map(oscar_settings::pages::apps::Entry::parse).collect();
    settings.set_catalog(&mut ui,entries);
    choose(&mut ui,&mut settings,"Apps");
    assert_eq!(find(&mut ui,Role::Select,"Text files").value,"Notepad");
    assert!(!shown(&mut ui).iter().any(|i|i.role==Role::Select && i.name=="Pictures"));
    let asked = act(&mut ui,&mut settings,Role::Select,"Text files",Action::Choose(1));
    assert_eq!(asked,[Request::Set("open-text".into(),"oscar-scrawl".into())]);
    carry(&mut ui,&mut settings,&mut store,&asked[0]);
    assert_eq!(find(&mut ui,Role::Select,"Text files").value,"Scrawl");
    assert_eq!(store.handle(Authority::Change,&Message::request(op::GET,2,"open-text")).body,"oscar-scrawl");
    assert!(words(&mut ui).iter().any(|word|word=="Camera"));
}

#[test]
fn an_app_permission_switch_waits_for_the_persisted_decision() {
    let (mut ui, mut settings, _) = everything(720, 480);
    let app = oscar_settings::pages::apps::Entry::parse("maps\tMaps\tlocation").unwrap();
    settings.allow_app_permissions();
    settings.set_catalog(&mut ui, vec![app]);
    settings.show_grants(&mut ui, Some(&[]));
    settings.open(&mut ui, Page::Apps);
    assert!(find(&mut ui, Role::Checkbox, "Location").state.checked);
    let line = String::from("app maps location deny");
    let toggle = |ui: &mut Ui<Headless>, settings: &mut Settings| act(ui, settings, Role::Checkbox, "Location", Action::Activate);
    assert_eq!(toggle(&mut ui, &mut settings), [Request::SetAppAccess { deny_line: line.clone(), allow: false }]);
    assert!(find(&mut ui, Role::Checkbox, "Location").state.checked);
    settings.show_grants(&mut ui, Some(core::slice::from_ref(&line)));
    assert!(!find(&mut ui, Role::Checkbox, "Location").state.checked);
    assert_eq!(toggle(&mut ui, &mut settings), [Request::SetAppAccess { deny_line: line, allow: true }]);
}
