//! Synchronous connection setup and its answers, as HFP needs them: eSCO T2 with CVSD or
//! transparent (mSBC) coding. Section references: "E" Vol 4 Part E.

use bt_host::addr::Address;
use bt_host::hci::PacketType;
use bt_host::sco::{self, AirMode, Changed, Complete, LinkType, Params, Voice, packet};

const HANDLE: u16 = 0x0042;
/// The headset, written C1:22:33:44:55:66 on the air, so least significant byte first.
const PEER: Address = Address([0x66, 0x55, 0x44, 0x33, 0x22, 0xC1]);

#[test]
fn narrowband_request_is_escos_t2_with_cvsd() {
    let p = Params::hands_free(Voice::Cvsd);
    assert_eq!((p.transmit_bandwidth, p.receive_bandwidth), (8_000, 8_000));
    assert_eq!(p.max_latency, 0xFFFF);
    assert_eq!(p.packet_type, packet::ESCO_T2);
    assert_eq!(packet::ESCO_T2, 0x0048, "EV3 | 2-EV3");
    let bytes = p.setup_packet(HANDLE).expect("a hands-free request");
    // Type, opcode 0x0428 little endian, length 17.
    assert_eq!(&bytes[..4], &[PacketType::Command as u8, 0x28, 0x04, 17]);
    assert_eq!(&bytes[4..6], &HANDLE.to_le_bytes());
    assert_eq!(&bytes[6..10], &8_000u32.to_le_bytes());
    assert_eq!(&bytes[10..14], &8_000u32.to_le_bytes());
    assert_eq!(&bytes[14..16], &0xFFFFu16.to_le_bytes());
    assert_eq!(&bytes[16..18], &0x0060u16.to_le_bytes());
    assert_eq!(bytes[18], sco::RETRANSMISSION_NO_PREFERENCE);
    assert_eq!(&bytes[19..21], &0x0048u16.to_le_bytes());
    assert_eq!(bytes.len(), 21);
}

#[test]
fn wideband_request_asks_for_transparent_coding_at_16_khz() {
    let p = Params::hands_free(Voice::Transparent);
    assert_eq!((p.transmit_bandwidth, p.receive_bandwidth), (16_000, 16_000));
    let bytes = p.encode(HANDLE).expect("a wideband request");
    assert_eq!(&bytes[12..14], &0x0063u16.to_le_bytes());
    // Wideband differs from narrowband in the two bandwidth fields and the voice setting, and in
    // nothing else: same handle, same latency, same effort, same packets.
    let mut narrowband = Params::hands_free(Voice::Cvsd);
    let wideband = Params::hands_free(Voice::Transparent);
    assert_eq!((narrowband.max_latency, wideband.max_latency), (wideband.max_latency, 0xFFFF));
    assert_eq!(narrowband.packet_type, wideband.packet_type);
    assert_eq!(narrowband.retransmission_effort, wideband.retransmission_effort);
    assert_ne!(narrowband.voice, wideband.voice);
    assert_ne!(narrowband.transmit_bandwidth, wideband.transmit_bandwidth);
    assert_ne!(narrowband.receive_bandwidth, wideband.receive_bandwidth);
    // The same handle still comes first.
    narrowband.voice = Voice::Transparent;
    narrowband.transmit_bandwidth = wideband.transmit_bandwidth;
    narrowband.receive_bandwidth = wideband.receive_bandwidth;
    assert_eq!(narrowband.encode(HANDLE).unwrap(), bytes);
}

#[test]
fn accept_names_the_peer_and_repeats_the_request_without_its_handle() {
    let p = Params::hands_free(Voice::Transparent);
    let bytes = p.accept_packet(PEER).expect("an accept");
    assert_eq!(&bytes[..4], &[PacketType::Command as u8, 0x29, 0x04, 21]);
    assert_eq!(&bytes[4..10], &PEER.0);
    assert_eq!(&bytes[10..14], &16_000u32.to_le_bytes());
    assert_eq!(&bytes[14..18], &16_000u32.to_le_bytes());
    assert_eq!(&bytes[18..20], &0xFFFFu16.to_le_bytes());
    assert_eq!(&bytes[20..22], &0x0063u16.to_le_bytes());
    assert_eq!(bytes[22], sco::RETRANSMISSION_NO_PREFERENCE);
    assert_eq!(&bytes[23..25], &0x0048u16.to_le_bytes());
    assert_eq!(bytes.len(), 25);
}

#[test]
fn a_request_needs_a_packet_type_and_a_bandwidth() {
    let mut p = Params::hands_free(Voice::Cvsd);
    p.packet_type = 0;
    assert_eq!(p.encode(HANDLE), Err(bt_host::Error::InvalidParameter));
    assert_eq!(p.accept_encode(PEER), Err(bt_host::Error::InvalidParameter));
    let mut p = Params::hands_free(Voice::Cvsd);
    p.transmit_bandwidth = 0;
    assert!(p.setup_packet(HANDLE).is_err());
    // A handle's top four bits are flags; they are not part of it.
    assert_eq!(Params::hands_free(Voice::Cvsd).encode(0x1000), Err(bt_host::Error::InvalidParameter));
}

fn complete(status: u8, air: u8) -> [u8; 17] {
    let mut p = [0u8; 17];
    p[0] = status;
    p[1..3].copy_from_slice(&HANDLE.to_le_bytes());
    p[3..9].copy_from_slice(&PEER.0);
    p[9] = 0x02; // eSCO
    p[10] = 12; // transmission interval
    p[11] = 2; // retransmission window
    p[12..14].copy_from_slice(&60u16.to_le_bytes());
    p[14..16].copy_from_slice(&60u16.to_le_bytes());
    p[16] = air;
    p
}

#[test]
fn a_completed_link_reports_its_handle_link_type_and_air_mode() {
    let c = Complete::parse(&complete(0, 0x02)).expect("a complete event");
    assert_eq!((c.status, c.handle, c.peer, c.link_type), (0, HANDLE, PEER, LinkType::Esco));
    assert_eq!((c.transmission_interval, c.retransmission_window), (12, 2));
    assert_eq!((c.receive_codec_frame_size, c.transmit_codec_frame_size), (60, 60));
    assert_eq!((c.air_mode, c.agrees_with(Voice::Cvsd)), (AirMode::Cvsd, true));
    // The narrowband link is not the wideband one that was asked for.
    assert!(!c.agrees_with(Voice::Transparent));
    let wide = Complete::parse(&complete(0, 0x03)).expect("a wideband complete event");
    assert_eq!((wide.air_mode, wide.agrees_with(Voice::Transparent)), (AirMode::Transparent, true));
    assert!(!wide.agrees_with(Voice::Cvsd));
}

#[test]
fn a_failed_complete_agrees_with_nothing() {
    // 0x0D: connection rejected for lack of resources.
    let c = Complete::parse(&complete(0x0D, 0x02)).expect("a failed complete event is still laid out");
    assert!(!c.agrees_with(Voice::Cvsd));
    assert!(!c.agrees_with(Voice::Transparent));
}

#[test]
fn malformed_events_are_refused() {
    let mut p = complete(0, 0x02);
    assert_eq!(Complete::parse(&p[..16]), Err(bt_host::Error::Malformed));
    p[2] |= 0x10; // handle flags set: not a handle
    assert_eq!(Complete::parse(&p), Err(bt_host::Error::Malformed));
    let mut p = complete(0, 0x02);
    p[9] = 0x01; // reserved link type
    assert_eq!(Complete::parse(&p), Err(bt_host::Error::Malformed));
    let mut p = complete(0, 0x02);
    p[16] = 0x04; // undefined air mode
    assert_eq!(Complete::parse(&p), Err(bt_host::Error::Malformed));
}

#[test]
fn a_changed_link_carries_the_new_timing() {
    let mut p = [0u8; 9];
    p[0] = 0;
    p[1..3].copy_from_slice(&HANDLE.to_le_bytes());
    p[3] = 6;
    p[4] = 1;
    p[5..7].copy_from_slice(&60u16.to_le_bytes());
    p[7..9].copy_from_slice(&57u16.to_le_bytes());
    let c = Changed::parse(&p).expect("a changed event");
    assert_eq!((c.handle, c.transmission_interval, c.retransmission_window), (HANDLE, 6, 1));
    assert_eq!((c.receive_codec_frame_size, c.transmit_codec_frame_size), (60, 57));
    assert_eq!(Changed::parse(&p[..8]), Err(bt_host::Error::Malformed));
}
