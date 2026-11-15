use super::*;
use crate::{DeviceId, Name, Transport};

fn device(last: u8, flags: u8) -> Device {
    Device {
        id: DeviceId { transport: Transport::Le, address_type: 1, address: [last, 2, 3, 4, 5, 0xC6] },
        flags,
        rssi: Some(-48),
        appearance: 0x03C2,
        class: 0,
        name: Name::new("Mouse"),
    }
}
fn bond(n: u8, identity: bool) -> Bond {
    Bond {
        ltk: [n; 16],
        ediv: 0x1234,
        rand: [n ^ 0xFF; 8],
        key_size: 16,
        authenticated: identity,
        irk: identity.then_some([0xA5; 16]),
        identity: identity.then_some((AddressKind::Public, Address([9, 8, 7, 6, 5, 4]))),
    }
}

#[test]
fn bonds_survive_a_round_trip_without_their_session_state() {
    let bonds = alloc::vec![
        (device(1, flag::CONNECTABLE | flag::INPUT | flag::PAIRED | flag::CONNECTED), bond(1, true)),
        (device(2, flag::CONNECTABLE), bond(2, false)),
    ];
    let bytes = encode(&bonds).unwrap();
    assert_eq!(bytes.len(), HEADER + 2 * RECORD);
    let back = decode(&bytes).unwrap();
    assert_eq!(back.len(), 2);
    for ((d, b), (d0, b0)) in back.iter().zip(&bonds) {
        assert_eq!((d.id, d.appearance, d.name.as_str()), (d0.id, d0.appearance, d0.name.as_str()));
        // Kept as paired; neither connected nor heard: that was the session's.
        assert_eq!(d.flags & (flag::PAIRED | flag::CONNECTED), flag::PAIRED);
        assert_eq!(d.rssi, None);
        assert_eq!((b.ltk, b.ediv, b.rand, b.key_size), (b0.ltk, b0.ediv, b0.rand, b0.key_size));
        assert_eq!((b.authenticated, b.irk, b.identity), (b0.authenticated, b0.irk, b0.identity));
    }
    assert_eq!(decode(&encode(&[]).unwrap()).unwrap().len(), 0);
}

#[test]
fn a_damaged_file_is_refused_whole() {
    let good = encode(&[(device(1, flag::PAIRED), bond(1, true)), (device(2, flag::PAIRED), bond(2, false))]).unwrap();
    let damaged = |at: usize, value: u8| {
        let mut b = good.clone();
        b[at] = value;
        decode(&b)
    };
    let key = HEADER + wire::DEVICE_BYTES;
    assert_eq!(damaged(0, b'X').err(), Some(Error::Malformed)); // magic
    assert_eq!(damaged(8, 2).err(), Some(Error::Malformed)); // version
    assert_eq!(damaged(9, 3).err(), Some(Error::Malformed)); // count past the bytes
    assert_eq!(damaged(12, 1).err(), Some(Error::Malformed)); // reserved
    assert_eq!(damaged(key + 26, 0).err(), Some(Error::Malformed)); // key size
    assert_eq!(damaged(key + 27, 8).err(), Some(Error::Malformed)); // unknown flag
    assert_eq!(damaged(key + 44, 2).err(), Some(Error::Malformed)); // identity address type
    assert_eq!(damaged(key + 51, 1).err(), Some(Error::Malformed)); // trailing zero
    assert_eq!(damaged(HEADER + 8, flag::PAIRED | flag::CONNECTED).err(), Some(Error::Malformed));
    assert_eq!(decode(&good[..good.len() - 1]).err(), Some(Error::Malformed));
    // The same device twice.
    let twice = encode(&[(device(1, flag::PAIRED), bond(1, true)), (device(1, flag::PAIRED), bond(2, false))]).unwrap();
    assert_eq!(decode(&twice).err(), Some(Error::Malformed));
}

#[test]
fn no_more_than_the_paired_limit() {
    let many: Vec<(Device, Bond)> = (0..=MAX_PAIRED as u8).map(|n| (device(n, flag::PAIRED), bond(n, false))).collect();
    assert_eq!(encode(&many).err(), Some(Error::Limit));
    assert_eq!(decode(&encode(&many[..MAX_PAIRED]).unwrap()).unwrap().len(), MAX_PAIRED);
    assert_eq!(decode(&alloc::vec![0; MAX_BYTES + 1]).err(), Some(Error::Limit));
}
