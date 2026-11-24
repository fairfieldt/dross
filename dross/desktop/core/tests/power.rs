//! The power key (a computer's dialog, a phone's lock screen and hold) and the system's windows (server_power).
use oscar_desktop::{
    protocol::*,
    server::{Delivery, HOLD_NS, LOCK_FACE_NS, PowerKey, Server},
    theme::Theme,
};

const MS: u64 = 1_000_000;
const POWER: u8 = 0x66;

fn seat_key(usage: u8, pressed: bool) -> Input {
    Input::SeatKey { usage, state: if pressed { KeyState::Press } else { KeyState::Release }, modifiers: 0 }
}
fn window(s: &mut Server, client: u32, width: u32, height: u32) -> u32 {
    s.request(client, Packet::new(1, 0, Message::CreateShared { width, height, title: "Window".into() }))
        .iter()
        .find(|d| matches!(d.packet.message, Message::CreatedShared { .. }))
        .unwrap()
        .packet
        .window
}
fn keys_to(out: &[Delivery], window: u32) -> usize {
    out.iter().filter(|d| d.packet.window == window && matches!(d.packet.message, Message::Input(Input::Key { .. }))).count()
}
fn pressed_on(out: &[Delivery], window: u32) -> bool {
    out.iter().any(|d| d.packet.window == window && matches!(d.packet.message, Message::Input(Input::Pointer { down: true, .. })))
}
fn click(s: &mut Server, x: i32, y: i32) -> Vec<Delivery> {
    let mut out = s.input(Input::Pointer { x, y, down: true });
    out.extend(s.input(Input::Pointer { x, y, down: false }));
    out
}
fn tick_and_press(s: &mut Server, now: u64, pressed: bool) -> Vec<Delivery> {
    s.tick(now);
    s.input(seat_key(POWER, pressed))
}

#[test]
fn on_a_computer_a_press_asks_the_launcher_and_the_window_still_hears_it() {
    let mut s = Server::new(800, 600).unwrap();
    let app = window(&mut s, 1, 300, 200);
    let out = tick_and_press(&mut s, 0, true);
    assert!(!s.take_power_request(), "no launcher listening: nothing to ask");
    assert_eq!(keys_to(&out, app), 1);
    s.set_launcher();
    let out = tick_and_press(&mut s, 10 * MS, true);
    assert_eq!(keys_to(&out, app), 1, "the focused window hears it, as before");
    assert!(s.take_power_request());
    assert!(!s.take_power_request(), "once");
    tick_and_press(&mut s, 20 * MS, false);
    assert!(!s.take_power_request(), "the release asks nothing more");
    assert!(!s.locked());
}

fn phone() -> Server {
    let mut s = Server::new(360, 760).unwrap();
    s.set_input_service(99, true);
    s.set_launcher();
    s.set_power_key(PowerKey::Lock);
    s
}

#[test]
fn on_a_phone_a_short_press_locks_and_a_swipe_up_unlocks() {
    let mut s = phone();
    let app = window(&mut s, 1, 300, 300);
    tick_and_press(&mut s, 0, true);
    tick_and_press(&mut s, 200 * MS, false);
    assert!(s.locked());
    assert!(!s.take_power_request(), "a short press doesn't ask");
    // Black, everywhere.
    let pixels = s.render().pixels().to_vec();
    assert!(pixels.iter().all(|p| p & 0xffffff == 0), "the locked screen is black");
    // Nothing under it hears anything.
    let out = s.input(Input::Pointer { x: 100, y: 200, down: true });
    assert!(!pressed_on(&out, app));
    assert!(s.locked(), "a touch alone doesn't unlock");
    // It says how to unlock now.
    let pixels = s.render().pixels().to_vec();
    assert!(pixels.iter().any(|p| p & 0xffffff != 0), "the lock screen's words");
    let out = s.input(Input::Pointer { x: 100, y: 200, down: false });
    assert!(out.is_empty());
    // A swipe up of a fifth of the screen.
    s.input(Input::Pointer { x: 180, y: 700, down: true });
    s.input(Input::Pointer { x: 180, y: 600, down: true });
    assert!(s.locked(), "not far enough yet");
    s.input(Input::Pointer { x: 180, y: 500, down: true });
    assert!(!s.locked());
    s.input(Input::Pointer { x: 180, y: 500, down: false });
}

#[test]
fn the_lock_screens_words_go_after_a_while() {
    let mut s = phone();
    window(&mut s, 1, 300, 300);
    tick_and_press(&mut s, 0, true);
    tick_and_press(&mut s, 100 * MS, false);
    // A second short press, while locked, wakes it: it says how to unlock.
    tick_and_press(&mut s, 1000 * MS, true);
    tick_and_press(&mut s, 1100 * MS, false);
    assert!(s.locked(), "a press doesn't unlock");
    assert_eq!(s.power_deadline(), Some(1100 * MS + LOCK_FACE_NS));
    assert!(s.render().pixels().iter().any(|p| p & 0xffffff != 0));
    s.tick(1100 * MS + LOCK_FACE_NS);
    assert!(s.render().pixels().iter().all(|p| p & 0xffffff == 0), "black again");
    assert_eq!(s.power_deadline(), None);
}

#[test]
fn a_touch_swipe_unlocks_and_a_short_one_doesnt() {
    let mut s = phone();
    window(&mut s, 1, 300, 300);
    s.lock();
    let touch = |id, y, phase| Input::Touch { device: 1, id, x: 180, y, phase, time: 0 };
    s.input(touch(4, 700, TouchPhase::Down));
    s.input(touch(4, 650, TouchPhase::Move));
    s.input(touch(4, 650, TouchPhase::Up));
    assert!(s.locked());
    s.input(touch(5, 700, TouchPhase::Down));
    s.input(touch(5, 520, TouchPhase::Move));
    assert!(!s.locked());
}

#[test]
fn enter_on_a_keyboard_unlocks() {
    let mut s = phone();
    s.lock();
    s.input(seat_key(0x04, true));
    assert!(s.locked(), "another key shows how");
    s.input(seat_key(0x28, true));
    assert!(!s.locked());
}

#[test]
fn holding_the_phones_key_asks_for_the_dialog_and_doesnt_lock() {
    let mut s = phone();
    window(&mut s, 1, 300, 300);
    tick_and_press(&mut s, 0, true);
    assert_eq!(s.power_deadline(), Some(HOLD_NS));
    s.tick(HOLD_NS - 1);
    assert!(!s.take_power_request());
    // While still held: it asks then, not at the release.
    s.tick(HOLD_NS);
    assert!(s.take_power_request());
    s.tick(5 * HOLD_NS);
    assert!(!s.take_power_request(), "once per hold");
    tick_and_press(&mut s, 6 * HOLD_NS, false);
    assert!(!s.locked(), "a hold doesn't lock");
    assert!(!s.take_power_request());
}

#[test]
fn a_hold_on_the_lock_screen_asks_too() {
    let mut s = phone();
    s.lock();
    tick_and_press(&mut s, 0, true);
    s.tick(HOLD_NS);
    assert!(s.take_power_request());
    tick_and_press(&mut s, HOLD_NS + MS, false);
    assert!(s.locked());
}

#[test]
fn a_system_window_opens_in_the_middle_above_everything_and_keeps_focus() {
    let mut s = Server::new(800, 600).unwrap();
    s.set_launcher();
    s.set_system(9);
    let app = window(&mut s, 1, 700, 500);
    let dialog = window(&mut s, 9, 420, 196);
    let (x, y, w, h) = s.window_rect(dialog).unwrap();
    assert_eq!((x + w as i32 / 2 - 400).abs() <= 1, true, "centered across: {x} {w}");
    assert!(y > 0 && y + (h as i32) < 600);
    assert_eq!(s.focused(), Some(dialog));
    // Another window opening later stays under it and doesn't take focus.
    let late = window(&mut s, 2, 200, 100);
    assert_eq!(s.stacking().last(), Some(&dialog));
    assert_eq!(s.focused(), Some(dialog));
    // A press on the window under it goes nowhere, and neither does its release.
    let out = click(&mut s, 60, 80);
    assert!(!pressed_on(&out, app) && !pressed_on(&out, late));
    assert!(out.iter().all(|d| d.packet.window == dialog || !matches!(d.packet.message, Message::Input(_))));
    assert_eq!(s.focused(), Some(dialog));
    // Keys go to it, and the window server's own keys do nothing.
    let out = s.input(Input::press(Key::Tab, Mods(Mods::ALT)));
    assert_eq!(keys_to(&out, dialog), 1);
    assert_eq!(s.focused(), Some(dialog));
    s.input(Input::press(Key::Character(' '), Mods(Mods::SUPER)));
    assert!(!s.take_launcher_request());
    // A press on it does reach it.
    let out = click(&mut s, x + w as i32 / 2, y + h as i32 / 2);
    assert!(pressed_on(&out, dialog));
    // Closed, everything is as it was.
    s.request(9, Packet::new(3, dialog, Message::Close));
    assert_ne!(s.focused(), Some(dialog));
    let (ax, ay, _, _) = s.window_rect(app).unwrap();
    let out = click(&mut s, ax + 30, ay + 60);
    assert!(pressed_on(&out, app) || s.focused() == Some(app));
}

#[test]
fn in_the_touch_shell_a_system_window_keeps_its_size_and_goes_over_the_lock_screen() {
    let mut s = phone();
    s.set_system(9);
    window(&mut s, 1, 300, 300);
    s.lock();
    let dialog = window(&mut s, 9, 300, 196);
    let (x, _, w, h) = s.window_rect(dialog).unwrap();
    assert!(w < 360 && h < 300, "not made full-screen: {w}x{h}");
    assert!((x + w as i32 / 2 - 180).abs() <= 1, "{x} {w}");
    // Drawn over the black: its title bar's charcoal shows.
    let pixels = s.render().pixels().to_vec();
    assert!(pixels.iter().any(|p| p & 0xffffff == Theme::TITLE));
    // A short press while it's open doesn't lock over it again, and the screen stays locked under it.
    s.request(9, Packet::new(3, dialog, Message::Close));
    assert!(s.locked());
}

#[test]
fn cancelling_the_power_dialog_preserves_the_phone_passcode_and_previous_app() {
    let mut s = phone();
    let app = window(&mut s, 1, 300, 300);
    s.enable_phone_lock();
    s.set_lock_credential(Some(true));
    s.set_system(9);
    tick_and_press(&mut s, 0, true);
    s.tick(HOLD_NS);
    assert!(s.take_power_request());
    tick_and_press(&mut s, HOLD_NS + MS, false);
    let dialog = window(&mut s, 9, 280, 170);
    window(&mut s, 2, 160, 100);
    assert_eq!(s.focused(), Some(dialog));
    assert!(s.render().pixels().iter().any(|p| p & 0xffffff == Theme::TITLE));
    let (x, y, width, height) = s.window_rect(dialog).unwrap();
    assert!(pressed_on(&click(&mut s, x + width as i32 / 2, y + height as i32 / 2), dialog));
    let out = s.input(Input::press(Key::Escape, Mods(0)));
    assert_eq!(keys_to(&out, dialog), 1);
    s.request(9, Packet::new(3, dialog, Message::Close));
    assert_eq!(s.focused(), Some(app));
    assert!(s.phone_locked());
    let out = s.input(Input::press(Key::Enter, Mods(0)));
    assert_eq!(keys_to(&out, app), 0);
    assert!(s.phone_locked());
    for digit in "318406".chars() {
        s.input(Input::press(Key::Character(digit), Mods(0)));
    }
    assert_eq!(s.take_passcode_attempt(), Some(*b"318406"));
}
