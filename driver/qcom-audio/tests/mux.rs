// SPDX-License-Identifier: GPL-2.0-only
//! Two IPCRTR clients on the one LPASS GLINK endpoint: distinct local ports, per-instance
//! transaction ids, and exact source/destination/id/status checks on the answers.
//!
//! The response frames here are the real encoded ones (`qrtr::Packet` + `wcn3990::qmi::Builder`),
//! and the tests drive both clients' SELECT→ACTIVE→INACTIVE paths, a cross-client reply, and a
//! reply that arrives after its request was already answered.

use qcom_audio::lpass_ns::{Client, Mux, Vote};
use wcn3990::qrtr::{Address, Packet};
use wcn3990::qmi::{Builder, Kind};

const HOST: u32 = 1;
const SERVER: Address = Address { node: 4, port: 0x20 };

/// The answer to one request: the QMI response for `tid`/`id` with a success status.
fn answer(tid: u16, id: u16, status: u16) -> Vec<u8> {
    let mut b = Builder::new(Kind::Response, tid, id);
    // The response's result block: result, error, then a zeroed value field, as the manager sends.
    b.field(2, &[status as u8, (status >> 8) as u8, 0, 0]).expect("a result");
    b.finish()
}

/// A packet from the server to one local port, carrying `body`.
fn reply(port: u32, tid: u16, id: u16) -> Vec<u8> {
    let body = answer(tid, id, 0);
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

fn mux() -> Mux {
    let mut mux = Mux::new().expect("a mux");
    mux.set_server(0, SERVER).expect("client 0");
    mux.set_server(1, SERVER).expect("client 1");
    mux
}

#[test]
fn the_two_clients_have_their_own_ports_and_transaction_ids() {
    let mux = mux();
    let zero = mux.client(0).expect("client 0");
    let one = mux.client(1).expect("client 1");
    assert_eq!((zero.port, one.port), (0x1000, 0x1001), "distinct local ports");
    // The id ranges do not overlap: 1..=0x7f and 0x80..=0xff.
    let (a, b) = (Client::tids(0), Client::tids(1));
    assert_eq!((*a.start(), *a.end()), (1, 0x7f));
    assert_eq!((*b.start(), *b.end()), (0x80, 0xff));
    assert!(a.end() < b.start(), "no id is used by both");
}

#[test]
fn both_clients_run_their_own_select_active_inactive() {
    let mut mux = mux();
    for instance in [0u8, 1] {
        assert_eq!(mux.client(instance).unwrap().vote(), Vote::Idle);
        mux.advance(instance, 0).expect("select");
        let (tid, id) = mux.client(instance).unwrap().outstanding().expect("a request");
        assert_eq!(id, 0x20, "the select");
        assert!(Client::tids(instance).contains(&tid), "instance {instance}'s own id range");
        assert_eq!(mux.client(instance).unwrap().vote(), Vote::Selecting);
        // Its own answer is accepted, and only by the client it is addressed to.
        let port = mux.client(instance).unwrap().port;
        assert_eq!(mux.route(&reply(port, tid, id)).expect("routed"), Some(instance));
        assert_eq!(mux.client(instance).unwrap().vote(), Vote::Selected);

        mux.advance(instance, 1).expect("active");
        let (tid, id) = mux.client(instance).unwrap().outstanding().expect("a request");
        assert_eq!(id, 0x21, "the power request");
        assert_eq!(mux.route(&reply(port, tid, id)).expect("routed"), Some(instance));
        assert_eq!(mux.client(instance).unwrap().vote(), Vote::Active);

        mux.advance(instance, 2).expect("inactive");
        let (tid, id) = mux.client(instance).unwrap().outstanding().expect("a request");
        assert_eq!(mux.route(&reply(port, tid, id)).expect("routed"), Some(instance));
        assert_eq!(mux.client(instance).unwrap().vote(), Vote::Released);
    }
}

#[test]
fn a_reply_to_the_other_client_is_not_taken() {
    let mut mux = mux();
    // Both clients ask at once; only client 1's request is outstanding for client 1.
    mux.advance(0, 0).expect("select 0");
    mux.advance(1, 0).expect("select 1");
    let (tid0, _) = mux.client(0).unwrap().outstanding().unwrap();
    let (tid1, _) = mux.client(1).unwrap().outstanding().unwrap();
    let port0 = mux.client(0).unwrap().port;
    // A reply addressed to client 1, carrying client 1's id: client 0 is untouched.
    assert_eq!(mux.route(&reply(0x1001, tid1, 0x20)).expect("routed"), Some(1));
    assert_eq!(mux.client(0).unwrap().vote(), Vote::Selecting, "client 0 is still waiting");
    assert_eq!(mux.client(0).unwrap().outstanding(), Some((tid0, 0x20)));
    // And a reply addressed to a port that is neither client's is not routed at all.
    assert_eq!(mux.route(&reply(0x1002, tid0, 0x20)).expect("routed"), None);
    assert_eq!(mux.client(0).unwrap().vote(), Vote::Selecting);
}

#[test]
fn an_expired_or_mismatched_reply_changes_nothing() {
    let mut mux = mux();
    mux.advance(0, 0).expect("select");
    let (tid, id) = mux.client(0).unwrap().outstanding().unwrap();
    let port = mux.client(0).unwrap().port;
    // A reply for another transaction id, or another message id, is not this request's.
    assert_eq!(mux.route(&reply(port, tid + 1, id)).expect("routed"), None);
    assert_eq!(mux.route(&reply(port, tid, 0x21)).expect("routed"), None);
    assert_eq!(mux.client(0).unwrap().vote(), Vote::Selecting);
    // The right answer moves the client on, and a repeated one is then expired.
    assert_eq!(mux.route(&reply(port, tid, id)).expect("routed"), Some(0));
    assert_eq!(mux.client(0).unwrap().vote(), Vote::Selected);
    assert_eq!(mux.route(&reply(port, tid, id)).expect("routed"), None, "the request is answered");
    assert_eq!(mux.client(0).unwrap().vote(), Vote::Selected);
}

#[test]
fn a_reply_from_another_source_is_refused() {
    let mut mux = mux();
    mux.advance(0, 0).expect("select");
    let (tid, id) = mux.client(0).unwrap().outstanding().unwrap();
    let body = answer(tid, id, 0);
    let packet = Packet {
        kind: 1,
        source: Address { node: 9, port: 0x20 },
        destination: Address { node: HOST, port: 0x1000 },
        confirm_rx: false,
        body: &body,
    }
    .encode()
    .expect("an encoded packet");
    assert_eq!(mux.route(&packet), Err(qcom_audio::Error::Malformed));
    assert_eq!(mux.client(0).unwrap().vote(), Vote::Selecting);
}

#[test]
fn a_failed_status_is_not_accepted() {
    let mut mux = mux();
    mux.advance(0, 0).expect("select");
    let (tid, id) = mux.client(0).unwrap().outstanding().unwrap();
    let body = answer(tid, id, 1);
    let packet = Packet {
        kind: 1,
        source: SERVER,
        destination: Address { node: HOST, port: 0x1000 },
        confirm_rx: false,
        body: &body,
    }
    .encode()
    .expect("an encoded packet");
    assert_eq!(mux.route(&packet), Err(qcom_audio::Error::Readback));
    assert_eq!(mux.client(0).unwrap().vote(), Vote::Selecting);
}
