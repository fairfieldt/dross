//! The GPS window against the location service's scripted fake: what a person reads, and what the button asks.
use oscar_gps::{Gps, ROW, Request};
use oscar_intl::Intl;
use oscar_location_control::{
    Status,
    fake::Fake,
    service::Controller,
    wire::Request as Wire,
};
use oscar_text::TextSystem;
use oscar_ui::{Event, Headless, Input, Role, Ui, UiOptions};
use std::{fs, path::Path};

const SECOND: u64 = 1_000_000_000;

fn opened(width: u32, height: u32) -> (Ui<Headless>, Gps) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut text = TextSystem::new(1 << 20);
    text.register(Box::leak(fs::read(dir.join("fonts/NotoSans-Regular.ttf")).unwrap().into_boxed_slice()));
    let options = UiOptions { width, height, scale: 1, text, intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let gps = Gps::build(&mut ui);
    ui.frame().unwrap();
    (ui, gps)
}
/// Every word on the window, in order.
fn words(ui: &mut Ui<Headless>) -> Vec<String> {
    // A number put into a message is wrapped in direction isolates, which draw nothing.
    let plain = |name: String| name.replace(['\u{2068}', '\u{2069}'], "");
    ui.describe().into_iter().filter(|i| i.shown && !i.name.is_empty()).map(|i| plain(i.name)).collect()
}
fn press(ui: &mut Ui<Headless>, gps: &mut Gps) -> Option<Request> {
    let button = ui.describe().into_iter().find(|i| i.role == Role::Button).unwrap();
    assert!(button.enabled);
    let (x, y) = (button.rect.x + 20, button.rect.y + 20);
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Pointer { x, y, down: false });
    let now = ui.backend().clock;
    let mut asked = None;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return asked,
            event => asked = asked.or(gps.handle(ui, event)),
        }
    }
}
fn status(service: &mut Controller<Fake>, request: Wire, now: u64) -> Status {
    match service.handle(request, now).unwrap() {
        oscar_location_control::wire::Reply::Status(status) => status,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_session_from_start_to_fix_shows_counts_and_never_a_position() {
    let (mut ui, mut gps) = opened(348, 600);
    let mut service = Controller::new(Fake::new(8 * SECOND, Some(40 * SECOND)));
    assert_eq!(words(&mut ui), ["Start", "Satellites in view", "Satellites heard", "Best signal", "Fix"]);
    assert_eq!(press(&mut ui, &mut gps), Some(Request::Start));
    let s = status(&mut service, Wire::Start, 0);
    gps.show(&mut ui, Some(s));
    assert!(gps.running());
    assert_eq!(words(&mut ui), ["Stop", "Starting the receiver", "Satellites in view", "Satellites heard", "Best signal", "Fix"]);
    let s = status(&mut service, Wire::Status, 10 * SECOND);
    gps.show(&mut ui, Some(s));
    assert_eq!(
        words(&mut ui),
        ["Stop", "Searching", "Satellites in view", "9", "Satellites heard", "5", "Best signal", "31 dB-Hz", "Fix", "No"]
    );
    let s = status(&mut service, Wire::Status, 41 * SECOND);
    gps.show(&mut ui, Some(s));
    assert_eq!(
        words(&mut ui),
        ["Stop", "First fix in 40 s", "Satellites in view", "9", "Satellites heard", "5", "Best signal", "31 dB-Hz", "Fix", "Yes"]
    );
    // Later status polls retain the measured acquisition time.
    let later = status(&mut service, Wire::Status, 60 * SECOND);
    gps.show(&mut ui, Some(later));
    assert!(words(&mut ui).contains(&"First fix in 40 s".into()));
    // Nothing on the window is a coordinate: the protocol has none to give, and no text here has a degree or a decimal.
    assert!(words(&mut ui).iter().all(|w| !w.contains('.') && !w.contains('°')));
    assert_eq!(press(&mut ui, &mut gps), Some(Request::Stop));
    let s = status(&mut service, Wire::Stop, 61 * SECOND);
    gps.show(&mut ui, Some(s));
    assert!(!gps.running());
    assert_eq!(words(&mut ui), ["Start", "Satellites in view", "Satellites heard", "Best signal", "Fix"]);
    assert_eq!((service.backend().starts, service.backend().stops), (1, 1));
}

#[test]
fn nothing_heard_and_a_failed_start_say_so() {
    let (mut ui, mut gps) = opened(348, 600);
    gps.show(&mut ui, Some(Status { state: oscar_location_control::State::Searching, in_view: 4, ..Status::default() }));
    assert_eq!(
        words(&mut ui),
        ["Stop", "Searching", "Satellites in view", "4", "Satellites heard", "0", "Best signal", "None", "Fix", "No"]
    );
    gps.show(&mut ui, Some(Status { state: oscar_location_control::State::Failed, ..Status::default() }));
    assert!(!gps.running());
    assert_eq!(words(&mut ui)[..2], ["Start".to_string(), "The receiver did not start.".to_string()]);
}

#[test]
fn a_machine_with_no_receiver_says_so_and_offers_nothing_to_press() {
    let (mut ui, mut gps) = opened(340, 300);
    gps.show(&mut ui, None);
    assert_eq!(words(&mut ui), ["Start", "No GPS receiver.", "Satellites in view", "Satellites heard", "Best signal", "Fix"]);
    let button = ui.describe().into_iter().find(|i| i.role == Role::Button).unwrap();
    assert!(!button.enabled);
}

#[test]
fn the_same_window_fits_a_desk_and_a_phone_with_a_button_a_finger_can_press() {
    // A desk's window, and the touch shell's on both phones with and without the keyboard's room.
    for (width, height) in [(340, 300), (354, 673), (354, 643)] {
        let (mut ui, mut gps) = opened(width, height);
        gps.show(&mut ui, Some(Status { state: oscar_location_control::State::Fix, in_view: 12, heard: 9, best_cn0: 44, ..Status::default() }));
        ui.frame().unwrap();
        let all = ui.describe();
        let button = all.iter().find(|i| i.role == Role::Button).unwrap();
        assert!(button.rect.h >= ROW && button.rect.w >= width - 24, "{:?}", button.rect);
        for item in all.iter().filter(|i| i.shown && !i.name.is_empty()) {
            assert!(item.rect.x >= 0 && item.rect.x + item.rect.w as i32 <= width as i32, "{} at {width}", item.name);
            assert!(item.rect.y + item.rect.h as i32 <= height as i32, "{} is cut off at {width}x{height}", item.name);
        }
    }
}
