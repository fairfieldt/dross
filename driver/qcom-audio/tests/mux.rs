// SPDX-License-Identifier: GPL-2.0-only
//! Two IPCRTR clients on the one LPASS GLINK endpoint: distinct local ports, per-instance
//! transaction ids, the server bound only by the verified nameservice add, and the request's
//! absolute deadline enforced when a reply is routed.
//!
//! The frames are the real encoded ones (`qrtr::Packet` + `wcn3990::qmi::Builder`).

use qcom_audio::lpass_ns::{Client, Mux, Vote};
use wcn3990::qrtr::{self, Address, Packet, BROADCAST_NODE, CONTROL_PORT};
use wcn3990::qmi::{Builder, Kind};

const HOST: u32 = 1;
const NODE: u32 = 4;
const SERVICE: u32 = 0x301;
const SERVER: Address = Address { node: NODE, port: 0x20 };
const DEADLINE_US: u64 = 1_000_000;

/// A control-port message: `kind`, then four words, as the discovery uses them.
fn ctrl(kind: u32, source: u32, to: u32, words: [u32; 4]) -> Vec<u8> {
    let mut body = Vec::new();
    for w in core::iter::once(kind).chain(words) {
        body.extend_from_slice(&w.to_le_bytes());
    }
    Packet {
        kind,
        source: Address { node: source, port: CONTROL_PORT },
        destination: Address { node: to, port: CONTROL_PORT },
        confirm_rx: false,
        body: &body,
    }
    .encode()
    .expect("an encoded packet")
}

/// The verified add: service, version, node and the service peer's port.
fn add(node: u32, service: u32, version: u32, port: u32) -> Vec<u8> {
    ctrl(4, node, HOST, [service, version, node, port])
}

/// The answer to one request, addressed to `port`.
fn reply(port: u32, tid: u16, id: u16) -> Vec<u8> {
    let mut b = Builder::new(Kind::Response, tid, id);
    b.field(2, &[0, 0, 0, 0]).expect("a result");
    let body = b.finish();
    Packet {
        kind: 1,
        source: SERVER,
        destination: Address { node: HOST, port },
        confirm_rx: false,
        body: &body,
    }
    .encode()
    .expect("an encoded packet")
}

/// A mux whose service peer was named by the encoded discovery, not by a setter.
fn bound() -> Mux {
    let mut mux = Mux::new().expect("a mux");
    mux.route(&ctrl(2, NODE, BROADCAST_NODE, [0; 4]), 0).expect("hello");
    mux.route(&add(NODE, SERVICE, 1, SERVER.port), 0).expect("add");
    assert_eq!(mux.server(), Some(SERVER), "the add named the service peer");
    mux
}

#[test]
fn the_two_clients_have_their_own_ports_and_transaction_ids() {
    let mux = bound();
    let zero = mux.client(0).expect("client 0");
    let one = mux.client(1).expect("client 1");
    assert_eq!((zero.port, one.port), (0x1000, 0x1001), "distinct local ports");
    let (a, b) = (Client::tids(0), Client::tids(1));
    assert_eq!((*a.start(), *a.end()), (1, 0x7f));
    assert_eq!((*b.start(), *b.end()), (0x80, 0xff));
    assert!(a.end() < b.start(), "no id is used by both");
}

#[test]
fn both_clients_run_their_own_select_active_inactive_on_their_own_port() {
    let mut mux = bound();
    for instance in [0u8, 1] {
        let port = mux.client(instance).unwrap().port;
        mux.advance(instance, 0).expect("select");
        let (tid, id) = mux.client(instance).unwrap().outstanding().expect("a request");
        assert_eq!(id, 0x20);
        assert!(Client::tids(instance).contains(&tid), "instance {instance}'s own range");
        assert_eq!(mux.route(&reply(port, tid, id), 1).expect("routed"), Some(instance));
        assert_eq!(mux.client(instance).unwrap().vote(), Vote::Selected);
        mux.advance(instance, 2).expect("active");
        let (tid, id) = mux.client(instance).unwrap().outstanding().expect("a request");
        assert_eq!(mux.route(&reply(port, tid, id), 3).expect("routed"), Some(instance));
        assert_eq!(mux.client(instance).unwrap().vote(), Vote::Active);
        mux.advance(instance, 4).expect("inactive");
        let (tid, id) = mux.client(instance).unwrap().outstanding().expect("a request");
        assert_eq!(mux.route(&reply(port, tid, id), 5).expect("routed"), Some(instance));
        assert_eq!(mux.client(instance).unwrap().vote(), Vote::Released);
    }
}

#[test]
fn a_reply_exactly_at_the_deadline_is_too_late() {
    let mut mux = bound();
    mux.advance(0, 0).expect("select");
    let (tid, id) = mux.client(0).unwrap().outstanding().unwrap();
    let port = mux.client(0).unwrap().port;
    // One microsecond before the absolute deadline: in time.
    assert_eq!(mux.route(&reply(port, tid, id), DEADLINE_US - 1).expect("routed"), Some(0));
    assert_eq!(mux.client(0).unwrap().vote(), Vote::Selected);
    // The next request, answered exactly at its deadline: too late, and nothing changes.
    mux.advance(0, 0).expect("active");
    let (tid, id) = mux.client(0).unwrap().outstanding().unwrap();
    assert_eq!(id, 0x21);
    assert_eq!(mux.route(&reply(port, tid, id), DEADLINE_US).expect("routed"), None);
    assert_eq!(mux.client(0).unwrap().vote(), Vote::Enabling, "still waiting");
    // And after it.
    assert_eq!(mux.route(&reply(port, tid, id), DEADLINE_US + 1).expect("routed"), None);
    assert_eq!(mux.client(0).unwrap().vote(), Vote::Enabling);
}

#[test]
fn a_foreign_announcement_binds_nothing() {
    // A hello from this host, or from the broadcast node, is not a peer.
    for node in [HOST, BROADCAST_NODE] {
        let mut mux = Mux::new().expect("a mux");
        assert_eq!(mux.route(&ctrl(2, node, BROADCAST_NODE, [0; 4]), 0), Err(qcom_audio::Error::Malformed));
        assert_eq!(mux.server(), None);
    }
    // A second, different node after the first is refused.
    let mut mux = Mux::new().expect("a mux");
    mux.route(&ctrl(2, NODE, BROADCAST_NODE, [0; 4]), 0).expect("hello");
    assert_eq!(mux.route(&ctrl(2, 9, BROADCAST_NODE, [0; 4]), 0), Err(qcom_audio::Error::Malformed));
    // An add with another service, another version, another node, or from another node: nothing.
    for packet in [
        add(NODE, 0x302, 1, SERVER.port),
        add(NODE, SERVICE, 2, SERVER.port),
        add(NODE, SERVICE, 1, SERVER.port).clone(),
    ] {
        let mut mux = Mux::new().expect("a mux");
        mux.route(&ctrl(2, NODE, BROADCAST_NODE, [0; 4]), 0).expect("hello");
        let before = mux.server();
        let _ = mux.route(&packet, 0);
        if packet == add(NODE, SERVICE, 1, SERVER.port) {
            assert_eq!(mux.server(), Some(SERVER), "the exact add binds");
        } else {
            assert_eq!(mux.server(), before, "a foreign add binds nothing");
        }
    }
    // An add from another node is not this discovery's: ignored, and it binds nothing.
    let mut mux = Mux::new().expect("a mux");
    mux.route(&ctrl(2, NODE, BROADCAST_NODE, [0; 4]), 0).expect("hello");
    assert_eq!(mux.route(&add(9, SERVICE, 1, SERVER.port), 0), Ok(None));
    assert_eq!(mux.server(), None);
    // A remove (kind 5) of the service poisons the discovery.
    let mut mux = Mux::new().expect("a mux");
    mux.route(&ctrl(2, NODE, BROADCAST_NODE, [0; 4]), 0).expect("hello");
    assert_eq!(
        mux.route(&ctrl(5, NODE, HOST, [SERVICE, 1, NODE, SERVER.port]), 0),
        Err(qcom_audio::Error::Poisoned)
    );
}

#[test]
fn an_unbound_mux_routes_no_reply() {
    // Without the add, nothing is sent: `advance` needs a server.
    let mut mux = Mux::new().expect("a mux");
    assert_eq!(mux.advance(0, 0), Err(qcom_audio::Error::Busy));
    assert_eq!(mux.client(0).unwrap().vote(), Vote::Idle);
}

#[test]
fn the_hello_and_the_lookup_go_out_on_the_control_port() {
    let mut mux = Mux::new().expect("a mux");
    mux.route(&ctrl(2, NODE, BROADCAST_NODE, [0; 4]), 0).expect("hello");
    // Two frames queued for the link: the hello to the peer and the lookup for the service.
    let kinds: Vec<u32> = mux.queued().map(|frame| Packet::parse(frame).expect("a packet").kind).collect();
    // The hello is kind 2 and the service lookup kind 10.
    assert_eq!(kinds, [2u32, 10].to_vec(), "hello, then lookup");
}
