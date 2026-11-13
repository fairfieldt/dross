// SPDX-License-Identifier: GPL-2.0-only
use crate::ipc::*;
use crate::{Edge, Event, Key};

fn rec(sequence: u64, key: Key, edge: Edge) -> [u8; BYTES] {
    Record { sequence, epoch: 7, time_ns: 1000 + sequence, event: Some(Event { key, edge, at_ms: 5 }) }.encode().unwrap()
}
fn terminal(sequence: u64) -> [u8; BYTES] {
    Record { sequence, epoch: 7, time_ns: 1000 + sequence, event: None }.encode().unwrap()
}

#[test]
fn round_trip() {
    let r = Record { sequence: 3, epoch: 9, time_ns: 123456, event: Some(Event { key: Key::VolumeDown, edge: Edge::Press, at_ms: 42 }) };
    assert_eq!(Record::decode(&r.encode().unwrap()), Ok(r));
    let t = Record { sequence: 4, epoch: 9, time_ns: 123457, event: None };
    assert_eq!(Record::decode(&t.encode().unwrap()), Ok(t));
}

#[test]
fn zero_fields_and_damage_are_refused() {
    let ok = Event { key: Key::Power, edge: Edge::Press, at_ms: 0 };
    for r in [Record { sequence: 0, epoch: 1, time_ns: 1, event: Some(ok) }, Record { sequence: 1, epoch: 0, time_ns: 1, event: Some(ok) },
              Record { sequence: 1, epoch: 1, time_ns: 0, event: Some(ok) }] {
        assert_eq!(r.encode(), Err(Fault::Fields));
    }
    let good = rec(1, Key::Power, Edge::Press);
    assert_eq!(Record::decode(&good[..47]), Err(Fault::Size));
    let mut b = good;
    b[0] = b'X';
    assert_eq!(Record::decode(&b), Err(Fault::Magic));
    let mut b = good;
    b[4] = 2;
    assert_eq!(Record::decode(&b), Err(Fault::Version));
    for (at, v) in [(32usize, 0x70u8), (33, 2), (34, 2), (35, 1), (47, 1), (40, 9)] {
        let mut b = good;
        b[at] = v;
        assert_eq!(Record::decode(&b), Err(Fault::Fields), "byte {at}");
    }
    // A terminal record carries no key.
    let mut b = terminal(1);
    b[32] = Key::Power.usage();
    assert_eq!(Record::decode(&b), Err(Fault::Fields));
}

#[test]
fn keys_become_seat_key_outputs_with_the_hid_usages() {
    let mut r = Receiver::default();
    assert_eq!(r.accept(&rec(1, Key::VolumeDown, Edge::Press), 0), Ok(Output::Key { usage: 0x81, pressed: true }));
    assert_eq!(r.accept(&rec(2, Key::VolumeDown, Edge::Release), 0), Ok(Output::Key { usage: 0x81, pressed: false }));
    assert_eq!(r.accept(&rec(3, Key::VolumeUp, Edge::Press), 0), Ok(Output::Key { usage: 0x80, pressed: true }));
    assert_eq!(r.accept(&rec(4, Key::Power, Edge::Press), 0), Ok(Output::Key { usage: 0x66, pressed: true }));
}

#[test]
fn sequence_gaps_repeats_and_a_late_start_are_refused() {
    let mut r = Receiver::default();
    assert_eq!(r.accept(&rec(2, Key::Power, Edge::Press), 0), Err(Fault::Sequence));
    r.accept(&rec(1, Key::Power, Edge::Press), 0).unwrap();
    assert_eq!(r.accept(&rec(1, Key::Power, Edge::Release), 0), Err(Fault::Sequence));
    assert_eq!(r.accept(&rec(3, Key::Power, Edge::Release), 0), Err(Fault::Sequence));
    r.accept(&rec(2, Key::Power, Edge::Release), 0).unwrap();
}

#[test]
fn another_epoch_and_handles_are_refused() {
    let mut r = Receiver::default();
    r.accept(&rec(1, Key::Power, Edge::Press), 0).unwrap();
    let other = Record { sequence: 2, epoch: 8, time_ns: 5, event: Some(Event { key: Key::Power, edge: Edge::Release, at_ms: 0 }) }.encode().unwrap();
    assert_eq!(r.accept(&other, 0), Err(Fault::Closed));
    let mut r = Receiver::default();
    assert_eq!(r.accept(&rec(1, Key::Power, Edge::Press), 1), Err(Fault::Handles));
}

#[test]
fn a_press_of_a_key_already_down_or_a_release_of_one_up_ends_the_worker() {
    let mut r = Receiver::default();
    assert!(r.accept(&rec(1, Key::VolumeUp, Edge::Release), 0).is_err());
    assert_eq!(r.accept(&rec(2, Key::VolumeUp, Edge::Press), 0), Err(Fault::Closed));
    let mut r = Receiver::default();
    r.accept(&rec(1, Key::VolumeUp, Edge::Press), 0).unwrap();
    assert!(r.accept(&rec(2, Key::VolumeUp, Edge::Press), 0).is_err());
}

#[test]
fn a_terminal_record_releases_every_key_still_down_and_nothing_follows() {
    let mut r = Receiver::default();
    r.accept(&rec(1, Key::Power, Edge::Press), 0).unwrap();
    r.accept(&rec(2, Key::VolumeDown, Edge::Press), 0).unwrap();
    r.accept(&rec(3, Key::Power, Edge::Release), 0).unwrap();
    assert_eq!(r.accept(&terminal(4), 0), Ok(Output::Terminal { release: [0x81, 0, 0], count: 1 }));
    assert_eq!(r.accept(&rec(5, Key::Power, Edge::Press), 0), Err(Fault::Closed));
}

#[test]
fn an_abandoned_worker_releases_what_it_held() {
    let mut r = Receiver::default();
    r.accept(&rec(1, Key::VolumeUp, Edge::Press), 0).unwrap();
    r.accept(&rec(2, Key::VolumeDown, Edge::Press), 0).unwrap();
    assert_eq!(r.abandon(), Output::Terminal { release: [0x80, 0x81, 0], count: 2 });
    assert_eq!(r.accept(&rec(3, Key::VolumeUp, Edge::Release), 0), Err(Fault::Closed));
}

#[test]
fn usages_are_valid_seat_keys() {
    for k in Key::ALL {
        assert!(crate::seat_usage_valid(k.usage()));
    }
}
