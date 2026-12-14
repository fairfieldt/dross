//! The classic link against a scripted headset: page, key, authentication, L2CAP, SDP and RFCOMM,
//! and each way the admission can be refused.

use bt_host::addr::Address;
use bt_host::classic::{Admission, Config, Event, Failure, Link, State, PSM_RFCOMM, PSM_SDP};
use bt_host::hci::{self, Boundary, PacketType};
use bt_host::rfcomm::{self, End};
use bt_host::sco;

/// The channel identifier the SDP server answers on: the first dynamic one.
const HANDLE_SDP_CID: u16 = 0x0040;

const HANDLE: u16 = 0x000B;
/// The user's headset, written C1:22:33:44:55:66 on the air.
const PEER: Address = Address([0x66, 0x55, 0x44, 0x33, 0x22, 0xC1]);
/// Another device that happens to be nearby.
const OTHER: Address = Address([1, 2, 3, 4, 5, 6]);
const KEY: [u8; 16] = [0xA5; 16];
const FEATURES: u16 = 0x0304;

fn link() -> Link {
    Link::new(Config::new(PEER, Admission::Bond(KEY), FEATURES)).expect("a link")
}

/// An HCI event packet without its transport byte.
fn event(code: u8, params: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + params.len());
    out.push(code);
    out.push(params.len() as u8);
    out.extend_from_slice(params);
    out
}

fn connection_complete(status: u8, peer: Address, link_type: u8) -> Vec<u8> {
    let mut p = vec![status];
    p.extend_from_slice(&HANDLE.to_le_bytes());
    p.extend_from_slice(&peer.0);
    p.push(link_type);
    p.push(0); // encryption mode off
    event(hci::event_code::CONNECTION_COMPLETE, &p)
}

fn authentication_complete(status: u8) -> Vec<u8> {
    let mut p = vec![status];
    p.extend_from_slice(&HANDLE.to_le_bytes());
    event(hci::event_code::AUTHENTICATION_COMPLETE, &p)
}

fn disconnection_complete() -> Vec<u8> {
    let mut p = vec![0x00];
    p.extend_from_slice(&HANDLE.to_le_bytes());
    p.push(0x13);
    event(hci::event_code::DISCONNECTION_COMPLETE, &p)
}

fn feed_event(link: &mut Link, packet: &[u8], now: u64) {
    let event = hci::Event::parse(packet).expect("a well-formed event");
    link.hci(&event, now);
}

/// An L2CAP frame: length, channel, payload.
fn l2cap(cid: u16, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    frame.extend_from_slice(&cid.to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

fn signalling(code: u8, identifier: u8, data: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(4 + data.len());
    payload.push(code);
    payload.push(identifier);
    payload.extend_from_slice(&(data.len() as u16).to_le_bytes());
    payload.extend_from_slice(data);
    l2cap(0x0001, &payload)
}

/// Hands the link one L2CAP frame as the peer would, in one ACL packet.
fn feed_frame(link: &mut Link, frame: &[u8], now: u64) {
    let packet = hci::encode_acl(HANDLE, Boundary::FirstFlushable, frame);
    let (header, data) = hci::parse_acl(&packet).expect("our own packet");
    link.acl(header.handle, header.boundary, data, now).expect("a frame");
}

/// What the link asked for: its commands, its L2CAP frames by channel, and its events.
#[derive(Default)]
struct Taken {
    commands: Vec<(u16, Vec<u8>)>,
    frames: Vec<(u16, Vec<u8>)>,
    events: Vec<Event>,
}

fn take(link: &mut Link) -> Taken {
    let mut taken = Taken::default();
    let mut acl = Vec::new();
    for action in link.take() {
        match action {
            bt_host::classic::Action::Packet(packet) => match packet[0] {
                x if x == PacketType::Command as u8 => {
                    let opcode = u16::from_le_bytes([packet[1], packet[2]]);
                    let length = packet[3] as usize;
                    assert_eq!(packet.len(), 4 + length, "a command's length field");
                    taken.commands.push((opcode, packet[4..].to_vec()));
                }
                x if x == PacketType::Acl as u8 => {
                    let (header, data) = hci::parse_acl(&packet[1..]).expect("an ACL packet");
                    assert_eq!(header.handle, HANDLE);
                    acl.extend_from_slice(data);
                    let total = 4 + u16::from_le_bytes([acl[0], acl[1]]) as usize;
                    if acl.len() == total {
                        let cid = u16::from_le_bytes([acl[2], acl[3]]);
                        taken.frames.push((cid, acl[4..].to_vec()));
                        acl.clear();
                    } else {
                        assert!(acl.len() < total, "a whole frame in one packet");
                    }
                }
                other => panic!("unexpected packet type {other:#x}"),
            },
            bt_host::classic::Action::Event(event) => taken.events.push(event),
        }
    }
    taken
}

/// Brings the link to `Up`: page, connection, key, authentication.
fn connect(link: &mut Link, now: u64) {
    link.start(now).expect("a page");
    take(link);
    feed_event(link, &connection_complete(0, PEER, 0x01), now + 10);
    let taken = take(link);
    assert_eq!(taken.commands[0].0, hci::op::AUTHENTICATION_REQUESTED);
    let mut request = vec![];
    request.extend_from_slice(&PEER.0);
    feed_event(link, &event(hci::event_code::LINK_KEY_REQUEST, &request), now + 20);
    let taken = take(link);
    assert_eq!(taken.commands[0].0, hci::op::LINK_KEY_REQUEST_REPLY);
    assert_eq!(&taken.commands[0].1[6..], &KEY);
    feed_event(link, &authentication_complete(0), now + 30);
    let taken = take(link);
    assert_eq!(taken.events, [Event::Ready]);
    assert_eq!(link.state(), State::Up);
}

/// Opens one L2CAP channel as the peer does and returns its local identifier.
fn open_channel(link: &mut Link, psm: u16, scid: u16, now: u64) -> u16 {
    let mut request = Vec::new();
    request.extend_from_slice(&psm.to_le_bytes());
    request.extend_from_slice(&scid.to_le_bytes());
    feed_frame(link, &signalling(0x02, 0x01, &request), now);
    let taken = take(link);
    // The connection response (DCID = local, SCID = peer's scid), then this side's configure request.
    let response = &taken.frames[0].1;
    assert_eq!((taken.frames[0].0, response[0]), (0x0001, 0x03));
    assert_eq!(u16::from_le_bytes([response[10], response[11]]), 0, "success");
    let local = u16::from_le_bytes([response[4], response[5]]);
    assert_eq!(u16::from_le_bytes([response[6], response[7]]), scid, "SCID echoed back");
    let configure = &taken.frames[1].1;
    assert_eq!(configure[0], 0x04);
    assert_eq!(u16::from_le_bytes([configure[4], configure[5]]), scid, "configured the peer's channel");
    // The peer's configuration, with its MTU.
    let mut options = Vec::new();
    options.push(0x01);
    options.push(2);
    options.extend_from_slice(&672u16.to_le_bytes());
    let mut request = Vec::new();
    request.extend_from_slice(&local.to_le_bytes());
    request.extend_from_slice(&0u16.to_le_bytes());
    request.extend_from_slice(&options);
    feed_frame(link, &signalling(0x04, 0x02, &request), now);
    let taken = take(link);
    assert_eq!(taken.frames[0].1[0], 0x05, "a configure response");
    assert_eq!(u16::from_le_bytes([taken.frames[0].1[4], taken.frames[0].1[5]]), scid, "configure response names peer SCID");
    assert_eq!(&taken.frames[0].1[8..10], &0u16.to_le_bytes(), "accepted");
    // The peer's answer to this side's configuration: with both agreed, the channel is open.
    let mut response = Vec::new();
    response.extend_from_slice(&local.to_le_bytes());
    response.extend_from_slice(&0u16.to_le_bytes());
    response.extend_from_slice(&0u16.to_le_bytes());
    feed_frame(link, &signalling(0x05, 0x03, &response), now);
    let taken = take(link);
    assert!(taken.frames.is_empty(), "nothing more is said: {:?}", taken.frames);
    local
}

#[test]
fn a_selected_headset_gets_sdp_then_its_at_channel() {
    let mut link = link();
    connect(&mut link, 1_000);
    // The SDP channel (distinct peer SCID 0x0050 != our local 0x0040), and a search for AG.
    let sdp = open_channel(&mut link, PSM_SDP, 0x0050, 1_050);
    let pattern = vec![0x35, 0x03, 0x19, 0x11, 0x1F];
    let mut request = pattern;
    request.extend_from_slice(&0x0100u16.to_be_bytes());
    request.push(0);
    let mut pdu = vec![0x02, 0x12, 0x34];
    pdu.extend_from_slice(&(request.len() as u16).to_be_bytes());
    pdu.extend_from_slice(&request);
    feed_frame(&mut link, &l2cap(sdp, &pdu), 1_060);
    let taken = take(&mut link);
    let (cid, response) = &taken.frames[0];
    assert_eq!(*cid, 0x0050, "SDP reply addressed to peer's remote CID");
    assert_eq!(response[0], 0x03, "a service search response");
    assert_eq!(&response[5..7], &0x0001u16.to_be_bytes(), "one record");
    assert_eq!(&response[9..13], &[0x00, 0x01, 0x00, 0x00], "the record handle");

    // The RFCOMM channel (distinct peer SCID 0x0051 != our local 0x0041).
    let rfcomm = open_channel(&mut link, PSM_RFCOMM, 0x0051, 1_100);
    let dlci = 3u8; // server channel 1, the peer's direction
    feed_frame(&mut link, &l2cap(rfcomm, &rfcomm::encode(0, true, true, rfcomm::frame::SABM, &[])), 1_110);
    let taken = take(&mut link);
    assert_eq!(taken.frames[0].1, rfcomm::encode(0, false, true, rfcomm::frame::UA, &[]));
    let mut pn = vec![dlci, 0xF0, 0, 0];
    pn.extend_from_slice(&127u16.to_le_bytes());
    pn.push(0);
    pn.push(7);
    let mut mcc = vec![(rfcomm::mcc::PN << 2) | 0x03, ((pn.len() as u8) << 1) | 1];
    mcc.extend_from_slice(&pn);
    feed_frame(&mut link, &l2cap(rfcomm, &rfcomm::encode(0, false, false, rfcomm::frame::UIH, &mcc)), 1_120);
    let taken = take(&mut link);
    let (_, reply) = &taken.frames[0];
    // Started with the start bit of a UIH frame, then the PN answer.
    let frame = &reply[..];
    assert_eq!(frame[0] & 0x01, 1);
    assert_eq!(frame[2] & 0x01, 1, "a one-octet length");
    feed_frame(&mut link, &l2cap(rfcomm, &rfcomm::encode(dlci, true, true, rfcomm::frame::SABM, &[])), 1_130);
    let taken = take(&mut link);
    assert!(taken.events.contains(&Event::Opened));
    let ua = taken.frames.iter().any(|(_, f)| f == &rfcomm::encode(dlci, false, true, rfcomm::frame::UA, &[]));
    assert!(ua, "the channel's SABM is answered");

    // An AT command comes up; the answer goes back on the same channel.
    let command = rfcomm::encode(dlci, true, false, rfcomm::frame::UIH, b"AT+BRSF=703\r");
    feed_frame(&mut link, &l2cap(rfcomm, &command), 1_140);
    let taken = take(&mut link);
    assert_eq!(taken.events, [Event::Data(b"AT+BRSF=703\r".to_vec())]);
    // One credit back on the data DLCI (P/F set, one credit octet), then our reply follows send.
    let credit = &taken.frames[0].1;
    assert_eq!((credit[0], credit[1] & 0x10), ((dlci << 2) | 0x01, 0x10), "a UIH credit frame on data DLCI");

    assert_eq!(link.send(b"\r\nOK\r\n"), 6);
    let taken = take(&mut link);
    let (cid, frame) = &taken.frames[0];
    assert_eq!(*cid, 0x0051, "RFCOMM reply addressed to peer's remote CID");
    // The UIH frame's payload after address (responder UIH has C/R=0), control and length.
    assert_eq!(frame[0], (dlci << 2) | 1);
    assert_eq!(&frame[3..9], b"\r\nOK\r\n");

    // And the link ends when the peer goes.
    feed_event(&mut link, &disconnection_complete(), 1_200);
    let taken = take(&mut link);
    assert!(taken.events.contains(&Event::Ended(End::Disconnected)) || taken.events.contains(&Event::Down(Failure::PeerGone)));
    assert!(taken.events.contains(&Event::Down(Failure::PeerGone)));
    assert_eq!(link.state(), State::Down);
}

#[test]
fn only_the_selected_device_is_accepted() {
    let mut link = link();
    link.start(1_000).expect("a page");
    take(&mut link);
    let mut request = OTHER.0.to_vec();
    request.extend_from_slice(&[0x0C, 0x02, 0x3C]); // class of device
    request.push(0x01); // ACL
    feed_event(&mut link, &event(hci::event_code::CONNECTION_REQUEST, &request), 1_010);
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::REJECT_CONNECTION_REQUEST);
    assert_eq!(&taken.commands[0].1[..6], &OTHER.0);
    assert_eq!(taken.commands[0].1[6], 0x0B, "unacceptable address");
    assert_eq!(link.state(), State::Paging, "the page to the selected device goes on");

    // The selected device paging us is accepted, and this side becomes master.
    let mut request = PEER.0.to_vec();
    request.extend_from_slice(&[0x0C, 0x02, 0x3C]);
    request.push(0x01);
    feed_event(&mut link, &event(hci::event_code::CONNECTION_REQUEST, &request), 1_020);
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::ACCEPT_CONNECTION_REQUEST);
    assert_eq!(taken.commands[0].1[6], 0x00, "the master role");
}

#[test]
fn a_key_that_does_not_prove_ends_the_link() {
    let mut link = link();
    link.start(1_000).expect("a page");
    take(&mut link);
    feed_event(&mut link, &connection_complete(0, PEER, 0x01), 1_010);
    take(&mut link);
    feed_event(&mut link, &authentication_complete(0x05), 1_030);
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::DISCONNECT);
    assert_eq!(taken.commands[0].1[2], 0x05, "authentication failure");
    assert_eq!(taken.events, [Event::Down(Failure::Authentication(0x05))]);
    assert_eq!(link.state(), State::Down);
}

#[test]
fn a_key_request_from_another_device_is_refused_without_a_key() {
    let mut link = link();
    link.start(1_000).expect("a page");
    take(&mut link);
    feed_event(&mut link, &event(hci::event_code::LINK_KEY_REQUEST, &OTHER.0), 1_010);
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::LINK_KEY_REQUEST_NEGATIVE_REPLY);
    assert_eq!(&taken.commands[0].1, &OTHER.0);
}

#[test]
fn a_page_that_never_answers_fails_closed() {
    let mut link = link();
    link.start(1_000).expect("a page");
    let deadline = link.next_deadline().expect("the page's bound");
    link.tick(deadline - 1);
    assert!(take(&mut link).events.is_empty());
    link.tick(deadline);
    assert_eq!(take(&mut link).events, [Event::Down(Failure::Timeout("page"))]);
    assert_eq!(link.state(), State::Down);
}

#[test]
fn a_connection_that_fails_or_names_another_device_ends_the_link() {
    let mut link = link();
    link.start(1_000).expect("a page");
    take(&mut link);
    // 0x04: page timeout.
    feed_event(&mut link, &connection_complete(0x04, PEER, 0x01), 1_010);
    assert_eq!(take(&mut link).events, [Event::Down(Failure::Connection(0x04))]);

    let mut link = self::link();
    link.start(1_000).expect("a page");
    take(&mut link);
    feed_event(&mut link, &connection_complete(0, OTHER, 0x01), 1_010);
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::DISCONNECT);
    assert_eq!(taken.events, [Event::Down(Failure::Connection(0))]);
}

#[test]
fn an_unknown_service_or_command_is_refused_and_the_link_stays_up() {
    let mut link = link();
    connect(&mut link, 1_000);
    // A PSM this end does not serve: a connection response with result 0x0002.
    let mut request = Vec::new();
    request.extend_from_slice(&0x0011u16.to_le_bytes());
    request.extend_from_slice(&0x0044u16.to_le_bytes());
    feed_frame(&mut link, &signalling(0x02, 0x03, &request), 1_050);
    let taken = take(&mut link);
    let response = &taken.frames[0].1;
    assert_eq!(response[0], 0x03);
    assert_eq!(&response[8..10], &0x0002u16.to_le_bytes(), "bad PSM");
    assert_eq!(link.state(), State::Up);

    // An unknown signaling command gets a command reject.
    feed_frame(&mut link, &signalling(0x7F, 0x09, &[]), 1_060);
    let taken = take(&mut link);
    let reject = &taken.frames[0].1;
    assert_eq!(reject[0], 0x01);
    // The reason, then the code and identifier the refused command carried.
    assert_eq!(&reject[4..6], &0u16.to_le_bytes(), "command not understood");
    assert_eq!(reject[6], 0x7F, "the refused code");
    assert_eq!(reject[7], 0x09, "and its identifier");
}

#[test]
fn an_at_channel_that_never_opens_fails_closed() {
    let mut link = link();
    connect(&mut link, 1_000);
    let deadline = link.next_deadline().expect("the setup bound");
    link.tick(deadline);
    assert_eq!(take(&mut link).events, [Event::Down(Failure::Timeout("AT channel"))]);
    assert_eq!(link.state(), State::Down);
}

#[test]
fn the_link_refuses_to_work_after_it_is_down() {
    let mut link = link();
    connect(&mut link, 1_000);
    feed_event(&mut link, &disconnection_complete(), 1_100);
    take(&mut link);
    assert_eq!(link.send(b"AT"), 0);
    let packet = hci::encode_acl(HANDLE, Boundary::FirstFlushable, &l2cap(1, &[]));
    let (header, data) = hci::parse_acl(&packet).unwrap();
    assert_eq!(link.acl(header.handle, header.boundary, data, 1_200), Err(bt_host::Error::InvalidState));
    assert_eq!(link.start(1_300), Err(bt_host::Error::InvalidState));
}

/// A link that may pair this peer: no key yet, the user asked for it.
fn pairing_link() -> Link {
    Link::new(Config::new(PEER, Admission::Pair, FEATURES)).expect("a link")
}

/// Up to Connection Complete on a pairing link: secure simple pairing on, then the page.
fn page_pairing(link: &mut Link, now: u64) {
    link.start(now).expect("a page");
    let taken = take(link);
    assert_eq!(taken.commands[0].0, hci::op::WRITE_SIMPLE_PAIRING_MODE);
    assert_eq!(taken.commands[0].1, [0x01], "simple pairing on");
    assert_eq!(taken.commands[1].0, hci::op::CREATE_CONNECTION);
    feed_event(link, &connection_complete(0, PEER, 0x01), now + 10);
    let taken = take(link);
    assert_eq!(taken.commands[0].0, hci::op::AUTHENTICATION_REQUESTED);
}

/// Secure simple pairing complete in `params`, for `PEER`.
fn simple_pairing_complete(status: u8) -> Vec<u8> {
    let mut p = vec![status];
    p.extend_from_slice(&PEER.0);
    event(hci::event_code::SIMPLE_PAIRING_COMPLETE, &p)
}

/// A link key notification for `peer`.
fn key_notification(peer: Address, key: [u8; 16], key_type: u8) -> Vec<u8> {
    let mut p = peer.0.to_vec();
    p.extend_from_slice(&key);
    p.push(key_type);
    event(hci::event_code::LINK_KEY_NOTIFICATION, &p)
}

/// A pairing link up to the capability answer: paired, with the peer's key requested and this side's
/// capability given.
fn pairing_underway(now: u64) -> Link {
    let mut link = pairing_link();
    page_pairing(&mut link, now);
    feed_event(&mut link, &event(hci::event_code::LINK_KEY_REQUEST, &PEER.0), now + 20);
    take(&mut link);
    feed_event(&mut link, &event(hci::event_code::IO_CAPABILITY_REQUEST, &PEER.0), now + 30);
    take(&mut link);
    link
}

#[test]
fn a_pairing_hands_the_key_out_once_only_after_it_completes() {
    let key = [0x5A; 16];
    // Both orders the controller may use: the key first, or the completion first.
    for key_first in [true, false] {
        let mut link = pairing_underway(1_000);
        // The key and the completion, in either order, are still not a bond: the link has not been
        // authenticated on this handle yet.
        if key_first {
            feed_event(&mut link, &key_notification(PEER, key, 0x05), 1_040);
            assert!(take(&mut link).events.is_empty(), "a key alone is not a bond");
            feed_event(&mut link, &simple_pairing_complete(0), 1_050);
            assert!(take(&mut link).events.is_empty(), "no authentication yet");
        } else {
            feed_event(&mut link, &simple_pairing_complete(0), 1_040);
            assert!(take(&mut link).events.is_empty(), "a completion alone is not a bond");
            feed_event(&mut link, &key_notification(PEER, key, 0x05), 1_050);
            assert!(take(&mut link).events.is_empty(), "no authentication yet");
        }
        assert_eq!(link.admission(), Admission::Pair, "nothing is proved until the link is");
        // Authentication on this link's handle: now the key is a bond, handed out once, and the
        // link is up.
        feed_event(&mut link, &authentication_complete(0), 1_060);
        let taken = take(&mut link);
        assert!(taken.events.contains(&Event::Bond { key, key_type: 0x05 }), "{:?}", taken.events);
        assert!(taken.events.contains(&Event::Ready));
        assert_eq!(link.admission(), Admission::Bond(key), "the link keeps it to prove itself");
        assert_eq!(link.state(), State::Up);
    }
}

#[test]
fn a_key_without_a_completed_pairing_is_not_a_bond() {
    // The peer asks to be paired; the controller announces a key; the pairing never completes.
    let mut link = pairing_underway(1_000);
    feed_event(&mut link, &key_notification(PEER, [0x5A; 16], 0x05), 1_040);
    assert!(take(&mut link).events.is_empty(), "no bond from half a pairing");
    // A failed pairing after the key drops it too, and nothing is stored.
    feed_event(&mut link, &simple_pairing_complete(0x05), 1_050);
    let taken = take(&mut link);
    assert_eq!(taken.events, [Event::Down(Failure::Pairing(0x05))]);
    // Even an authentication that follows hands out nothing.
    feed_event(&mut link, &authentication_complete(0), 1_060);
    assert!(!take(&mut link).events.iter().any(|e| matches!(e, Event::Bond { .. })));
}

#[test]
fn a_key_from_another_device_or_without_consent_is_refused() {
    // Another device's key, while this link's peer is the one selected.
    let mut link = pairing_underway(1_000);
    feed_event(&mut link, &key_notification(OTHER, [0x11; 16], 0x05), 1_040);
    let taken = take(&mut link);
    assert_eq!(taken.events, [Event::Down(Failure::Unproved)]);
    assert!(!taken.events.iter().any(|e| matches!(e, Event::Bond { .. })));

    // A bonded link is not pairing, so a key arriving on it is nobody's consent.
    let mut bonded = self::link();
    connect(&mut bonded, 1_000);
    feed_event(&mut bonded, &key_notification(PEER, [0x22; 16], 0x05), 1_050);
    let taken = take(&mut bonded);
    assert_eq!(taken.events, [Event::Down(Failure::Unproved)]);
}

#[test]
fn a_link_declared_authenticated_without_a_proof_is_dropped() {
    let mut link = pairing_link();
    page_pairing(&mut link, 1_000);
    // No key request answered and no pairing: the controller says the link is authenticated.
    feed_event(&mut link, &authentication_complete(0), 1_020);
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::DISCONNECT);
    assert_eq!(taken.events, [Event::Down(Failure::Unproved)]);
}

#[test]
fn a_stored_key_proves_a_reconnect_without_pairing() {
    let mut link = link();
    connect(&mut link, 1_000);
    // The stored key answered the controller's request, so the completion proves the link.
    assert_eq!(link.state(), State::Up);
    assert_eq!(link.admission(), Admission::Bond(KEY));
}

#[test]
fn a_comparison_waits_for_the_user_and_is_never_answered_for_them() {
    let mut link = pairing_link();
    page_pairing(&mut link, 1_000);
    let mut request = PEER.0.to_vec();
    request.extend_from_slice(&123456u32.to_le_bytes());
    feed_event(&mut link, &event(hci::event_code::USER_CONFIRMATION_REQUEST, &request), 1_020);
    let taken = take(&mut link);
    assert_eq!(taken.events, [Event::Confirm { passkey: 123456 }]);
    assert!(taken.commands.is_empty(), "nothing is answered before the user");
    assert!(link.awaiting_confirmation());

    link.confirm(true).expect("the user's answer");
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::USER_CONFIRMATION_REQUEST_REPLY);
    assert!(!link.awaiting_confirmation());
    assert_eq!(link.confirm(true), Err(bt_host::Error::InvalidState), "nothing is pending");

    // The other way: the user says no, and the controller is told.
    let mut link = pairing_link();
    page_pairing(&mut link, 2_000);
    feed_event(&mut link, &event(hci::event_code::USER_CONFIRMATION_REQUEST, &request), 2_020);
    take(&mut link);
    link.confirm(false).expect("the user's answer");
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::USER_CONFIRMATION_REQUEST_NEGATIVE_REPLY);
}

#[test]
fn a_comparison_nobody_answers_is_refused_and_the_link_fails_closed() {
    let mut link = pairing_link();
    page_pairing(&mut link, 1_000);
    let mut request = PEER.0.to_vec();
    request.extend_from_slice(&999_999u32.to_le_bytes());
    feed_event(&mut link, &event(hci::event_code::USER_CONFIRMATION_REQUEST, &request), 1_020);
    take(&mut link);
    let deadline = link.next_deadline().expect("the confirmation's bound");
    link.tick(deadline);
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::USER_CONFIRMATION_REQUEST_NEGATIVE_REPLY);
    assert_eq!(taken.events, [Event::Down(Failure::Timeout("confirmation"))]);
    assert_eq!(link.state(), State::Down);
}

#[test]
fn a_bonded_link_takes_no_part_in_pairing() {
    let mut link = link();
    link.start(1_000).expect("a page");
    let taken = take(&mut link);
    assert!(taken.commands.iter().all(|(op, _)| *op != hci::op::WRITE_SIMPLE_PAIRING_MODE));
    feed_event(&mut link, &connection_complete(0, PEER, 0x01), 1_010);
    take(&mut link);
    // A capability request is not this link's business: it refuses with that event's own negative
    // reply (0x05, pairing not allowed) and sends nothing else.
    feed_event(&mut link, &event(hci::event_code::IO_CAPABILITY_REQUEST, &PEER.0), 1_020);
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::IO_CAPABILITY_REQUEST_NEGATIVE_REPLY);
    assert_eq!(taken.commands[0].1[6], 0x05, "pairing not allowed");
    // And the stored key is what its link-key request is answered with.
    feed_event(&mut link, &event(hci::event_code::LINK_KEY_REQUEST, &PEER.0), 1_030);
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::LINK_KEY_REQUEST_REPLY);
    assert_eq!(&taken.commands[0].1[6..], &KEY);
}

#[test]
fn a_failed_pairing_ends_the_link() {
    let mut link = pairing_link();
    page_pairing(&mut link, 1_000);
    let mut complete = vec![0x04]; // page timeout
    complete.extend_from_slice(&PEER.0);
    feed_event(&mut link, &event(hci::event_code::SIMPLE_PAIRING_COMPLETE, &complete), 1_020);
    let taken = take(&mut link);
    assert_eq!(taken.events, [Event::Down(Failure::Pairing(0x04))]);
    assert_eq!(link.state(), State::Down);
}

#[test]
fn a_connection_request_is_accepted_only_for_acl_in_the_paging_phase() {
    let request = |peer: Address, link_type: u8| {
        let mut p = peer.0.to_vec();
        p.extend_from_slice(&[0x0C, 0x02, 0x3C]);
        p.push(link_type);
        event(hci::event_code::CONNECTION_REQUEST, &p)
    };
    // ACL, the selected peer, a page outstanding: accepted.
    let mut first = self::link();
    first.start(1_000).expect("a page");
    take(&mut first);
    feed_event(&mut first, &request(PEER, 0x01), 1_010);
    let taken = take(&mut first);
    assert_eq!(taken.commands[0].0, hci::op::ACCEPT_CONNECTION_REQUEST);
    // A synchronous request from the same device is refused, and nothing else is sent: this path
    // never carries voice, and accepting one would open the headset's microphone.
    for link_type in [0x00u8, 0x02] {
        let mut link = link();
        link.start(1_000).expect("a page");
        take(&mut link);
        feed_event(&mut link, &request(PEER, link_type), 1_010);
        let taken = take(&mut link);
        assert_eq!(taken.commands.len(), 1, "one answer only: {:?}", taken.commands);
        assert_eq!(taken.commands[0].0, hci::op::REJECT_CONNECTION_REQUEST);
        assert_eq!(taken.commands[0].1[6], 0x0D, "refused, not accepted");
        assert!(!taken.events.iter().any(|e| matches!(e, Event::Ready | Event::Opened)));
    }
    // An ACL request in a phase where a second link would be nobody's: refused too.
    let mut link = link();
    connect(&mut link, 1_000);
    feed_event(&mut link, &request(PEER, 0x01), 1_050);
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::REJECT_CONNECTION_REQUEST);
    assert_eq!(taken.commands[0].1[6], 0x0D);
    assert_eq!(link.state(), State::Up, "the live link is untouched");
}

#[test]
fn acl_frames_before_authentication_or_for_another_handle_are_refused() {
    // Before the link is authenticated, a protocol frame is not parsed: no SDP answer comes out.
    let mut link = pairing_link();
    page_pairing(&mut link, 1_000);
    let mut pdu = vec![0x02, 0x12, 0x34, 0x00, 0x05];
    pdu.extend_from_slice(&[0x35, 0x03, 0x19, 0x11, 0x1F]);
    let frame = l2cap(HANDLE_SDP_CID, &pdu);
    let _ = &frame;
    let packet = hci::encode_acl(HANDLE, Boundary::FirstFlushable, &frame);
    let (boundary, payload) = {
        let (header, data) = hci::parse_acl(&packet).expect("a packet");
        (header.boundary, data.to_vec())
    };
    assert_eq!(link.acl(HANDLE, boundary, &payload, 1_020), Err(bt_host::Error::InvalidState));
    assert!(take(&mut link).frames.is_empty(), "nothing was answered");

    // Authenticated: the same frame on our handle is answered, and on another handle is not.
    let mut up = self::link();
    connect(&mut up, 1_000);
    // The SDP channel, so that the frame has somewhere to be answered.
    let sdp = open_channel(&mut up, PSM_SDP, 0x0040, 1_050);
    let frame = l2cap(sdp, &pdu);
    let packet = hci::encode_acl(HANDLE, Boundary::FirstFlushable, &frame);
    let (boundary, payload) = {
        let (header, data) = hci::parse_acl(&packet).expect("a packet");
        (header.boundary, data.to_vec())
    };
    assert_eq!(up.acl(HANDLE + 1, boundary, &payload, 1_060), Err(bt_host::Error::InvalidState));
    assert!(take(&mut up).frames.is_empty(), "another handle's frame is nobody's");
    up.acl(HANDLE, boundary, &payload, 1_070).expect("a frame");
    let taken = take(&mut up);
    assert_eq!(taken.frames[0].0, sdp, "the SDP channel answered");
}

#[test]
fn an_es_co_link_is_never_requested_without_an_audio_path() {
    let mut link = self::link();
    connect(&mut link, 1_000);
    take(&mut link);
    let params = sco::Params::hands_free(sco::Voice::Transparent);
    assert!(!link.audio_allowed());
    assert!(!link.setup_synchronous(params), "no voice on a control-only link");
    let taken = take(&mut link);
    assert!(taken.commands.iter().all(|(op, _)| *op != sco::op::SETUP_SYNCHRONOUS_CONNECTION), "{:?}", taken.commands);
    assert!(taken.commands.is_empty(), "the request is refused before it is made");
    // With an audio path, and only then, the request goes out on the ACL handle.
    link.allow_audio(true);
    assert!(link.setup_synchronous(params));
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, sco::op::SETUP_SYNCHRONOUS_CONNECTION);
    assert_eq!(u16::from_le_bytes([taken.commands[0].1[0], taken.commands[0].1[1]]), HANDLE);
}

#[test]
fn a_passkey_request_is_refused_and_the_pairing_fails_closed() {
    // A peer that wants a passkey typed in is not supported here: the request is refused with its
    // own negative reply, and the pairing ends rather than being approximated.
    let mut link = pairing_underway(1_000);
    feed_event(&mut link, &event(hci::event_code::USER_PASSKEY_REQUEST, &PEER.0), 1_040);
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::USER_PASSKEY_REQUEST_NEGATIVE_REPLY);
    assert_eq!(&taken.commands[0].1[..6], &PEER.0);
    assert_eq!(taken.events, [Event::Down(Failure::UnsupportedPairing)]);
    assert_eq!(link.state(), State::Down);
}

#[test]
fn a_capability_request_without_consent_gets_the_capability_refusal() {
    // The user did not ask to pair with this device: the capability request is refused with
    // §7.1.30's own reply (0x05, pairing not allowed), not the confirmation one.
    let mut link = link();
    connect(&mut link, 1_000);
    take(&mut link);
    feed_event(&mut link, &event(hci::event_code::IO_CAPABILITY_REQUEST, &OTHER.0), 1_050);
    let taken = take(&mut link);
    assert_eq!(taken.commands[0].0, hci::op::IO_CAPABILITY_REQUEST_NEGATIVE_REPLY);
    assert_eq!(taken.commands[0].1[6], 0x05);
}

#[test]
fn ag_initiated_sdp_and_rfcomm_client_opens_headset_channel() {
    let mut link = link();
    connect(&mut link, 1_000);
    take(&mut link);

    // 1. AG initiates SDP client channel.
    assert!(link.initiate_hfp());
    let taken = take(&mut link);
    assert_eq!(taken.frames[0].0, 0x0001);
    assert_eq!(taken.frames[0].1[0], 0x02, "L2CAP CONNECTION_REQUEST");
    assert_eq!(u16::from_le_bytes([taken.frames[0].1[4], taken.frames[0].1[5]]), PSM_SDP);
    let sdp_local = u16::from_le_bytes([taken.frames[0].1[6], taken.frames[0].1[7]]);
    let sdp_remote = 0x0060u16;

    // Peer sends Connection Pending (0x0001), then Connection Success (0x0000).
    let mut pending = Vec::new();
    pending.extend_from_slice(&sdp_remote.to_le_bytes());
    pending.extend_from_slice(&sdp_local.to_le_bytes());
    pending.extend_from_slice(&1u16.to_le_bytes());
    pending.extend_from_slice(&0u16.to_le_bytes());
    feed_frame(&mut link, &signalling(0x03, taken.frames[0].1[1], &pending), 1_010);
    assert!(take(&mut link).frames.is_empty());

    let mut ok = Vec::new();
    ok.extend_from_slice(&sdp_remote.to_le_bytes());
    ok.extend_from_slice(&sdp_local.to_le_bytes());
    ok.extend_from_slice(&0u16.to_le_bytes());
    ok.extend_from_slice(&0u16.to_le_bytes());
    feed_frame(&mut link, &signalling(0x03, taken.frames[0].1[1], &ok), 1_020);
    let taken = take(&mut link);
    assert_eq!(taken.frames[0].1[0], 0x04, "our CONFIGURE_REQUEST");
    let cfg_id = taken.frames[0].1[1];

    // Complete L2CAP config on both sides.
    let mut peer_cfg = Vec::new();
    peer_cfg.extend_from_slice(&sdp_local.to_le_bytes());
    peer_cfg.extend_from_slice(&0u16.to_le_bytes());
    feed_frame(&mut link, &signalling(0x04, 0x11, &peer_cfg), 1_030);
    let _ = take(&mut link);
    let mut cfg_rsp = Vec::new();
    cfg_rsp.extend_from_slice(&sdp_local.to_le_bytes());
    cfg_rsp.extend_from_slice(&0u16.to_le_bytes());
    cfg_rsp.extend_from_slice(&0u16.to_le_bytes());
    feed_frame(&mut link, &signalling(0x05, cfg_id, &cfg_rsp), 1_040);
    let taken = take(&mut link);
    // Once SDP opens, AG immediately sends SDP ServiceSearchAttributeRequest (0x06) to sdp_remote!
    assert_eq!(taken.frames[0].0, sdp_remote);
    assert_eq!(taken.frames[0].1[0], 0x06);

    // 2. Peer answers SDP with RFCOMM channel 2 (UUID 0x0003 + uint8 0x02).
    let sdp_rsp = vec![
        0x07, 0x00, 0x01, 0x00, 0x09, 0x00, 0x07, 0x35, 0x05, 0x19, 0x00, 0x03, 0x08, 0x02, 0x00,
    ];
    feed_frame(&mut link, &l2cap(sdp_local, &sdp_rsp), 1_050);
    let taken = take(&mut link);
    // Expect DISCONNECTION_REQUEST for SDP + CONNECTION_REQUEST for PSM_RFCOMM.
    let rf_req = taken.frames.iter().find(|(_, f)| f[0] == 0x02).expect("RFCOMM CONN_REQ");
    assert_eq!(u16::from_le_bytes([rf_req.1[4], rf_req.1[5]]), PSM_RFCOMM);
    let rf_local = u16::from_le_bytes([rf_req.1[6], rf_req.1[7]]);
    let rf_remote = 0x0071u16;

    // 3. Complete L2CAP RFCOMM channel setup.
    let mut rf_ok = Vec::new();
    rf_ok.extend_from_slice(&rf_remote.to_le_bytes());
    rf_ok.extend_from_slice(&rf_local.to_le_bytes());
    rf_ok.extend_from_slice(&0u16.to_le_bytes());
    rf_ok.extend_from_slice(&0u16.to_le_bytes());
    feed_frame(&mut link, &signalling(0x03, rf_req.1[1], &rf_ok), 1_060);
    let taken = take(&mut link);
    let rf_cfg_id = taken.frames[0].1[1];
    let mut rf_peer_cfg = Vec::new();
    rf_peer_cfg.extend_from_slice(&rf_local.to_le_bytes());
    rf_peer_cfg.extend_from_slice(&0u16.to_le_bytes());
    feed_frame(&mut link, &signalling(0x04, 0x12, &rf_peer_cfg), 1_070);
    let _ = take(&mut link);
    let mut rf_cfg_rsp = Vec::new();
    rf_cfg_rsp.extend_from_slice(&rf_local.to_le_bytes());
    rf_cfg_rsp.extend_from_slice(&0u16.to_le_bytes());
    rf_cfg_rsp.extend_from_slice(&0u16.to_le_bytes());
    feed_frame(&mut link, &signalling(0x05, rf_cfg_id, &rf_cfg_rsp), 1_080);
    let taken = take(&mut link);
    // Expect RFCOMM SABM(0) sent to rf_remote!
    assert_eq!(taken.frames[0].0, rf_remote);
    assert_eq!(taken.frames[0].1, rfcomm::encode(0, true, true, rfcomm::frame::SABM, &[]));

    // 4. Peer answers UA(0) -> AG sends PN for DLCI 4 (channel 2 << 1).
    feed_frame(&mut link, &l2cap(rf_local, &rfcomm::encode(0, false, true, rfcomm::frame::UA, &[])), 1_090);
    let taken = take(&mut link);
    assert_eq!(taken.frames[0].0, rf_remote);
    // Peer answers PN response -> AG sends SABM(4).
    let pn_rsp_body = [4u8, 0xE0, 0, 0, 127, 0, 0, 7];
    let mut pn_mcc = vec![(rfcomm::mcc::PN << 2) | 0x01, ((pn_rsp_body.len() as u8) << 1) | 1];
    pn_mcc.extend_from_slice(&pn_rsp_body);
    feed_frame(&mut link, &l2cap(rf_local, &rfcomm::encode(0, false, false, rfcomm::frame::UIH, &pn_mcc)), 1_100);
    let taken = take(&mut link);
    assert_eq!(taken.frames[0].1, rfcomm::encode(4, true, true, rfcomm::frame::SABM, &[]));

    // 5. Peer answers UA(4) -> Event::Opened fires!
    feed_frame(&mut link, &l2cap(rf_local, &rfcomm::encode(4, false, true, rfcomm::frame::UA, &[])), 1_110);
    let taken = take(&mut link);
    assert!(taken.events.contains(&Event::Opened));

    // 6. Headset sends AT+BRSF=703\r and AG answers OK!
    feed_frame(&mut link, &l2cap(rf_local, &rfcomm::encode(4, false, false, rfcomm::frame::UIH, b"AT+BRSF=703\r")), 1_120);
    let taken = take(&mut link);
    assert_eq!(taken.events, [Event::Data(b"AT+BRSF=703\r".to_vec())]);
    assert_eq!(link.send(b"\r\nOK\r\n"), 6);
    let taken = take(&mut link);
    assert_eq!(taken.frames[0].0, rf_remote);
    assert_eq!(&taken.frames[0].1[3..9], b"\r\nOK\r\n");
}
