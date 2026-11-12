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
fn owner_stop_closes_all_admission_and_retains_every_realm_until_verified() {
    let (mut b, factory) = setup();
    let (first, ep) = child(&mut b);
    let (second, _) = child(&mut b);
    b.io.call(ep, 101, Request::Hello);
    b.io.input(1, Incoming::Connect);
    let reads = b.io.reads.clone();
    b.begin_owner_stop();
    b.begin_owner_stop();
    assert!(b.stopping);
    b.step(10);
    assert_eq!(b.io.reads, reads);
    assert!(b.add_factory(Endpoint(99)).is_err());
    assert!(b.child().is_err());
    for realm in [factory, first, second] {
        assert_eq!(b.owner_release_after_quiescence(realm), Err(-16));
    }
    assert!(!b.owner_realms_empty());
    b.backend.quiescent = true;
    for realm in [factory, first, second] {
        b.owner_release_after_quiescence(realm).unwrap();
    }
    assert!(b.owner_realms_empty());
    assert!(b.add_factory(Endpoint(100)).is_err());
}

#[test]
fn private_stop_rejects_stale_epoch_preserves_normal_apps_then_drains_uncertain_realms() {
    let (mut b, factory) = setup();
    let (realm, ep) = child(&mut b);
    let mut stop = crate::owner_stop::OwnerStop::new(7).unwrap();
    let mut request = *b"AGXSTOP1........";
    request[8..].copy_from_slice(&8u64.to_le_bytes());
    assert!(b.owner_stop_request(&mut stop, &request).is_none());
    assert!(!b.stopping);
    b.io.call(ep, 1, Request::Hello);
    drive(&mut b, 0);
    assert!(matches!(b.io.replies[0].result, Ok(Body::Hello(_))));
    b.backend.unknown_create = true;
    b.io.call(
        ep,
        2,
        Request::VmCreate {
            kernel_start: (1 << 39) - (32 << 30),
            kernel_end: 1 << 39,
        },
    );
    drive(&mut b, 1);
    assert!(!b.backend.all_released());
    // An unpublished CONNECT child is also retained by the quiescence gate.
    b.io.busy_open.insert(1);
    b.io.input(1, Incoming::Connect);
    b.step(2);
    assert_eq!(b.admitted(), 3);
    request[8..].copy_from_slice(&7u64.to_le_bytes());
    let reply = b.owner_stop_request(&mut stop, &request).unwrap();
    assert_eq!(i64::from_le_bytes(reply[8..].try_into().unwrap()), -16);
    let reads = b.io.reads.clone();
    let replies = b.io.replies.len();
    drive(&mut b, SEND_NS * 2);
    assert_eq!(b.io.reads, reads);
    assert_eq!(b.io.replies.len(), replies);
    assert_eq!(b.admitted(), 3);
    for id in [factory, realm] {
        assert_eq!(b.owner_release_after_quiescence(id), Err(-16));
    }
    assert!(!b.backend.all_released());
    b.backend.quiescent = true;
    let realms: Vec<_> = b.peers().map(|p| p.realm).collect();
    for id in realms {
        b.owner_release_after_quiescence(id).unwrap();
    }
    assert!(b.backend.all_released());
    let reply = b.owner_stop_request(&mut stop, &request).unwrap();
    assert_eq!(i64::from_le_bytes(reply[8..].try_into().unwrap()), -95);
    assert!(b.add_factory(Endpoint(99)).is_err());
}

#[test]
fn stop_between_receive_and_dispatch_cannot_publish_queued_work() {
    let (mut b, _) = setup();
    let (_, ep) = child(&mut b);
    b.io.call(
        ep,
        1,
        Request::VmCreate {
            kernel_start: (1 << 39) - (32 << 30),
            kernel_end: 1 << 39,
        },
    );
    b.step(1); // Receive/enqueue only; dispatch is in the next broker pass.
    assert!(b.backend.pins.is_empty());
    b.begin_owner_stop();
    drive(&mut b, 2);
    assert!(b.backend.pins.is_empty());
    assert!(b.io.replies.is_empty());
    assert_eq!(b.admitted(), 2);
}
