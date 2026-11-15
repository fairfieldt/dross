// SPDX-License-Identifier: GPL-2.0-only
use super::*;
use oscar_desktop::{
    keyboard::Keyboard,
    protocol::{Key, Mods},
};
use qcom_buttons::{
    Edge, Event, Key as Button, Position,
    ipc::{Payload, Record},
};
use std::collections::VecDeque;

fn rec(sequence: u64, payload: Payload) -> [u8; BYTES] {
    Record { sequence, epoch: 3, time_ns: 100 + sequence, payload }.encode().unwrap()
}
fn key(sequence: u64, key: Button, edge: Edge) -> [u8; BYTES] {
    rec(sequence, Payload::Key(Event { key, edge, at_ms: 0 }))
}
fn state(sequence: u64, p: Position) -> [u8; BYTES] {
    rec(sequence, Payload::Slider(SliderState::Position(p)))
}

struct Channel {
    queue: VecDeque<(Vec<u8>, usize)>,
    fail_read: bool,
}
impl Channel {
    fn new(messages: Vec<[u8; BYTES]>) -> Channel {
        Channel { queue: messages.into_iter().map(|m| (m.to_vec(), 0)).collect(), fail_read: false }
    }
    fn read(&mut self, buf: &mut [u8; BYTES]) -> Result<Option<(usize, usize)>, &'static str> {
        if self.fail_read {
            return Err("read");
        }
        Ok(self.queue.pop_front().map(|(b, h)| {
            buf[..b.len()].copy_from_slice(&b);
            (b.len(), h)
        }))
    }
}

#[test]
fn the_phones_keys_reach_the_seat_as_seat_keys_with_the_hid_usages() {
    let mut bridge = Bridge::default();
    let mut ch = Channel::new(vec![
        state(1, Position::Ring),
        key(2, Button::VolumeDown, Edge::Press),
        key(3, Button::VolumeDown, Edge::Release),
        key(4, Button::VolumeUp, Edge::Press),
        key(5, Button::VolumeUp, Edge::Release),
        key(6, Button::Power, Edge::Press),
        key(7, Button::Power, Edge::Release),
    ]);
    let mut sent = Vec::new();
    assert_eq!(pump(&mut bridge, |b| ch.read(b), |i| { sent.push(i); Ok(()) }), Ok(Pumped::Idle));
    assert_eq!(sent, [
        Input::SeatKey { usage: 0x81, state: KeyState::Press, modifiers: 0 },
        Input::SeatKey { usage: 0x81, state: KeyState::Release, modifiers: 0 },
        Input::SeatKey { usage: 0x80, state: KeyState::Press, modifiers: 0 },
        Input::SeatKey { usage: 0x80, state: KeyState::Release, modifiers: 0 },
        Input::SeatKey { usage: 0x66, state: KeyState::Press, modifiers: 0 },
        Input::SeatKey { usage: 0x66, state: KeyState::Release, modifiers: 0 },
    ]);
}

#[test]
fn the_window_servers_layout_names_them_volume_up_volume_down_and_power_on_every_layout() {
    for layout in ["us", "de", "fr"] {
        let mut keyboard = Keyboard::default();
        keyboard.set_layouts(layout);
        for (button, name) in [(Button::VolumeUp, Key::VolumeUp), (Button::VolumeDown, Key::VolumeDown), (Button::Power, Key::Power)] {
            let Input::SeatKey { usage, state, modifiers } = seat_key(button.usage(), true) else { panic!() };
            let typed = keyboard.key(usage, state, modifiers);
            assert_eq!((typed.key, typed.mods, typed.text), (name, Mods(0), None), "{layout}");
        }
    }
}

#[test]
fn the_slider_is_a_state_and_sends_no_input() {
    let mut bridge = Bridge::default();
    assert_eq!(bridge.slider(), None);
    assert_eq!(bridge.accept(&state(1, Position::Silent), 0), Ok(Vec::new()));
    assert_eq!(bridge.slider(), Some(SliderState::Position(Position::Silent)));
    assert_eq!(bridge.accept(&state(2, Position::Vibrate), 0), Ok(Vec::new()));
    assert_eq!(bridge.slider(), Some(SliderState::Position(Position::Vibrate)));
}

#[test]
fn a_terminal_record_releases_held_keys_once_and_ends_the_bridge() {
    let mut bridge = Bridge::default();
    let mut ch = Channel::new(vec![
        state(1, Position::Ring),
        key(2, Button::Power, Edge::Press),
        key(3, Button::VolumeUp, Edge::Press),
        rec(4, Payload::Terminal),
    ]);
    let mut sent = Vec::new();
    assert_eq!(pump(&mut bridge, |b| ch.read(b), |i| { sent.push(i); Ok(()) }), Ok(Pumped::Ended));
    assert_eq!(&sent[2..], &[
        Input::SeatKey { usage: 0x66, state: KeyState::Release, modifiers: 0 },
        Input::SeatKey { usage: 0x80, state: KeyState::Release, modifiers: 0 },
    ]);
    assert!(bridge.abandon().is_empty());
    assert_eq!(bridge.accept(&key(5, Button::Power, Edge::Press), 0), Err(Fault::Closed));
}

#[test]
fn a_refused_record_releases_what_was_down_and_reports_the_fault() {
    let mut bridge = Bridge::default();
    let mut ch = Channel::new(vec![state(1, Position::Ring), key(2, Button::VolumeDown, Edge::Press), key(9, Button::VolumeDown, Edge::Release)]);
    let mut sent = Vec::new();
    let r = pump(&mut bridge, |b| ch.read(b), |i| { sent.push(i); Ok(()) });
    assert_eq!(r, Err(PumpError::Worker(Fault::Sequence)));
    assert_eq!(sent.last(), Some(&Input::SeatKey { usage: 0x81, state: KeyState::Release, modifiers: 0 }));
    assert!(bridge.finished());
}

#[test]
fn a_record_that_carries_a_handle_is_refused() {
    let mut bridge = Bridge::default();
    assert_eq!(bridge.accept(&state(1, Position::Ring), 1), Err(Fault::Handles));
}

#[test]
fn a_failing_channel_read_releases_held_keys() {
    let mut bridge = Bridge::default();
    let mut ch = Channel::new(vec![state(1, Position::Ring), key(2, Button::Power, Edge::Press)]);
    let mut sent = Vec::new();
    // Deliver two messages, then the channel breaks.
    let mut calls = 0;
    let r = pump(&mut bridge, |b| {
        calls += 1;
        if calls == 3 { ch.fail_read = true; }
        ch.read(b)
    }, |i| { sent.push(i); Ok(()) });
    assert_eq!(r, Err(PumpError::Read("read")));
    assert_eq!(sent.last(), Some(&Input::SeatKey { usage: 0x66, state: KeyState::Release, modifiers: 0 }));
}

#[test]
fn a_seat_that_refuses_input_abandons_the_worker_and_still_tries_the_releases() {
    let mut bridge = Bridge::default();
    let mut ch = Channel::new(vec![state(1, Position::Ring), key(2, Button::VolumeUp, Edge::Press), key(3, Button::VolumeUp, Edge::Release)]);
    let mut attempts = Vec::new();
    let mut n = 0;
    let r = pump(&mut bridge, |b| ch.read(b), |i| {
        attempts.push(i);
        n += 1;
        if n == 1 { Ok(()) } else { Err("full") }
    });
    assert_eq!(r, Err(PumpError::Seat("full")));
    // First press sent; the release was refused, then the bridge tried the release for the still-down key.
    assert_eq!(attempts.len(), 3);
    assert!(bridge.finished());
}

#[test]
fn a_worker_that_vanishes_gets_its_keys_released_exactly_once() {
    let mut bridge = Bridge::default();
    bridge.accept(&state(1, Position::Ring), 0).unwrap();
    bridge.accept(&key(2, Button::Power, Edge::Press), 0).unwrap();
    bridge.accept(&key(3, Button::VolumeDown, Edge::Press), 0).unwrap();
    let released = bridge.abandon();
    assert_eq!(released, [
        Input::SeatKey { usage: 0x66, state: KeyState::Release, modifiers: 0 },
        Input::SeatKey { usage: 0x81, state: KeyState::Release, modifiers: 0 },
    ]);
    assert!(bridge.abandon().is_empty());
}

#[test]
fn a_dangling_input_from_the_worker_never_has_modifiers_or_text() {
    for pressed in [true, false] {
        for button in [Button::VolumeUp, Button::VolumeDown, Button::Power] {
            let Input::SeatKey { modifiers, .. } = seat_key(button.usage(), pressed) else { panic!() };
            assert_eq!(modifiers, 0);
        }
    }
}

fn run(epoch: u64, sequence: u64, payload: Payload) -> [u8; BYTES] {
    Record { sequence, epoch, time_ns: 100 + sequence, payload }.encode().unwrap()
}

#[test]
fn a_restarted_worker_after_a_clean_end_is_taken_as_a_fresh_start() {
    let mut bridge = Bridge::default();
    let mut ch = Channel::new(vec![state(1, Position::Ring), rec(2, Payload::Terminal)]);
    let mut sent = Vec::new();
    assert_eq!(pump(&mut bridge, |b| ch.read(b), |i| { sent.push(i); Ok(()) }), Ok(Pumped::Ended));
    // The next run: a new epoch, from sequence 1.
    let mut ch = Channel::new(vec![
        run(5, 1, Payload::Slider(SliderState::Position(Position::Silent))),
        run(5, 2, Payload::Key(Event { key: Button::Power, edge: Edge::Press, at_ms: 0 })),
    ]);
    sent.clear();
    assert_eq!(pump(&mut bridge, |b| ch.read(b), |i| { sent.push(i); Ok(()) }), Ok(Pumped::Idle));
    assert_eq!(sent, vec![Input::SeatKey { usage: 0x66, state: KeyState::Press, modifiers: 0 }]);
    assert_eq!(bridge.slider(), Some(SliderState::Position(Position::Silent)));
}

#[test]
fn a_worker_restarted_while_a_key_is_down_has_that_key_released_first() {
    let mut bridge = Bridge::default();
    let mut ch = Channel::new(vec![
        state(1, Position::Ring),
        key(2, Button::VolumeUp, Edge::Press),
        // The old run was killed with volume up held; the next run starts.
        run(9, 1, Payload::Slider(SliderState::Position(Position::Ring))),
        run(9, 2, Payload::Key(Event { key: Button::VolumeUp, edge: Edge::Press, at_ms: 0 })),
    ]);
    let mut sent = Vec::new();
    assert_eq!(pump(&mut bridge, |b| ch.read(b), |i| { sent.push(i); Ok(()) }), Ok(Pumped::Idle));
    assert_eq!(sent, vec![
        Input::SeatKey { usage: 0x80, state: KeyState::Press, modifiers: 0 },
        Input::SeatKey { usage: 0x80, state: KeyState::Release, modifiers: 0 },
        Input::SeatKey { usage: 0x80, state: KeyState::Press, modifiers: 0 },
    ]);
}

#[test]
fn sequence_one_again_under_the_same_epoch_is_still_a_fault() {
    let mut bridge = Bridge::default();
    let mut ch = Channel::new(vec![state(1, Position::Ring), state(1, Position::Silent)]);
    let r = pump(&mut bridge, |b| ch.read(b), |_| Ok(()));
    assert_eq!(r, Err(PumpError::Worker(Fault::Sequence)));
}

#[test]
fn a_restart_after_a_refused_record_reopens_the_keys() {
    let mut bridge = Bridge::default();
    let mut ch = Channel::new(vec![state(1, Position::Ring), key(7, Button::Power, Edge::Press)]);
    assert_eq!(pump(&mut bridge, |b| ch.read(b), |_| Ok(())), Err(PumpError::Worker(Fault::Sequence)));
    let mut ch = Channel::new(vec![run(11, 1, Payload::Slider(SliderState::Position(Position::Ring))),
        run(11, 2, Payload::Key(Event { key: Button::Power, edge: Edge::Press, at_ms: 0 }))]);
    let mut sent = Vec::new();
    assert_eq!(pump(&mut bridge, |b| ch.read(b), |i| { sent.push(i); Ok(()) }), Ok(Pumped::Idle));
    assert_eq!(sent, vec![Input::SeatKey { usage: 0x66, state: KeyState::Press, modifiers: 0 }]);
}
