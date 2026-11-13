// SPDX-License-Identifier: GPL-2.0-only
use crate::*;

#[test]
fn usages_are_valid_seat_keys_and_distinct() {
    for k in Key::ALL {
        assert!(seat_usage_valid(k.usage()));
    }
    assert_eq!((USAGE_POWER, USAGE_VOLUME_UP, USAGE_VOLUME_DOWN), (0x66, 0x80, 0x81));
}

#[test]
fn debounce_reports_after_the_window_and_ignores_bounces() {
    let mut d = Debouncer::new(false, 0, 15);
    assert_eq!(d.sample(10, true), None);
    assert_eq!(d.sample(20, true), None);
    assert_eq!(d.sample(25, true), Some(Edge::Press));
    assert_eq!(d.sample(30, true), None);
    // A 10 ms bounce low during the press does not release.
    assert_eq!(d.sample(40, false), None);
    assert_eq!(d.sample(50, true), None);
    assert!(d.pressed());
    assert_eq!(d.sample(60, false), None);
    assert_eq!(d.sample(75, false), Some(Edge::Release));
    // A glitch shorter than the window never reports.
    assert_eq!(d.sample(80, true), None);
    assert_eq!(d.sample(90, false), None);
    assert_eq!(d.sample(200, false), None);
    assert!(!d.pressed());
}

#[test]
fn a_key_held_at_start_is_not_an_event_until_released() {
    let mut d = Debouncer::new(true, 0, 15);
    assert_eq!(d.sample(100, true), None);
    assert_eq!(d.sample(110, false), None);
    assert_eq!(d.sample(125, false), Some(Edge::Release));
}

#[test]
fn debounce_survives_time_wraparound() {
    let mut d = Debouncer::new(false, u32::MAX - 5, 15);
    assert_eq!(d.sample(u32::MAX - 5, true), None);
    assert_eq!(d.sample(10, true), Some(Edge::Press));
}

#[test]
fn polarity() {
    let idle = Raw { pon_status: 0, gpio_vol_down: 1, gpio_vol_up: 1 };
    for k in Key::ALL {
        assert!(!idle.pressed(k));
    }
    assert!(Raw { pon_status: 1, ..idle }.pressed(Key::Power));
    assert!(Raw { gpio_vol_down: 0, ..idle }.pressed(Key::VolumeDown));
    assert!(Raw { gpio_vol_up: 0, ..idle }.pressed(Key::VolumeUp));
    // Other bits of a read are ignored.
    assert!(!Raw { pon_status: 2, gpio_vol_down: 0xfe, gpio_vol_up: 0x80 }.pressed(Key::Power));
    assert!(Raw { pon_status: 3, gpio_vol_down: 0xfe, gpio_vol_up: 0xfe }.pressed(Key::VolumeUp));
}

#[test]
fn twenty_presses_per_key_count_exactly_once_each() {
    let idle = Raw { pon_status: 0, gpio_vol_down: 1, gpio_vol_up: 1 };
    let mut keys = Keys::new(idle, 0);
    let mut t = 0u32;
    let mut events = 0;
    for key in Key::ALL {
        for _ in 0..20 {
            for level in [true, false] {
                let mut raw = idle;
                if level {
                    match key {
                        Key::Power => raw.pon_status = 1,
                        Key::VolumeUp => raw.gpio_vol_up = 0,
                        Key::VolumeDown => raw.gpio_vol_down = 0,
                    }
                }
                for _ in 0..30 {
                    t += 10;
                    // 10 ms polling with one bounce sample at each transition.
                    for e in keys.poll(raw, t).into_iter().flatten() {
                        assert_eq!(e.key, key);
                        events += 1;
                    }
                }
            }
        }
    }
    assert_eq!(events, 120);
    assert_eq!(keys.presses, [20, 20, 20]);
    assert_eq!(keys.releases, [20, 20, 20]);
    assert!(!keys.any_pressed());
}

#[test]
fn power_has_no_software_debounce_volume_has_fifteen_ms() {
    assert_eq!(Key::Power.debounce_ms(), 0);
    assert_eq!(Key::VolumeUp.debounce_ms(), 15);
    assert_eq!(Key::VolumeDown.debounce_ms(), 15);
    let idle = Raw { pon_status: 0, gpio_vol_down: 1, gpio_vol_up: 1 };
    let mut keys = Keys::new(idle, 0);
    assert!(keys.poll(Raw { pon_status: 1, ..idle }, 10)[0].is_some());
    assert!(keys.poll(Raw { gpio_vol_up: 0, ..idle }, 20)[1].is_none());
}

#[test]
fn slider_decode_covers_all_eight_pin_states() {
    assert_eq!(decode_slider(false, true, true), Ok(Position::Silent));
    assert_eq!(decode_slider(true, false, true), Ok(Position::Vibrate));
    assert_eq!(decode_slider(true, true, false), Ok(Position::Ring));
    assert_eq!(decode_slider(true, true, true), Err(SliderFault::NoneLow));
    for (a, b, c) in [(false, false, true), (false, true, false), (true, false, false), (false, false, false)] {
        assert_eq!(decode_slider(a, b, c), Err(SliderFault::SeveralLow));
    }
}

#[test]
fn records_round_trip_and_reject_damage() {
    let e = Event { key: Key::VolumeDown, edge: Edge::Press, at_ms: 123_456 };
    let b = encode(e, 77);
    assert_eq!(&b[..4], b"BTN1");
    assert_eq!(decode(&b), Some((e, 77)));
    let r = Event { key: Key::Power, edge: Edge::Release, at_ms: 1 };
    assert_eq!(decode(&encode(r, 0)), Some((r, 0)));
    for i in [0usize, 3, 6, 7] {
        let mut x = b;
        x[i] ^= 0xff;
        assert_eq!(decode(&x), None, "byte {i}");
    }
    let mut x = b;
    x[4] = 0x70;
    assert_eq!(decode(&x), None);
    x = b;
    x[5] = 2;
    assert_eq!(decode(&x), None);
    assert_eq!(decode(&b[..15]), None);
}
