//! The Settings window against the Bluetooth service's fake backend: what a person reads, and what the buttons ask.
use oscar_bluetooth_control::{
    Description, DiscoverRequest, Readiness, Status,
    fake::Fake,
    service::{Authority, Controller},
    wire::{Reply, Request as Wire},
};
use oscar_intl::Intl;
use oscar_settings::{ROW, Request, Search, Settings};
use oscar_text::TextSystem;
use oscar_ui::{Event, Headless, Input, Role, Ui, UiOptions};
use std::{fs, path::Path};

fn opened(width: u32, height: u32) -> (Ui<Headless>, Settings) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut text = TextSystem::new(1 << 20);
    text.register(Box::leak(fs::read(dir.join("fonts/NotoSans-Regular.ttf")).unwrap().into_boxed_slice()));
    let options = UiOptions { width, height, scale: 1, text, intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let settings = Settings::build(&mut ui);
    ui.frame().unwrap();
    (ui, settings)
}
/// Every word on the window, in order.
fn words(ui: &mut Ui<Headless>) -> Vec<String> {
    ui.frame().unwrap();
    ui.describe().into_iter().filter(|i| i.shown && !i.name.is_empty()).map(|i| i.name).collect()
}
fn press(ui: &mut Ui<Headless>, settings: &mut Settings, name: &str) -> Option<Request> {
    ui.frame().unwrap();
    let button = ui.describe().into_iter().find(|i| i.role == Role::Button && i.name == name).unwrap();
    assert!(button.enabled && button.shown, "{name}");
    let (x, y) = (button.rect.x + 20, button.rect.y + 20);
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Pointer { x, y, down: false });
    let now = ui.backend().clock;
    let mut asked = None;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return asked,
            event => asked = asked.or(settings.handle(ui, event)),
        }
    }
}
fn ask(service: &mut Controller<Fake>, request: Wire) -> Reply {
    service.handle(Authority::Manage, request, 0).unwrap()
}
fn describe(service: &mut Controller<Fake>) -> Description {
    match ask(service, Wire::Describe) {
        Reply::Describe(d) => d,
        other => panic!("{other:?}"),
    }
}
fn status(service: &mut Controller<Fake>, request: Wire) -> Status {
    match ask(service, request) {
        Reply::Status(s) => s,
        other => panic!("{other:?}"),
    }
}

#[test]
fn power_and_a_search_list_what_was_found_on_the_window() {
    let (mut ui, mut settings) = opened(340, 420);
    let mut service = Controller::new(Fake::default());
    let description = describe(&mut service);
    status(&mut service, Wire::SetPower(false));
    let off = status(&mut service, Wire::Status);
    settings.show_bluetooth(&mut ui, Some(description), Some(off), false);
    assert_eq!(words(&mut ui), ["Bluetooth", "Off", "Turn On", "Search for Devices"]);
    let search = ui.describe().into_iter().find(|i| i.name == "Search for Devices").unwrap();
    assert!(!search.enabled, "nothing to search with while it's off");

    assert_eq!(press(&mut ui, &mut settings, "Turn On"), Some(Request::Power(true)));
    let on = status(&mut service, Wire::SetPower(true));
    settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
    assert_eq!(words(&mut ui), ["Bluetooth", "On", "Turn Off", "Search for Devices"]);

    assert_eq!(press(&mut ui, &mut settings, "Search for Devices"), Some(Request::Search));
    let Reply::Discover(page) = ask(&mut service, Wire::Discover(DiscoverRequest { generation: 0, cursor: 0 })) else { panic!() };
    settings.show_found(&mut ui, Some(Search::Running), &page.entries[..2]);
    assert!(settings.searching());
    assert_eq!(words(&mut ui), ["Bluetooth", "On", "Turn Off", "Search for Devices", "Searching", "Fake Keyboard", "Fake Mouse"]);
    settings.show_found(&mut ui, Some(Search::from(page.state)), &page.entries);
    assert!(!settings.searching());
    assert_eq!(
        words(&mut ui),
        ["Bluetooth", "On", "Turn Off", "Search for Devices", "Fake Keyboard", "Fake Mouse", "Fake Phone", "Unnamed device"]
    );
    // Nothing offers to pair or connect: the panel has only power and the search.
    let buttons: Vec<_> = ui.describe().into_iter().filter(|i| i.role == Role::Button && i.shown).map(|i| i.name).collect();
    assert_eq!(buttons, ["Turn Off", "Search for Devices"]);

    // Off, what was found goes from the window.
    assert_eq!(press(&mut ui, &mut settings, "Turn Off"), Some(Request::Power(false)));
    let off = status(&mut service, Wire::SetPower(false));
    settings.show_bluetooth(&mut ui, Some(description), Some(off), false);
    assert_eq!(words(&mut ui), ["Bluetooth", "Off", "Turn On", "Search for Devices"]);
}

#[test]
fn a_power_change_holds_its_button_until_it_is_done() {
    let (mut ui, mut settings) = opened(340, 420);
    let mut service = Controller::new(Fake::default());
    let description = describe(&mut service);
    let on = status(&mut service, Wire::Status);
    settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
    assert_eq!(press(&mut ui, &mut settings, "Turn Off"), Some(Request::Power(false)));
    // Still on while the controller shuts down.
    settings.show_bluetooth(&mut ui, Some(description), Some(on), true);
    ui.frame().unwrap();
    let power = ui.describe().into_iter().find(|i| i.name == "Turn Off").unwrap();
    assert!(!power.enabled);
}

#[test]
fn unavailable_when_describe_says_so_or_there_is_no_service() {
    let (mut ui, mut settings) = opened(340, 420);
    assert_eq!(words(&mut ui), ["Bluetooth", "Unavailable"]);
    let mut service = Controller::new(Fake::default());
    let description = Description { readiness: Readiness::Unavailable, ..describe(&mut service) };
    let on = status(&mut service, Wire::Status);
    settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
    assert_eq!(words(&mut ui), ["Bluetooth", "Unavailable"]);
    // What Describe leaves out isn't offered: a controller that can only switch on and off has no search.
    let description = Description { operations: oscar_bluetooth_control::operation::POWER, ..describe(&mut service) };
    settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
    assert_eq!(words(&mut ui), ["Bluetooth", "On", "Turn Off"]);
}

#[test]
fn the_same_window_fits_a_desk_and_a_phone_with_buttons_a_finger_can_press() {
    for (width, height) in [(340, 420), (354, 673), (354, 643)] {
        let (mut ui, mut settings) = opened(width, height);
        let mut service = Controller::new(Fake::default());
        let description = describe(&mut service);
        let on = status(&mut service, Wire::Status);
        settings.show_bluetooth(&mut ui, Some(description), Some(on), false);
        let Reply::Discover(page) = ask(&mut service, Wire::Discover(DiscoverRequest { generation: 0, cursor: 0 })) else { panic!() };
        settings.show_found(&mut ui, Some(Search::Complete), &page.entries);
        ui.frame().unwrap();
        let all = ui.describe();
        for button in all.iter().filter(|i| i.role == Role::Button && i.shown) {
            assert!(button.rect.h >= ROW && button.rect.w >= width - 24, "{:?}", button.rect);
        }
        for item in all.iter().filter(|i| i.shown && !i.name.is_empty()) {
            assert!(item.rect.x >= 0 && item.rect.x + item.rect.w as i32 <= width as i32, "{} at {width}", item.name);
            assert!(item.rect.y + item.rect.h as i32 <= height as i32, "{} is cut off at {width}x{height}", item.name);
        }
    }
}
