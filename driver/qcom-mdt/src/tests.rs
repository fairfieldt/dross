use crate::{
    Error, Image, Region,
    scm::{Call, Outcome, Request, Response, State},
};
use alloc::{vec, vec::Vec};
fn put(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn fixture() -> Vec<u8> {
    let mut b = vec![0; 0x400];
    b[..7].copy_from_slice(b"\x7fELF\x01\x01\x01");
    put(&mut b, 20, 1);
    put(&mut b, 28, 52);
    b[40..42].copy_from_slice(&52u16.to_le_bytes());
    b[42..44].copy_from_slice(&32u16.to_le_bytes());
    b[44..46].copy_from_slice(&3u16.to_le_bytes());
    put(&mut b, 52 + 16, 148);
    put(&mut b, 84 + 4, 0x200);
    put(&mut b, 84 + 16, 16);
    put(&mut b, 84 + 24, 2 << 24);
    put(&mut b, 116, 1);
    put(&mut b, 116 + 4, 0x300);
    put(&mut b, 116 + 12, 0x5000);
    put(&mut b, 116 + 16, 32);
    put(&mut b, 116 + 20, 64);
    put(&mut b, 116 + 24, (1 << 27) | 5);
    put(&mut b, 116 + 28, 4096);
    for n in 0..32 {
        b[0x300 + n] = n as u8;
    }
    b
}
#[test]
fn parser_metadata_relocation_and_bss() {
    let b = fixture();
    let plan = Image::parse(&b).unwrap().plan(Region::GPU_ZAP, |_| None).unwrap();
    plan.validate_gpu_zap().unwrap();
    assert_eq!(plan.metadata.len(), 164);
    assert_eq!(&plan.metadata[..148], &b[..148]);
    assert_eq!(&plan.metadata[148..], &b[0x200..0x210]);
    assert_eq!(plan.segments[0].destination, Region::GPU_ZAP.base);
    assert_eq!(plan.footprint, 4096);
    let staged = plan.staged_bytes().unwrap();
    assert_eq!(&staged[..32], &b[0x300..0x320]);
    assert!(staged[32..].iter().all(|b| *b == 0));
}
#[test]
fn split_segment_size_and_destination_are_checked() {
    let b = fixture();
    let mut mdt = b[..148].to_vec();
    mdt.extend_from_slice(&b[0x200..0x210]);
    let image = Image::parse(&mdt).unwrap();
    assert!(image.is_split());
    assert_eq!(image.plan(Region::GPU_ZAP, |_| None), Err(Error::Missing));
    assert_eq!(image.plan(Region::GPU_ZAP, |_| Some(&b[0x300..0x31f])), Err(Error::Length));
    assert!(image.plan(Region { base: Region::GPU_ZAP.base, size: 16 }, |_| Some(&b[0x300..0x320])).is_err());
}
#[test]
fn rejects_header_truncation_and_overflow() {
    let b = fixture();
    for n in 0..148 {
        assert!(Image::parse(&b[..n]).is_err());
    }
    let mut bad = b.clone();
    put(&mut bad, 116 + 16, 100);
    assert!(Image::parse(&bad).is_err());
    let mut bad = b.clone();
    put(&mut bad, 84 + 24, 0);
    assert!(Image::parse(&bad).is_err());
    let mut bad = b.clone();
    put(&mut bad, 116 + 12, 0xfffffff0);
    put(&mut bad, 116 + 20, 0x10000);
    assert_eq!(Image::parse(&bad).unwrap().plan(Region::GPU_ZAP, |_| None), Err(Error::Outside));
    let mut bad = b;
    put(&mut bad, 116 + 24, 5);
    assert_eq!(Image::parse(&bad).unwrap().plan(Region::GPU_ZAP, |_| None), Err(Error::Outside));
}
fn reply(a0: i64, a6: u64) -> Response {
    Response { a0: a0 as u64, a1: 0, a2: 0, a3: 0, a6 }
}
#[test]
fn fixed_pas13_calls_only() {
    assert_eq!(Request::Probe64.registers().unwrap(), [0xc2000601, 1, 0x82000601, 0, 0, 0, 0, 0]);
    assert_eq!(
        Request::InitImage { metadata_address: 0x88000000, metadata_bytes: 6684 }.registers().unwrap(),
        [0x42000201, 0x82, 13, 0x88000000, 0, 0, 0, 0]
    );
    assert_eq!(
        Request::MemSetup { image_bytes: 4096 }.registers().unwrap(),
        [0x42000202, 3, 13, 0x8c415000, 4096, 0, 0, 0]
    );
    assert!(Request::InitImage { metadata_address: 0x88000004, metadata_bytes: 6684 }.registers().is_err());
    assert!(Request::MemSetup { image_bytes: 0x3000 }.registers().is_err());
}
#[test]
fn interrupted_resume_preserves_a6_and_original_arguments() {
    let request = Request::InitImage { metadata_address: 0x88000000, metadata_bytes: 6684 };
    let mut call = Call::new(request, 0, 100).unwrap();
    let original = call.next(0).unwrap().unwrap();
    call.returned(reply(1, 0xabcd), 1).unwrap();
    assert_eq!(call.state(), State::Interrupted);
    let mut expected = original;
    expected[0] = 1;
    expected[6] = 0xabcd;
    assert_eq!(call.next(2).unwrap().unwrap(), expected);
    call.returned(Response { a0: 0, a1: 7, a2: 8, a3: 9, a6: 0 }, 3).unwrap();
    assert_eq!(call.outcome(), Some(Outcome::Returned { results: [7, 8, 9] }));
}
#[test]
fn busy_is_backed_off_and_not_reissued_before_delay() {
    let mut call = Call::new(Request::Supported, 0, 1_000_000_000).unwrap();
    let original = call.next(0).unwrap().unwrap();
    call.returned(reply(-12, 99), 10).unwrap();
    assert_eq!(call.next(20).unwrap(), None);
    assert_eq!(call.next(30_000_010).unwrap().unwrap(), original);
}
#[test]
fn deadline_and_waitqueue_quarantine_issued_ownership() {
    let mut call = Call::new(Request::Supported, 0, 10).unwrap();
    assert_eq!(call.next(10), Err(Error::Deadline));
    assert!(call.never_issued());
    let mut call = Call::new(Request::Supported, 0, 10).unwrap();
    call.next(0).unwrap();
    call.returned(reply(1, 55), 1).unwrap();
    assert_eq!(call.next(10), Err(Error::Uncertain));
    assert_eq!(call.state(), State::Quarantined);
    assert!(!call.definitive());
    assert!(!call.never_issued());
    let mut call = Call::new(Request::Supported, 0, 10).unwrap();
    call.next(0).unwrap();
    assert_eq!(call.returned(reply(2, 55), 1), Err(Error::Uncertain));
    assert_eq!(call.state(), State::Quarantined);
}
#[test]
fn interrupted_loop_has_a_finite_resume_budget() {
    let mut call = Call::new(Request::Supported, 0, 1_000_000).unwrap();
    for _ in 0..64 {
        call.next(0).unwrap();
        call.returned(reply(1, 42), 1).unwrap();
    }
    call.next(0).unwrap();
    assert_eq!(call.returned(reply(1, 42), 1), Err(Error::Uncertain));
}
