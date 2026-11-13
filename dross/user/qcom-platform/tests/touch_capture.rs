#![cfg(feature = "native-api")]
#[path = "../src/touch_capture.rs"]
mod touch_capture;
#[path = "../src/touch_cue.rs"]
mod touch_cue;
use dross_abi::touch::{Contact, Contacts, Report};
use touch_capture::Capture;
fn frame(points: &[(u8, u16, u16)], time: u64, seed: bool) -> Report {
    let mut slots = [Contact::default(); 10];
    for (i, &(id, x, y)) in points.iter().enumerate() {
        slots[i] = Contact {
            id,
            x,
            y,
            pressure: 4,
        }
    }
    Report {
        max_x: 1079,
        max_y: 2279,
        epoch: 7,
        time_ns: time,
        status: 0,
        seed,
        frame: Some(Contacts {
            count: points.len() as u8,
            slots,
        }),
    }
}
#[test]
fn complete_seed_move_and_empty_lift_are_distinct_from_no_frame() {
    let (mut c, _) = Capture::seed(frame(&[], 1, true)).unwrap();
    let d = c.poll(frame(&[(3, 0, 0)], 2, false)).unwrap().unwrap();
    assert_eq!((d.down, d.moved, d.lift), (8, 0, 0));
    let mut none = frame(&[], 3, false);
    none.frame = None;
    assert!(c.poll(none).unwrap().is_none());
    assert_eq!(c.held(), 8);
    let m = c
        .poll(frame(&[(3, 1079, 2279)], 4, false))
        .unwrap()
        .unwrap();
    assert_eq!((m.down, m.moved, m.lift), (0, 8, 0));
    let u = c.poll(frame(&[], 5, false)).unwrap().unwrap();
    assert_eq!((u.down, u.moved, u.lift), (0, 0, 8));
    assert!(c.complete_gesture());
    let n = c.counts;
    assert_eq!(
        (n.polls, n.no_frame, n.complete, n.empty, n.down, n.moved, n.lift, n.cancel),
        (4, 1, 4, 2, 1, 1, 1, 0)
    );
}
#[test]
fn simultaneous_ids_and_reordered_slots_preserve_identity() {
    let (mut c, d) = Capture::seed(frame(&[(9, 5, 8), (1, 3, 2)], 1, true)).unwrap();
    assert_eq!(d.down, (1 << 9) | (1 << 1));
    let m = c
        .poll(frame(&[(1, 3, 2), (9, 5, 8)], 2, false))
        .unwrap()
        .unwrap();
    assert_eq!(m.down | m.moved | m.lift, 0);
    let u = c.poll(frame(&[(1, 3, 2)], 3, false)).unwrap().unwrap();
    assert_eq!(u.lift, 1 << 9);
    assert_eq!(c.held(), 2);
}
#[test]
fn malformed_frame_and_metadata_are_atomic_refusals() {
    let (mut c, _) = Capture::seed(frame(&[(2, 5, 8)], 10, true)).unwrap();
    let counts = c.counts;
    let mut bad = frame(&[(2, 5, 8)], 11, false);
    for mode in 0..8 {
        let mut r = bad;
        match mode {
            0 => r.epoch = 8,
            1 => r.time_ns = 9,
            2 => r.seed = true,
            3 => r.status = 0x80,
            4 => r.status = 0x40,
            5 => r.frame.as_mut().unwrap().slots[0].x = 1080,
            6 => r.frame.as_mut().unwrap().slots[0].y = 2280,
            _ => r.frame.as_mut().unwrap().slots[0].id = 10,
        };
        assert!(c.poll(r).is_err());
        assert_eq!(c.counts, counts);
        assert_eq!(c.held(), 4)
    }
    bad.frame = Some(frame(&[(2, 1, 1), (2, 3, 3)], 11, false).frame.unwrap());
    assert!(c.poll(bad).is_err());
    assert_eq!(c.counts, counts);
}
#[test]
fn no_contact_or_tap_alone_does_not_claim_drag() {
    let (mut c, _) = Capture::seed(frame(&[], 1, true)).unwrap();
    assert!(!c.complete_gesture());
    c.poll(frame(&[(0, 5, 5)], 2, false)).unwrap();
    c.poll(frame(&[], 3, false)).unwrap();
    assert!(!c.complete_gesture());
}
#[test]
fn cancel_is_not_an_observed_lift() {
    let (mut c, _) = Capture::seed(frame(&[(4, 1, 2)], 1, true)).unwrap();
    c.cancel();
    assert_eq!(c.counts.cancel, 1);
    assert_eq!(c.counts.lift, 0);
    assert_eq!(c.held(), 0);
    assert!(!c.complete_gesture());
}
#[test]
fn seed_requires_complete_healthy_epoch_record() {
    for mode in 0..6 {
        let mut r = frame(&[], 1, true);
        match mode {
            0 => r.seed = false,
            1 => r.epoch = 0,
            2 => r.time_ns = 0,
            3 => r.frame = None,
            4 => r.status = 0x80,
            _ => r.status = 2,
        };
        assert!(Capture::seed(r).is_err())
    }
}

#[test]
fn cue_preserves_offset_padding_and_is_conspicuous() {
    let layout =
        touch_cue::Layout::new(1080, 2280, 1088, 16, (16 + 1088 * 2280 * 4) as u64).unwrap();
    let mut pixels = vec![0x12345678u32; 4 + 1088 * 2280];
    layout.paint(|at, color| pixels[at] = color);
    assert_eq!(&pixels[..4], &[0x12345678; 4]);
    let (mut green, mut black) = (0, 0);
    for y in 0..2280 {
        for x in 0..1088 {
            let p = pixels[4 + y * 1088 + x];
            if x >= 1080 {
                assert_eq!(p, 0x12345678)
            } else {
                match p {
                    0xff20d060 => green += 1,
                    0xff000000 => black += 1,
                    _ => panic!("unexpected cue color"),
                }
            }
        }
    }
    assert!(green > 2_000_000 && black > 30_000);
}
#[test]
fn cue_refuses_short_misaligned_and_overflow_layouts() {
    for (w, h, s, o, b) in [
        (0, 2, 2, 0, 16),
        (2, 0, 2, 0, 16),
        (2, 2, 1, 0, 16),
        (2, 2, 2, 1, 20),
        (2, 2, 2, 0, 12),
        (1, u64::MAX, u64::MAX, 0, u64::MAX),
    ] {
        assert!(touch_cue::Layout::new(w, h, s, o, b).is_none())
    }
}
