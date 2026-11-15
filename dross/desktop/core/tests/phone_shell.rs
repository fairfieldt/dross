//! The touch shell's status bar and Home, on both phones' panels at their scale of 3.
use oscar_desktop::{
    canvas::{Canvas, Rect, char_w},
    protocol::*,
    server::{HomeApp, HomeLayout, Server, TOUCH, Target, home_apps, label_lines},
    status::*,
    theme::Theme,
};

/// Panel pixels: the OnePlus 6T's teardrop and the OnePlus 6's wider notch, as `aarch64/phone.py` gives them.
const PHONES: [((u32, u32), &str); 2] = [((1080, 2340), "150x96"), ((1080, 2280), "330x126")];
const SCALE: u32 = 3;
/// 9 mm at 402 pixels an inch is 142 panel pixels. The shell's unit of 44 gives 132, the nearest whole number of units under it.
const FINGER: u32 = 130;

fn phone(((width, height), cutout): ((u32, u32), &str)) -> Server {
    let mut s = Server::new(width / SCALE, height / SCALE).unwrap();
    s.set_input_service(99, true);
    s.set_launcher();
    s.set_cutout(Cutout::parse(cutout, SCALE).unwrap());
    s.set_status(Some(Wifi::Connected(3)), Some(Battery { percent: 100, charging: false }));
    s
}
fn apps(count: usize) -> Vec<HomeApp> {
    (0..count).map(|i| HomeApp { command: format!("app{i}"), name: format!("App {i}") }).collect()
}
fn overlap(a: Rect, b: Rect) -> bool {
    let both = a.intersect(b);
    both.w > 0 && both.h > 0
}
fn tap(s: &mut Server, r: Rect) -> Vec<oscar_desktop::server::Delivery> {
    let (x, y) = (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2);
    let mut out = s.input(Input::Pointer { x, y, down: true });
    out.extend(s.input(Input::Pointer { x, y, down: false }));
    out
}
fn window(s: &mut Server, client: u32, title: &str) -> u32 {
    s.request(client, Packet::new(1, 0, Message::CreateShared { width: 300, height: 300, title: title.into() }))
        .iter()
        .find(|d| matches!(d.packet.message, Message::CreatedShared { .. }))
        .unwrap()
        .packet
        .window
}

#[test]
fn status_values_parse_as_a_profile_writes_them() {
    assert_eq!(Wifi::parse("off"), Some(Wifi::Off));
    assert_eq!(Wifi::parse("3"), Some(Wifi::Connected(3)));
    assert_eq!(Wifi::parse("5"), None);
    assert_eq!(Battery::parse("80"), Some(Battery { percent: 80, charging: false }));
    assert_eq!(Battery::parse("7+"), Some(Battery { percent: 7, charging: true }));
    assert_eq!(Battery::parse("101"), None);
    // A cutout covers every panel pixel of the camera, so it rounds up.
    assert_eq!(Cutout::parse("150x96", 3), Some(Cutout { width: 50, height: 32 }));
    assert_eq!(Cutout::parse("331x127", 3), Some(Cutout { width: 111, height: 43 }));
    assert_eq!(Cutout::parse("wide", 3), None);
}

#[test]
fn the_status_bar_clears_the_cutout_and_the_corners_on_both_phones() {
    for profile in PHONES {
        let s = phone(profile);
        let (width, _) = s.dimensions();
        let cutout = Cutout::parse(profile.1, SCALE).unwrap();
        let layout = s.status_layout();
        assert!(layout.bar.h >= cutout.height && layout.bar.h >= BAR_H);
        assert_eq!(s.status_height(), layout.bar.h);
        assert_eq!(layout.parts().count(), 4);
        for part in layout.parts() {
            assert!(!overlap(part, cutout.rect(width)), "{part:?} is under the cutout of {profile:?}");
            assert!(part.x >= SIDE as i32 && part.x + part.w as i32 <= (width - SIDE) as i32, "{part:?} is in a corner");
            assert!(part.y >= 0 && part.y + part.h as i32 <= layout.bar.h as i32);
        }
        let parts: Vec<Rect> = layout.parts().collect();
        for (i, a) in parts.iter().enumerate() {
            assert!(parts[i + 1..].iter().all(|b| !overlap(*a, *b)));
        }
        // The time is on one side of the camera and the rest on the other.
        assert!(layout.time.x + (layout.time.w as i32) <= cutout.rect(width).x);
        assert!(layout.wifi.unwrap().x >= cutout.rect(width).x + cutout.width as i32);
    }
}

#[test]
fn a_source_that_does_not_know_leaves_its_part_out() {
    let layout = StatusLayout::new(360, Cutout::default(), char_w() as u32, false, false, None);
    assert_eq!(layout.parts().collect::<Vec<_>>(), vec![layout.time]);
    let mut s = phone(PHONES[0]);
    let mut source = FixedStatus { wall_time: Some(13 * 3600 + 5 * 60), wifi: None, battery: Some(Battery { percent: 9, charging: true }) };
    s.poll_status(&mut source);
    let layout = s.status_layout();
    assert!(layout.wifi.is_none() && layout.battery.is_some());
    // What the bar paints is what a full repaint paints.
    let mut expected = Canvas::new(360, 780).unwrap();
    s.paint_reference(&mut expected);
    assert_eq!(s.render().pixels(), expected.pixels());
    let before = expected.pixels().to_vec();
    source.wall_time = Some(13 * 3600 + 6 * 60);
    s.poll_status(&mut source);
    assert_ne!(s.render().pixels(), &before[..]);
}

#[test]
fn apps_open_below_the_status_bar_and_a_press_on_it_reaches_nothing() {
    for profile in PHONES {
        let mut s = phone(profile);
        let (width, height) = s.dimensions();
        let top = s.status_height();
        let w = window(&mut s, 1, "App");
        let (_, y, _, h) = s.window_rect(w).unwrap();
        assert_eq!(y, top as i32);
        assert!(y as u32 + h <= height - 48, "the app reaches under the navigation strip");
        let out = s.input(Input::Pointer { x: width as i32 / 2, y: top as i32 - 2, down: true });
        assert!(out.is_empty());
        // Dragging off the bar doesn't begin a press in the app.
        let out = s.input(Input::Pointer { x: width as i32 / 2, y: top as i32 + 80, down: true });
        assert!(out.is_empty());
        s.input(Input::Pointer { x: width as i32 / 2, y: top as i32 + 80, down: false });
        let out = s.input(Input::Pointer { x: width as i32 / 2, y: top as i32 + 80, down: true });
        assert!(out.iter().any(|d| d.client == 1));
    }
}

#[test]
fn home_targets_are_finger_sized_apart_and_between_the_bar_and_the_strip() {
    for profile in PHONES {
        let mut s = phone(profile);
        s.set_home_apps(apps(13));
        let (width, height) = s.dimensions();
        let layout = s.home_layout();
        assert_eq!(layout.columns, 3);
        assert!(layout.per_page() >= 13 && layout.pager.is_none());
        let mut targets = vec![layout.search, layout.tabs[0], layout.tabs[1]];
        targets.extend((0..13).map(|slot| layout.cell(slot)));
        for (i, r) in targets.iter().enumerate() {
            assert!(r.w * SCALE >= FINGER && r.h * SCALE >= FINGER, "{r:?} is too small for a finger");
            assert!(r.x >= 0 && r.x + r.w as i32 <= width as i32);
            assert!(r.y >= s.status_height() as i32 && r.y + r.h as i32 <= height as i32 - 48);
            assert!(targets[i + 1..].iter().all(|other| !overlap(*r, *other)));
        }
        for slot in 0..13 {
            let (tile, cell) = (layout.tile(slot), layout.cell(slot));
            assert_eq!(tile.intersect(cell), tile);
            assert!(tile.w * SCALE >= FINGER && tile.h * SCALE >= FINGER);
        }
        assert_eq!(TOUCH * SCALE, 132);
    }
}

#[test]
fn a_tap_on_an_icon_asks_the_launcher_for_that_program_once() {
    let mut s = phone(PHONES[0]);
    s.set_home_apps(home_apps("terminal\tTerminal\nnotepad\tNotepad\nbrowser\tBrowser\n"));
    let layout = s.home_layout();
    assert_eq!(s.take_home_open(), None);
    tap(&mut s, layout.cell(1));
    assert_eq!(s.take_home_open().as_deref(), Some("notepad"));
    assert_eq!(s.take_home_open(), None);
    // An empty place takes nothing, and neither does a press that slides away.
    tap(&mut s, layout.cell(3));
    let cell = layout.cell(0);
    s.input(Input::Pointer { x: cell.x + 10, y: cell.y + 10, down: true });
    s.input(Input::Pointer { x: cell.x + 60, y: cell.y + 10, down: true });
    s.input(Input::Pointer { x: cell.x + 60, y: cell.y + 10, down: false });
    assert_eq!(s.take_home_open(), None);
    assert!(!s.take_launcher_request());
}

#[test]
fn pulling_down_or_tapping_the_field_opens_the_launcher() {
    let mut s = phone(PHONES[1]);
    s.set_home_apps(apps(6));
    let layout = s.home_layout();
    // A pull that begins on an icon is still a pull.
    let cell = layout.cell(4);
    s.input(Input::Pointer { x: cell.x + 20, y: cell.y + 20, down: true });
    s.input(Input::Pointer { x: cell.x + 20, y: cell.y + 80, down: true });
    s.input(Input::Pointer { x: cell.x + 20, y: cell.y + 80, down: false });
    assert!(s.take_launcher_request());
    assert_eq!(s.take_home_open(), None);
    tap(&mut s, layout.search);
    assert!(s.take_launcher_request());
}

#[test]
fn the_running_tab_lists_live_windows_and_returns_to_one() {
    let mut s = phone(PHONES[0]);
    s.set_home_apps(apps(3));
    let first = window(&mut s, 1, "First");
    let second = window(&mut s, 2, "Second");
    assert_eq!(s.focused(), Some(second));
    s.show_home(&mut Vec::new());
    let layout = s.home_layout();
    // On the Apps tab the same place is an icon.
    tap(&mut s, layout.tabs[1]);
    assert_eq!(s.focused(), None);
    tap(&mut s, layout.row(1));
    assert_eq!(s.focused(), Some(first));
    assert_eq!(s.take_home_open(), None);
    // Home is where the shell goes when the last window closes.
    s.disconnect(1);
    s.disconnect(2);
    assert_eq!(s.focused(), None);
    tap(&mut s, layout.tabs[0]);
    tap(&mut s, layout.cell(0));
    assert_eq!(s.take_home_open().as_deref(), Some("app0"));
}

#[test]
fn more_programs_than_fit_page_with_visible_buttons() {
    // The 6T on its side has room for one row.
    let mut s = Server::new(780, 360).unwrap();
    s.set_input_service(99, true);
    s.set_home_apps(apps(16));
    let layout = s.home_layout();
    let [back, forward] = layout.pager.unwrap();
    assert!(back.w * SCALE >= FINGER && forward.h * SCALE >= FINGER);
    assert!(layout.per_page() < 16);
    assert_eq!(layout.hit(layout.cell(0).x + 4, layout.cell(0).y + 4, false, 0, 16, 0), Some(Target::App(0)));
    tap(&mut s, forward);
    tap(&mut s, layout.cell(0));
    assert_eq!(s.take_home_open(), Some(format!("app{}", layout.per_page())));
    for _ in 0..8 {
        tap(&mut s, forward);
    }
    let last = layout.pages(16) - 1;
    let on_last = 16 - last * layout.per_page();
    tap(&mut s, layout.cell(on_last - 1));
    assert_eq!(s.take_home_open().as_deref(), Some("app15"));
    if on_last < layout.per_page() {
        tap(&mut s, layout.cell(on_last));
        assert_eq!(s.take_home_open(), None);
    }
    tap(&mut s, back);
    // Coming back to Home from a program starts at the first page again.
    tap(&mut s, forward);
    window(&mut s, 1, "App");
    s.show_home(&mut Vec::new());
    tap(&mut s, layout.cell(0));
    assert_eq!(s.take_home_open().as_deref(), Some("app0"));
    let mut expected = Canvas::new(780, 360).unwrap();
    s.paint_reference(&mut expected);
    assert_eq!(s.render().pixels(), expected.pixels());
    assert_eq!(HomeLayout::new(Rect::new(0, 0, 780, 360), 32, 3).pager, None);
}

#[test]
fn the_list_from_the_launcher_is_bounded_and_names_wrap_at_a_space() {
    assert_eq!(home_apps("a\tA\n\nbroken line\n\tNo command\nb\tTwo Words\n").len(), 2);
    let many: String = (0..200).map(|i| format!("c{i}\tName {i}\n")).collect();
    assert_eq!(home_apps(&many).len(), oscar_desktop::server::MAX_HOME_APPS);
    assert_eq!(label_lines("Notepad", 11), ["Notepad".to_string(), String::new()]);
    assert_eq!(label_lines("Quake (classic)", 11), ["Quake".to_string(), "(classic)".to_string()]);
    assert_eq!(label_lines("Every Control", 11), ["Every".to_string(), "Control".to_string()]);
    assert_eq!(label_lines("Supercalifragilistic", 11), ["Supercalifr".to_string(), "agilistic".to_string()]);
    assert_eq!(label_lines("Ünïcödé Nämé Lång", 11), ["Ünïcödé".to_string(), "Nämé Lång".to_string()]);
}

#[test]
fn home_paints_the_same_through_damage_as_in_full_and_shows_a_press() {
    let mut s = phone(PHONES[0]);
    s.set_wall_time(Some(9 * 3600 + 41 * 60));
    s.set_home_apps(home_apps("terminal\tTerminal\nnotepad\tNotepad\nbrowser\tBrowser\nsettings\tSettings\nother\tQuake (classic)\n"));
    let mut expected = Canvas::new(360, 780).unwrap();
    s.paint_reference(&mut expected);
    assert_eq!(s.render().pixels(), expected.pixels());
    let layout = s.home_layout();
    let tile = layout.tile(2);
    let corner = (tile.y * 360 + tile.x) as usize;
    assert_eq!(expected.pixels()[corner], Theme::LIGHT);
    s.input(Input::Pointer { x: tile.x + 20, y: tile.y + 20, down: true });
    assert_eq!(s.render().pixels()[corner], Theme::SHADOW);
    s.paint_reference(&mut expected);
    assert_eq!(s.render().pixels(), expected.pixels());
    s.input(Input::Pointer { x: tile.x + 20, y: tile.y + 20, down: false });
    assert_eq!(s.render().pixels()[corner], Theme::LIGHT);
}

#[test]
fn a_finger_leaves_no_pointer_on_the_screen_and_a_mouse_brings_it_back() {
    let mut s = phone(PHONES[0]);
    let w = window(&mut s, 1, "App");
    let (x, y, _, _) = s.window_rect(w).unwrap();
    let at = (x + 100, y + 200);
    let pixel = |s: &mut Server| s.render().pixels()[(at.1 * 360 + at.0) as usize];
    let plain = pixel(&mut s);
    let mut contacts = [TouchPoint::default(); 16];
    contacts[0] = TouchPoint { id: 1, x: at.0, y: at.1 };
    s.input(Input::TouchFrame { device: 1, time: 1, count: 1, contacts, cancel: false });
    s.input(Input::TouchFrame { device: 1, time: 2, count: 0, contacts, cancel: false });
    assert_eq!(pixel(&mut s), plain);
    s.input(Input::Pointer { x: at.0, y: at.1, down: false });
    assert_ne!(pixel(&mut s), plain);
    s.input(Input::TouchFrame { device: 1, time: 3, count: 1, contacts, cancel: false });
    assert_eq!(pixel(&mut s), plain);
    let mut expected = Canvas::new(360, 780).unwrap();
    s.paint_reference(&mut expected);
    assert_eq!(s.render().pixels(), expected.pixels());
}

#[test]
fn a_phone_on_its_side_gives_the_bar_to_the_app_while_the_keyboard_is_up() {
    use oscar_desktop::input::{InputOptions, TextState};
    let mut s = Server::new(780, 360).unwrap();
    s.set_input_service(99, true);
    s.request(99, Packet::new(1, 0, Message::CreateShared { width: 780, height: s.keyboard_height(), title: String::new() }));
    let w = window(&mut s, 1, "App");
    assert_eq!(s.status_height(), BAR_H);
    let tall = s.work_size();
    let state = TextState { widget: 7, revision: 1, options: InputOptions::default(), context: String::new(), anchor: 0, focus: 0, caret: Rect::new(4, 4, 1, 16), complete: true };
    s.request(1, Packet::new(1, w, Message::EditorState(Some(state))));
    assert_eq!(s.status_height(), 0);
    assert_eq!(s.work_size().1, tall.1 + BAR_H - s.keyboard_height());
    assert_eq!(s.window_rect(w).unwrap().1, 0);
    let mut expected = Canvas::new(780, 360).unwrap();
    s.paint_reference(&mut expected);
    assert_eq!(s.render().pixels(), expected.pixels());
    s.request(1, Packet::new(1, w, Message::EditorState(None)));
    assert_eq!((s.status_height(), s.work_size()), (BAR_H, tall));
    assert_eq!(s.window_rect(w).unwrap().1, BAR_H as i32);
    // Upright there is room for both.
    let mut s = phone(PHONES[0]);
    s.request(99, Packet::new(1, 0, Message::CreateShared { width: 360, height: s.keyboard_height(), title: String::new() }));
    let w = window(&mut s, 1, "App");
    let state = TextState { widget: 7, revision: 1, options: InputOptions::default(), context: String::new(), anchor: 0, focus: 0, caret: Rect::new(4, 4, 1, 16), complete: true };
    s.request(1, Packet::new(1, w, Message::EditorState(Some(state))));
    assert_eq!(s.status_height(), BAR_H);
}

#[test]
fn a_status_service_reports_a_line_at_a_time() {
    assert_eq!(Report::parse("battery=80+\n"), Some(Report::Battery(Some(Battery { percent: 80, charging: true }))));
    assert_eq!(Report::parse("battery=-"), Some(Report::Battery(None)));
    assert_eq!(Report::parse("wifi=off"), Some(Report::Wifi(Some(Wifi::Off))));
    assert_eq!(Report::parse("wifi=-"), Some(Report::Wifi(None)));
    for wrong in ["", "battery", "battery=", "battery=120", "wifi=9", "volume=3", "=5"] {
        assert_eq!(Report::parse(wrong), None, "{wrong}");
    }
}
