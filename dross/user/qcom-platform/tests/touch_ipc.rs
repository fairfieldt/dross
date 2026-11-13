#![cfg(feature = "native-api")]
use dross_abi::touch::{Contact, Contacts, Report};
use qcom_platform::touch_ipc::{self, Receiver, Record};
fn frame(sequence: u64, points: &[(u8, u16, u16)]) -> Record {
    let mut slots = [Contact::default(); 10];
    for (p, &(id, x, y)) in slots.iter_mut().zip(points) {
        *p = Contact {
            id,
            x,
            y,
            pressure: 3,
        };
    }
    Record {
        sequence,
        epoch: 7,
        time_ns: 100 + sequence,
        seed: sequence == 1,
        frame: Some(Contacts {
            count: points.len() as u8,
            slots,
        }),
    }
}
#[test]
fn complete_seed_multitouch_movement_empty_lift_and_terminal_cancel() {
    let mut rx = Receiver::default();
    for r in [
        frame(1, &[]),
        frame(2, &[(0, 0, 0), (9, 1079, 2279)]),
        frame(3, &[(0, 40, 50)]),
        frame(4, &[]),
    ] {
        assert_eq!(rx.accept(&r.encode().unwrap(), 0), Ok(r));
    }
    let end = Record {
        frame: None,
        ..frame(5, &[])
    };
    assert_eq!(rx.accept(&end.encode().unwrap(), 0), Ok(end));
    assert!(rx.accept(&frame(6, &[]).encode().unwrap(), 0).is_err());
}
#[test]
fn noframe_produces_no_wire_record() {
    let r = Report {
        max_x: 1079,
        max_y: 2279,
        epoch: 7,
        time_ns: 50,
        status: 0,
        seed: false,
        frame: None,
    };
    assert_eq!(Record::from_report(r, 2), Ok(None));
    assert!(Record::from_report(Report { status: 0x80, ..r }, 2).is_err());
}
#[test]
fn malformed_slots_bounds_padding_and_trailing_data_are_rejected() {
    let good = frame(1, &[(0, 1079, 2279)]).encode().unwrap();
    for (at, value) in [
        (0, 0),
        (4, 2),
        (32, 11),
        (33, 2),
        (34, 2),
        (35, 1),
        (48, 10),
        (50, 255),
        // y's high byte: past every panel. (Its low byte at 52 is now a 6T row.)
        (53, 255),
        (54, 1),
        (127, 1),
    ] {
        let mut b = good;
        b[at] = value;
        assert!(Record::decode(&b).is_err(), "offset {at}");
    }
    assert!(frame(1, &[(1, 1, 1), (1, 2, 2)]).encode().is_err());
    assert!(frame(1, &[(1, 1080, 0)]).encode().is_err());
    // The 6T's rows below the 6's pass; past the 6T's last row is refused.
    assert!(frame(1, &[(1, 0, 2339)]).encode().is_ok());
    assert!(frame(1, &[(1, 0, 2340)]).encode().is_err());
    assert!(Record::decode(&good[..127]).is_err());
}
#[test]
fn replay_gap_epoch_time_seed_and_extra_handles_poison_receiver() {
    let first = frame(1, &[]);
    for bad in [
        first,
        frame(3, &[]),
        Record {
            epoch: 8,
            ..frame(2, &[])
        },
        Record {
            time_ns: 99,
            ..frame(2, &[])
        },
        Record {
            seed: true,
            ..frame(2, &[])
        },
    ] {
        let mut rx = Receiver::default();
        rx.accept(&first.encode().unwrap(), 0).unwrap();
        let b = bad.encode();
        if let Ok(bytes) = b {
            assert!(rx.accept(&bytes, 0).is_err());
        } else {
            continue;
        }
        assert!(rx.accept(&frame(2, &[]).encode().unwrap(), 0).is_err());
    }
    let mut rx = Receiver::default();
    assert!(rx.accept(&first.encode().unwrap(), 1).is_err());
    assert!(rx.accept(&first.encode().unwrap(), 0).is_err());
    assert!(
        Receiver::default()
            .accept(&frame(2, &[]).encode().unwrap(), 0)
            .is_err()
    );
}
#[test]
fn completed_presentation_receipt_requires_exact_panel_and_no_handles() {
    assert!(touch_ipc::ready_record(1080, 2280, 0).is_err());
    assert!(touch_ipc::ready_record(2280, 1080, 1).is_err());
    assert!(touch_ipc::ready_record(1080, 2340, 1).is_ok());
    assert!(touch_ipc::ready_record(1080, 2400, 1).is_err());
    let b = touch_ipc::ready_record(1080, 2280, 1).unwrap();
    assert_eq!(touch_ipc::accept_ready(&b, 0), Ok(1));
    assert!(touch_ipc::accept_ready(&b, 1).is_err());
    for at in [0, 4, 8, 12, 16] {
        let mut bad = b;
        bad[at] ^= 1;
        assert!(touch_ipc::accept_ready(&bad, 0).is_err());
    }
}
