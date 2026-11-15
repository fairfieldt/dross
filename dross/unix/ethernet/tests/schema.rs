//! OETH as protocol/schema.def registers it: the ID is the wire's tag, major its version, ordinals its opcodes.
use dross_rt::protocol::schema as s;
use oscar_ethernet::{Info, Link, Packet, encode};

#[test]
fn wire_matches_the_registry() {
    let link = Link { up: true, mbps: 1000 };
    let info = Info { mac: [2, 0, 0, 0, 0, 1], mtu: 1500, link };
    let frame = [0u8; 60];
    for (packet, op) in [(Packet::Info(info), s::OETH_INFO), (Packet::Frame(&frame), s::OETH_FRAME), (Packet::Link(link), s::OETH_LINK)] {
        let bytes = encode(packet).unwrap();
        assert_eq!(bytes[..4], s::PROTOCOL_OETH.to_le_bytes());
        assert_eq!(bytes[4..6], s::MAJOR_OETH.to_le_bytes());
        assert_eq!(u32::from(u16::from_le_bytes([bytes[6], bytes[7]])), op);
    }
}
