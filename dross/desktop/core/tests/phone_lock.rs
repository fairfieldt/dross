use oscar_desktop::{
    canvas::Rect,
    protocol::{Input, Key, KeyState, Message, Mods, Packet, TouchPhase},
    server::Server,
};

fn tap(s: &mut Server, x: i32, y: i32) {
    s.input(Input::Pointer { x, y, down: true });
    s.input(Input::Pointer { x, y, down: false });
}

fn enter_pin(s: &mut Server, digits: &str) {
    for c in digits.chars() {
        let out = s.input(Input::press(Key::Character(c), Mods(0)));
        assert!(
            out.iter()
                .all(|d| !matches!(d.packet.message, Message::Input(_)))
        );
    }
}

fn app(s: &mut Server, client: u32) -> u32 {
    s.request(
        client,
        Packet::new(
            1,
            0,
            Message::CreateShared {
                width: 260,
                height: 200,
                title: "Private document".into(),
            },
        ),
    )
    .iter()
    .find(|d| matches!(d.packet.message, Message::CreatedShared { .. }))
    .unwrap()
    .packet
    .window
}

#[test]
fn credentials_are_required_before_open_and_a_stale_verification_cannot_unlock() {
    let mut s = Server::new(360, 780).unwrap();
    s.set_input_service(99, true);
    let id = app(&mut s, 1);
    s.enable_phone_lock();
    s.phone_idle(1);
    let enter = |s: &mut Server| {
        s.input(Input::press(Key::Enter, Mods(0)));
    };
    enter(&mut s);
    assert!(s.phone_locked());
    s.set_lock_credential(Some(true));
    enter(&mut s);
    enter_pin(&mut s, "123456");
    assert_eq!(s.take_passcode_attempt(), Some(*b"123456"));
    assert_eq!(s.take_passcode_attempt(), None);
    assert_eq!(
        s.set_clipboard(1, id, b"private".to_vec()),
        Err(oscar_desktop::protocol::Fault::Ownership)
    );
    s.input(Input::press(Key::Power, Mods(0)));
    s.input(Input::Key { usage: 0x66, logical: Key::Power, state: KeyState::Release, mods: Mods(0) }); // lock again before the response
    s.finish_passcode(true);
    s.phone_idle(5);
    assert!(s.phone_locked());
    assert!(s.render().pixels().iter().all(|p| *p == 0));
    s.input(Input::press(Key::Power, Mods(0)));
    s.input(Input::Key { usage: 0x66, logical: Key::Power, state: KeyState::Release, mods: Mods(0) });
    enter(&mut s);
    enter_pin(&mut s, "987654");
    assert_eq!(s.take_passcode_attempt(), Some(*b"987654"));
    s.finish_passcode(false);
    enter_pin(&mut s, "123456");
    assert_eq!(s.take_passcode_attempt(), Some(*b"123456"));
    s.finish_passcode(true);
    assert!(
        s.phone_idle(6)
            .iter()
            .any(|d| d.packet.message == Message::Focus(true) && d.packet.window == id)
    );
    assert!(!s.phone_locked());
    assert_eq!(s.focused(), Some(id));
    s.phone_idle(120_000_000_007);
    assert!(s.phone_locked());
}

#[test]
fn enrollment_needs_matching_digits_and_a_durable_acknowledgment() {
    let mut s = Server::new(360, 780).unwrap();
    s.set_input_service(99, true);
    s.enable_phone_lock();
    s.set_lock_credential(Some(false));
    tap(&mut s, 180, 676);
    enter_pin(&mut s, "123456");
    enter_pin(&mut s, "123450");
    assert_eq!(s.take_passcode_enrollment(), None);
    enter_pin(&mut s, "860345");
    enter_pin(&mut s, "860345");
    assert_eq!(s.take_passcode_enrollment(), Some(*b"860345"));
    assert_eq!(s.take_passcode_enrollment(), None);
    assert!(s.phone_locked());
    s.finish_enrollment(true);
    tap(&mut s, 180, 730);
    enter_pin(&mut s, "860345");
    assert_eq!(s.take_passcode_attempt(), Some(*b"860345"));
}

fn touch(
    s: &mut Server,
    phase: TouchPhase,
    x: i32,
    y: i32,
    time: u64,
) -> Vec<oscar_desktop::server::Delivery> {
    s.input(Input::Touch {
        device: 1,
        id: 1,
        phase,
        x,
        y,
        time,
    })
}

#[test]
fn bottom_swipe_switches_apps_and_pausing_opens_running() {
    let mut s = Server::new(360, 780).unwrap();
    s.set_input_service(99, true);
    app(&mut s, 1);
    app(&mut s, 2);
    touch(&mut s, TouchPhase::Down, 40, 775, 1);
    touch(&mut s, TouchPhase::Up, 200, 773, 8);
    assert_eq!(s.focused(), Some(1));
    touch(&mut s, TouchPhase::Down, 125, 774, 500);
    touch(&mut s, TouchPhase::Move, 125, 675, 1000);
    touch(&mut s, TouchPhase::Up, 125, 675, 360_001_000);
    assert_eq!(s.focused(), None);
    let Rect { x, y, .. } = s.home_layout().row(0);
    tap(&mut s, x + 20, y + 12);
    assert_eq!(s.focused(), Some(1));
}

#[test]
fn edge_swipe_sends_back_once_and_preserves_a_vertical_app_drag() {
    let mut s = Server::new(360, 780).unwrap();
    s.set_input_service(99, true);
    let id = app(&mut s, 1);
    assert!(touch(&mut s, TouchPhase::Down, 8, 160, 100).is_empty());
    touch(&mut s, TouchPhase::Move, 90, 163, 250);
    let out = touch(&mut s, TouchPhase::Up, 90, 164, 300);
    assert_eq!(
        out.iter()
            .filter(|d| matches!(
                d.packet.message,
                Message::Input(Input::Key {
                    logical: Key::Back,
                    ..
                })
            ))
            .count(),
        2
    );
    assert!(
        !out.iter()
            .any(|d| matches!(d.packet.message, Message::Input(Input::Pointer { .. })))
    );
    touch(&mut s, TouchPhase::Down, 8, 160, 500);
    let drag = touch(&mut s, TouchPhase::Move, 9, 196, 800);
    assert!(drag.iter().any(|d| d.packet.window == id
        && matches!(
            d.packet.message,
            Message::Input(Input::Pointer { down: true, .. })
        )));
}

#[test]
fn a_session_lock_uses_the_configured_phone_credential() {
    let mut s = Server::new(360, 760).unwrap();
    s.set_input_service(99, true);
    let id = app(&mut s, 1);
    s.enable_phone_lock();
    s.set_lock_credential(Some(false));
    s.input(Input::press(Key::Enter, Mods(0)));
    assert!(!s.locked());
    s.set_lock_credential(Some(true));
    s.lock();
    assert!(s.locked());
    assert!(s.phone_idle(1).iter().any(|d| d.packet.window == id && d.packet.message == Message::Focus(false)));
    assert!(s.render().pixels().iter().all(|p| *p == 0));
    s.input(Input::press(Key::Enter, Mods(0))); // wake
    s.input(Input::press(Key::Enter, Mods(0))); // enter the passcode
    enter_pin(&mut s, "654321");
    assert_eq!(s.take_passcode_attempt(), Some(*b"654321"));
}
