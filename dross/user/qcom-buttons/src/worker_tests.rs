// SPDX-License-Identifier: GPL-2.0-only
use crate::ipc::{Output, Payload, Receiver, SliderState};
use crate::worker::*;
use crate::{Edge, Key, Position, Raw};

const IDLE: Raw = Raw { pon_status: 0, gpio_vol_down: 1, gpio_vol_up: 1 };
// Pins (126, 52, 24): bottom ring, middle vibrate, top silent.
const RING: (bool, bool, bool) = (true, true, false);
const VIBRATE: (bool, bool, bool) = (true, false, true);
const SILENT: (bool, bool, bool) = (false, true, true);
const NONE_LOW: (bool, bool, bool) = (true, true, true);

struct Rig {
    w: Worker,
    rx: Receiver,
    now: u32,
    seat: std::vec::Vec<Output>,
}
impl Rig {
    fn new(raw: Raw, pins: (bool, bool, bool)) -> Rig {
        let (w, seed) = Worker::new(5, raw, pins, 0, 1);
        let mut rx = Receiver::default();
        let seat = std::vec![rx.accept(&seed.encode().unwrap(), 0).unwrap()];
        Rig { w, rx, now: 0, seat }
    }
    /// Hold the levels for `ms`, polling every 10 ms, sending every record through the wire format to the receiver.
    fn hold(&mut self, raw: Raw, pins: (bool, bool, bool), ms: u32) {
        let end = self.now + ms;
        while self.now < end {
            self.now += 10;
            let mut out = [None; MAX_PER_POLL];
            let n = self.w.poll(raw, pins, self.now, self.now as u64 * 1000 + 1, &mut out);
            for r in out.iter().take(n).flatten() {
                self.seat.push(self.rx.accept(&r.encode().unwrap(), 0).unwrap());
            }
        }
    }
    fn keys(&self) -> std::vec::Vec<(u8, bool)> {
        self.seat.iter().filter_map(|o| if let Output::Key { usage, pressed } = o { Some((*usage, *pressed)) } else { None }).collect()
    }
}

#[test]
fn the_first_record_is_the_slider_seed_with_sequence_one() {
    let (_, seed) = Worker::new(9, IDLE, VIBRATE, 0, 5);
    assert_eq!((seed.sequence, seed.epoch), (1, 9));
    assert_eq!(seed.payload, Payload::Slider(SliderState::Position(Position::Vibrate)));
    let (_, seed) = Worker::new(9, IDLE, NONE_LOW, 0, 5);
    assert_eq!(seed.payload, Payload::Slider(SliderState::Unknown));
}

#[test]
fn a_press_and_release_of_each_key_reaches_the_seat_in_order_with_the_hid_usages() {
    let mut r = Rig::new(IDLE, RING);
    for (raw_down, usage) in [
        (Raw { gpio_vol_down: 0, ..IDLE }, 0x81u8),
        (Raw { gpio_vol_up: 0, ..IDLE }, 0x80),
        (Raw { pon_status: 1, ..IDLE }, 0x66),
    ] {
        r.hold(IDLE, RING, 100);
        r.hold(raw_down, RING, 200);
        r.hold(IDLE, RING, 100);
        let n = r.keys().len();
        assert_eq!(&r.keys()[n - 2..], &[(usage, true), (usage, false)]);
    }
    assert_eq!(r.keys().len(), 6);
}

#[test]
fn a_bounce_shorter_than_the_volume_debounce_sends_nothing() {
    let mut r = Rig::new(IDLE, RING);
    r.hold(IDLE, RING, 100);
    r.hold(Raw { gpio_vol_down: 0, ..IDLE }, RING, 10);
    r.hold(IDLE, RING, 200);
    assert!(r.keys().is_empty());
}

#[test]
fn a_key_held_at_start_sends_no_press_and_its_release_is_swallowed() {
    let mut r = Rig::new(Raw { gpio_vol_up: 0, ..IDLE }, RING);
    r.hold(Raw { gpio_vol_up: 0, ..IDLE }, RING, 200);
    r.hold(IDLE, RING, 200);
    assert!(r.keys().is_empty(), "no events for the held key");
    // The next press and release are normal.
    r.hold(Raw { gpio_vol_up: 0, ..IDLE }, RING, 200);
    r.hold(IDLE, RING, 100);
    assert_eq!(r.keys(), [(0x80, true), (0x80, false)]);
}

#[test]
fn the_slider_reports_each_settled_position_once() {
    let mut r = Rig::new(IDLE, RING);
    r.hold(IDLE, RING, 200);
    r.hold(IDLE, NONE_LOW, 20); // between positions
    r.hold(IDLE, VIBRATE, 200);
    r.hold(IDLE, SILENT, 200);
    r.hold(IDLE, SILENT, 200);
    let states: std::vec::Vec<_> = r.seat.iter().filter_map(|o| if let Output::Slider(s) = o { Some(*s) } else { None }).collect();
    assert_eq!(states, [
        SliderState::Position(Position::Ring),
        SliderState::Position(Position::Vibrate),
        SliderState::Position(Position::Silent),
    ]);
    assert_eq!(r.rx.slider(), Some(SliderState::Position(Position::Silent)));
}

#[test]
fn transient_pin_readings_while_the_switch_moves_are_not_reported() {
    let mut r = Rig::new(IDLE, RING);
    // Ring to silent with 10 ms of nothing low and 10 ms of two low in between.
    r.hold(IDLE, NONE_LOW, 10);
    r.hold(IDLE, (false, false, true), 10);
    r.hold(IDLE, SILENT, 200);
    let n = r.seat.iter().filter(|o| matches!(o, Output::Slider(_))).count();
    assert_eq!(n, 2, "seed and silent only");
}

#[test]
fn an_unreadable_slider_that_stays_unreadable_is_reported_unknown() {
    let mut r = Rig::new(IDLE, RING);
    r.hold(IDLE, NONE_LOW, 200);
    assert_eq!(r.rx.slider(), Some(SliderState::Unknown));
}

#[test]
fn the_slider_never_produces_key_events_and_keys_never_move_the_slider() {
    let mut r = Rig::new(IDLE, RING);
    r.hold(IDLE, SILENT, 200);
    r.hold(Raw { pon_status: 1, ..IDLE }, SILENT, 100);
    r.hold(IDLE, SILENT, 100);
    assert_eq!(r.keys(), [(0x66, true), (0x66, false)]);
    assert_eq!(r.rx.slider(), Some(SliderState::Position(Position::Silent)));
}

#[test]
fn sequence_numbers_are_consecutive_across_keys_and_slider() {
    let mut w = Worker::new(1, IDLE, RING, 0, 1).0;
    let mut seen = std::vec![1u64];
    let mut now = 0;
    for (raw, pins) in [(IDLE, RING), (Raw { pon_status: 1, ..IDLE }, SILENT), (Raw { pon_status: 1, ..IDLE }, SILENT), (IDLE, SILENT)] {
        for _ in 0..8 {
            now += 10;
            let mut out = [None; MAX_PER_POLL];
            w.poll(raw, pins, now, now as u64 + 1, &mut out);
            seen.extend(out.iter().flatten().map(|r| r.sequence));
        }
    }
    assert!(seen.len() >= 4);
    assert!(seen.windows(2).all(|p| p[1] == p[0] + 1), "{seen:?}");
}

#[test]
fn the_terminal_record_releases_held_keys_through_the_receiver_and_ends_the_worker() {
    let mut r = Rig::new(IDLE, RING);
    r.hold(IDLE, RING, 100);
    r.hold(Raw { gpio_vol_down: 0, ..IDLE }, RING, 100);
    let t = r.w.terminal(9);
    assert_eq!(r.rx.accept(&t.encode().unwrap(), 0), Ok(Output::Terminal { release: [0x81, 0, 0], count: 1 }));
    // Nothing more after it, even if keys change.
    let mut out = [None; MAX_PER_POLL];
    assert_eq!(r.w.poll(IDLE, SILENT, 5000, 10, &mut out), 0);
}

#[test]
fn polling_with_nothing_changed_sends_nothing() {
    let mut r = Rig::new(IDLE, RING);
    let before = r.seat.len();
    r.hold(IDLE, RING, 2000);
    assert_eq!(r.seat.len(), before);
    assert_eq!(r.w.keys().presses, [0, 0, 0]);
}

#[test]
fn key_event_edges_match_the_polled_library() {
    let mut r = Rig::new(IDLE, RING);
    r.hold(Raw { pon_status: 1, ..IDLE }, RING, 50);
    assert_eq!(r.w.keys().presses[Key::Power.index()], 1);
    let _ = Edge::Press;
}

#[test]
fn a_quick_pass_through_the_top_position_is_reported_as_top_not_unknown() {
    // buttonsd-selftest-7 saw middle, unknown, middle where the person went to the top and back.
    let mut r = Rig::new(IDLE, VIBRATE);
    r.hold(IDLE, VIBRATE, 100);
    r.hold(IDLE, NONE_LOW, 20);
    r.hold(IDLE, SILENT, 20);
    r.hold(IDLE, NONE_LOW, 20);
    r.hold(IDLE, VIBRATE, 100);
    let states: std::vec::Vec<_> = r.seat.iter().filter_map(|o| if let Output::Slider(s) = o { Some(*s) } else { None }).collect();
    assert_eq!(states, [
        SliderState::Position(Position::Vibrate),
        SliderState::Position(Position::Silent),
        SliderState::Position(Position::Vibrate),
    ]);
}

#[test]
fn unknown_needs_a_long_hold_and_a_position_a_short_one() {
    assert!(SLIDER_POSITION_MS < SLIDER_UNKNOWN_MS);
    let mut r = Rig::new(IDLE, RING);
    r.hold(IDLE, NONE_LOW, SLIDER_UNKNOWN_MS - 10);
    assert_eq!(r.rx.slider(), Some(SliderState::Position(Position::Ring)));
    r.hold(IDLE, NONE_LOW, 30);
    assert_eq!(r.rx.slider(), Some(SliderState::Unknown));
    r.hold(IDLE, SILENT, SLIDER_POSITION_MS + 10);
    assert_eq!(r.rx.slider(), Some(SliderState::Position(Position::Silent)));
}

#[test]
fn refused_slider_seeds_unknown_while_all_pmic_keys_press_and_release() {
    let (mut worker, seed) = Worker::new(1, IDLE, None, 0, 1);
    assert_eq!(seed.payload, Payload::Slider(SliderState::Unknown));
    let pressed = Raw { pon_status: 1, gpio_vol_down: 0, gpio_vol_up: 0 };
    let mut events = std::vec::Vec::new();
    for (ms, raw) in [(10, pressed), (70, pressed), (100, IDLE), (160, IDLE)] {
        let mut out = [None; MAX_PER_POLL];
        let n = worker.poll(raw, None, ms, u64::from(ms) * 1_000_000, &mut out);
        for record in out.into_iter().take(n).flatten() {
            let Payload::Key(event) = record.payload else { panic!("unexpected slider event"); };
            events.push((event.key, event.edge));
        }
    }
    assert_eq!(events.len(), 6);
    for key in Key::ALL {
        assert!(events.contains(&(key, Edge::Press)));
        assert!(events.contains(&(key, Edge::Release)));
    }
}
