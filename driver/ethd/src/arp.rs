//! The ARP frames `ethd oeth-arp` uses to check an OETH link end to end. OETH itself is the `oscar-ethernet` crate.

/// An ARP request (who has `target`, tell `ip`) from `mac`, as a broadcast frame.
pub fn arp_request(mac: &[u8; 6], ip: [u8; 4], target: [u8; 4]) -> Vec<u8> {
    let mut f = Vec::with_capacity(60);
    f.extend_from_slice(&[0xff; 6]);
    f.extend_from_slice(mac);
    f.extend_from_slice(&[0x08, 0x06, 0x00, 0x01, 0x08, 0x00, 6, 4, 0x00, 0x01]);
    f.extend_from_slice(mac);
    f.extend_from_slice(&ip);
    f.extend_from_slice(&[0; 6]);
    f.extend_from_slice(&target);
    f.resize(60, 0);
    f
}

/// The sender's MAC if `f` is an ARP reply from `target`.
pub fn arp_reply_from(f: &[u8], target: [u8; 4]) -> Option<[u8; 6]> {
    if f.len() < 42 || f[12..14] != [0x08, 0x06] || f[20..22] != [0x00, 0x02] || f[28..32] != target {
        return None;
    }
    Some(f[22..28].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oscar_ethernet::{Info, Link, Packet, decode, encode};

    #[test]
    fn messages_round_trip_at_the_contract_offsets() {
        let mac = [0, 0x3e, 0xe1, 0xc2, 0x50, 0xf8];
        let info = Info { mac, mtu: 1500, link: Link { up: true, mbps: 1000 } };
        let i = encode(Packet::Info(info)).unwrap();
        assert_eq!(i.len(), 24);
        assert_eq!(&i[..8], b"OETH\x01\x00\x01\x00");
        assert_eq!(&i[8..14], &mac);
        assert_eq!(&i[14..16], &1500u16.to_le_bytes());
        assert_eq!(i[16], 1);
        assert_eq!(&i[17..20], &[0, 0, 0]);
        assert_eq!(&i[20..24], &1000u32.to_le_bytes());
        assert_eq!(decode(&i), Ok(Packet::Info(info)));
        let l = encode(Packet::Link(Link { up: false, mbps: 0 })).unwrap();
        assert_eq!(l.len(), 16);
        assert_eq!(decode(&l), Ok(Packet::Link(Link { up: false, mbps: 0 })));
        let a = arp_request(&mac, [192, 168, 0, 66], [192, 168, 0, 1]);
        let f = encode(Packet::Frame(&a)).unwrap();
        assert_eq!(decode(&f), Ok(Packet::Frame(&a[..])));
        assert!(encode(Packet::Frame(&[0; 13])).is_err());
        assert!(encode(Packet::Frame(&[0; 1515])).is_err());
        assert!(decode(b"OETH\x02\x00\x02\x00").is_err());
        // A reply: the request with the opcode, sender and target swapped.
        let mut r = a.clone();
        r[20..22].copy_from_slice(&[0, 2]);
        r[22..28].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        r[28..32].copy_from_slice(&[192, 168, 0, 1]);
        assert_eq!(arp_reply_from(&r, [192, 168, 0, 1]), Some([1, 2, 3, 4, 5, 6]));
        assert_eq!(arp_reply_from(&a, [192, 168, 0, 1]), None);
    }
}
