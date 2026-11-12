//! Pure immutable-asset read plans, actual source C vectors and custody failures.
extern crate alloc;
pub use wcn3990::*;
#[path = "../src/tftp.rs"]
mod tftp;
use tftp::*;
fn request(options: &[(&str, &str)]) -> Vec<u8> {
    let mut b = vec![0, 1];
    b.extend(FIRMWARE_PATH);
    b.push(0);
    b.extend(b"octet\0");
    for (n, v) in options {
        b.extend(n.as_bytes());
        b.push(0);
        b.extend(v.as_bytes());
        b.push(0)
    }
    b
}
fn ack(n: u16) -> [u8; 4] {
    let n = n.to_be_bytes();
    [0, 4, n[0], n[1]]
}
#[test]
fn fixed_asset_and_malformed_requests_never_widen_file_access() {
    for path in [
        b"/readonly/firmware/image/../wlanmdsp.mbn".as_slice(),
        b"/readwrite/server_check.txt",
        b"/readonly/firmware/image/modem.mdt",
    ] {
        let mut b = vec![0, 1];
        b.extend(path);
        b.extend(b"\0octet\0");
        assert!(ReadRequest::parse(&b).is_err());
    }
    let good = request(&[]);
    for n in 0..good.len() {
        assert!(ReadRequest::parse(&good[..n]).is_err())
    }
    let mut write = good;
    write[1] = 2;
    assert!(ReadRequest::parse(&write).is_err());
    for pair in [
        ("blksize", "0"),
        ("blksize", "65465"),
        ("wsize", "65"),
        ("rsize", "0"),
        ("rsize", "104857601"),
        ("timeoutms", "255001"),
        ("seek", "18446744073709551616"),
        ("blksize", "8192x"),
    ] {
        assert!(ReadRequest::parse(&request(&[pair])).is_err());
    }
    assert!(ReadRequest::parse(&request(&[("blksize", "65464"), ("wsize", "64")])).is_err());
}
#[test]
fn option_oack_matches_actual_c_source() {
    let r = ReadRequest::parse(&request(&[
        ("blksize", "7680"),
        ("timeoutms", "1000"),
        ("tsize", "0"),
        ("wsize", "10"),
        ("rsize", "52"),
        ("seek", "0"),
    ]))
    .unwrap();
    let b = r.oack(3035876).unwrap();
    assert_eq!(b, b"\0\x06blksize\x007680\0timeoutms\x001000\0tsize\x003035876\0wsize\x0010\0rsize\x0052\0seek\x000\0");
    if let Ok(path) = std::env::var("TFTP_C_VECTORS") {
        let text = std::fs::read_to_string(path).unwrap();
        let hex = text.lines().find_map(|s| s.strip_prefix("oack ")).unwrap();
        let v: Vec<_> = (0..hex.len()).step_by(2).map(|n| u8::from_str_radix(&hex[n..n + 2], 16).unwrap()).collect();
        assert_eq!(b, v);
        let hex = text.lines().find_map(|s| s.strip_prefix("data ")).unwrap();
        let v: Vec<_> = (0..hex.len()).step_by(2).map(|n| u8::from_str_radix(&hex[n..n + 2], 16).unwrap()).collect();
        assert_eq!(Block { number: 7, offset: 4, bytes: 3 }.encode(&[4, 5, 6]).unwrap(), v);
    }
}
#[test]
fn oack_publish_and_actual_peer_ack_precede_any_file_read_plan() {
    let r = ReadRequest::parse(&request(&[("blksize", "8"), ("wsize", "2"), ("seek", "3"), ("rsize", "18")])).unwrap();
    let mut t = Reader::new(r, 100).unwrap();
    assert!(t.prepare_window().is_err());
    t.prepare_oack().unwrap();
    assert!(t.accept(&ack(0)).is_err());
    t.publish().unwrap();
    assert!(t.accept(&ack(0)).is_err());
    t.sent(0).unwrap();
    assert!(t.cancel_prepared().is_err());
    assert_eq!(t.accept(&ack(0)), Ok(Ack::Next));
    let blocks = t.prepare_window().unwrap();
    assert_eq!(blocks, vec![Block { number: 1, offset: 3, bytes: 8 }, Block { number: 2, offset: 11, bytes: 8 }]);
    assert!(t.accept(&ack(2)).is_err());
    t.publish().unwrap();
    assert!(t.accept(&ack(2)).is_err());
    t.sent(1).unwrap();
    assert!(t.accept(&ack(2)).is_err());
    t.sent(2).unwrap();
    assert!(t.accept(&ack(3)).is_err());
    assert_eq!(t.accept(&ack(0)), Ok(Ack::Duplicate));
    assert_eq!(t.accept(&ack(2)), Ok(Ack::Next));
    let blocks = t.prepare_window().unwrap();
    assert_eq!(blocks, vec![Block { number: 3, offset: 19, bytes: 2 }]);
    assert!(blocks[0].encode(&[1]).is_err());
    t.publish().unwrap();
    t.sent(3).unwrap();
    assert_eq!(t.accept(&ack(3)), Ok(Ack::Complete));
    assert_eq!(t.state(), State::Complete);
}
#[test]
fn exact_multiple_requires_real_zero_length_final_block() {
    let mut t = Reader::new(ReadRequest::parse(&request(&[("blksize", "8"), ("wsize", "2")])).unwrap(), 16).unwrap();
    t.prepare_oack().unwrap();
    t.publish().unwrap();
    t.sent(0).unwrap();
    t.accept(&ack(0)).unwrap();
    assert_eq!(t.prepare_window().unwrap().len(), 2);
    t.publish().unwrap();
    t.sent(1).unwrap();
    t.sent(2).unwrap();
    assert_eq!(t.accept(&ack(2)), Ok(Ack::Next));
    assert_eq!(t.prepare_window().unwrap(), vec![Block { number: 3, offset: 16, bytes: 0 }]);
    t.publish().unwrap();
    t.sent(3).unwrap();
    assert_eq!(t.accept(&ack(3)), Ok(Ack::Complete));
}
#[test]
fn partial_ack_never_retires_unsent_blocks_and_uncertainty_cannot_replay() {
    let mut t = Reader::new(ReadRequest::parse(&request(&[("blksize", "8"), ("wsize", "2")])).unwrap(), 32).unwrap();
    t.prepare_oack().unwrap();
    t.publish().unwrap();
    t.sent(0).unwrap();
    t.accept(&ack(0)).unwrap();
    t.prepare_window().unwrap();
    t.publish().unwrap();
    t.sent(1).unwrap();
    t.sent(2).unwrap();
    assert_eq!(t.accept(&ack(1)), Ok(Ack::Next));
    assert_eq!(
        t.prepare_window().unwrap(),
        vec![Block { number: 2, offset: 8, bytes: 8 }, Block { number: 3, offset: 16, bytes: 8 }]
    );
    t.publish().unwrap();
    t.quarantine();
    assert!(t.prepare_window().is_err());
    assert!(t.cancel_prepared().is_err());
    assert!(t.accept(&ack(3)).is_err());
    assert_eq!(t.state(), State::Uncertain);
}
#[test]
fn stat_end_transfer_is_not_firmware_ready_and_block_rollover_is_refused() {
    let r = ReadRequest::parse(&request(&[("blksize", "8")])).unwrap();
    assert!(Reader::new(r, 8 * 65535).is_err());
    let mut t = Reader::new(r, 100).unwrap();
    t.prepare_oack().unwrap();
    t.publish().unwrap();
    t.sent(0).unwrap();
    assert_eq!(t.accept(&[0, 5, 0, 9]), Ok(Ack::Complete));
    assert_eq!(t.state(), State::Complete);
}
