// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
use alloc::collections::{BTreeMap, BTreeSet};
use apple_agx_service::wire::{self, Point, Reply as Body, ReplyPacket, Request, RequestPacket};
use dross_rt::owned::Memory;
#[path = "../tests/broker_backend.rs"]
mod backend;
use backend::Cpu;

struct Endpoint(u32);
struct Opened {
    status: i32,
    endpoint: Option<Endpoint>,
}
struct Io {
    next: u32,
    inputs: BTreeMap<u32, VecDeque<Incoming>>,
    replies: Vec<ReplyPacket>,
    opens: Vec<(u32, Opened)>,
    closed: BTreeSet<u32>,
    busy_open: BTreeSet<u32>,
    busy_reply: BTreeSet<u64>,
    fail_reply: BTreeSet<u64>,
    invalid: BTreeSet<u32>,
    reads: BTreeMap<u32, usize>,
    pairs: usize,
    watched: Vec<u32>,
    bits: Vec<u64>,
}
impl Io {
    fn new() -> Self {
        Self {
            next: 1,
            inputs: BTreeMap::new(),
            replies: Vec::new(),
            opens: Vec::new(),
            closed: BTreeSet::new(),
            busy_open: BTreeSet::new(),
            busy_reply: BTreeSet::new(),
            fail_reply: BTreeSet::new(),
            invalid: BTreeSet::new(),
            reads: BTreeMap::new(),
            pairs: 0,
            watched: Vec::new(),
            bits: Vec::new(),
        }
    }
    fn input(&mut self, server: u32, incoming: Incoming) {
        self.inputs.entry(server).or_default().push_back(incoming);
    }
    fn call(&mut self, server: u32, id: u64, request: Request) {
        self.input(
            server,
            Incoming::Call(Call::direct(RequestPacket {
                request_id: id,
                request,
            })),
        );
    }
}
impl Transport<Memory> for Io {
    type Endpoint = Endpoint;
    type Reply = ReplyPacket;
    type OpenReply = Opened;
    fn check_endpoint(&mut self, endpoint: &Endpoint) -> Result<(), Errno> {
        if self.invalid.contains(&endpoint.0) {
            Err(-22)
        } else {
            Ok(())
        }
    }
    fn pair(&mut self) -> Result<(Endpoint, Endpoint), Errno> {
        self.next += 2;
        self.pairs += 1;
        Ok((Endpoint(self.next - 1), Endpoint(self.next)))
    }
    fn watch(&mut self, endpoint: &Endpoint, bit: u64) {
        self.watched.push(endpoint.0);
        self.bits.push(bit);
    }
    fn receive(&mut self, endpoint: &Endpoint) -> Result<Option<Incoming>, Errno> {
        *self.reads.entry(endpoint.0).or_default() += 1;
        if self.closed.contains(&endpoint.0) {
            return Err(LOST);
        }
        Ok(self.inputs.entry(endpoint.0).or_default().pop_front())
    }
    fn prepare_reply(
        &mut self,
        answer: Answer<Memory>,
    ) -> Result<(ReplyToken, ReplyPacket), Errno> {
        assert!(answer.memory.is_none());
        Ok((answer.token, answer.packet))
    }
    fn send_reply(&mut self, reply: ReplyPacket) -> Result<(), SendFailure<ReplyPacket>> {
        if self.fail_reply.contains(&reply.request_id) {
            return Err(SendFailure {
                errno: LOST,
                retryable: false,
                message: reply,
            });
        }
        if self.busy_reply.contains(&reply.request_id) {
            return Err(SendFailure {
                errno: -110,
                retryable: true,
                message: reply,
            });
        }
        self.replies.push(reply);
        Ok(())
    }
    fn prepare_open(&mut self, status: i32, endpoint: Option<Endpoint>) -> Result<Opened, Errno> {
        assert_eq!(status == 0, endpoint.is_some());
        Ok(Opened { status, endpoint })
    }
    fn send_open(&mut self, endpoint: &Endpoint, reply: Opened) -> Result<(), SendFailure<Opened>> {
        if self.closed.contains(&endpoint.0) {
            return Err(SendFailure {
                errno: LOST,
                retryable: false,
                message: reply,
            });
        }
        if self.busy_open.contains(&endpoint.0) {
            return Err(SendFailure {
                errno: -110,
                retryable: true,
                message: reply,
            });
        }
        self.opens.push((endpoint.0, reply));
        Ok(())
    }
}
fn setup() -> (Broker<Cpu, Io>, RealmId) {
    let mut b = Broker::new(Cpu::new(), Io::new()).ok().unwrap();
    let realm = b.add_factory(Endpoint(1)).ok().unwrap();
    (b, realm)
}
fn child(b: &mut Broker<Cpu, Io>) -> (RealmId, u32) {
    let before = b.admitted();
    b.io.input(1, Incoming::Connect);
    b.step(0);
    assert_eq!(b.admitted(), before + 1);
    let (_, open) = b.io.opens.last().unwrap();
    assert_eq!(open.status, 0);
    let server = open.endpoint.as_ref().unwrap().0 - 1;
    let peer = b
        .peers
        .iter()
        .find(|p| p.endpoint.as_ref().is_some_and(|ep| ep.0 == server))
        .unwrap();
    (peer.connection.realm(), server)
}
fn drive(b: &mut Broker<Cpu, Io>, now: u64) {
    for _ in 0..3 {
        b.step(now);
    }
}

#[test]
fn an_endpoint_is_read_when_woken_while_it_may_hold_a_message_or_at_a_sweep() {
    let (mut b, _) = setup();
    let (_, server) = child(&mut b);
    // Each endpoint has its own bit, clear of the owner's endpoint and mailbox bits.
    assert_eq!(b.io.bits.len(), 2);
    assert!(
        b.io.bits
            .iter()
            .all(|bit| bit.count_ones() == 1 && *bit >= 1 << 8)
    );
    assert_ne!(b.io.bits[0], b.io.bits[1]);
    let bit = b.io.bits[1];
    let reads = |b: &Broker<Cpu, Io>| b.io.reads.get(&server).copied().unwrap_or(0);
    // Read until found empty, then left alone until woken or swept.
    b.step_woken(1, 0);
    let idle = reads(&b);
    b.step_woken(2, 0);
    b.step_woken(3, 0);
    assert_eq!(reads(&b), idle);
    b.step_woken(4, bit);
    assert_eq!(reads(&b), idle + 1);
    b.step_woken(5, !bit);
    assert_eq!(reads(&b), idle + 1);
    b.step_woken(SWEEP_NS + 1, 0);
    assert_eq!(reads(&b), idle + 2);
    // A message is read while its endpoint still holds more.
    b.io.call(server, 9, Request::SyncCreate { signaled: true });
    b.io.call(server, 10, Request::SyncCreate { signaled: true });
    b.step_woken(SWEEP_NS + 2, bit);
    b.step_woken(SWEEP_NS + 3, 0);
    b.step_woken(SWEEP_NS + 4, 0);
    assert!(reads(&b) >= idle + 5);
}

#[test]
fn every_endpoint_is_watched_and_pending_work_tracks_unsent_replies() {
    let (mut b, _) = setup();
    assert_eq!(b.io.watched, [1]);
    assert!(!b.has_pending_work());
    let (_, server) = child(&mut b);
    assert_eq!(b.io.watched, [1, server]);
    assert!(!b.has_pending_work());
    b.io.busy_reply.insert(7);
    b.io.call(server, 7, Request::SyncCreate { signaled: true });
    drive(&mut b, 0);
    assert!(b.io.replies.iter().all(|r| r.request_id != 7));
    assert!(b.has_pending_work());
    b.io.busy_reply.clear();
    drive(&mut b, 0);
    assert!(b.io.replies.iter().any(|r| r.request_id == 7));
    assert!(!b.has_pending_work());
}
#[test]
fn exact_connect_is_separate_from_agx_and_rejects_padding_or_capabilities() {
    assert!(is_connect(&[11, 0, 0, 0, 0, 0, 0, 0], 0));
    assert!(!is_connect(&[11, 0, 0, 0, 1, 0, 0, 0], 0));
    assert!(!is_connect(&[11, 0, 0, 0, 0, 0, 0, 0], 1));
    for n in 0..8 {
        assert!(!is_connect(&[11, 0, 0, 0, 0, 0, 0, 0][..n], 0));
    }
    let agx = wire::encode_request(&RequestPacket {
        request_id: 11,
        request: Request::Hello,
    })
    .unwrap();
    assert!(!is_connect(&agx.channel_bytes().unwrap(), 1));
}
#[test]
fn admission_is_real_and_fresh_connections_have_separate_namespaces() {
    let (mut b, _) = setup();
    let (a, ae) = child(&mut b);
    let (c, ce) = child(&mut b);
    assert_ne!(a, c);
    b.io.call(ae, 90, Request::SyncCreate { signaled: false });
    b.io.call(ce, 3, Request::SyncCreate { signaled: true });
    drive(&mut b, 0);
    let Body::SyncCreated(asyn) =
        b.io.replies
            .iter()
            .find(|r| r.request_id == 90)
            .unwrap()
            .result
            .clone()
            .unwrap()
    else {
        panic!()
    };
    let Body::SyncCreated(csyn) =
        b.io.replies
            .iter()
            .find(|r| r.request_id == 3)
            .unwrap()
            .result
            .clone()
            .unwrap()
    else {
        panic!()
    };
    assert_eq!(asyn, csyn); // Same numeric client name, different realm contents.
    b.io.call(
        ae,
        2,
        Request::SyncWait {
            timeline: false,
            points: alloc::vec![Point {
                handle: asyn,
                value: 0
            }],
            flags: 3,
            absolute_timeout_ns: 0,
        },
    );
    b.io.call(
        ce,
        1,
        Request::SyncWait {
            timeline: false,
            points: alloc::vec![Point {
                handle: csyn,
                value: 0
            }],
            flags: 3,
            absolute_timeout_ns: 0,
        },
    );
    drive(&mut b, 0);
    assert_eq!(
        b.io.replies
            .iter()
            .find(|r| r.request_id == 2)
            .unwrap()
            .result,
        Err(-62)
    );
    assert_eq!(
        b.io.replies
            .iter()
            .find(|r| r.request_id == 1)
            .unwrap()
            .result,
        Ok(Body::Wait { first_signaled: 0 })
    );
    b.backend.ready = false;
    let before = b.admitted();
    b.io.input(1, Incoming::Connect);
    b.step(0);
    assert_eq!(b.admitted(), before);
    assert_eq!(b.io.opens.last().unwrap().1.status, -95);
    assert!(b.io.opens.last().unwrap().1.endpoint.is_none());
}
#[test]
fn pending_wait_does_not_block_same_realm_signal_or_other_reply() {
    let (mut b, _) = setup();
    let (_, ep) = child(&mut b);
    b.io.call(ep, 90, Request::SyncCreate { signaled: false });
    drive(&mut b, 0);
    let Body::SyncCreated(sync) = b.io.replies[0].result.clone().unwrap() else {
        panic!()
    };
    b.io.call(
        ep,
        91,
        Request::SyncWait {
            timeline: false,
            points: alloc::vec![Point {
                handle: sync,
                value: 0
            }],
            flags: 3,
            absolute_timeout_ns: 1_000_000,
        },
    );
    b.io.call(
        ep,
        3,
        Request::SyncSignal {
            timeline: false,
            points: alloc::vec![Point {
                handle: sync,
                value: 0
            }],
        },
    );
    drive(&mut b, 0);
    drive(&mut b, 0);
    assert_eq!(
        b.io.replies
            .iter()
            .find(|r| r.request_id == 3)
            .unwrap()
            .result,
        Ok(Body::Empty)
    );
    assert_eq!(
        b.io.replies
            .iter()
            .find(|r| r.request_id == 91)
            .unwrap()
            .result,
        Ok(Body::Wait { first_signaled: 0 })
    );
}
#[test]
fn blocked_reply_rotates_while_independent_endpoints_make_progress_and_deadline_never_renews() {
    let (mut b, _) = setup();
    let (realm, ep) = child(&mut b);
    b.io.busy_reply.insert(90);
    b.io.call(ep, 90, Request::SyncCreate { signaled: false });
    b.io.call(ep, 3, Request::Hello);
    drive(&mut b, 1);
    drive(&mut b, 2);
    assert!(b.io.replies.iter().any(|r| r.request_id == 3));
    assert!(!b.io.replies.iter().any(|r| r.request_id == 90));
    b.step(SEND_NS + 1);
    assert_eq!(
        b.peers().find(|p| p.realm == realm).unwrap().state,
        State::Quarantined
    );
    assert_eq!(b.admitted(), 2);
    assert_eq!(b.owner_release_after_quiescence(realm), Err(-16));
    b.backend.quiescent = true;
    assert_eq!(b.owner_release_after_quiescence(realm), Ok(()));
}
#[test]
fn connect_backpressure_never_publishes_or_receives_child_early_and_failure_requires_proof() {
    let (mut b, factory) = setup();
    b.io.busy_open.insert(1);
    b.io.input(1, Incoming::Connect);
    b.io.input(1, Incoming::Connect);
    b.step(1);
    let pending = b
        .peers()
        .find(|p| p.state == State::PendingOpen)
        .unwrap()
        .realm;
    let ep = b.peers[b.index(pending).unwrap()]
        .endpoint
        .as_ref()
        .unwrap()
        .0;
    b.io.call(ep, 2, Request::Hello);
    drive(&mut b, 2);
    assert_eq!(b.io.pairs, 1);
    assert!(!b.io.reads.contains_key(&ep));
    assert_eq!(b.io.reads.get(&1), Some(&1));
    b.step(SEND_NS + 1);
    assert_eq!(b.admitted(), 2);
    assert_eq!(
        b.peers().find(|p| p.realm == pending).unwrap().state,
        State::Quarantined
    );
    assert_eq!(
        b.peers().find(|p| p.realm == factory).unwrap().state,
        State::Quarantined
    );
    assert!(b.io.opens.is_empty());
    b.backend.quiescent = true;
    b.owner_release_after_quiescence(pending).unwrap();
    b.owner_release_after_quiescence(factory).unwrap();
    assert_eq!(b.admitted(), 0);
}
#[test]
fn successful_connect_retry_preserves_one_child_and_then_allows_the_next_serial_open() {
    let (mut b, _) = setup();
    b.io.busy_open.insert(1);
    b.io.input(1, Incoming::Connect);
    b.step(1);
    let realm = b
        .peers()
        .find(|p| p.state == State::PendingOpen)
        .unwrap()
        .realm;
    drive(&mut b, 2);
    assert_eq!(b.io.pairs, 1);
    b.io.busy_open.remove(&1);
    b.step(3);
    assert_eq!(
        b.peers().find(|p| p.realm == realm).unwrap().state,
        State::Active
    );
    assert_eq!(b.io.opens.len(), 1);
    b.io.input(1, Incoming::Connect);
    b.step(4);
    assert_eq!(b.io.pairs, 2);
}
#[test]
fn role_mixing_and_bad_bootstrap_endpoints_fail_closed_without_new_namespaces() {
    let (mut b, factory) = setup();
    let (renderer, ep) = child(&mut b);
    b.io.call(ep, 1, Request::Hello);
    drive(&mut b, 0);
    b.io.input(ep, Incoming::Connect);
    b.step(0);
    assert_eq!(
        b.peers().find(|p| p.realm == renderer).unwrap().state,
        State::Quarantined
    );
    assert_eq!(b.io.pairs, 1);
    b.io.call(1, 2, Request::Hello);
    b.step(0);
    assert_eq!(
        b.peers().find(|p| p.realm == factory).unwrap().state,
        State::Quarantined
    );
    b.io.invalid.insert(100);
    let failure = b.add_factory(Endpoint(100)).err().unwrap();
    assert_eq!(failure.errno, -22);
    assert_eq!(failure.endpoint.0, 100);
}
#[test]
fn unknown_create_and_failed_reply_keep_custody_until_owner_verifies_quiescence() {
    for unknown in [true, false] {
        let (mut b, _) = setup();
        let (realm, ep) = child(&mut b);
        b.backend.unknown_create = unknown;
        if !unknown {
            b.io.fail_reply.insert(1);
        }
        b.io.call(
            ep,
            1,
            Request::VmCreate {
                kernel_start: (1 << 39) - (32 << 30),
                kernel_end: 1 << 39,
            },
        );
        drive(&mut b, 0);
        assert_eq!(
            b.peers().find(|p| p.realm == realm).unwrap().state,
            State::Quarantined
        );
        assert!(!b.backend.all_released());
        assert_eq!(b.owner_release_after_quiescence(realm), Err(-16));
        assert!(!b.backend.all_released());
        b.backend.quiescent = true;
        b.owner_release_after_quiescence(realm).unwrap();
        assert!(b.backend.all_released());
    }
}
#[test]
fn fixed_global_connection_bound_counts_pending_and_quarantined_realms() {
    let (mut b, _) = setup();
    for _ in 1..service::MAX_CONNECTIONS {
        child(&mut b);
    }
    assert_eq!(b.admitted(), service::MAX_CONNECTIONS);
    let pairs = b.io.pairs;
    b.io.input(1, Incoming::Connect);
    b.step(0);
    assert_eq!(b.io.pairs, pairs);
    assert_eq!(b.io.opens.last().unwrap().1.status, -12);
    let realm = b.peers[1].connection.realm();
    b.lose(realm, -5);
    b.io.input(1, Incoming::Connect);
    b.step(0);
    assert_eq!(b.io.pairs, pairs);
    b.backend.quiescent = true;
    b.owner_release_after_quiescence(realm).unwrap();
    child(&mut b);
    assert_eq!(b.io.pairs, pairs + 1);
}

#[test]
fn terminal_seal_freezes_factory_pending_open_reply_and_unknown_resource_custody() {
    for unknown in [false, true] {
        let (mut b, factory) = setup();
        let (realm, ep) = child(&mut b);
        b.backend.unknown_create = unknown;
        b.io.busy_reply.insert(7);
        b.io.call(
            ep,
            7,
            Request::VmCreate {
                kernel_start: (1 << 39) - (32 << 30),
                kernel_end: 1 << 39,
            },
        );
        drive(&mut b, 0);
        assert!(!b.backend.all_released());
        b.io.busy_open.insert(1);
        b.io.input(1, Incoming::Connect);
        b.step(0);
        let admitted = b.admitted();
        let reads = b.io.reads.clone();
        let replies = b.io.replies.len();
        let opens = b.io.opens.len();
        let bytes = b.retained_rpc_bytes();
        let pins = b.backend.pins.clone();
        assert_eq!(b.terminal_seal(Some(0)), Err(-22));
        assert_eq!(b.terminal_epoch(), None);
        b.terminal_seal(Some(91)).unwrap();
        assert_eq!(b.terminal_epoch(), Some(Some(91)));
        assert_eq!(b.terminal_seal(Some(92)), Err(-16));
        assert_eq!(b.add_factory(Endpoint(100)).err().unwrap().errno, -16);
        b.backend.quiescent = true;
        b.io.busy_open.clear();
        b.io.busy_reply.clear();
        b.io.closed.insert(ep);
        b.io.input(1, Incoming::Connect);
        for now in [0, SEND_NS + 1, u64::MAX] {
            b.step(now);
        }
        assert_eq!(b.owner_release_after_quiescence(realm), Err(-16));
        assert_eq!(b.owner_release_after_quiescence(factory), Err(-16));
        assert_eq!(b.admitted(), admitted);
        assert_eq!(b.retained_rpc_bytes(), bytes);
        assert_eq!(b.io.reads, reads);
        assert_eq!(b.io.replies.len(), replies);
        assert_eq!(b.io.opens.len(), opens);
        assert_eq!(b.backend.verifies, 0);
        drop(b);
        assert!(
            pins.iter()
                .all(|p| p.load(core::sync::atomic::Ordering::Acquire))
        );
        // Strong count proves retained backend/realm custody even after frame drop.
        assert!(pins.iter().all(|p| alloc::sync::Arc::strong_count(p) >= 2));
    }
}
#[test]
fn terminal_private_peer_loss_seals_unknown_epoch_without_inventing_receipt() {
    let (mut b, _) = setup();
    b.terminal_seal(None).unwrap();
    assert_eq!(b.terminal_epoch(), Some(None));
    assert_eq!(b.terminal_seal(Some(1)), Err(-16));
    assert_eq!(b.add_factory(Endpoint(100)).err().unwrap().errno, -16);
}
