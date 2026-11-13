//! The contract, tested as a contract: what round-trips, and what is refused.
//!
//! Every position here is a point in the ocean, chosen so that no log,
//! transcript or test output can be read as somebody's location. The values are
//! the shape of a position; they are not one.
extern crate alloc;
use alloc::vec::Vec;
use locationd::protocol::{Error, Message, Position, State, MAX_MESSAGE};
use locationd::{Decode, Encode};

/// 1°N 2°E: hundreds of kilometres from anywhere anyone lives.
fn sample() -> Position {
    Position {
        latitude_e7: 10_000_000,
        longitude_e7: 20_000_000,
        altitude_cm: 12_345,
        accuracy_cm: 4_200,
        satellites: 9,
        utc_ms: 1_763_000_000_000,
    }
}

fn bytes(message: &Message) -> Vec<u8> {
    let mut out = Vec::new();
    message.encode(&mut out);
    out
}

#[test]
fn every_message_survives_its_own_codec() {
    let messages = [
        Message::Subscribe { report_ms: 1_000 },
        Message::Subscribe { report_ms: 0 },
        Message::Unsubscribe,
        Message::Status { state: State::Searching },
        Message::Status { state: State::NoTime },
        Message::Status { state: State::Unavailable },
        Message::Position(sample()),
        Message::Position(Position {
            latitude_e7: -1,
            longitude_e7: -1,
            altitude_cm: -100,
            accuracy_cm: u32::MAX,
            satellites: 0,
            utc_ms: 0,
        }),
    ];
    for message in messages {
        let encoded = bytes(&message);
        assert!(encoded.len() <= MAX_MESSAGE, "a message outgrew the bound it promised");
        assert_eq!(Message::decode(&encoded).expect("a message we wrote is readable"), message);
    }
}

#[test]
fn a_position_off_the_planet_is_not_a_position() {
    // Zero is a coordinate, not a sentinel. An unmeasured fix reports it, and
    // the answer to that is `State::Searching`, which says so in words; reserving
    // a place on the map to mean "nothing yet" would make that place unspeakable.
    let zeroed = Message::Position(Position { latitude_e7: 0, longitude_e7: 0, ..sample() });
    assert!(Message::decode(&bytes(&zeroed)).is_ok(), "0,0 is a place, and a protocol may not unmake it");
    for (lat, lon) in [
        (91 * 10_000_000, 0),
        (-91 * 10_000_000, 0),
        (0, 181 * 10_000_000),
        (0, -181 * 10_000_000),
    ] {
        let m = Message::Position(Position { latitude_e7: lat, longitude_e7: lon, ..sample() });
        assert_eq!(Message::decode(&bytes(&m)), Err(Error::Value), "{lat},{lon} is not a place");
    }
    // The edges of the world are places.
    let edge = Message::Position(Position {
        latitude_e7: 90 * 10_000_000,
        longitude_e7: -180 * 10_000_000,
        ..sample()
    });
    assert!(Message::decode(&bytes(&edge)).is_ok());
}

#[test]
fn nothing_is_invented_for_bytes_that_cannot_be_meant() {
    assert_eq!(Message::decode(&[]), Err(Error::Short));
    assert_eq!(Message::decode(&[0]), Err(Error::Unknown));
    assert_eq!(Message::decode(&[200, 1, 2, 3]), Err(Error::Unknown));
    // A type whose bytes are missing is short, not zero-padded.
    assert_eq!(Message::decode(&[1, 0, 0]), Err(Error::Short));
    assert_eq!(Message::decode(&[3]), Err(Error::Short));
    // A trailing byte means the two sides disagree about length, which is not
    // something to agree to disagree about.
    assert_eq!(Message::decode(&[2, 0]), Err(Error::Long));
    let mut status = bytes(&Message::Status { state: State::Searching });
    status.push(0);
    assert_eq!(Message::decode(&status), Err(Error::Long));
    // A state that has never been a state.
    assert_eq!(Message::decode(&[3, 0]), Err(Error::Value));
    assert_eq!(Message::decode(&[3, 4]), Err(Error::Value));
    // Longer than the protocol can carry, whatever it claims to hold.
    assert_eq!(Message::decode(&[4; MAX_MESSAGE + 1]), Err(Error::Long));
}

#[test]
fn a_decoder_does_not_panic_on_anything_a_sender_might_send() {
    // Not a proof: prefixes of real messages, at the lengths where a careless
    // reader would index past the end, and every first byte.
    let seeds = [
        bytes(&Message::Subscribe { report_ms: 1 }),
        bytes(&Message::Unsubscribe),
        bytes(&Message::Status { state: State::NoTime }),
        bytes(&Message::Position(sample())),
    ];
    for seed in seeds {
        for len in 0..=seed.len() {
            let _ = Message::decode(&seed[..len]);
        }
        for byte in 0..=255u8 {
            let mut mutated = seed.clone();
            if !mutated.is_empty() {
                mutated[0] = byte;
            }
            let _ = Message::decode(&mutated);
        }
    }
}
