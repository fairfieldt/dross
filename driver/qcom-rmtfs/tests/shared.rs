#[path = "../src/shared.rs"]
mod shared;
use shared::*;
fn plan() -> Plan {
    Plan::new(0x90000000, OWNED_BYTES, 0x91000000).unwrap()
}
#[test]
fn exact_one_interior_with_hlos_guard_pages() {
    let p = plan();
    assert_eq!(p.interior(), 0x90001000);
    let b = p.bytes();
    assert_eq!(u32::from_le_bytes(b[0..4].try_into().unwrap()), 3);
    assert_eq!(u64::from_le_bytes(b[64..72].try_into().unwrap()), 0x90001000);
    assert_eq!(u64::from_le_bytes(b[72..80].try_into().unwrap()), 0x200000);
    for (o, v) in [(128, 3u32), (152, 15u32)] {
        assert_eq!(&b[o..o + 4], &v.to_le_bytes());
        assert_eq!(&b[o + 4..o + 8], &6u32.to_le_bytes());
        assert!(b[o + 8..o + 24].iter().all(|b| *b == 0));
    }
    assert_eq!(p.frame(), [0x42000c16, 0x1117, 0x91000040, 16, 0x91000000, 0x910000c0, 0, 0]);
}
#[test]
fn wrong_extent_wrap_alignment_overlap_refuse() {
    for (base, bytes, desc) in [
        (0, OWNED_BYTES, 0x91000000),
        (0x90000001, OWNED_BYTES, 0x91000000),
        (0x90000000, 0x200000, 0x91000000),
        (0x90000000, OWNED_BYTES, 0x90000000),
        (0x90000000, OWNED_BYTES, 0x90201000),
        (0x90000000, OWNED_BYTES, 0x91000001),
        (0xfffff000, OWNED_BYTES, 0x91000000),
        (0x90000000, OWNED_BYTES, 0xffff_ffff_ffff_f000),
    ] {
        assert!(Plan::new(base, bytes, desc).is_err());
    }
}
#[test]
fn definitive_success_and_no_second_issue() {
    let mut c = Call::new(plan(), 10, 1_000_000_000).unwrap();
    assert!(!c.issued());
    assert!(c.lane_releasable());
    c.next(20).unwrap();
    assert!(!c.lane_releasable());
    c.returned([0; 8], 21).unwrap();
    assert!(c.shared() && c.lane_releasable());
    assert_eq!(c.next(22), Ok(None));
    assert_eq!(c.returned([0; 8], 23), Err(Error::State));
}
#[test]
fn resume_only_actual_cookie_original_args_and_limit() {
    let p = plan();
    let mut c = Call::new(p.clone(), 10, 1_000_000_000).unwrap();
    for i in 0..MAX_FRAMES {
        let f = c.next(20 + i as u64).unwrap().unwrap();
        if i != 0 {
            let mut expected = p.frame();
            expected[0] = 1;
            expected[6] = 0x100 + i as u64 - 1;
            assert_eq!(f, expected);
        }
        let mut result = [0x999; 8];
        result[0] = 1;
        result[6] = 0x100 + i as u64;
        c.returned(result, 20 + i as u64).unwrap();
    }
    assert_eq!(c.next(99), Err(Error::Uncertain));
    assert!(!c.shared() && !c.lane_releasable());
}
#[test]
fn rejected_unknown_and_late_cannot_share() {
    for (a0, a1, released, err) in [
        (0, 1, true, Error::Rejected),
        ((-1i64) as u64, 0, true, Error::Rejected),
        ((-12i64) as u64, 0, true, Error::Rejected),
        (2, 0, false, Error::Uncertain),
        (0xffff_ffff, 0, false, Error::Uncertain),
    ] {
        let mut c = Call::new(plan(), 0, 1_000_000_000).unwrap();
        c.next(1).unwrap();
        let mut f = [0; 8];
        f[0] = a0;
        f[1] = a1;
        assert_eq!(c.returned(f, 2), Err(err));
        assert!(!c.shared());
        assert_eq!(c.lane_releasable(), released);
        assert!(c.next(3).is_err());
    }
    let mut c = Call::new(plan(), 0, 1_000_000_000).unwrap();
    c.next(1).unwrap();
    assert_eq!(c.returned([0; 8], CALL_NS), Err(Error::Deadline));
    assert!(!c.shared() && c.lane_releasable());
}
#[test]
fn finite_deadline_before_and_after_issue() {
    assert!(Call::new(plan(), 5, 5).is_err());
    let mut c = Call::new(plan(), 10, 50).unwrap();
    assert_eq!(c.next(50), Err(Error::Deadline));
    assert!(c.lane_releasable());
    let mut c = Call::new(plan(), 10, 50).unwrap();
    c.next(11).unwrap();
    let mut f = [0; 8];
    f[0] = 1;
    assert_eq!(c.returned(f, 50), Err(Error::Deadline));
    assert!(!c.lane_releasable());
}
