use crate::{
    Error,
    qmi::{Builder, Kind, Message},
    qrtr::{self, Address, Packet, Server},
    session::{Session, State},
    wlfw::{self, MsaRange, Request},
};
use alloc::{vec, vec::Vec};
const LOCAL: Address = Address { node: 1, port: 0x4000 };
const REMOTE: Address = Address { node: 3, port: 0x123 };
fn session() -> Session {
    Session::new(LOCAL, Server { service: 0x45, instance: 1, address: REMOTE }).unwrap()
}
fn packet(body: &[u8]) -> Vec<u8> {
    Packet { kind: 1, source: REMOTE, destination: LOCAL, confirm_rx: false, body }.encode().unwrap()
}
fn response(transaction: u16, id: u16) -> Vec<u8> {
    let mut b = Builder::new(Kind::Response, transaction, id);
    b.field(2, &[0, 0, 0, 0]).unwrap();
    packet(&b.finish())
}
#[test]
fn qrtr_discovery_filters_service_version() {
    let mut body = vec![];
    for x in [4u32, 0x45, 0x101, 3, 0x123] {
        body.extend_from_slice(&x.to_le_bytes());
    }
    let p = Packet {
        kind: 4,
        source: Address { node: 3, port: qrtr::CONTROL_PORT },
        destination: Address { node: 1, port: qrtr::CONTROL_PORT },
        confirm_rx: false,
        body: &body,
    };
    let bytes = p.encode().unwrap();
    let server = Server::announcement(Packet::parse(&bytes).unwrap()).unwrap();
    assert!(server.is_wlfw());
    assert_eq!(server.address, REMOTE);
    assert!(!Server { instance: 2, ..server }.is_wlfw());
    let lookup = qrtr::lookup(LOCAL, 3).unwrap();
    assert_eq!(&Packet::parse(&lookup).unwrap().body[8..12], &[0; 4]);
    let resume = qrtr::resume(LOCAL, REMOTE).unwrap();
    let p = Packet::parse(&resume).unwrap();
    assert_eq!(p.kind, 7);
    assert_eq!(&p.body[4..12], &[1, 0, 0, 0, 0, 0x40, 0, 0]);
}
#[test]
fn source_bound_and_transaction_must_all_match() {
    let mut s = session();
    let request = s.prepare(Request::Capabilities, 0, 10).unwrap();
    let sent = Message::parse(Packet::parse(&request).unwrap().body).unwrap();
    assert_eq!(sent.transaction, 1);
    s.publish().unwrap();
    assert!(s.accept(&response(2, 0x24)).is_err());
    assert!(s.accept(&response(1, 0x20)).is_err());
    let mut wrong = response(1, 0x24);
    wrong[8..12].copy_from_slice(&9u32.to_le_bytes());
    assert!(s.accept(&wrong).is_err());
    assert_eq!(s.state(), State::Published);
    s.accept(&response(1, 0x24)).unwrap();
    assert_eq!(s.state(), State::Idle);
}
#[test]
fn timeout_retains_request_and_late_matching_response_can_settle_it() {
    let mut s = session();
    s.prepare(Request::Capabilities, 10, 20).unwrap();
    s.publish().unwrap();
    assert!(!s.expire(19));
    assert!(s.expire(20));
    assert_eq!(s.state(), State::Uncertain);
    assert_eq!(s.prepare(Request::Capabilities, 20, 30), Err(Error::Uncertain));
    assert_eq!(s.cancel_prepared(), Err(Error::Uncertain));
    s.accept(&response(1, 0x24)).unwrap();
    assert_eq!(s.state(), State::Idle);
}
#[test]
fn unpublished_cancel_does_not_reuse_transaction() {
    let mut s = session();
    s.prepare(Request::Capabilities, 0, 10).unwrap();
    s.cancel_prepared().unwrap();
    let bytes = s.prepare(Request::Capabilities, 0, 10).unwrap();
    assert_eq!(Message::parse(Packet::parse(&bytes).unwrap().body).unwrap().transaction, 2);
}
#[test]
fn malformed_matching_response_never_retires_pending() {
    let mut s = session();
    s.prepare(Request::Capabilities, 0, 10).unwrap();
    s.publish().unwrap();
    let mut b = Builder::new(Kind::Response, 1, 0x24);
    b.field(2, &[0]).unwrap();
    assert!(s.accept(&packet(&b.finish())).is_err());
    assert_eq!(s.state(), State::Uncertain);
}
#[test]
fn indication_does_not_complete_request() {
    let mut s = session();
    s.prepare(Request::Capabilities, 0, 10).unwrap();
    s.publish().unwrap();
    let b = Builder::new(Kind::Indication, 0, 0x21).finish();
    assert_eq!(s.accept(&packet(&b)).unwrap().kind, Kind::Indication);
    assert_eq!(s.state(), State::Published);
}
#[test]
fn transaction_wrap_requires_new_transport_epoch() {
    let mut s = session();
    for _ in 1..=u16::MAX {
        s.prepare(Request::Capabilities, 0, 1).unwrap();
        s.cancel_prepared().unwrap();
    }
    assert_eq!(s.prepare(Request::Capabilities, 0, 1), Err(Error::Range));
    assert_eq!(s.state(), State::Exhausted);
}
#[test]
fn board_segmentation_bounds() {
    assert!(Request::BoardChunk { board: &[], segment: 0 }.encode(1).is_err());
    assert!(Request::BoardChunk { board: &[1], segment: 1 }.encode(1).is_err());
    assert!(Request::BoardChunk { board: &[1], segment: u32::MAX }.encode(1).is_err());
    assert!(MsaRange::new(u64::MAX, 2).is_err());
    assert!(MsaRange::new(0, 0).is_err());
}
#[test]
fn msa_firmware_cannot_widen_or_overlap_grant() {
    let mut b = Builder::new(Kind::Response, 1, wlfw::MSA_INFO);
    b.field(2, &[0; 4]).unwrap();
    let mut regions = vec![2];
    for _ in 0..2 {
        regions.extend_from_slice(&0x8df00000u64.to_le_bytes());
        regions.extend_from_slice(&0x80000u32.to_le_bytes());
        regions.push(0);
    }
    b.field(3, &regions).unwrap();
    let bytes = b.finish();
    assert_eq!(
        wlfw::msa_regions(Message::parse(&bytes).unwrap(), MsaRange::new(0x8df00000, 0x100000).unwrap()),
        Err(Error::Range)
    );
}
#[test]
fn remote_error_is_not_success() {
    let mut b = Builder::new(Kind::Response, 1, 0x24);
    b.field(2, &[1, 0, 94, 0]).unwrap();
    let raw = b.finish();
    assert_eq!(Message::parse(&raw).unwrap().status(), Err(Error::Remote { result: 1, error: 94 }));
}
fn glink_control(command: u16, channel: u16, value: u32) -> Vec<u8> {
    crate::glink::Header { command, channel, value }.encode()
}
fn glink_opened() -> crate::glink::Endpoint {
    let mut endpoint = crate::glink::Endpoint::new(1).unwrap();
    endpoint.begin().unwrap();
    endpoint.receive(&glink_control(1, 1, 1)).unwrap();
    let mut remote = glink_control(2, 7, 7);
    remote.extend_from_slice(b"IPCRTR\0");
    remote.resize(16, 0);
    endpoint.receive(&remote).unwrap();
    let out = endpoint.receive(&glink_control(4, 1, 0)).unwrap();
    assert_eq!(out.event, crate::glink::Event::Opened);
    assert_eq!(out.transmit.len(), 5);
    endpoint
}
fn glink_data(command: u16, intent: u32, chunk: &[u8], left: usize) -> Vec<u8> {
    let mut b = glink_control(command, 7, intent);
    b.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
    b.extend_from_slice(&(left as u32).to_le_bytes());
    b.extend_from_slice(chunk);
    b.resize((b.len() + 7) & !7, 0);
    b
}
#[test]
fn glink_qrtr_wlfw_discovery_and_request_round_trip() {
    use crate::glink::Event;
    use crate::qrtr::{RouteEvent, Router};
    let mut ep = glink_opened();
    let mut router = Router::new(LOCAL).unwrap();
    let _hello = router.begin().unwrap();
    let hello = qrtr::hello(3, 1).unwrap();
    let incoming = ep.receive(&glink_data(9, 1, &hello, 0)).unwrap();
    let Event::Packet(bytes) = incoming.event else { panic!("no RPMsg packet") };
    let result = router.receive(&bytes).unwrap();
    assert_eq!(result.transmit.len(), 2);
    assert!(router.receive(&bytes).unwrap().transmit.is_empty(), "no HELLO reply loop");
    let mut announce = vec![];
    for word in [4u32, 0x45, 1, 3, 0x123] {
        announce.extend_from_slice(&word.to_le_bytes());
    }
    let control = Packet {
        kind: 4,
        source: Address { node: 3, port: qrtr::CONTROL_PORT },
        destination: Address { node: 1, port: qrtr::CONTROL_PORT },
        confirm_rx: false,
        body: &announce,
    }
    .encode()
    .unwrap();
    let incoming = ep.receive(&glink_data(9, 2, &control, 0)).unwrap();
    let Event::Packet(bytes) = incoming.event else { panic!("no RPMsg packet") };
    let result = router.receive(&bytes).unwrap();
    let RouteEvent::Found(server) = result.event else { panic!("no WLFW") };
    let mut qmi = Session::new(LOCAL, server).unwrap();
    let request = qmi.prepare(Request::Indications, 0, 100).unwrap();
    qmi.publish().unwrap();
    assert_eq!(Message::parse(Packet::parse(&request).unwrap().body).unwrap().id, wlfw::IND_REGISTER);
    let response = response(1, wlfw::IND_REGISTER);
    let incoming = ep.receive(&glink_data(9, 3, &response, 0)).unwrap();
    let Event::Packet(bytes) = incoming.event else { panic!("no RPMsg packet") };
    assert!(matches!(router.receive(&bytes).unwrap().event, RouteEvent::Data(_)));
    qmi.accept(&bytes).unwrap().status().unwrap();
    assert_eq!(qmi.state(), State::Idle);
}

#[test]
fn ce_ownership_survives_deadline_and_rejects_unpublished_completion() {
    use crate::ce::SourceRing;
    let mut ring = SourceRing::new(4).unwrap();
    let (slot, _) = ring.prepare(0x1234000, 1024, 0xfff, 0x11).unwrap();
    assert_eq!(ring.complete(1), Err(Error::Correlation));
    assert_eq!(ring.cancel_prepared().unwrap(), 0x11);
    let (slot2, _) = ring.prepare(0x1234000, 1024, 1, 0x22).unwrap();
    assert_eq!(slot, slot2);
    ring.publish(slot2).unwrap();
    let (next, _) = ring.prepare(0x1235000, 1024, 2, 0x33).unwrap();
    ring.publish(next).unwrap();
    assert_eq!(ring.complete(3), Err(Error::Correlation));
    ring.timeout();
    assert_eq!(ring.prepare(0x1236000, 1024, 3, 0x44), Err(Error::Uncertain));
    assert_eq!(ring.complete(1).unwrap(), vec![0x22]);
    assert_eq!(ring.complete(2).unwrap(), vec![0x33]);
    assert_eq!(ring.prepare(0x1236000, 1024, 3, 0x44), Err(Error::Uncertain));
}
#[test]
fn ce_receive_does_not_trust_early_index_or_foreign_address() {
    use crate::ce;
    let mut descriptor = ce::receive(0x1234000).unwrap();
    assert_eq!(ce::completed_receive(&descriptor, 0x1234000, 2048).unwrap(), None);
    descriptor[8..10].copy_from_slice(&64u16.to_le_bytes());
    descriptor[10..12].copy_from_slice(&0xabc2u16.to_le_bytes());
    let done = ce::completed_receive(&descriptor, 0x1234000, 2048).unwrap().unwrap();
    assert_eq!(done.length, 64);
    assert_eq!(done.transfer, 0xabc);
    assert!(done.swapped);
    assert_eq!(ce::completed_receive(&descriptor, 0x1235000, 2048), Err(Error::Correlation));
    assert_eq!(ce::completed_receive(&descriptor, 0x1234000, 32), Err(Error::Range));
    assert!(ce::transmit(1 << 35, 1024, 0).is_err());
    assert!(ce::transmit(0x1000, 1024, 0x1000).is_err());
}
