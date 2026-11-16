// SPDX-License-Identifier: GPL-2.0-only
use crate::*;

#[test]
fn a_request_round_trips() {
    for (ms, strength) in [(1u16, 1u8), (100, 10), (MS_MAX, STRENGTH_MAX)] {
        let r = Request { ms, strength };
        assert_eq!(Request::decode(&r.encode(), 0), Ok(r));
    }
}

#[test]
fn requests_outside_the_bounds_are_invalid() {
    for (ms, strength) in [(0u16, 10u8), (MS_MAX + 1, 10), (5000, 10), (100, 0), (100, STRENGTH_MAX + 1), (100, 0xff)] {
        assert_eq!(Request::decode(&Request { ms, strength }.encode(), 0), Err(Status::Invalid), "{ms} {strength}");
    }
    let good = Request { ms: 50, strength: 5 }.encode();
    assert_eq!(Request::decode(&good, 1), Err(Status::Invalid));
    assert_eq!(Request::decode(&good[..7], 0), Err(Status::Invalid));
    let mut bad = good;
    bad[0] = b'X';
    assert_eq!(Request::decode(&bad, 0), Err(Status::Invalid));
    let mut bad = good;
    bad[7] = 1;
    assert_eq!(Request::decode(&bad, 0), Err(Status::Invalid));
}

#[test]
fn the_sample_byte_stays_inside_the_motors_bounds() {
    // qcom_spmi::controls::vibra_start refuses 0, more than 0x28, and bits 7, 6 and 0.
    for strength in 1..=STRENGTH_MAX {
        let s = Request { ms: 10, strength }.sample();
        assert!(s != 0 && s <= 0x28 && s & 0xc1 == 0, "{strength}");
    }
    assert_eq!(Request { ms: 10, strength: STRENGTH_MAX }.sample(), 0x28);
}

#[test]
fn replies_round_trip() {
    for s in [Status::Done, Status::TooSoon, Status::Invalid, Status::Failed] {
        assert_eq!(decode_reply(&reply(s, [1, 2, 3])), Some((s, [1, 2, 3])));
    }
    let mut bad = reply(Status::Done, [0; 3]);
    bad[4] = 9;
    assert_eq!(decode_reply(&bad), None);
}

#[test]
fn pulses_keep_the_gap() {
    let mut p = Pacing::default();
    assert!(p.admits(0));
    p.ended(1_000_000_000);
    assert!(!p.admits(1_000_000_000));
    assert!(!p.admits(1_000_000_000 + GAP_NS - 1));
    assert!(p.admits(1_000_000_000 + GAP_NS));
    // A clock that reads earlier than the end never admits early.
    assert!(!p.admits(0));
}
