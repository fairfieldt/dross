//! Runs the fake keyword callback on a host or on the phone's Dross Unix personality.
//! No ALSA, device nodes, input data, DSP traffic, timers or files required.
use audiod::wake::{
    Event, Policy,
    Role::{Control, Events},
};
use dross_abi::Error;
use std::hint::black_box;

fn main() {
    // Exercise the state machine on the target CPU even in a release build.
    let mut p = Policy::default();
    assert!(!black_box(&mut p).listening_indicator());
    assert_eq!(
        black_box(&mut p).arm(Events, 0, 10),
        Err(Error::AccessDenied)
    );
    assert_eq!(black_box(&mut p).arm(Control, 10, 10), Err(Error::TimedOut));
    assert_eq!(
        black_box(&mut p).arm(Control, 1, u64::MAX),
        Err(Error::OutOfRange)
    );
    let first = black_box(&mut p).arm(Control, 0, 10).unwrap();
    assert!(black_box(&mut p).listening_indicator());
    assert!(!black_box(&mut p).keyword(first, 1)); // cannot recognize while arming
    assert!(black_box(&mut p).started(first, 1));
    for n in 1..=1024 {
        assert!(black_box(&mut p).keyword(first, n));
    }
    assert_eq!(
        black_box(&mut p).take(Control, first),
        Err(Error::AccessDenied)
    );
    let e = black_box(&mut p).take(Events, first).unwrap().unwrap();
    assert_eq!((e.sequence, e.monotonic_ns), (1024, 1024));
    assert_eq!(black_box(&mut p).take(Events, first), Ok(None));
    let b = black_box(e.encode());
    assert_eq!(Event::decode(&b, 0), Some(e));
    for n in 0..b.len() {
        assert!(Event::decode(&b[..n], 0).is_none());
    }
    assert!(Event::decode(&b, 1).is_none());
    let mut bad = b;
    bad[4] = 2;
    assert!(Event::decode(&bad, 0).is_none());
    assert!(black_box(&mut p).keyword(first, 1025));
    black_box(&mut p).revoke(); // suspend entry/disconnect with a notification waiting
    assert!(!black_box(&mut p).keyword(first, 1026));
    assert_eq!(
        black_box(&mut p).take(Events, first),
        Err(Error::AccessDenied)
    );
    assert!(black_box(&mut p).listening_indicator());
    assert_eq!(black_box(&mut p).arm(Control, 0, 10), Err(Error::Busy));
    assert!(!black_box(&mut p).stopped(first + 1));
    assert!(black_box(&mut p).stopped(first));
    assert!(!black_box(&mut p).listening_indicator());
    let second = black_box(&mut p).arm(Control, 1027, 1040).unwrap();
    assert!(!black_box(&mut p).started(first, 1028));
    assert!(!black_box(&mut p).stopped(first));
    assert!(black_box(&mut p).started(second, 1028));
    assert!(!black_box(&mut p).keyword(first, 1028));
    assert_eq!(black_box(&mut p).take(Events, second), Ok(None));
    assert!(black_box(&mut p).keyword(second, 1029));
    assert_eq!(
        black_box(&mut p).take(Events, first),
        Err(Error::AccessDenied)
    );
    assert_eq!(
        black_box(&mut p)
            .take(Events, second)
            .unwrap()
            .unwrap()
            .sequence,
        1
    );
    black_box(&mut p).revoke();
    assert!(black_box(&mut p).stopped(second));
    let late = black_box(&mut p).arm(Control, 1030, 1031).unwrap();
    assert!(!black_box(&mut p).started(late, 1031));
    assert!(black_box(&mut p).listening_indicator()); // the owner must confirm cutoff on timeout
    assert!(black_box(&mut p).stopped(late));
    println!("wake-check: PASS (synthetic metadata only, no microphone)");
}

#[test]
fn fake_session() {
    main()
}
