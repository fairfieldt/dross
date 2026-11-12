extern crate std;
use super::*;
#[test]
fn private_request_and_reply_bind_exact_boot_session_deadline_source() {
    let r = Request {
        boot: 7,
        session: 3,
        deadline: 1000,
    };
    assert_eq!(Request::decode(&r.encode(), 0, 7, 100), Some(r));
    assert_eq!(Request::decode(&r.encode(), 1, 7, 100), None);
    assert_eq!(Request::decode(&r.encode(), 0, 8, 100), None);
    for i in 0..8 {
        let mut b = r.encode();
        b[i] ^= 1;
        assert_eq!(Request::decode(&b, 0, 7, 100), None);
    }
    for bad in [
        Request { boot: 0, ..r },
        Request { session: 0, ..r },
        Request { deadline: 100, ..r },
        Request {
            deadline: u64::MAX,
            ..r
        },
    ] {
        assert_eq!(Request::decode(&bad.encode(), 0, 7, 100), None);
    }
    let b = reply(r, 1, Ok([65536, 16384]), true, 500);
    assert_eq!(
        decode_reply(&b, 0, r, 100, 600),
        Some(Outcome::PoweredReadOnly {
            sizes: [65536, 16384]
        })
    );
    assert_eq!(decode_reply(&b, 1, r, 100, 600), None);
    for i in (0..40).chain(48..88) {
        let mut bad = b;
        bad[i] ^= 0x80;
        assert!(decode_reply(&bad, 0, r, 100, 600).is_none(), "{i}");
    }
    for now in [99, 499, 1000, u64::MAX] {
        assert!(decode_reply(&b, 0, r, 100, now).is_none());
    }
    for f in [
        Fault::Closed,
        Fault::Reused,
        Fault::Binding,
        Fault::Clock,
        Fault::Deadline,
        Fault::Guard,
        Fault::Io,
        Fault::State,
        Fault::Polls,
    ] {
        let b = reply(r, 1, Err(f), true, 500);
        assert_eq!(
            decode_reply(&b, 0, r, 100, 600),
            Some(Outcome::RetainedFailure {
                attempted_store: true,
                fault: f as u8 + 1
            })
        );
    }
}

#[test]
fn snapshot_diagnostics_cannot_bypass_success_shape_and_capture_bounds() {
    let r = Request {
        boot: 7,
        session: 3,
        deadline: 1000,
    };
    let mut c = Capture {
        started: 100,
        finished: 500,
        sequence: 20,
        phase: 2,
        ..Default::default()
    };
    c.before[8] = 0x200;
    c.after = c.before;
    c.after[8] = 255;
    let b = snapshot_reply(r, 1, Ok([65536; 2]), true, 500, c);
    assert!(decode_snapshot(&b, 0, r, 100, 600).is_some());
    assert!(decode_snapshot(&b[..559], 0, r, 100, 600).is_none());
    for i in 0..54 {
        if i == 8 {
            continue;
        }
        let mut b = b;
        b[312 + i * 4] ^= 1;
        assert!(decode_snapshot(&b, 0, r, 100, 600).is_none());
    }
    for field in [528, 536, 544, 552] {
        let mut b = b;
        b[field..field + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(decode_snapshot(&b, 0, r, 100, 600).is_none());
    }
}

#[test]
fn diagnostic_envelope_cannot_replace_snapshot_guards_or_source_binding() {
    use crate::diagnostic::{Diagnostic, Site};
    let r = Request {
        boot: 7,
        session: 3,
        deadline: 1000,
    };
    let mut d = Diagnostic::default();
    d.site = Site::DenyAdvance;
    d.call_error = 4;
    d.advances = 1;
    let b = diagnostic_reply(r, 1, Err(Fault::Guard), false, 500, Capture::default(), d);
    let (outcome, _, got) = decode_diagnostic(&b, 0, r, 100, 600).unwrap();
    assert_eq!(
        outcome,
        Outcome::RetainedFailure {
            attempted_store: false,
            fault: 6
        }
    );
    assert_eq!(got, d);
    assert!(decode_diagnostic(&b[..SNAPSHOT_BYTES], 0, r, 100, 600).is_none());
    assert!(decode_diagnostic(&b, 1, r, 100, 600).is_none());
    assert!(decode_diagnostic(&b, 0, r, 100, 1000).is_none());
    let mut wrong = b;
    wrong[48] ^= 1;
    assert!(decode_diagnostic(&wrong, 0, r, 100, 600).is_none());
    let mut wrong = b;
    wrong[SNAPSHOT_BYTES] ^= 1;
    assert!(decode_diagnostic(&wrong, 0, r, 100, 600).is_none());
}
