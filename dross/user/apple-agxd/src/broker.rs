// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded native routing around REQUIRED service backends. No GPU backend or
//! device-success fallback is supplied. Launcher CONNECT sockets and renderer
//! envelopes have distinct roles; DUP aliases keep one socket/realm/role.
use crate::{rpc, service};
use alloc::{collections::VecDeque, sync::Arc, vec::Vec};
use core::mem::ManuallyDrop;
use dross_abi::{Error as NativeError, rights, sys as number};
use dross_rt::{
    deadline::Deadline,
    owned::{Channel, Message, OwnedHandle, Untyped},
    sys,
};
use service::{
    Admission, Answer, Backend, Call, Connection, Errno, MemoryLease, RealmId, ReplyToken,
};
#[path = "diagnostics.rs"]
pub(crate) mod diagnostics;

const CONNECT: u32 = 11;
// Leaves margin within the adapter's 1s ordinary RPC deadline after a 500ms VM
// drain. No retry renews this interval.
const SEND_NS: u64 = 250_000_000;
const LOST: Errno = -19;
const INVALID: Errno = -22;
const NO_MEMORY: Errno = -12;
const CLIENT_RIGHTS: u32 =
    rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;

#[cfg(test)]
#[path = "broker_tests.rs"]
mod tests;

pub(crate) enum Incoming {
    Connect,
    Call(Call),
}
pub(crate) struct SendFailure<R> {
    pub errno: Errno,
    pub retryable: bool,
    pub message: R,
}

/// A narrow I/O seam for deterministic CPU tests. Native is the actual kernel
/// implementation; each method is required, and there is no hardware fallback.
/// Failed sends retain the unsent ordinary capabilities. They never cancel work.
pub(crate) trait Transport<M: MemoryLease> {
    type Endpoint;
    type Reply;
    type OpenReply;
    fn check_endpoint(&mut self, endpoint: &Self::Endpoint) -> Result<(), Errno>;
    fn pair(&mut self) -> Result<(Self::Endpoint, Self::Endpoint), Errno>;
    /// Immediate receive. At most one bounded control snapshot is copied.
    fn receive(&mut self, endpoint: &Self::Endpoint) -> Result<Option<Incoming>, Errno>;
    /// Ask to be woken, by notification bit `bit`, when a message reaches `endpoint` or its peer closes.
    fn watch(&mut self, _endpoint: &Self::Endpoint, _bit: u64) {}
    fn prepare_reply(&mut self, answer: Answer<M>) -> Result<(ReplyToken, Self::Reply), Errno>;
    fn send_reply(&mut self, reply: Self::Reply) -> Result<(), SendFailure<Self::Reply>>;
    fn prepare_open(
        &mut self,
        status: Errno,
        endpoint: Option<Self::Endpoint>,
    ) -> Result<Self::OpenReply, Errno>;
    fn send_open(
        &mut self,
        endpoint: &Self::Endpoint,
        reply: Self::OpenReply,
    ) -> Result<(), SendFailure<Self::OpenReply>>;
}

/// Uses actual Channel/Memory kernel checks and rpc's immutable snapshot parser.
/// Every endpoint is bound to `event`, so the owner wakes when a call arrives
/// instead of finding it on its next timed pass.
pub(crate) struct Native {
    pub event: dross_rt::Handle,
}
fn check_channel(handle: dross_rt::Handle) -> Result<(), Errno> {
    let mut info = [0u64; 6];
    sys::raw(
        number::OBJECT_INFO,
        [handle.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
    )
    .map_err(native_errno)?;
    let required = (rights::READ | rights::WRITE | rights::WAIT) as u64;
    if info[0] != 2 || info[1] & required != required {
        return Err(INVALID);
    }
    Ok(())
}
impl Native {
    /// Consume an untyped bootstrap attachment only after actual kernel proof
    /// of Channel type and READ/WRITE/WAIT. Failure returns its ownership.
    pub fn adopt(
        endpoint: OwnedHandle<Untyped>,
    ) -> Result<Channel, AddFailure<OwnedHandle<Untyped>>> {
        if let Err(errno) = check_channel(endpoint.as_handle().as_raw()) {
            return Err(AddFailure { errno, endpoint });
        }
        // SAFETY: OBJECT_INFO verified the actual kernel object and rights;
        // the unique received slot has not been closed or transferred.
        Ok(unsafe { Channel::from_raw(endpoint.into_raw()) })
    }
}
fn native_errno(error: NativeError) -> Errno {
    match error {
        NativeError::NoMemory | NativeError::NoResources => NO_MEMORY,
        NativeError::AccessDenied => -13,
        NativeError::TimedOut => -110,
        NativeError::PeerClosed | NativeError::BadHandle => LOST,
        _ => INVALID,
    }
}
fn rpc_errno(error: rpc::Error) -> Errno {
    match error {
        rpc::Error::Native(error) => native_errno(error),
        _ => INVALID,
    }
}
fn is_connect(bytes: &[u8], handles: usize) -> bool {
    bytes.len() == 8 && handles == 0 && bytes[..4] == CONNECT.to_le_bytes() && bytes[4..] == [0; 4]
}
impl<M: MemoryLease> Transport<M> for Native {
    type Endpoint = Channel;
    type Reply = rpc::PendingReply;
    type OpenReply = Message;
    fn check_endpoint(&mut self, endpoint: &Channel) -> Result<(), Errno> {
        check_channel(endpoint.as_handle().as_raw())
    }
    fn pair(&mut self) -> Result<(Channel, Channel), Errno> {
        let (server, client) = Channel::pair().map_err(native_errno)?;
        let restricted = client.try_duplicate(CLIENT_RIGHTS).map_err(native_errno)?;
        Ok((server, restricted))
    }
    fn watch(&mut self, endpoint: &Channel, bit: u64) {
        // Best effort: an unbound endpoint is still found by the periodic sweep.
        let _ = sys::channel_bind(endpoint.as_handle().as_raw(), self.event, bit);
    }
    fn receive(&mut self, endpoint: &Channel) -> Result<Option<Incoming>, Errno> {
        let message = match endpoint.receive(Deadline::IMMEDIATE) {
            Ok(message) => message,
            Err(NativeError::TimedOut) => return Ok(None),
            Err(error) => return Err(native_errno(error)),
        };
        if is_connect(message.bytes(), message.handle_count()) {
            return Ok(Some(Incoming::Connect));
        }
        rpc::decode_message(message)
            .map(|received| Some(Incoming::Call(Call::native(received))))
            .map_err(rpc_errno)
    }
    fn prepare_reply(
        &mut self,
        answer: Answer<M>,
    ) -> Result<(ReplyToken, rpc::PendingReply), Errno> {
        let realm = answer.token.realm().raw();
        let request_id = answer.packet.request_id;
        let op = answer.packet.op;
        answer.prepare_native().map_err(|failure| {
            diagnostics::native_failure("prepare_reply", realm, op, request_id, failure.error);
            rpc_errno(failure.error)
        })
    }
    fn send_reply(
        &mut self,
        reply: rpc::PendingReply,
    ) -> Result<(), SendFailure<rpc::PendingReply>> {
        let request_id = reply.request_id();
        let op = reply.op();
        reply.send(Deadline::IMMEDIATE).map_err(|failure| {
            if !matches!(failure.error, rpc::Error::Native(NativeError::TimedOut)) {
                diagnostics::native_failure("send_reply", 0, op, request_id, failure.error);
            }
            SendFailure {
                errno: rpc_errno(failure.error),
                // The immediate primitive tries an atomic send first. Its only
                // timeout is unsent queue backpressure; no wait/event is installed.
                retryable: matches!(failure.error, rpc::Error::Native(NativeError::TimedOut)),
                message: failure.pending,
            }
        })
    }
    fn prepare_open(&mut self, status: Errno, endpoint: Option<Channel>) -> Result<Message, Errno> {
        if (status == 0) != endpoint.is_some() || status > 0 || status < -4095 {
            return Err(INVALID);
        }
        let mut bytes = [0u8; 8];
        bytes[..4].copy_from_slice(&status.to_le_bytes());
        let mut message = Message::try_from_bytes(&bytes).map_err(native_errno)?;
        if let Some(endpoint) = endpoint {
            message
                .try_push_handle(endpoint.into_untyped())
                .map_err(|failure| native_errno(failure.error))?;
        }
        Ok(message)
    }
    fn send_open(
        &mut self,
        endpoint: &Channel,
        reply: Message,
    ) -> Result<(), SendFailure<Message>> {
        endpoint.try_send(reply).map_err(|failure| SendFailure {
            errno: native_errno(failure.error),
            retryable: failure.error == NativeError::ShouldWait,
            message: failure.message,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Unclaimed,
    Factory,
    Renderer,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    PendingOpen,
    Active,
    Quarantined,
}
pub(crate) struct PeerStatus {
    pub realm: RealmId,
    pub role: Role,
    pub state: State,
    pub active_jobs: usize,
    pub cause: Option<Errno>,
}
struct Reply<R> {
    token: ReplyToken,
    op: apple_agx_service::wire::Op,
    request_id: u64,
    message: R,
    deadline: u64,
    queued_ns: u64,
}
struct Open<R> {
    child: Option<RealmId>,
    message: R,
    deadline: u64,
}
struct Peer<B: Backend, T: Transport<B::BoMemory>> {
    endpoint: Option<T::Endpoint>,
    /// This endpoint's own notification bit, and whether it may still hold a message: it is read only then, or
    /// at a sweep, instead of on every pass.
    wake: u64,
    ready: bool,
    connection: Connection<B>,
    role: Role,
    state: State,
    replies: VecDeque<Reply<T::Reply>>,
    open: Option<Open<T::OpenReply>>,
}
pub(crate) struct AddFailure<E> {
    pub errno: Errno,
    pub endpoint: E,
}
pub(crate) struct Broker<B: Backend, T: Transport<B::BoMemory> = Native> {
    backend: ManuallyDrop<B>,
    io: ManuallyDrop<T>,
    admission: ManuallyDrop<Arc<Admission>>,
    peers: ManuallyDrop<Vec<Peer<B, T>>>,
    terminal: Option<Option<u64>>,
    timings: diagnostics::Observer,
    failure_reports: u8,
    /// Notification bits not yet given to an endpoint.
    free_wake: u64,
    /// When every endpoint is read next, whatever woke the owner.
    next_sweep: u64,
}
/// Endpoints' notification bits: one each, clear of the owner's own (endpoint 1, mailbox 2).
const WAKE_BITS: u64 = 0xffff << 8;
/// Every endpoint is read at least this often, in case a wakeup was missed.
const SWEEP_NS: u64 = 10_000_000;
impl<B: Backend, T: Transport<B::BoMemory>> Broker<B, T> {
    pub fn new(backend: B, io: T) -> Result<Self, Errno> {
        let mut peers = Vec::new();
        peers
            .try_reserve_exact(service::MAX_CONNECTIONS)
            .map_err(|_| NO_MEMORY)?;
        Ok(Self {
            backend: ManuallyDrop::new(backend),
            io: ManuallyDrop::new(io),
            admission: ManuallyDrop::new(Admission::new()),
            peers: ManuallyDrop::new(peers),
            terminal: None,
            timings: diagnostics::Observer::default(),
            failure_reports: 0,
            free_wake: WAKE_BITS,
            next_sweep: 0,
        })
    }
    /// Sole-owner linearization point. This never disconnects, retires, polls
    /// or reclaims anything. None is an uncertain private-control failure, not
    /// an invented epoch. Every accepted object and reply stays pinned.
    pub fn terminal_seal(&mut self, epoch: Option<u64>) -> Result<(), Errno> {
        if self.terminal.is_some() {
            return Err(-16);
        }
        if epoch == Some(0) {
            return Err(INVALID);
        }
        self.terminal = Some(epoch);
        self.admission.seal_terminal();
        Ok(())
    }
    pub fn terminal_epoch(&self) -> Option<Option<u64>> {
        self.terminal
    }
    pub fn timings(&self) -> diagnostics::Observer {
        self.timings
    }
    pub fn backend_mut(&mut self) -> &mut B {
        &mut *self.backend
    }
    pub fn peers(&self) -> impl Iterator<Item = PeerStatus> + '_ {
        self.peers.iter().map(|peer| PeerStatus {
            realm: peer.connection.realm(),
            role: peer.role,
            state: peer.state,
            active_jobs: peer.connection.active_jobs(),
            cause: peer.connection.loss_cause(),
        })
    }
    /// Whether a later pass has work that no endpoint message will announce:
    /// queued or deferred calls, GPU jobs in flight, unsent replies or opens.
    pub fn has_pending_work(&self) -> bool {
        self.peers.iter().any(|peer| {
            peer.connection.pending_calls() != 0
                || peer.connection.active_jobs() != 0
                || !peer.replies.is_empty()
                || peer.open.is_some()
        })
    }
    /// A service stop (RESTART.md): every peer, the factory included, is lost as on a failed reply, so each
    /// realm goes through the owner's quiescence proof before it is retired. With the factory gone, no one
    /// new is admitted.
    pub fn stop(&mut self) {
        let mut realms = [None; service::MAX_CONNECTIONS];
        for (slot, peer) in realms.iter_mut().zip(self.peers.iter()) {
            *slot = Some(peer.connection.realm());
        }
        for realm in realms.into_iter().flatten() {
            self.lose(realm, LOST);
        }
    }
    /// Realms not yet retired.
    pub fn peers_left(&self) -> usize {
        self.peers.len()
    }
    pub fn admitted(&self) -> usize {
        self.admission.clients()
    }
    pub fn retained_rpc_bytes(&self) -> usize {
        self.admission.bytes()
    }
    fn index(&self, realm: RealmId) -> Option<usize> {
        self.peers
            .iter()
            .position(|peer| peer.connection.realm() == realm)
    }
    fn reply_queue() -> Result<VecDeque<Reply<T::Reply>>, Errno> {
        let mut replies = VecDeque::new();
        replies
            .try_reserve_exact(service::MAX_CALLS)
            .map_err(|_| NO_MEMORY)?;
        Ok(replies)
    }
    /// Trusted bootstrap adoption, never a renderer-selected raw endpoint.
    /// All factory CONNECT calls must be serialized by their sole launcher.
    pub fn add_factory(
        &mut self,
        endpoint: T::Endpoint,
    ) -> Result<RealmId, AddFailure<T::Endpoint>> {
        let prepared = (|| {
            if self.terminal.is_some() {
                return Err(-16);
            }
            if self.peers.len() >= service::MAX_CONNECTIONS {
                return Err(NO_MEMORY);
            }
            self.io.check_endpoint(&endpoint)?;
            let replies = Self::reply_queue()?;
            let connection = Connection::new(&mut *self.backend, Arc::clone(&self.admission))?;
            Ok((connection, replies))
        })();
        match prepared {
            Err(errno) => Err(AddFailure { errno, endpoint }),
            Ok((connection, replies)) => {
                let realm = connection.realm();
                let wake = self.take_wake();
                self.io.watch(&endpoint, wake);
                self.peers.push(Peer {
                    endpoint: Some(endpoint),
                    wake,
                    ready: true,
                    connection,
                    replies,
                    role: Role::Factory,
                    state: State::Active,
                    open: None,
                });
                Ok(realm)
            }
        }
    }
    /// A free notification bit for a new endpoint; with none left (more endpoints than bits), the shared bit 1,
    /// whose endpoints the owner finds through `ready` and the sweep.
    fn take_wake(&mut self) -> u64 {
        let bit = self.free_wake & self.free_wake.wrapping_neg();
        self.free_wake &= !bit;
        if bit == 0 { 1 } else { bit }
    }
    fn child(&mut self) -> Result<(RealmId, T::Endpoint), Errno> {
        if self.terminal.is_some() {
            return Err(-16);
        }
        if self.peers.len() >= service::MAX_CONNECTIONS {
            return Err(NO_MEMORY);
        }
        let replies = Self::reply_queue()?;
        let (endpoint, client) = self.io.pair()?;
        self.io.check_endpoint(&endpoint)?;
        let connection = Connection::new(&mut *self.backend, Arc::clone(&self.admission))?;
        let realm = connection.realm();
        let wake = self.take_wake();
        self.io.watch(&endpoint, wake);
        self.peers.push(Peer {
            endpoint: Some(endpoint),
            wake,
            ready: true,
            connection,
            replies,
            role: Role::Unclaimed,
            state: State::PendingOpen,
            open: None,
        });
        Ok((realm, client))
    }
    /// A GPU fault ended this realm's work and the firmware recovered: the realm goes as a lost connection does,
    /// and is retired once quiescent; every other realm carries on.
    pub fn lose_faulted(&mut self, realm: RealmId) {
        #[cfg(not(test))]
        dross_rt::println!("agx broker: realm={} lost to a GPU fault", realm.raw());
        self.lose(realm, -5);
    }
    #[track_caller]
    fn lose(&mut self, realm: RealmId, errno: Errno) {
        let Some(index) = self.index(realm) else {
            return;
        };
        let peer = &mut self.peers[index];
        if peer.state != State::Quarantined && self.failure_reports < 16 {
            self.failure_reports += 1;
            let site = core::panic::Location::caller();
            #[cfg(not(test))]
            dross_rt::println!(
                "agx broker: first loss realm={} errno={} prior-cause={:?} site={}:{}",
                realm.raw(),
                errno,
                peer.connection.loss_cause(),
                site.file(),
                site.line()
            );
            #[cfg(test)]
            let _ = site;
        }
        peer.state = State::Quarantined;
        peer.connection.disconnect(errno);
        peer.endpoint.take();
        while let Some(reply) = peer.replies.pop_front() {
            let _ = peer.connection.finish_reply(reply.token, false);
        }
        // A failed atomic CONNECT send has not published the fresh endpoint.
        // Closing its ordinary channel is safe, but even this empty child realm
        // returns its permit only through the REQUIRED backend quiescence gate.
        let child = peer.open.take().and_then(|open| open.child);
        if let Some(child) = child {
            self.lose(child, errno);
            let _ = self.owner_release_after_quiescence(child);
        }
    }
    fn start_open(&mut self, realm: RealmId, now: u64) {
        let (status, child, endpoint) = match self.child() {
            Ok((child, endpoint)) => (0, Some(child), Some(endpoint)),
            Err(errno) => {
                // A refused CONNECT is otherwise silent: the client only sees an error status. On 592f73b3b an
                // adopted owner answered one and then, it seems, refused the next ones (slot-20261114-1319).
                #[cfg(not(test))]
                dross_rt::println!(
                    "agx broker: CONNECT on realm {} refused: errno {errno}; {} peers",
                    realm.raw(),
                    self.peers.len()
                );
                (errno, None, None)
            }
        };
        match self.io.prepare_open(status, endpoint) {
            Ok(message) => {
                let index = self.index(realm).unwrap();
                self.peers[index].open = Some(Open {
                    child,
                    message,
                    deadline: now.saturating_add(SEND_NS),
                });
            }
            Err(errno) => {
                if let Some(child) = child {
                    self.lose(child, errno);
                    let _ = self.owner_release_after_quiescence(child);
                }
                self.lose(realm, errno);
            }
        }
    }
    fn send_open(&mut self, realm: RealmId, now: u64) {
        let Some(index) = self.index(realm) else {
            return;
        };
        let Some(mut open) = self.peers[index].open.take() else {
            return;
        };
        let result = if now >= open.deadline {
            Err(SendFailure {
                errno: -110,
                retryable: false,
                message: open.message,
            })
        } else {
            self.io
                .send_open(self.peers[index].endpoint.as_ref().unwrap(), open.message)
        };
        match result {
            Ok(()) => {
                if let Some(child) = open.child {
                    if let Some(index) = self.index(child) {
                        self.peers[index].state = State::Active;
                    }
                }
            }
            Err(failure) => {
                open.message = failure.message;
                // Retain the exact unsent endpoint, never issue another child
                // on a retry, and keep the original absolute deadline.
                self.peers[index].open = Some(open);
                if !failure.retryable {
                    self.lose(realm, failure.errno);
                }
            }
        }
    }
    fn progress_replies(&mut self, realm: RealmId, now: u64) {
        let Some(index) = self.index(realm) else {
            return;
        };
        while let Some(answer) = self.peers[index].connection.take_answer() {
            let token = answer.token;
            let op = answer.packet.op;
            let request_id = answer.packet.request_id;
            if self.peers[index].state == State::Quarantined {
                let _ = self.peers[index].connection.finish_reply(token, false);
                continue;
            }
            let started = diagnostics::clock();
            let prepared = self.io.prepare_reply(answer);
            self.timings.finish(
                "prepare_reply",
                realm.raw(),
                Some(op),
                request_id,
                started,
                prepared.as_ref().err().copied(),
            );
            match prepared {
                Ok((actual, message)) if actual == token => {
                    self.peers[index].replies.push_back(Reply {
                        token,
                        op,
                        request_id,
                        message,
                        deadline: now.saturating_add(SEND_NS),
                        queued_ns: diagnostics::clock(),
                    })
                }
                _ => {
                    let _ = self.peers[index].connection.finish_reply(token, false);
                    self.lose(realm, -5);
                    return;
                }
            }
        }
        let Some(mut reply) = self.peers[index].replies.pop_front() else {
            return;
        };
        if now >= reply.deadline {
            self.timings.finish(
                "reply_queue_deadline",
                realm.raw(),
                Some(reply.op),
                reply.request_id,
                reply.queued_ns,
                Some(-110),
            );
            let _ = self.peers[index]
                .connection
                .finish_reply(reply.token, false);
            self.lose(realm, -110);
            return;
        }
        let started = diagnostics::clock();
        let sent = self.io.send_reply(reply.message);
        self.timings.finish(
            "send_reply",
            realm.raw(),
            Some(reply.op),
            reply.request_id,
            started,
            sent.as_ref()
                .err()
                .filter(|failure| !failure.retryable)
                .map(|failure| failure.errno),
        );
        self.timings.finish(
            "reply_queue",
            realm.raw(),
            Some(reply.op),
            reply.request_id,
            reply.queued_ns,
            None,
        );
        match sent {
            Ok(()) => {
                let _ = self.peers[index].connection.finish_reply(reply.token, true);
            }
            Err(failure) if failure.retryable => {
                reply.message = failure.message;
                // A blocked reply never prevents a later independent signal or
                // wait reply from progressing on its own fresh endpoint.
                self.peers[index].replies.push_back(reply);
            }
            Err(failure) => {
                let _ = self.peers[index]
                    .connection
                    .finish_reply(reply.token, false);
                self.lose(realm, failure.errno);
            }
        }
    }
    /// One finite pass over the at-most-16 existing endpoints. The owner loop
    /// supplies CLOCK nanoseconds and may wait on readiness/timer events between
    /// passes. No connection lock or blocking receive/send survives this call.
    /// One pass that reads every endpoint.
    pub fn step(&mut self, now: u64) {
        self.step_woken(now, u64::MAX);
    }
    /// One pass. An endpoint is read only if its bit is in `woken`, it may still hold a message, or a sweep is due:
    /// a receive per endpoint per pass cost 14% of a core under Quake on hallow, about 9,000 a second
    /// (results/apple-m2/m2-gpu/agxd-cpu/quake-285-84d53339).
    pub fn step_woken(&mut self, now: u64, woken: u64) {
        if self.terminal.is_some() {
            return;
        }
        let sweep = now >= self.next_sweep;
        if sweep {
            self.next_sweep = now.saturating_add(SWEEP_NS);
        }
        let started_pass = diagnostics::clock();
        let mut realms = [None; service::MAX_CONNECTIONS];
        for (slot, peer) in realms.iter_mut().zip(self.peers.iter()) {
            *slot = Some(peer.connection.realm());
        }
        for realm in realms.into_iter().flatten() {
            let Some(index) = self.index(realm) else {
                continue;
            };
            let started = diagnostics::clock();
            self.peers[index].connection.poll(&mut *self.backend, now);
            self.timings
                .finish("connection_poll", realm.raw(), None, 0, started, None);
            if self.peers[index].connection.is_lost() {
                self.lose(realm, LOST);
            }
            self.progress_replies(realm, now);
            let Some(index) = self.index(realm) else {
                continue;
            };
            if self.peers[index].state != State::Active {
                continue;
            }
            self.send_open(realm, now);
            let Some(index) = self.index(realm) else {
                continue;
            };
            if self.peers[index].state != State::Active || self.peers[index].open.is_some() {
                continue;
            }
            let peer = &self.peers[index];
            if !(sweep || peer.ready || woken & peer.wake != 0) {
                continue;
            }
            let started = diagnostics::clock();
            let incoming = self
                .io
                .receive(self.peers[index].endpoint.as_ref().unwrap());
            self.timings.finish(
                "receive",
                realm.raw(),
                None,
                0,
                started,
                incoming.as_ref().err().copied(),
            );
            self.peers[index].ready = !matches!(incoming, Ok(None));
            match incoming {
                Ok(None) => {}
                Err(errno) => self.lose(realm, errno),
                Ok(Some(Incoming::Connect)) => {
                    if self.peers[index].role == Role::Renderer {
                        self.lose(realm, INVALID);
                    } else {
                        self.peers[index].role = Role::Factory;
                        self.start_open(realm, now);
                        self.send_open(realm, now);
                    }
                }
                Ok(Some(Incoming::Call(call))) => {
                    if self.peers[index].role == Role::Factory {
                        self.lose(realm, INVALID);
                        continue;
                    }
                    self.peers[index].role = Role::Renderer;
                    if let Err(rejected) = self.peers[index].connection.enqueue(call, now) {
                        // Admission failed before this call reached a backend.
                        // Drop its independent reply endpoint to signal loss;
                        // existing accepted jobs retain their own custody.
                        self.lose(realm, rejected.errno);
                    }
                }
            }
        }
        self.timings
            .finish("broker_pass", 0, None, 0, started_pass, None);
    }
    /// Trusted supervisor gate, never callable by a wire packet. Loss/Drop and
    /// failed replies do not invoke DMA reclaim. Retain a failed realm for retry.
    pub fn owner_release_after_quiescence(&mut self, realm: RealmId) -> Result<(), Errno> {
        if self.terminal.is_some() {
            return Err(-16);
        }
        let started = diagnostics::clock();
        self.lose(realm, -5);
        let index = self.index(realm).ok_or(INVALID)?;
        let result = self.peers[index]
            .connection
            .owner_release_after_quiescence(&mut *self.backend);
        self.timings.finish(
            "connection_quiescence",
            realm.raw(),
            None,
            0,
            started,
            result.as_ref().err().copied(),
        );
        result?;
        let peer = self.peers.swap_remove(index);
        self.free_wake |= peer.wake;
        Ok(())
    }
}

impl<B: Backend, T: Transport<B::BoMemory>> Drop for Broker<B, T> {
    fn drop(&mut self) {
        if self.terminal.is_none() {
            // Preserve the old ordinary lifetime. A terminal owner instead
            // retains transport endpoints, accepted replies, all backend roots
            // and allocations even if its Rust frame is accidentally dropped.
            unsafe {
                ManuallyDrop::drop(&mut self.backend);
                ManuallyDrop::drop(&mut self.io);
                ManuallyDrop::drop(&mut self.admission);
                ManuallyDrop::drop(&mut self.peers);
            }
        }
    }
}
