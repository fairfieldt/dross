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
    reply_attempts: BTreeMap<u64, usize>,
    watched: Vec<u32>,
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
            reply_attempts: BTreeMap::new(),
            watched: Vec::new(),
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
    fn watch(&mut self, endpoint: &Endpoint) {
        self.watched.push(endpoint.0);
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
        *self.reply_attempts.entry(reply.request_id).or_default() += 1;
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

#[cfg(feature = "private-owner-latency")]
#[test]
// Run in a fresh test process: production realm IDs intentionally never reset.
fn diagnostic_correlates_same_pass_ready_dispatch_and_one_reply() {
    let (mut b, _) = setup();
    let (realm, endpoint) = child(&mut b);
    assert_eq!(realm.raw(), 2);
    crate::owner_latency::init();
    b.io.call(endpoint, 1365, Request::Hello);
    for _ in 0..2 {
        let now = crate::owner_latency::clock();
        crate::owner_latency::begin(now);
        crate::owner_latency::owner_end();
        b.step(now);
        crate::owner_latency::broker_end();
        crate::owner_latency::sleep_begin(now + 1000);
        crate::owner_latency::sleep_end(0);
    }
    let row = crate::owner_latency::test_row(crate::owner_latency::Key {
        realm: 2,
        id: 1365,
        op: 1,
    })
    .unwrap();
    assert_eq!(row.dispatch_pass, row.receive_pass);
    assert_eq!(row.sent_pass, row.dispatch_pass);
    assert!(row.sent);
    assert_eq!(row.phases[0].calls, 1);
    assert_eq!(row.phases[2].calls, 1);
    assert_eq!(row.phases[3].calls, 1);
    assert_eq!(
        b.io.replies.iter().filter(|r| r.request_id == 1365).count(),
        1
    );
    crate::owner_latency::test_disable();
}

// These test the real Broker/Connection seam, with trace both enabled and absent.
#[test]
fn ready_requests_use_same_pass_fifo_with_one_receive_per_peer() {
    let (mut b, _) = setup();
    let (_, a) = child(&mut b);
    let (_, c) = child(&mut b);
    b.io.call(a, 900, Request::SyncCreate { signaled: false });
    b.io.call(
        a,
        2,
        Request::SyncSignal {
            timeline: false,
            points: alloc::vec![Point {
                handle: 1,
                value: 0
            }],
        },
    );
    b.io.call(
        a,
        701,
        Request::SyncWait {
            timeline: false,
            points: alloc::vec![Point {
                handle: 1,
                value: 0
            }],
            flags: 3,
            absolute_timeout_ns: 0,
        },
    );
    b.io.call(c, 1001, Request::Hello);
    let reads_a = b.io.reads.get(&a).copied().unwrap_or(0);
    let reads_c = b.io.reads.get(&c).copied().unwrap_or(0);
    b.step(1);
    assert_eq!(b.io.reads[&a], reads_a + 1);
    assert_eq!(b.io.reads[&c], reads_c + 1);
    assert_eq!(
        b.io.replies
            .iter()
            .map(|r| r.request_id)
            .collect::<Vec<_>>(),
        alloc::vec![900, 1001]
    );
    assert!(matches!(b.io.replies[0].result, Ok(Body::SyncCreated(1))));
    b.step(2);
    assert_eq!(b.io.replies.last().unwrap().request_id, 2);
    assert_eq!(b.io.replies.last().unwrap().result, Ok(Body::Empty));
    b.step(3);
    assert_eq!(b.io.replies.last().unwrap().request_id, 701);
    assert_eq!(
        b.io.replies.last().unwrap().result,
        Ok(Body::Wait { first_signaled: 0 })
    );
    for _ in 0..4 {
        b.step(4);
    }
    assert_eq!(b.io.replies.len(), 4);
    assert!(b.io.reply_attempts.values().all(|n| *n == 1));
}
#[test]
fn pending_dependency_yields_while_same_realm_signal_and_other_peer_progress() {
    let (mut b, _) = setup();
    let (_, a) = child(&mut b);
    let (_, c) = child(&mut b);
    b.io.call(a, 10, Request::SyncCreate { signaled: false });
    b.step(1);
    assert_eq!(b.io.replies.len(), 1);
    let Body::SyncCreated(sync) = b.io.replies[0].result.clone().unwrap() else {
        panic!()
    };
    b.io.call(
        a,
        11,
        Request::SyncWait {
            timeline: false,
            points: alloc::vec![Point {
                handle: sync,
                value: 0
            }],
            flags: 3,
            absolute_timeout_ns: 100,
        },
    );
    b.io.call(c, 20, Request::Hello);
    b.step(2);
    assert!(!b.io.reply_attempts.contains_key(&11));
    assert_eq!(b.io.replies.last().unwrap().request_id, 20);
    b.step(3);
    assert!(!b.io.reply_attempts.contains_key(&11));
    b.io.call(
        a,
        12,
        Request::SyncSignal {
            timeline: false,
            points: alloc::vec![Point {
                handle: sync,
                value: 0
            }],
        },
    );
    b.io.call(a, 13, Request::Hello);
    b.step(4);
    assert_eq!(b.io.replies.last().unwrap().request_id, 12);
    assert!(!b.io.reply_attempts.contains_key(&11));
    b.step(5);
    assert_eq!(b.io.replies.last().unwrap().request_id, 11);
    b.step(6);
    assert_eq!(b.io.replies.last().unwrap().request_id, 13);
    b.step(7);
    assert_eq!(b.io.replies.len(), 5);
    assert!(b.io.reply_attempts.values().all(|n| *n == 1));
}
#[test]
fn busy_reply_has_one_attempt_per_pass_and_cannot_starve_another_peer_or_renew_deadline() {
    let (mut b, _) = setup();
    let (realm, a) = child(&mut b);
    let (_, c) = child(&mut b);
    b.io.busy_reply.insert(10);
    for i in 0..8 {
        b.io.call(a, 10 + i, Request::Hello);
        b.io.call(c, 100 + i, Request::Hello);
    }
    for i in 0..8 {
        let attempts: usize = b.io.reply_attempts.values().sum();
        let ar = b.io.reads.get(&a).copied().unwrap_or(0);
        let cr = b.io.reads.get(&c).copied().unwrap_or(0);
        b.step(1 + i);
        assert_eq!(b.io.reads[&a], ar + 1);
        assert_eq!(b.io.reads[&c], cr + 1);
        assert_eq!(b.io.reply_attempts.values().sum::<usize>(), attempts + 2);
        assert!(b.io.replies.iter().any(|r| r.request_id == 100 + i));
    }
    // Once the accepted backlog drains every independent reply is sent once.
    for _ in 0..8 {
        b.step(20);
    }
    for id in 11..18 {
        assert_eq!(
            b.io.replies.iter().filter(|r| r.request_id == id).count(),
            1
        );
    }
    assert!(!b.io.replies.iter().any(|r| r.request_id == 10));
    b.step(SEND_NS + 1);
    assert_eq!(
        b.peers().find(|p| p.realm == realm).unwrap().state,
        State::Quarantined
    );
    assert_eq!(b.owner_release_after_quiescence(realm), Err(-16));
    b.backend.quiescent = true;
    b.owner_release_after_quiescence(realm).unwrap();
}
#[test]
fn pending_dependency_keeps_original_expiry_and_does_not_complete_on_late_signal() {
    let (mut b, _) = setup();
    let (_, ep) = child(&mut b);
    b.io.call(ep, 31, Request::SyncCreate { signaled: false });
    b.step(1);
    let Body::SyncCreated(sync) = b.io.replies[0].result.clone().unwrap() else {
        panic!()
    };
    b.io.call(
        ep,
        32,
        Request::SyncWait {
            timeline: false,
            points: alloc::vec![Point {
                handle: sync,
                value: 0
            }],
            flags: 3,
            absolute_timeout_ns: 10,
        },
    );
    b.step(2);
    assert!(!b.io.reply_attempts.contains_key(&32));
    b.io.call(
        ep,
        33,
        Request::SyncSignal {
            timeline: false,
            points: alloc::vec![Point {
                handle: sync,
                value: 0
            }],
        },
    );
    b.step(10);
    assert_eq!(b.io.replies.last().unwrap().request_id, 32);
    assert_eq!(b.io.replies.last().unwrap().result, Err(-62));
    b.step(11);
    assert_eq!(b.io.replies.last().unwrap().request_id, 33);
    assert_eq!(b.io.replies.last().unwrap().result, Ok(Body::Empty));
    assert!(b.io.reply_attempts.values().all(|n| *n == 1));
}

#[test]
fn full_call_capacity_frees_a_reply_slot_before_admitting_and_still_services_other_peers() {
    let (mut b, _) = setup();
    let (realm, a) = child(&mut b);
    let (_, c) = child(&mut b);
    for id in 1..=service::MAX_CALLS as u64 {
        b.io.busy_reply.insert(id);
        b.io.call(a, id, Request::Hello);
    }
    for now in 1..=service::MAX_CALLS as u64 {
        b.step(now);
    }
    assert!(
        b.peers[b.index(realm).unwrap()]
            .connection
            .call_capacity_full()
    );
    assert!(b.io.replies.is_empty());
    b.io.busy_reply.clear();
    b.io.call(a, 900, Request::Hello);
    b.io.call(c, 1000, Request::Hello);
    b.step(100);
    assert_eq!(
        b.peers().find(|p| p.realm == realm).unwrap().state,
        State::Active
    );
    assert_eq!(b.io.replies.len(), 2);
    assert_eq!(b.io.replies[1].request_id, 1000);
    for now in 101..180 {
        b.step(now);
    }
    assert_eq!(b.io.replies.len(), service::MAX_CALLS + 2);
    for id in (1..=service::MAX_CALLS as u64).chain([900, 1000]) {
        assert_eq!(
            b.io.replies.iter().filter(|r| r.request_id == id).count(),
            1
        );
    }
}
