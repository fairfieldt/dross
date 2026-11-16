//! OIPL as protocol/schema.def registers it: the ID is the wire's tag, major its version, ordinals its opcodes.
use dross_rt::protocol::schema as s;
use oscar_ip_link::{Info, MAX_COALESCED, Message, encode};

#[test]
fn wire_matches_the_registry() {
    let info = Info { mtu: 1500, families: 1, up: true, generation: 1 };
    // An empty IPv4 packet: version 4, five-word header, total length 20, TCP.
    let mut ip = [0u8; 20];
    (ip[0], ip[3], ip[8], ip[9]) = (0x45, 20, 64, 6);
    let tcp = [0x45u8; 3000];
    let messages = [
        (Message::Info(info), s::OIPL_INFO),
        (Message::Packet { generation: 1, family: 4, bytes: &ip }, s::OIPL_PACKET),
        (Message::Link { generation: 2, up: false }, s::OIPL_LINK),
        (Message::Coalesced { generation: 1, family: 4, segment: 1240, bytes: &tcp }, s::OIPL_COALESCED),
    ];
    let mut out = [0; MAX_COALESCED];
    for (message, op) in messages {
        let bytes = encode(message, &mut out).unwrap();
        assert_eq!(bytes[..4], s::PROTOCOL_OIPL.to_le_bytes());
        assert_eq!(bytes[4..6], s::MAJOR_OIPL.to_le_bytes());
        assert_eq!(u32::from(u16::from_le_bytes([bytes[6], bytes[7]])), op);
    }
}
