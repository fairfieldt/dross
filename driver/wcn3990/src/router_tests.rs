//! A fake modem node that announces several services on one link, and the bounds
//! a user process's ports are held to. Positions and coordinates never appear here.
use crate::{
    qmi::{self, Kind},
    qrtr::{Address, CONTROL_PORT, Packet},
    router::{self, Announcement, Class, Event, FIRST_CLIENT_PORT, LOC_SERVICE, Link, Router},
};
use alloc::vec::Vec;

const HOST: u32 = 1;
const MODEM: u32 = 5;
const LOC_PORT: u32 = 4096;
const WIFI_SERVICE: u32 = 0x45;
const FILES_SERVICE: u32 = 0x0f;

fn control(from: u32, kind: u32, body: [u32; 5]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for word in body {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    Packet {
        kind,
        source: Address { node: from, port: CONTROL_PORT },
        destination: Address { node: HOST, port: CONTROL_PORT },
        confirm_rx: false,
        body: &bytes,
    }
    .encode()
    .unwrap()
}
fn announce(service: u32, instance: u32, node: u32, port: u32) -> Vec<u8> {
    control(node, 4, [4, service, instance, node, port])
}
fn del_server(service: u32, instance: u32, node: u32, port: u32) -> Vec<u8> {
    control(node, 5, [5, service, instance, node, port])
}
fn del_node(node: u32) -> Vec<u8> {
    control(node, 3, [3, node, 0, 0, 0])
}
fn from_service(from_port: u32, to: u32, body: &[u8], confirm: bool) -> Vec<u8> {
    from_node(MODEM, from_port, to, body, confirm)
}
fn from_node(node: u32, from_port: u32, to: u32, body: &[u8], confirm: bool) -> Vec<u8> {
    Packet {
        kind: 1,
        source: Address { node, port: from_port },
        destination: Address { node: HOST, port: to },
        confirm_rx: confirm,
        body,
    }
    .encode()
    .unwrap()
}
fn message(kind: Kind, transaction: u16, id: u16) -> Vec<u8> {
    let mut builder = qmi::Builder::new(kind, transaction, id);
    builder.field(0x01, &[0, 0]).unwrap();
    builder.finish()
}
fn request(transaction: u16, id: u16) -> Vec<u8> {
    message(Kind::Request, transaction, id)
}
fn indication(transaction: u16, id: u16) -> Vec<u8> {
    message(Kind::Indication, transaction, id)
}
fn response(transaction: u16, id: u16) -> Vec<u8> {
    message(Kind::Response, transaction, id)
}

/// The modem on the device this router exists for *is* node 0: the census in
/// results/oneplus-6/port-20261111/gps-gate-1 reads service 69 v1 at node 0
/// port 82 and 16 v2 at node 0 port 70. Every test here uses a peer on node 5,
/// which is why a router that refused node 0 reached a phone: a test peer on a
/// comfortable node cannot catch a router that turned away the real one.
#[test]
fn a_server_on_the_modems_own_node_zero_is_kept() {
    let mut router = Router::new(HOST).unwrap();
    router.begin().unwrap();
    for service in [16u32, 18, WIFI_SERVICE] {
        let bytes = announce(service, 1, 0, 40 + service);
        let routed = router.route(&bytes).unwrap();
        if service == WIFI_SERVICE {
            assert!(matches!(routed.event, Event::Announcement(_)));
        }
    }
    let kept = router.find(WIFI_SERVICE).expect("a service announced from node 0 is the modem's own");
    assert_eq!(kept.node, 0);
    assert_eq!(kept.port, 40 + WIFI_SERVICE);
    assert_eq!(router.stray(), 0, "nothing above is traffic to be walked past");
}

/// The first boot that printed these counts - gps-gate-2 - showed that all 24
/// of its strays were kind 6, a client-withdrawal broadcast, and that nothing
/// else was left. Routine traffic and unknown traffic cannot share one number,
/// or the number stops meaning "look at this".
#[test]
fn a_client_withdrawal_broadcast_is_expected_and_not_a_stray() {
    let mut router = Router::new(HOST).unwrap();
    router.begin().unwrap();
    for _ in 0..24 {
        let bytes = control(MODEM, 6, [6, 1, 0, 0, 0]);
        let routed = router.route(&bytes).unwrap();
        assert_eq!(routed.event, Event::None);
        assert!(routed.transmit.is_empty(), "a record about someone else's client earns no reply from us");
    }
    assert_eq!(router.del_client(), 24);
    assert_eq!(router.stray(), 0, "a kind that is known is not a kind that cannot be named");
    assert!(router.last_stray().is_none());
}

/// HELLO answered, and the modem's services announced. Returns a router with the
/// location service and the Wi-Fi service known, and nothing else done.
fn joined() -> Router {
    let mut router = Router::new(HOST).unwrap();
    assert_eq!(router.link(), Link::Silent);
    let hello = router.begin().unwrap();
    assert_eq!(Packet::parse(&hello[0]).unwrap().kind, 2);
    let hello = control(MODEM, 2, [2, 1, 0, 0, 0]);
    let out = router.route(&hello).unwrap();
    assert_eq!(out.event, Event::Hello { node: MODEM });
    assert_eq!(out.transmit.len(), 2, "a first HELLO answers and asks what is there");
    assert_eq!(Packet::parse(&out.transmit[1]).unwrap().kind, 10);
    router.route(&announce(LOC_SERVICE, 1, MODEM, LOC_PORT)).unwrap();
    router.route(&announce(WIFI_SERVICE, 1, MODEM, 70)).unwrap();
    router
}

#[test]
fn hello_names_the_node_and_every_announced_service() {
    let router = joined();
    assert_eq!(router.link(), Link::Live);
    assert_eq!(router.node(), Some(MODEM));
    // The census the plan asks for before writing code against a guess: all of
    // them are kept, not only the first.
    assert_eq!(router.servers().len(), 2);
    let loc = router.find(LOC_SERVICE).unwrap();
    assert_eq!(loc.address(), Address { node: MODEM, port: LOC_PORT });
    assert_eq!(loc.version(), 1);
    assert!(router.find(FILES_SERVICE).is_none());
}

#[test]
fn a_second_announcement_of_the_same_service_replaces_the_first() {
    let mut router = joined();
    // The modem's location process restarted on a new port.
    router.route(&announce(LOC_SERVICE, 1, MODEM, 4097)).unwrap();
    assert_eq!(router.servers().len(), 2);
    assert_eq!(router.find(LOC_SERVICE).unwrap().port, 4097);
}

#[test]
fn a_port_opens_bound_when_the_service_is_already_known() {
    let mut router = joined();
    let port = router.open(LOC_SERVICE).unwrap();
    assert_eq!(port, FIRST_CLIENT_PORT);
    assert_eq!(router.port(port).unwrap().peer, Some(Address { node: MODEM, port: LOC_PORT }));
    let body = request(7, 0x22);
    let bytes = router.send(port, &body, true).unwrap();
    let packet = Packet::parse(&bytes).unwrap();
    assert_eq!(
        (packet.kind, packet.source.port, packet.destination),
        (1, port, Address { node: MODEM, port: LOC_PORT })
    );
    assert!(packet.confirm_rx);
    assert_eq!(router.port(port).unwrap().sent, 1);
}

#[test]
fn a_port_opened_before_the_announcement_is_bound_by_it() {
    let mut router = Router::new(HOST).unwrap();
    router.route(&control(MODEM, 2, [2, 1, 0, 0, 0])).unwrap();
    let port = router.open(LOC_SERVICE).unwrap();
    assert_eq!(router.port(port).unwrap().peer, None);
    assert_eq!(router.send(port, &request(1, 0x22), false), Err(crate::Error::Missing));
    // A late joiner gets the service from the nameservice, exactly as a process
    // that starts after the modem does.
    router.route(&announce(LOC_SERVICE, 1, MODEM, LOC_PORT)).unwrap();
    assert_eq!(router.port(port).unwrap().peer, Some(Address { node: MODEM, port: LOC_PORT }));
    assert!(router.send(port, &request(1, 0x22), false).is_ok());
}

#[test]
fn an_indication_is_queued_for_the_port_and_confirm_rx_is_answered() {
    let mut router = joined();
    let port = router.open(LOC_SERVICE).unwrap();
    let body = indication(0, 0x24);
    let frame = from_service(LOC_PORT, port, &body, true);
    let out = router.route(&frame).unwrap();
    assert!(matches!(out.event, Event::Data { port: p, bytes, .. } if p == port && bytes == body.as_slice()));
    assert_eq!(out.transmit.len(), 1);
    let resume = Packet::parse(&out.transmit[0]).unwrap();
    assert_eq!((resume.kind, resume.source.port), (7, port), "every port answers confirm_rx itself");
    let (from, bytes) = router.receive(port).unwrap().unwrap();
    assert_eq!((from.port, bytes.as_slice()), (LOC_PORT, body.as_slice()));
    assert_eq!(router.receive(port).unwrap(), None);
    assert_eq!(router.port(port).unwrap().received, 1);
}

#[test]
fn a_packet_for_a_host_service_port_is_left_to_the_caller() {
    let mut router = joined();
    // Port 68 is the remote file service, which the kernel answers itself.
    let frame = from_service(FILES_SERVICE, 68, &indication(0, 1), true);
    let out = router.route(&frame).unwrap();
    assert_eq!(out.transmit.len(), 1, "still confirmed");
    assert!(matches!(out.event, Event::None));
}

#[test]
fn an_unbounded_port_refuses_to_send() {
    let mut router = joined();
    let port = router.open(FILES_SERVICE).unwrap();
    assert_eq!(router.send(port, &request(1, 1), false), Err(crate::Error::Missing));
}

#[test]
fn a_response_is_queued_only_for_the_request_that_asked_for_it() {
    let mut router = joined();
    let port = router.open(LOC_SERVICE).unwrap();
    router.send(port, &request(9, 0x22), false).unwrap();
    let other = from_service(LOC_PORT, port, &response(10, 0x22), false);
    assert!(matches!(router.route(&other).unwrap().event, Event::None));
    assert_eq!(router.queued(port), 0, "a response to another transaction is not ours");
    router.route(&from_service(LOC_PORT, port, &response(9, 0x22), false)).unwrap();
    assert_eq!(router.queued(port), 1);
    router.receive(port).unwrap().unwrap();
    assert_eq!(router.port(port).unwrap().outstanding, None);
}

#[test]
fn a_full_queue_drops_the_oldest_indication_and_keeps_the_response() {
    let mut router = joined();
    let port = router.open(LOC_SERVICE).unwrap();
    router.send(port, &request(3, 0x22), false).unwrap();
    for index in 0..=router::QUEUE_LIMIT {
        router.route(&from_service(LOC_PORT, port, &indication(0, 0x24 + index as u16), false)).unwrap();
    }
    let held = router.port(port).unwrap();
    assert_eq!(held.dropped_indications, 1);
    assert_eq!(held.refused, 0);
    assert_eq!(router.queued(port), router::QUEUE_LIMIT);
    // The response is never dropped, even with the queue full.
    router.route(&from_service(LOC_PORT, port, &response(3, 0x22), false)).unwrap();
    assert_eq!(router.queued(port), router::QUEUE_LIMIT + 1);
    for _ in 0..router::QUEUE_LIMIT {
        let next = router.receive(port).unwrap().unwrap();
        assert_ne!(qmi::Message::parse(&next.1).unwrap().kind, Kind::Response, "the response is the last thing out");
    }
    let last = router.receive(port).unwrap().unwrap();
    assert_eq!(qmi::Message::parse(&last.1).unwrap().kind, Kind::Response);
    assert_eq!(router.receive(port).unwrap(), None);
    assert_eq!(router.port(port).unwrap().outstanding, None);
}

#[test]
fn withdrawing_a_service_unbinds_its_port_and_a_reannouncement_binds_it_again() {
    let mut router = joined();
    let port = router.open(LOC_SERVICE).unwrap();
    router.route(&del_server(LOC_SERVICE, 1, MODEM, LOC_PORT)).unwrap();
    assert_eq!(router.find(LOC_SERVICE), None);
    assert_eq!(router.port(port).unwrap().peer, None);
    assert_eq!(router.send(port, &request(1, 0x22), false), Err(crate::Error::Missing));
    // An indication that arrives while unbound is not ours to hold.
    let frame = from_service(LOC_PORT, port, &indication(0, 0x24), false);
    let out = router.route(&frame).unwrap();
    assert!(matches!(out.event, Event::None));
    assert_eq!(router.port(port).unwrap().mismatched, 1);
    assert_eq!(router.queued(port), 0);
    router.route(&announce(LOC_SERVICE, 1, MODEM, LOC_PORT + 1)).unwrap();
    assert_eq!(router.port(port).unwrap().peer, Some(Address { node: MODEM, port: LOC_PORT + 1 }));
}

#[test]
fn a_node_going_away_stops_every_port_but_keeps_them() {
    let mut router = joined();
    let port = router.open(LOC_SERVICE).unwrap();
    router.route(&del_node(MODEM)).unwrap();
    assert_eq!(router.link(), Link::Stale);
    assert!(router.servers().is_empty());
    assert_eq!(router.send(port, &request(1, 0x22), false), Err(crate::Error::Missing));
    // The same process comes back and announces again; the port follows it.
    router.route(&control(MODEM, 2, [2, 1, 0, 0, 0])).unwrap();
    router.route(&announce(LOC_SERVICE, 1, MODEM, LOC_PORT)).unwrap();
    assert_eq!(router.link(), Link::Live);
    assert!(router.send(port, &request(1, 0x22), false).is_ok());
}

#[test]
fn a_frame_from_another_node_is_not_delivered() {
    let mut router = joined();
    let port = router.open(LOC_SERVICE).unwrap();
    let frame = from_node(9, LOC_PORT, port, &indication(0, 1), true);
    let out = router.route(&frame).unwrap();
    assert!(matches!(out.event, Event::None));
    assert_eq!(out.transmit.len(), 1, "but it is still confirmed");
    assert_eq!(router.queued(port), 0);
}

#[test]
fn ports_are_bounded_and_released() {
    let mut router = joined();
    let mut ports = Vec::new();
    for _ in 0..router::CLIENT_PORTS {
        ports.push(router.open(LOC_SERVICE).unwrap());
    }
    assert_eq!(router.open(LOC_SERVICE), Err(crate::Error::Busy));
    router.close(ports[0]).unwrap();
    assert!(router.open(LOC_SERVICE).is_ok());
    assert_eq!(router.close(ports[0]), Err(crate::Error::Correlation));
}

#[test]
fn a_malformed_packet_ends_the_session_until_a_reset() {
    let mut router = joined();
    let port = router.open(LOC_SERVICE).unwrap();
    assert!(router.route(&[0_u8; 4]).is_err());
    assert!(router.faulted());
    assert!(router.route(&announce(LOC_SERVICE, 1, MODEM, LOC_PORT)).is_err());
    assert_eq!(router.send(port, &request(1, 0x22), false), Err(crate::Error::Uncertain));
    router.reset();
    assert_eq!(router.link(), Link::Silent);
    assert!(router.ports().is_empty(), "a reset is where the ports go");
    assert!(!router.faulted());
}

#[test]
fn a_quarantined_router_sends_nothing() {
    let mut router = joined();
    let port = router.open(LOC_SERVICE).unwrap();
    router.quarantine();
    assert_eq!(router.send(port, &request(1, 0x22), false), Err(crate::Error::Uncertain));
    assert!(router.route(&indication(0, 1)).is_err());
}

#[test]
fn a_restart_forgets_the_world_but_not_the_ports() {
    let mut router = joined();
    let port = router.open(LOC_SERVICE).unwrap();
    router.route(&from_service(LOC_PORT, port, &indication(0, 0x24), false)).unwrap();
    router.invalidate();
    assert!(router.servers().is_empty());
    assert_eq!(router.queued(port), 0);
    assert_eq!(router.ports().len(), 1, "the process still holds its port");
}

#[test]
fn an_announcement_is_only_kept_once() {
    let mut router = joined();
    let before = router.servers().len();
    router.route(&announce(LOC_SERVICE, 1, MODEM, LOC_PORT)).unwrap();
    assert_eq!(router.servers().len(), before);
}

#[test]
fn class_reads_a_qmi_kind_and_nothing_else() {
    assert_eq!(Class::of(&request(1, 2)), (Class::Request, Some(1)));
    assert_eq!(Class::of(&response(4, 2)), (Class::Response, Some(4)));
    assert_eq!(Class::of(&indication(6, 2)), (Class::Indication, Some(6)));
    // Not a QMI message at all: it is held like an indication and may be dropped.
    assert_eq!(Class::of(&[9, 0, 0]), (Class::Indication, None));
}

#[test]
fn an_announcement_names_a_service_not_a_port() {
    let a = Announcement { service: LOC_SERVICE, instance: 1, node: MODEM, port: LOC_PORT };
    let b = Announcement { service: LOC_SERVICE, instance: 1, node: MODEM, port: LOC_PORT + 1 };
    assert!(a.same_service(b));
    assert_ne!(a, b);
}

/// A session runs for minutes, and a modem link is not quiet for minutes: other
/// nodes announce themselves, records arrive that we do not know, and a peer
/// we have never heard of says hello. None of those is a reason to stop - the
/// only thing that ends a session is a header that will not parse, because that
/// means the framing itself is gone. A run still has to say how many it saw.
#[test]
fn traffic_that_is_not_ours_is_counted_and_the_session_carries_on() {
    const OTHER: u32 = 9;
    let mut router = joined();
    // A datagram for a node that is not us.
    let to_other = Packet {
        kind: 1,
        source: Address { node: MODEM, port: LOC_PORT },
        destination: Address { node: OTHER, port: 5000 },
        confirm_rx: false,
        body: &response(1, 0x22),
    }
    .encode()
    .unwrap();
    // A control record that does not name itself, and one of a kind we do not
    // know. Both are well-formed; neither is ours.
    let mismatched = control(MODEM, 4, [9, LOC_SERVICE, 1, MODEM, LOC_PORT]);
    // A record kind outside the ones the codec names. It cannot be built with
    // `encode`, which refuses it, so it is made the way the wire would: a good
    // frame with a different kind in the header.
    let mut unknown = control(MODEM, 10, [10, 0, 0, 0, 0]);
    unknown[4..8].copy_from_slice(&14u32.to_le_bytes());
    let frames = [to_other, mismatched, unknown, control(OTHER, 2, [2, 1, 0, 0, 0])];
    for frame in &frames {
        let out = router.route(frame).unwrap();
        assert_eq!(out.event, Event::None);
        assert!(out.transmit.is_empty());
    }
    assert_eq!(router.stray(), 4);
    // None of it moved the session: the same node, the same services, and a
    // port that still works afterwards.
    assert_eq!((router.link(), router.node()), (Link::Live, Some(MODEM)));
    let port = router.open(LOC_SERVICE).unwrap();
    let sent = router.send(port, &request(1, 0x22), false).unwrap();
    assert_eq!(Packet::parse(&sent).unwrap().destination.port, LOC_PORT);
    router.route(&from_service(LOC_PORT, port, &response(1, 0x22), false)).unwrap();
    assert_eq!(router.receive(port).unwrap().unwrap().1, response(1, 0x22));
    // A second peer is not a second chance at a node: the ports we hold belong
    // to the one we answered first.
    assert_eq!(router.find(WIFI_SERVICE).unwrap().node, MODEM);
}

#[test]
fn a_header_that_will_not_parse_ends_the_router_and_nothing_after_it() {
    let mut router = joined();
    assert!(router.route(&[0u8; 12]).is_err());
    assert!(router.faulted());
    // Even a good frame is refused after that: continuing would mean guessing
    // where the next one starts.
    assert!(router.route(&announce(LOC_SERVICE, 1, MODEM, LOC_PORT)).is_err());
    router.reset();
    assert_eq!(router.link(), Link::Silent);
    assert_eq!(router.stray(), 0, "a reset starts a session, not a longer one");
}
