//! dross_rt::seat, the drivers' SEAT encoder, against the window server's packets: the same bytes, and the same
//! records refused.
use dross_rt::{protocol::schema, seat};
use oscar_desktop::{
    protocol::{Input, Key, KeyState, Message, Mods, Packet, SECONDARY_HELD, TouchPoint, VERSION},
    seat::SeatPointer,
};

fn state(s: seat::KeyState) -> KeyState {
    match s {
        seat::KeyState::Press => KeyState::Press,
        seat::KeyState::Repeat => KeyState::Repeat,
        seat::KeyState::Release => KeyState::Release,
    }
}

fn message(record: seat::Record) -> Message {
    match record {
        seat::Record::Pointer { x, y, down } => Message::Input(Input::Pointer { x, y, down }),
        seat::Record::Key { usage, code, state: s, mods } => {
            let logical = match code {
                seat::KEY_BACK => Key::Back,
                seat::KEY_FORWARD => Key::Forward,
                seat::KEY_MENU => Key::Menu,
                _ => unreachable!(),
            };
            Message::Input(Input::Key { usage, logical, state: state(s), mods: Mods(mods) })
        }
        seat::Record::KeyboardState { modifiers, keys } => Message::Input(Input::KeyboardState { modifiers, keys }),
        seat::Record::SecondaryPress { x, y } => Message::Input(Input::SecondaryPress { x, y }),
        seat::Record::Gamepad { buttons, axes } => Message::Input(Input::Gamepad { buttons, axes }),
        seat::Record::SeatKey { usage, state: s, modifiers } => {
            Message::Input(Input::SeatKey { usage, state: state(s), modifiers })
        }
        seat::Record::SeatMotion { dx, dy, down } => Message::SeatMotion { dx, dy, down },
        seat::Record::SeatWheel { delta, trackpad } => Message::SeatWheel { delta, trackpad },
        seat::Record::TouchFrame(f) => {
            let mut contacts = [TouchPoint::default(); 16];
            for (to, from) in contacts.iter_mut().zip(f.contacts) {
                *to = TouchPoint { id: from.id, x: from.x, y: from.y };
            }
            Message::Input(Input::TouchFrame { device: f.device, time: f.time, count: f.count, contacts, cancel: f.cancel })
        }
        seat::Record::SeatReset => Message::SeatReset,
    }
}

fn records() -> Vec<seat::Record> {
    use seat::{KeyState::*, Record::*};
    let mut out = vec![
        Pointer { x: -5, y: 1 << 20, down: true },
        Pointer { x: 0, y: 0, down: false },
        Key { usage: 0, code: seat::KEY_BACK, state: Press, mods: 0 },
        Key { usage: 0, code: seat::KEY_FORWARD, state: Release, mods: 0x1f },
        Key { usage: 0xe8, code: seat::KEY_BACK, state: Press, mods: 0 },
        Key { usage: 0, code: seat::KEY_BACK, state: Press, mods: 0x20 },
        KeyboardState { modifiers: 0x22, keys: [4, 0xdf, 0, 0, 0, 0] },
        KeyboardState { modifiers: 0, keys: [0xe0, 0, 0, 0, 0, 0] },
        KeyboardState { modifiers: 0, keys: [1, 0, 0, 0, 0, 0] },
        SecondaryPress { x: 0, y: 0 },
        SecondaryPress { x: seat::SECONDARY_HELD, y: 0 },
        seat::SECONDARY_RELEASE,
        Gamepad { buttons: 0x00ff_ffff, axes: [-32767, 32767, 0, -1, 0, 32767] },
        Gamepad { buttons: 1 << 24, axes: [0; 6] },
        Gamepad { buttons: 0, axes: [0, 0, 0, 0, 0, -1] },
        SeatMotion { dx: -3, dy: 7, down: false },
        SeatMotion { dx: 0, dy: 0, down: true },
        SeatWheel { delta: -1, trackpad: true },
        SeatWheel { delta: 120, trackpad: false },
        SeatReset,
    ];
    for usage in [0u8, 1, 3, 4, 0x39, 0xdf, 0xe0, 0xe7, 0xe8, 0xff] {
        for s in [Press, Repeat, Release] {
            out.push(SeatKey { usage, state: s, modifiers: usage });
        }
    }
    let point = |id, x, y| seat::TouchPoint { id, x, y };
    let mut frame = seat::TouchFrame {
        device: 7,
        time: 0x0102_0304_0506_0708,
        count: 3,
        contacts: [seat::TouchPoint::default(); seat::MAX_CONTACTS],
        cancel: false,
    };
    frame.contacts[..3].copy_from_slice(&[point(1, 10, -20), point(2, 0, 0), point(9, 1 << 30, 5)]);
    out.push(TouchFrame(frame));
    out.push(TouchFrame(seat::TouchFrame { count: 0, cancel: true, ..frame }));
    out.push(TouchFrame(seat::TouchFrame { cancel: true, ..frame }));
    out.push(TouchFrame(seat::TouchFrame { count: 17, ..frame }));
    let mut repeated = frame;
    repeated.contacts[2].id = 1;
    out.push(TouchFrame(repeated));
    let mut full = frame;
    full.count = 16;
    for (i, c) in full.contacts.iter_mut().enumerate() {
        *c = point(i as u32 * 3, i as i32, -(i as i32));
    }
    out.push(TouchFrame(full));
    out
}

#[test]
fn same_bytes_as_the_window_server() {
    assert_eq!(schema::MAJOR_SEAT, VERSION);
    let (mut sent, mut refused) = (0, 0);
    for record in records() {
        let ours = record.encode();
        let theirs = Packet::new(0, 0, message(record)).encode().ok();
        assert_eq!(ours, theirs, "{record:?}");
        match ours {
            Some(bytes) => {
                // The window server takes it, and it means the same: decoding and encoding again gives it back.
                let packet = Packet::decode(&bytes).unwrap_or_else(|f| panic!("{record:?}: {f:?}"));
                assert_eq!(packet.encode().ok(), Some(bytes), "{record:?}");
                sent += 1;
            }
            None => refused += 1,
        }
    }
    assert!(sent >= 30 && refused >= 24, "{sent} sent, {refused} refused");
}

#[test]
fn a_writers_records_carry_its_id_and_run_as_the_window_servers_header() {
    let writer = seat::writer_id("usbd");
    for record in records() {
        let ours = record.encode_from(writer, 4);
        let theirs = Packet::new(4, writer, message(record)).encode().ok();
        assert_eq!(ours, theirs, "{record:?}");
        if let Some(bytes) = ours {
            let packet = Packet::decode(&bytes).unwrap();
            assert_eq!((packet.window, packet.serial), (writer, 4), "{record:?}");
        }
    }
}

#[test]
fn the_window_server_takes_a_drivers_held_button_and_its_release() {
    let mut pointer = SeatPointer::new(640, 480);
    let mut input = |record: seat::Record| pointer.input(Packet::decode(&record.encode().unwrap()).unwrap().message);
    assert_eq!(seat::SECONDARY_HELD, SECONDARY_HELD);
    let press = input(seat::Record::SecondaryPress { x: seat::SECONDARY_HELD, y: 0 });
    assert_eq!(press, Ok(Some(Input::SecondaryPress { x: SECONDARY_HELD, y: 0 })));
    assert_eq!(input(seat::SECONDARY_RELEASE), Ok(Some(Input::SecondaryRelease { x: 0, y: 0 })));
}
