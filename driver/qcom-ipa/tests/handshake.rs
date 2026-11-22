//! The readiness channel to the modem service: `IPA1` + base, then `UP01`.

use qcom_ipa::Error;
use qcom_ipa::handshake::{self, Handshake, Message, State};

#[test]
fn ipa1_is_eight_bytes_with_the_base_little_endian() {
    let bytes = handshake::ipa1(0x1000);
    assert_eq!(bytes, [b'I', b'P', b'A', b'1', 0x00, 0x10, 0x00, 0x00]);
    // The common case on this phone: the hardware reports base 0.
    assert_eq!(handshake::ipa1(0), [b'I', b'P', b'A', b'1', 0, 0, 0, 0]);
}

#[test]
fn up01_is_eight_bytes_and_only_up01_decodes() {
    assert_eq!(handshake::up01(), *b"UP01\0\0\0\0");
    assert_eq!(handshake::decode(b"UP01\0\0\0\0"), Ok(Message::Up01));
    // Wrong length, or anything else, is a protocol error.
    assert_eq!(handshake::decode(b"UP01"), Err(Error::Length));
    assert_eq!(handshake::decode(b"UP01\0\0\0\0\0"), Err(Error::Length));
    assert_eq!(handshake::decode(b"IPA1\0\0\0\0"), Err(Error::Malformed));
    assert_eq!(handshake::decode(b"UP02\0\0\0\0"), Err(Error::Malformed));
}

#[test]
fn announce_then_wait_then_up() {
    let mut handshake = Handshake::new();
    assert_eq!(handshake.state(), State::Idle);
    // Only once: a second announce would be a repeated message.
    assert_eq!(handshake.announce(1_000, 0x200), Ok(handshake::ipa1(0x200)));
    assert_eq!(handshake.announce(1_100, 0x200), Err(Error::State));
    assert_eq!(handshake.state(), State::Waiting { since_ms: 1_000 });
    // The base must be a multiple of eight, since the register's field is in
    // 8-byte units.
    let mut bad = Handshake::new();
    assert_eq!(bad.announce(0, 4), Err(Error::Range));
    // Up only on the modem service's answer.
    assert_eq!(handshake.received(Ok(Message::Up01)), Ok(true));
    assert_eq!(handshake.state(), State::Up);
    // A duplicate answer is refused, and so is a race with the wait.
    assert_eq!(handshake.received(Ok(Message::Up01)), Err(Error::State));
    assert_eq!(handshake.announce(2_000, 0), Err(Error::State));
}

#[test]
fn up01_before_ipa1_is_refused() {
    let mut handshake = Handshake::new();
    assert_eq!(handshake.received(Ok(Message::Up01)), Err(Error::State));
    assert_eq!(handshake.state(), State::Idle);
}

#[test]
fn the_wait_is_bounded_at_65_seconds() {
    let mut handshake = Handshake::new();
    handshake.announce(10_000, 0).unwrap();
    assert!(!handshake.timed_out(10_000));
    assert!(!handshake.timed_out(10_000 + handshake::UP01_TIMEOUT_MS as u64 - 1));
    assert!(handshake.timed_out(10_000 + handshake::UP01_TIMEOUT_MS as u64));
    // Timeout means nothing happened; a late answer is still accepted only
    // while the owner has not given up (the owner decides, this only reports).
    let mut handshake = Handshake::new();
    handshake.announce(0, 0).unwrap();
    assert_eq!(handshake.received(Err(Error::Malformed)), Err(Error::Malformed));
    assert_eq!(handshake.state(), State::Waiting { since_ms: 0 });
}

#[test]
fn a_reset_allows_a_fresh_attempt() {
    let mut handshake = Handshake::new();
    handshake.announce(0, 0x1000).unwrap();
    handshake.reset();
    assert_eq!(handshake.state(), State::Idle);
    assert_eq!(handshake.announce(5_000, 0x1000), Ok(handshake::ipa1(0x1000)));
}
