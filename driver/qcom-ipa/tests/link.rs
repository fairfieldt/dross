//! The driver's OIPL endpoint: Info after the modem is up, then packets, and
//! nothing before.

use oscar_ip_link::Message;
use qcom_ipa::Error;
use qcom_ipa::link::{Link, MAX_MESSAGE, Request};

fn ipv4(len: usize) -> Vec<u8> {
    let mut p = vec![0u8; len];
    p[0] = 0x45;
    let total = (len as u16).to_be_bytes();
    p[2] = total[0];
    p[3] = total[1];
    p
}

#[test]
fn nothing_is_sent_before_the_bearer_is_up() {
    let mut link = Link::new(qcom_ipa::link::MTU).unwrap();
    assert!(!link.needs_info());
    let mut out = [0u8; MAX_MESSAGE];
    assert_eq!(link.info(&mut out), Err(Error::State));
    assert_eq!(link.packet(&ipv4(20), &mut out), Err(Error::State));
    assert_eq!(link.decode(&[]), Err(Error::State));
}

#[test]
fn info_is_first_and_only_once() {
    let mut link = Link::new(1500).unwrap();
    link.up();
    assert!(link.needs_info());
    let mut out = [0u8; MAX_MESSAGE];
    let len;
    {
        let bytes = link.info(&mut out).unwrap();
        len = bytes.len();
        assert_eq!(&bytes[..6], b"OIPL\x01\0");
        assert_eq!(&bytes[6..8], &[1, 0], "opcode 1, Info");
        assert_eq!(&bytes[8..12], &1500u32.to_le_bytes());
        assert_eq!(bytes[12], 1, "IPv4 only");
        assert_eq!(bytes[13], 1, "up");
        assert_eq!(&bytes[16..24], &1u64.to_le_bytes(), "generation");
    }
    assert_eq!(len, 24);
    assert!(!link.needs_info());
    assert_eq!(link.info(&mut out), Err(Error::State));
    assert!(matches!(oscar_ip_link::decode(&out[..24]), Ok(Message::Info(_))));
}

#[test]
fn a_received_packet_is_framed_for_the_peer() {
    let mut link = Link::new(1500).unwrap();
    link.up();
    let mut out = [0u8; MAX_MESSAGE];
    link.info(&mut out).unwrap();
    let packet = ipv4(60);
    let bytes = link.packet(&packet, &mut out).unwrap();
    match oscar_ip_link::decode(bytes).unwrap() {
        Message::Packet { generation, family, bytes } => {
            assert_eq!(generation, 1);
            assert_eq!(family, 4);
            assert_eq!(bytes, &packet[..]);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(link.received, 1);
    // An oversized packet is refused rather than clamped.
    let big = ipv4(1600);
    assert!(link.packet(&big, &mut out).is_err());
}

#[test]
fn the_peer_may_only_send_packets_on_this_generation() {
    let mut link = Link::new(1500).unwrap();
    link.up();
    let mut out = [0u8; MAX_MESSAGE];
    link.info(&mut out).unwrap();
    let packet = ipv4(40);
    let mut buffer = [0u8; MAX_MESSAGE];
    let bytes = oscar_ip_link::encode(Message::Packet { generation: 1, family: 4, bytes: &packet }, &mut buffer)
        .unwrap()
        .to_vec();
    match link.decode(&bytes).unwrap() {
        Request::Transmit(payload) => assert_eq!(payload, &packet[..]),
    }
    assert_eq!(link.sent, 1);

    // A packet from another generation is dropped, not transmitted.
    let bytes = oscar_ip_link::encode(Message::Packet { generation: 2, family: 4, bytes: &packet }, &mut buffer)
        .unwrap()
        .to_vec();
    assert_eq!(link.decode(&bytes), Err(Error::Protocol));
    assert_eq!(link.dropped, 1);

    // Info, Link and Coalesced are not messages the driver receives.
    for message in [
        Message::Info(oscar_ip_link::Info { mtu: 1500, families: 1, up: true, generation: 1 }),
        Message::Link { generation: 1, up: false },
    ] {
        let bytes = oscar_ip_link::encode(message, &mut buffer).unwrap().to_vec();
        assert_eq!(link.decode(&bytes), Err(Error::Protocol));
    }
}

#[test]
fn a_link_down_event_is_sent_once() {
    let mut link = Link::new(1500).unwrap();
    link.up();
    let mut out = [0u8; MAX_MESSAGE];
    link.info(&mut out).unwrap();
    let bytes = link.down(&mut out).unwrap();
    assert!(matches!(oscar_ip_link::decode(bytes), Ok(Message::Link { up: false, .. })));
    assert_eq!(link.down(&mut out), Err(Error::State));
    assert!(!link.up_now());
}

#[test]
fn the_mtu_must_be_something_oibl_accepts() {
    assert!(Link::new(575).is_err());
    assert!(Link::new(2001).is_err());
    assert!(Link::new(576).is_ok());
    assert!(Link::new(2000).is_ok());
}
