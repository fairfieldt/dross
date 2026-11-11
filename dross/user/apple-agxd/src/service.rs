// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded per-connection transactions over the existing wire/lifetime/sync cores.
//! A real hardware Backend is required: there is no native/default backend here.
//! Drop, host sync signals and reply loss never establish hardware retirement.
use crate::rpc;
use alloc::{collections::VecDeque, sync::Arc, vec::Vec};
use apple_agx_service::{
    lifetime::{self, Client, Id, Job, Mapping, MutationView, Ticket},
    sync::{self, Engine, OutputTicket, OwnerFence, Snapshot},
    wire::{self, Bind, Hello, Op, Reply, ReplyPacket, Request, RequestPacket},
};
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use dross_rt::Handle;

pub(crate) type Errno = i32;
pub(crate) const MAX_CONNECTIONS: usize = 16;
pub(crate) const MAX_CALLS: usize = 64;
pub(crate) const MAX_RPC_BYTES: usize = 16 << 20;
pub(crate) const MAX_GLOBAL_RPC_BYTES: usize = 64 << 20;
pub(crate) const DRAIN_NS: u64 = 500_000_000;
const LOST: Errno = -19;
const INVALID: Errno = -22;
const NO_MEMORY: Errno = -12;
const TIMED_OUT: Errno = -110;
static NEXT_REALM: AtomicU64 = AtomicU64::new(1);

/// Owner-created identity, never supplied or selected by a client packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RealmId(u64);
impl RealmId {
    pub fn raw(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
pub(crate) struct Contract {
    pub hello: Hello,
    pub limits: lifetime::Limits,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ObjectKind {
    Vm,
    Bo,
    Queue,
    Timestamp,
}
pub(crate) enum Create<'a, R> {
    Vm {
        kernel_start: u64,
        kernel_end: u64,
    },
    Bo {
        bytes: u64,
        flags: u32,
        vm: Option<(Id, &'a R)>,
    },
    Queue {
        vm: Id,
        resource: &'a R,
        priority: u32,
        usc_base: u64,
    },
    Timestamp {
        bo: Id,
        resource: &'a R,
        offset: u64,
        bytes: u64,
    },
}
/// Preparation never publishes hardware. A failed preparation retains partial
/// backing so the owner can explicitly release it or quarantine the connection.
pub(crate) struct PrepareFailure<T> {
    pub errno: Errno,
    pub retained: Option<T>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Committed,
    RejectedUnpublished(Errno),
    Unknown(Errno),
}
pub(crate) enum Completion<P> {
    Pending,
    Verified(P),
    Fault(Errno),
    Unknown(Errno),
}
enum Lease<R> {
    Hardware(Arc<R>),
    Sync,
    Payload(Snapshot),
}

/// Read-only, typed view into this connection's authoritative lifetime records.
/// Backend command/VA validation uses this view, never a caller-selected global
/// resource table. Retained lookup is only for already-prepared hardware plans.
pub(crate) struct Resources<'a, R> {
    realm: RealmId,
    client: &'a Client<Lease<R>>,
}
impl<'a, R> Resources<'a, R> {
    pub fn realm(&self) -> RealmId {
        self.realm
    }
    fn hardware(&self, id: Id) -> Result<&'a R, Errno> {
        match self.client.owner_resource(id).map_err(life_error)? {
            Lease::Hardware(resource) => Ok(resource),
            _ => Err(INVALID),
        }
    }
    pub fn vm(&self, id: Id) -> Result<&'a R, Errno> {
        self.client.bindings(id).map_err(life_error)?;
        self.hardware(id)
    }
    pub fn bo(&self, id: Id) -> Result<(&'a R, u64), Errno> {
        Ok((
            self.hardware(id)?,
            self.client.bo_size(id).map_err(life_error)?,
        ))
    }
    pub fn queue(&self, id: Id) -> Result<(&'a R, Id), Errno> {
        Ok((
            self.hardware(id)?,
            self.client.queue_vm(id).map_err(life_error)?,
        ))
    }
    pub fn timestamp(&self, id: Id) -> Result<(&'a R, Id, u64, u64), Errno> {
        let (bo, offset, bytes) = self.client.timestamp_range(id).map_err(life_error)?;
        Ok((self.hardware(id)?, bo, offset, bytes))
    }
    pub fn bindings(&self, id: Id) -> Result<&'a [Mapping], Errno> {
        self.client.bindings(id).map_err(life_error)
    }
    pub fn vms(&self) -> impl Iterator<Item = (Id, &'a [Mapping])> {
        self.client.owner_vm_bindings()
    }
    pub fn retained(&self, id: Id) -> Result<&'a R, Errno> {
        self.hardware(id)
    }
}

/// Every method is required. A production implementation must perform the real
/// operation or return failure; only test modules supply an explicit test backend.
/// Resource/Mutation/Submission destructors must not reclaim DMA backing.
pub(crate) trait Backend {
    type Resource;
    type Mutation;
    type Submission;
    type CompletionProof;
    type BoMemory: MemoryLease;
    /// Refuse until every advertised VM/BO/queue/typed-command operation is real.
    fn contract(&mut self) -> Result<Contract, Errno>;
    fn parameters(&mut self, bytes: u32) -> Result<(u32, Vec<u8>), Errno>;
    fn capability(&mut self, capability: u64) -> Result<u64, Errno>;
    fn gpu_time(&mut self) -> Result<u64, Errno>;
    fn prepare_create(
        &mut self,
        realm: RealmId,
        create: Create<'_, Self::Resource>,
    ) -> Result<Self::Resource, PrepareFailure<Self::Resource>>;
    fn commit_create(
        &mut self,
        realm: RealmId,
        id: Id,
        kind: ObjectKind,
        resource: &Self::Resource,
    ) -> Decision;
    fn release_unpublished_resource(
        &mut self,
        realm: RealmId,
        resource: &Self::Resource,
    ) -> Result<(), Errno>;
    fn release_quiescent_resource(
        &mut self,
        realm: RealmId,
        resource: &Self::Resource,
    ) -> Result<(), Errno>;
    fn bo_memory(
        &mut self,
        realm: RealmId,
        resource: &Self::Resource,
    ) -> Result<Self::BoMemory, Errno>;
    fn prepare_mutation(
        &mut self,
        resources: Resources<'_, Self::Resource>,
        mutation: MutationView<'_>,
    ) -> Result<Self::Mutation, PrepareFailure<Self::Mutation>>;
    fn commit_mutation(&mut self, realm: RealmId, mutation: &mut Self::Mutation) -> Decision;
    /// Real update, cache publication/invalidation and old-writer safety must
    /// precede success. Failure leaves the ticket and mutation quarantined.
    fn finish_committed_mutation(
        &mut self,
        realm: RealmId,
        mutation: &mut Self::Mutation,
    ) -> Result<(), Errno>;
    fn release_unpublished_mutation(
        &mut self,
        realm: RealmId,
        mutation: &mut Self::Mutation,
    ) -> Result<(), Errno>;
    fn release_quiescent_mutation(
        &mut self,
        realm: RealmId,
        mutation: &mut Self::Mutation,
    ) -> Result<(), Errno>;
    fn prepare_submission(
        &mut self,
        resources: Resources<'_, Self::Resource>,
        request: &Request,
        inputs: &[Snapshot],
    ) -> Result<Self::Submission, PrepareFailure<Self::Submission>>;
    fn publish_submission(&mut self, realm: RealmId, submission: &mut Self::Submission)
    -> Decision;
    fn release_unpublished_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Self::Submission,
    ) -> Result<(), Errno>;
    /// Polling is bounded/nonblocking and must eventually fault/quarantine a
    /// hardware timeout. No host signal or caller boolean constitutes a proof.
    fn poll_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Self::Submission,
    ) -> Completion<Self::CompletionProof>;
    fn retire_completed_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Self::Submission,
        proof: Self::CompletionProof,
    ) -> Result<(), Errno>;
    fn release_quiescent_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Self::Submission,
    ) -> Result<(), Errno>;
    /// Prove this realm has no hardware writers and its mappings are removed.
    /// A global reset affecting other realms is coordinated by the real broker.
    fn verify_connection_quiescence(&mut self, realm: RealmId) -> Result<(), Errno>;
}

/// One broker-owned admission authority per physical owner. Disconnected/unknown
/// realms retain their permit until explicit verified release, even if dropped.
pub(crate) struct Admission {
    clients: AtomicUsize,
    bytes: AtomicUsize,
}
impl Admission {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            clients: AtomicUsize::new(0),
            bytes: AtomicUsize::new(0),
        })
    }
    pub fn clients(&self) -> usize {
        self.clients.load(Ordering::Acquire)
    }
    pub fn bytes(&self) -> usize {
        self.bytes.load(Ordering::Acquire)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReplyToken {
    realm: RealmId,
    sequence: u64,
}
enum Data {
    Native(rpc::OwnedRequest),
    Direct(RequestPacket),
}
impl Data {
    fn id(&self) -> u64 {
        match self {
            Self::Native(r) => r.id(),
            Self::Direct(r) => r.request_id,
        }
    }
    fn request(&self) -> &Request {
        match self {
            Self::Native(r) => r.request(),
            Self::Direct(r) => &r.request,
        }
    }
    fn charge(&self) -> Result<usize, Errno> {
        // Native data was already decoded from the bounded wire. A direct
        // owner call uses that same codec without cloning its owned vectors.
        if let Self::Direct(packet) = self {
            wire::encode_request(packet).map_err(|_| INVALID)?;
        }
        fn vector<T>(items: &Vec<T>) -> Result<usize, Errno> {
            items
                .capacity()
                .checked_mul(core::mem::size_of::<T>())
                .ok_or(NO_MEMORY)
        }
        let heap = match self.request() {
            Request::VmBind { binds, .. } => vector(binds)?,
            Request::Submit {
                syncs, commands, ..
            } => vector(syncs)?
                .checked_add(vector(commands)?)
                .ok_or(NO_MEMORY)?,
            Request::SyncReset { handles } | Request::SyncQuery { handles, .. } => vector(handles)?,
            Request::SyncSignal { points, .. } | Request::SyncWait { points, .. } => {
                vector(points)?
            }
            _ => 0,
        };
        heap.checked_add(core::mem::size_of::<Request>())
            .and_then(|n| n.checked_mul(4))
            .and_then(|n| n.checked_add(4096))
            .ok_or(NO_MEMORY)
    }
}
/// Same dispatcher path for native envelopes and direct trusted-owner calls.
pub(crate) struct Call {
    data: Data,
    endpoint: Option<rpc::ReplyEndpoint>,
}
impl Call {
    pub fn native(received: rpc::Received) -> Self {
        let (request, reply) = received.into_parts();
        Self {
            data: Data::Native(request),
            endpoint: Some(reply),
        }
    }
    pub fn direct(packet: RequestPacket) -> Self {
        Self {
            data: Data::Direct(packet),
            endpoint: None,
        }
    }
}
pub(crate) struct RejectedCall {
    pub errno: Errno,
    pub call: Call,
}
/// An independently owned ordinary Memory reference. Its raw slot remains
/// valid until Drop; closing a BO must not invalidate this lease. Dropping it
/// may close ordinary handles, never reclaim DMA pins.
pub(crate) trait MemoryLease {
    fn handle(&self) -> Handle;
}
impl MemoryLease for dross_rt::owned::Memory {
    fn handle(&self) -> Handle {
        self.as_handle().as_raw()
    }
}
pub(crate) struct BoMemory<M> {
    pub bo: u32,
    pub bytes: u64,
    pub memory: M,
}
pub(crate) struct Answer<M> {
    pub token: ReplyToken,
    pub packet: ReplyPacket,
    pub memory: Option<BoMemory<M>>,
    endpoint: Option<rpc::ReplyEndpoint>,
}
pub(crate) struct NativeReplyFailure {
    pub token: ReplyToken,
    pub error: rpc::Error,
    pub endpoint: Option<rpc::ReplyEndpoint>,
    pub grant: Option<rpc::AuthorizedBo>,
}
impl<M: MemoryLease> Answer<M> {
    pub fn prepare_native(self) -> Result<(ReplyToken, rpc::PendingReply), NativeReplyFailure> {
        let Some(endpoint) = self.endpoint else {
            return Err(NativeReplyFailure {
                token: self.token,
                error: rpc::Error::Protocol,
                endpoint: None,
                grant: None,
            });
        };
        let grant = match self.memory {
            Some(memory) => {
                match rpc::AuthorizedBo::from_lookup(
                    memory.bo,
                    memory.bytes,
                    memory.memory.handle(),
                ) {
                    Ok(grant) => Some(grant),
                    Err(error) => {
                        return Err(NativeReplyFailure {
                            token: self.token,
                            error,
                            endpoint: Some(endpoint),
                            grant: None,
                        });
                    }
                }
            }
            None => None,
        };
        match endpoint.prepare(self.packet.result, grant) {
            Ok(reply) => Ok((self.token, reply)),
            Err(failure) => Err(NativeReplyFailure {
                token: self.token,
                error: failure.error,
                endpoint: Some(failure.endpoint),
                grant: failure.grant,
            }),
        }
    }
}

fn valid_errno(errno: Errno) -> Errno {
    if (-4095..=-1).contains(&errno) {
        errno
    } else {
        -5
    }
}
fn life_error(error: lifetime::Error) -> Errno {
    match error {
        lifetime::Error::Busy => -16,
        lifetime::Error::Lost => LOST,
        lifetime::Error::Handle => -2,
        lifetime::Error::Budget | lifetime::Error::NoMemory => NO_MEMORY,
        _ => INVALID,
    }
}

struct ReplyContext {
    token: ReplyToken,
    id: u64,
    op: Op,
    endpoint: Option<rpc::ReplyEndpoint>,
}
struct Pending {
    call: Call,
    token: ReplyToken,
    bytes: usize,
    deadline: u64,
    wait: Option<sync::Wait>,
    deferred: bool,
}
struct Active {
    token: ReplyToken,
    id: u64,
}
struct Work<B: Backend> {
    job: Job,
    fence: OwnerFence,
    outputs: Option<OutputTicket>,
    submission: B::Submission,
    inputs: Vec<Snapshot>,
    data: Data,
    bytes: usize,
    deadline: u64,
    reply: Option<ReplyContext>,
    published: bool,
    quarantined: bool,
    deferred: bool,
}
/// Must remain owned through loss/unknown state until verified release. There
/// is intentionally no Drop-based permit release or hardware cleanup.
#[must_use]
pub(crate) struct Connection<B: Backend> {
    realm: RealmId,
    contract: Contract,
    client: Client<Lease<B::Resource>>,
    sync: Engine,
    admission: Arc<Admission>,
    leased: bool,
    lost: bool,
    cause: Option<Errno>,
    sequence: u64,
    bytes: usize,
    active: Vec<Active>,
    pending: VecDeque<Pending>,
    ready: VecDeque<Answer<B::BoMemory>>,
    jobs: Vec<Work<B>>,
    closed: Vec<(Id, u64)>,
    closed_cursor: usize,
    retained_resources: Vec<Arc<B::Resource>>,
    retained_mutations: Vec<B::Mutation>,
    retained_submissions: Vec<B::Submission>,
}
impl<B: Backend> Connection<B> {
    pub fn new(backend: &mut B, admission: Arc<Admission>) -> Result<Self, Errno> {
        let contract = backend.contract().map_err(valid_errno)?;
        contract.hello.require_mesa_contract().map_err(|_| -95)?;
        let client = Client::new(contract.limits).map_err(life_error)?;
        let sync = Engine::new().map_err(|error| error.errno())?;
        let realm = RealmId(
            NEXT_REALM
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
                .map_err(|_| NO_MEMORY)?,
        );
        let mut active = Vec::new();
        let mut pending = VecDeque::new();
        let mut ready = VecDeque::new();
        let mut jobs = Vec::new();
        let mut closed = Vec::new();
        let mut resources = Vec::new();
        let mut mutations = Vec::new();
        let mut submissions = Vec::new();
        active.try_reserve_exact(MAX_CALLS).map_err(|_| NO_MEMORY)?;
        pending
            .try_reserve_exact(MAX_CALLS)
            .map_err(|_| NO_MEMORY)?;
        ready.try_reserve_exact(MAX_CALLS).map_err(|_| NO_MEMORY)?;
        jobs.try_reserve_exact(lifetime::MAX_JOBS)
            .map_err(|_| NO_MEMORY)?;
        closed
            .try_reserve_exact(lifetime::MAX_OBJECTS)
            .map_err(|_| NO_MEMORY)?;
        resources
            .try_reserve_exact(lifetime::MAX_OBJECTS + MAX_CALLS)
            .map_err(|_| NO_MEMORY)?;
        mutations
            .try_reserve_exact(MAX_CALLS)
            .map_err(|_| NO_MEMORY)?;
        submissions
            .try_reserve_exact(lifetime::MAX_JOBS + 1)
            .map_err(|_| NO_MEMORY)?;
        admission
            .clients
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_add(1).filter(|n| *n <= MAX_CONNECTIONS)
            })
            .map_err(|_| NO_MEMORY)?;
        Ok(Self {
            realm,
            contract,
            client,
            sync,
            admission,
            leased: true,
            lost: false,
            cause: None,
            sequence: 0,
            bytes: 0,
            active,
            pending,
            ready,
            jobs,
            closed,
            closed_cursor: 0,
            retained_resources: resources,
            retained_mutations: mutations,
            retained_submissions: submissions,
        })
    }
    pub fn realm(&self) -> RealmId {
        self.realm
    }
    pub fn is_lost(&self) -> bool {
        self.lost
    }
    pub fn loss_cause(&self) -> Option<Errno> {
        self.cause
    }
    pub fn active_jobs(&self) -> usize {
        self.client.active_jobs()
    }
    pub fn retained_rpc_bytes(&self) -> usize {
        self.bytes
    }
    pub fn pending_calls(&self) -> usize {
        self.pending.len()
    }
    pub fn take_answer(&mut self) -> Option<Answer<B::BoMemory>> {
        self.ready.pop_front()
    }
    fn resources(&self) -> Resources<'_, B::Resource> {
        Resources {
            realm: self.realm,
            client: &self.client,
        }
    }
    fn resource(&self, id: Id) -> Result<Arc<B::Resource>, Errno> {
        match self.client.owner_resource(id).map_err(life_error)? {
            Lease::Hardware(resource) => Ok(resource.clone()),
            _ => Err(INVALID),
        }
    }
    fn release_bytes(&mut self, bytes: usize) {
        self.bytes -= bytes;
        self.admission.bytes.fetch_sub(bytes, Ordering::AcqRel);
    }
    pub fn enqueue(&mut self, call: Call, now: u64) -> Result<ReplyToken, RejectedCall> {
        let check = (|| {
            if self.lost || !self.leased {
                return Err(LOST);
            }
            if self.active.len() >= MAX_CALLS {
                return Err(NO_MEMORY);
            }
            if self.active.iter().any(|a| a.id == call.data.id()) {
                return Err(INVALID);
            }
            // Four times owned vector capacity funds request/dependency
            // snapshots. This is metadata admission, never a BO byte cap.
            let bytes = call.data.charge()?;
            if self
                .bytes
                .checked_add(bytes)
                .is_none_or(|n| n > MAX_RPC_BYTES)
            {
                return Err(NO_MEMORY);
            }
            let sequence = self.sequence.checked_add(1).ok_or(NO_MEMORY)?;
            self.admission
                .bytes
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                    n.checked_add(bytes).filter(|n| *n <= MAX_GLOBAL_RPC_BYTES)
                })
                .map_err(|_| NO_MEMORY)?;
            self.sequence = sequence;
            Ok((
                bytes,
                ReplyToken {
                    realm: self.realm,
                    sequence,
                },
            ))
        })();
        match check {
            Err(errno) => Err(RejectedCall { errno, call }),
            Ok((bytes, token)) => {
                self.bytes += bytes;
                self.active.push(Active {
                    token,
                    id: call.data.id(),
                });
                self.pending.push_back(Pending {
                    call,
                    token,
                    bytes,
                    deadline: now.saturating_add(DRAIN_NS),
                    wait: None,
                    deferred: false,
                });
                Ok(token)
            }
        }
    }
    pub fn finish_reply(&mut self, token: ReplyToken, delivered: bool) -> Result<(), Errno> {
        if token.realm != self.realm {
            return Err(INVALID);
        }
        let index = self
            .active
            .iter()
            .position(|a| a.token == token)
            .ok_or(INVALID)?;
        self.active.swap_remove(index);
        if !delivered {
            self.disconnect(-5);
        }
        Ok(())
    }
    pub fn disconnect(&mut self, cause: Errno) {
        self.lost = true;
        self.cause.get_or_insert(valid_errno(cause));
        self.client.disconnect();
        self.sync.disconnect();
    }
    fn context(pending: &mut Pending) -> ReplyContext {
        ReplyContext {
            token: pending.token,
            id: pending.call.data.id(),
            op: pending.call.data.request().op(),
            endpoint: pending.call.endpoint.take(),
        }
    }
    fn answer(
        &mut self,
        context: ReplyContext,
        result: Result<Reply, Errno>,
        memory: Option<BoMemory<B::BoMemory>>,
    ) {
        self.ready.push_back(Answer {
            token: context.token,
            packet: ReplyPacket {
                request_id: context.id,
                op: context.op,
                result,
            },
            memory,
            endpoint: context.endpoint,
        });
    }
    fn finish(
        &mut self,
        mut pending: Pending,
        result: Result<Reply, Errno>,
        memory: Option<BoMemory<B::BoMemory>>,
    ) {
        let context = Self::context(&mut pending);
        self.release_bytes(pending.bytes);
        self.answer(context, result, memory);
    }
    fn release_resource(
        &mut self,
        backend: &mut B,
        resource: Arc<B::Resource>,
        unpublished: bool,
    ) -> Result<(), Errno> {
        let released = if unpublished {
            backend.release_unpublished_resource(self.realm, &resource)
        } else {
            backend.release_quiescent_resource(self.realm, &resource)
        };
        if let Err(errno) = released {
            self.retained_resources.push(resource);
            self.disconnect(errno);
            return Err(LOST);
        }
        Ok(())
    }
    fn sweep_closed(
        &mut self,
        backend: &mut B,
        already_released: Option<&Arc<B::Resource>>,
    ) -> Result<(), Errno> {
        let mut failed = false;
        for lease in self.client.owner_take_closed_unreferenced_bos() {
            if let Lease::Hardware(resource) = lease.as_ref() {
                if already_released.is_none_or(|r| !Arc::ptr_eq(r, resource)) {
                    if self.lost {
                        self.retained_resources.push(resource.clone());
                        failed = true;
                    } else if self
                        .release_resource(backend, resource.clone(), false)
                        .is_err()
                    {
                        failed = true;
                    }
                }
            }
        }
        self.closed
            .retain(|(id, _)| self.client.owner_resource(*id).is_ok());
        if failed { Err(LOST) } else { Ok(()) }
    }
    fn forget_unpublished(
        &mut self,
        backend: &mut B,
        id: Id,
        kind: ObjectKind,
        resource: &Arc<B::Resource>,
    ) -> Result<(), Errno> {
        self.release_resource(backend, resource.clone(), true)?;
        let removed = (|| {
            if kind == ObjectKind::Bo {
                self.client.close_bo(id).map_err(life_error)?;
                self.sweep_closed(backend, Some(resource))?;
            } else {
                let ticket = match kind {
                    ObjectKind::Vm => self.client.prepare_vm_destroy(id),
                    ObjectKind::Queue => self.client.prepare_queue_destroy(id),
                    ObjectKind::Timestamp => self.client.prepare_object_unbind(id),
                    ObjectKind::Bo => unreachable!(),
                }
                .map_err(life_error)?;
                drop(
                    self.client
                        .owner_commit_mutation(ticket)
                        .map_err(life_error)?,
                );
            }
            Ok(())
        })();
        if let Err(errno) = removed {
            // Backing is already rolled back. A failed metadata transition
            // cannot leave a usable name pointing at that released resource.
            self.disconnect(errno);
            return Err(LOST);
        }
        Ok(())
    }
    fn create(&mut self, backend: &mut B, request: &Request) -> Result<Reply, Errno> {
        let (kind, prepared) = match request {
            Request::VmCreate {
                kernel_start,
                kernel_end,
            } => (
                ObjectKind::Vm,
                backend.prepare_create(
                    self.realm,
                    Create::Vm {
                        kernel_start: *kernel_start,
                        kernel_end: *kernel_end,
                    },
                ),
            ),
            Request::BoCreate { size, flags, vm } => {
                let bytes = lifetime::rounded_bo_size(*size).map_err(life_error)?;
                if self
                    .client
                    .allocation_bytes()
                    .checked_add(bytes)
                    .is_none_or(|n| n > self.contract.limits.allocation_budget)
                {
                    return Err(NO_MEMORY);
                }
                let private = if flags & 2 != 0 {
                    Some((Id::from_raw(*vm), self.resources().vm(Id::from_raw(*vm))?))
                } else {
                    None
                };
                (
                    ObjectKind::Bo,
                    backend.prepare_create(
                        self.realm,
                        Create::Bo {
                            bytes,
                            flags: *flags,
                            vm: private,
                        },
                    ),
                )
            }
            Request::QueueCreate {
                vm,
                priority,
                usc_base,
            } => {
                let id = Id::from_raw(*vm);
                (
                    ObjectKind::Queue,
                    backend.prepare_create(
                        self.realm,
                        Create::Queue {
                            vm: id,
                            resource: self.resources().vm(id)?,
                            priority: *priority,
                            usc_base: *usc_base,
                        },
                    ),
                )
            }
            Request::ObjectBind { bo, offset, bytes } => {
                let id = Id::from_raw(*bo);
                (
                    ObjectKind::Timestamp,
                    backend.prepare_create(
                        self.realm,
                        Create::Timestamp {
                            bo: id,
                            resource: self.resources().bo(id)?.0,
                            offset: *offset,
                            bytes: *bytes,
                        },
                    ),
                )
            }
            _ => return Err(INVALID),
        };
        let resource = match prepared {
            Ok(resource) => Arc::new(resource),
            Err(failure) => {
                if let Some(resource) = failure.retained {
                    self.release_resource(backend, Arc::new(resource), true)?;
                }
                return Err(valid_errno(failure.errno));
            }
        };
        let lease = Lease::Hardware(resource.clone());
        let published = match request {
            Request::VmCreate {
                kernel_start,
                kernel_end,
            } => self
                .client
                .owner_publish_vm(*kernel_start, *kernel_end, lease),
            Request::BoCreate { size, flags, vm } => self.client.owner_publish_bo(
                *size,
                *flags,
                (*flags & 2 != 0).then(|| Id::from_raw(*vm)),
                lease,
            ),
            Request::QueueCreate {
                vm,
                priority,
                usc_base,
            } => self
                .client
                .owner_publish_queue(Id::from_raw(*vm), *priority, *usc_base, lease),
            Request::ObjectBind { bo, offset, bytes } => {
                self.client
                    .owner_publish_timestamp(Id::from_raw(*bo), *offset, *bytes, lease)
            }
            _ => unreachable!(),
        };
        let id = match published {
            Ok(id) => id,
            Err(failure) => {
                self.release_resource(backend, resource, true)?;
                return Err(life_error(failure.error));
            }
        };
        match backend.commit_create(self.realm, id, kind, &resource) {
            Decision::Committed => Ok(match kind {
                ObjectKind::Vm => Reply::VmCreated(id.raw()),
                ObjectKind::Queue => Reply::QueueCreated(id.raw()),
                ObjectKind::Timestamp => Reply::ObjectBound(id.raw()),
                ObjectKind::Bo => Reply::BoCreated {
                    bo: id.raw(),
                    size: self.client.bo_size(id).map_err(life_error)?,
                },
            }),
            Decision::RejectedUnpublished(errno) => {
                self.forget_unpublished(backend, id, kind, &resource)?;
                Err(valid_errno(errno))
            }
            Decision::Unknown(errno) => {
                self.disconnect(errno);
                Err(LOST)
            }
        }
    }
    fn quarantine_mutation(&mut self, ticket: Ticket, mutation: B::Mutation, errno: Errno) {
        self.retained_mutations.push(mutation);
        let _ = self.client.owner_quarantine_mutation(ticket);
        self.disconnect(errno);
    }
    fn mutate(&mut self, backend: &mut B, ticket: Ticket) -> Result<(), Errno> {
        let prepared = backend.prepare_mutation(
            self.resources(),
            self.client
                .owner_mutation_view(ticket)
                .map_err(life_error)?,
        );
        let mut mutation = match prepared {
            Ok(mutation) => mutation,
            Err(failure) => {
                if let Some(mut mutation) = failure.retained {
                    if let Err(errno) =
                        backend.release_unpublished_mutation(self.realm, &mut mutation)
                    {
                        self.quarantine_mutation(ticket, mutation, errno);
                        return Err(LOST);
                    }
                }
                self.client
                    .owner_cancel_unpublished_mutation(ticket)
                    .map_err(life_error)?;
                return Err(valid_errno(failure.errno));
            }
        };
        match backend.commit_mutation(self.realm, &mut mutation) {
            Decision::Committed => {
                if let Err(errno) = backend.finish_committed_mutation(self.realm, &mut mutation) {
                    self.quarantine_mutation(ticket, mutation, errno);
                    return Err(LOST);
                }
                let retired = match self.client.owner_commit_mutation(ticket) {
                    Ok(retired) => retired,
                    Err(error) => {
                        self.quarantine_mutation(ticket, mutation, life_error(error));
                        return Err(LOST);
                    }
                };
                if let Some(lease) = retired {
                    if let Lease::Hardware(resource) = lease.as_ref() {
                        self.release_resource(backend, resource.clone(), false)?;
                    }
                }
                Ok(())
            }
            Decision::RejectedUnpublished(errno) => {
                if let Err(error) = backend.release_unpublished_mutation(self.realm, &mut mutation)
                {
                    self.quarantine_mutation(ticket, mutation, error);
                    return Err(LOST);
                }
                self.client
                    .owner_cancel_unpublished_mutation(ticket)
                    .map_err(life_error)?;
                Err(valid_errno(errno))
            }
            Decision::Unknown(errno) => {
                self.quarantine_mutation(ticket, mutation, errno);
                Err(LOST)
            }
        }
    }
    fn gated(&self, vm: Id, sequence: u64) -> bool {
        let closed_mapping = self.client.bindings(vm).is_ok_and(|bindings| {
            bindings
                .iter()
                .any(|binding| self.closed.iter().any(|(bo, _)| *bo == binding.bo))
        });
        closed_mapping
            || self.pending.iter().any(|pending| {
                if pending.token.sequence >= sequence {
                    return false;
                }
                match pending.call.data.request() {
                    Request::VmBind { vm: other, .. } | Request::VmDestroy { vm: other } => {
                        *other == vm.raw()
                    }
                    Request::ObjectBind { .. } | Request::ObjectUnbind { .. } => true,
                    _ => false,
                }
            })
    }
    fn defer(&mut self, mut pending: Pending, now: u64) -> Option<Pending> {
        if now < pending.deadline {
            pending.deferred = true;
            Some(pending)
        } else {
            self.finish(pending, Err(TIMED_OUT), None);
            None
        }
    }
    fn dispatch(&mut self, backend: &mut B, mut pending: Pending, now: u64) -> Option<Pending> {
        if self.lost {
            if let Some(wait) = pending.wait {
                let _ = self.sync.abandon_wait(wait);
            }
            self.finish(pending, Err(LOST), None);
            return None;
        }
        if pending.wait.is_none() && pending.deferred && now >= pending.deadline {
            self.finish(pending, Err(TIMED_OUT), None);
            return None;
        }
        if let Some(wait) = pending.wait {
            match self.sync.poll_wait(wait, now.min(i64::MAX as u64) as i64) {
                Ok(sync::WaitStatus::Pending) => return Some(pending),
                Ok(sync::WaitStatus::Ready { first_signaled }) => {
                    self.finish(pending, Ok(Reply::Wait { first_signaled }), None)
                }
                Ok(sync::WaitStatus::Expired) => self.finish(pending, Err(-62), None),
                Err(error) => self.finish(pending, Err(error.errno()), None),
            }
            return None;
        }
        let request = pending.call.data.request();
        let result = match request {
            Request::Hello => Ok(Reply::Hello(self.contract.hello.clone())),
            Request::GetParams { size } => {
                backend
                    .parameters(*size)
                    .and_then(|(reported_size, bytes)| {
                        if bytes.len() != (*size).min(reported_size) as usize
                            || bytes.len() + 8 > wire::NATIVE_MESSAGE_BYTES - wire::HEADER_BYTES
                        {
                            self.disconnect(-5);
                            Err(LOST)
                        } else {
                            Ok(Reply::Params {
                                reported_size,
                                bytes,
                            })
                        }
                    })
            }
            Request::GetCap { capability } => backend.capability(*capability).and_then(|value| {
                if matches!(*capability, 0x13 | 0x14) && value != 1 {
                    self.disconnect(-5);
                    Err(LOST)
                } else {
                    Ok(Reply::Cap(value))
                }
            }),
            Request::GetTime => backend.gpu_time().map(Reply::Time),
            Request::VmCreate { .. }
            | Request::BoCreate { .. }
            | Request::QueueCreate { .. }
            | Request::ObjectBind { .. } => {
                let blocked = match request {
                    Request::ObjectBind { .. } => self.client.active_jobs() != 0,
                    Request::QueueCreate { vm, .. }
                    | Request::BoCreate {
                        vm, flags: 2..=3, ..
                    } => self.gated(Id::from_raw(*vm), pending.token.sequence),
                    _ => false,
                };
                if blocked {
                    return self.defer(pending, now);
                }
                self.create(backend, request)
            }
            Request::VmBind { vm, binds } => {
                if self.gated(Id::from_raw(*vm), pending.token.sequence) {
                    return self.defer(pending, now);
                }
                match self.client.prepare_bind(Id::from_raw(*vm), binds) {
                    Ok(ticket) => self.mutate(backend, ticket).map(|_| Reply::Empty),
                    Err(lifetime::Error::Busy) => return self.defer(pending, now),
                    Err(error) => Err(life_error(error)),
                }
            }
            Request::VmDestroy { vm } => {
                if self.gated(Id::from_raw(*vm), pending.token.sequence) {
                    return self.defer(pending, now);
                }
                match self.client.prepare_vm_destroy(Id::from_raw(*vm)) {
                    Ok(ticket) => self.mutate(backend, ticket).map(|_| Reply::Empty),
                    Err(lifetime::Error::Busy) => return self.defer(pending, now),
                    Err(error) => Err(life_error(error)),
                }
            }
            Request::QueueDestroy { queue } => {
                match self.client.prepare_queue_destroy(Id::from_raw(*queue)) {
                    Ok(ticket) => self.mutate(backend, ticket).map(|_| Reply::Empty),
                    Err(lifetime::Error::Busy) => return self.defer(pending, now),
                    Err(error) => Err(life_error(error)),
                }
            }
            Request::ObjectUnbind { object } => {
                match self.client.prepare_object_unbind(Id::from_raw(*object)) {
                    Ok(ticket) => self.mutate(backend, ticket).map(|_| Reply::Empty),
                    Err(lifetime::Error::Busy) => return self.defer(pending, now),
                    Err(error) => Err(life_error(error)),
                }
            }
            Request::BoClose { bo } => self
                .client
                .close_bo(Id::from_raw(*bo))
                .map(|_| {
                    self.closed
                        .push((Id::from_raw(*bo), pending.token.sequence));
                    Reply::Empty
                })
                .map_err(life_error),
            Request::BoMap { bo } => {
                let lookup = self.resources().bo(Id::from_raw(*bo));
                let memory = lookup.and_then(|(resource, bytes)| {
                    backend
                        .bo_memory(self.realm, resource)
                        .map(|memory| BoMemory {
                            bo: *bo,
                            bytes,
                            memory,
                        })
                });
                match memory {
                    Ok(memory) => {
                        self.finish(
                            pending,
                            Ok(Reply::BoMap { size: memory.bytes }),
                            Some(memory),
                        );
                        return None;
                    }
                    Err(errno) => Err(errno),
                }
            }
            Request::Submit { .. } => return self.prepare_submit(backend, pending, now),
            Request::SyncCreate { signaled } => match self.client.owner_publish_sync(Lease::Sync) {
                Ok(id) => match self.sync.owner_insert(id, *signaled) {
                    Ok(()) => Ok(Reply::SyncCreated(id.raw())),
                    Err(error) => {
                        let _ = self.client.close_sync(id);
                        Err(error.errno())
                    }
                },
                Err(failure) => Err(life_error(failure.error)),
            },
            Request::SyncDestroy { sync } => self
                .sync
                .destroy(Id::from_raw(*sync))
                .map_err(|error| error.errno())
                .and_then(|_| {
                    self.client
                        .close_sync(Id::from_raw(*sync))
                        .map_err(life_error)
                })
                .map(|_| Reply::Empty),
            Request::SyncReset { handles } => self
                .sync
                .reset(handles)
                .map_err(|error| error.errno())
                .and_then(|_| {
                    for id in handles {
                        self.client
                            .owner_note_sync_replaced(Id::from_raw(*id))
                            .map_err(life_error)?;
                    }
                    Ok(Reply::Empty)
                }),
            Request::SyncSignal { timeline, points } => self
                .sync
                .signal(*timeline, points)
                .map_err(|error| error.errno())
                .and_then(|_| {
                    for point in points {
                        self.client
                            .owner_note_sync_replaced(Id::from_raw(point.handle))
                            .map_err(life_error)?;
                    }
                    Ok(Reply::Empty)
                }),
            Request::SyncTransfer {
                source,
                destination,
            } => self
                .sync
                .transfer(*source, *destination)
                .map_err(|error| error.errno())
                .and_then(|_| {
                    self.client
                        .owner_note_sync_replaced(Id::from_raw(destination.handle))
                        .map_err(life_error)
                })
                .map(|_| Reply::Empty),
            Request::SyncQuery {
                handles,
                last_submitted,
            } => self
                .sync
                .query(handles, *last_submitted)
                .map(Reply::Query)
                .map_err(|error| error.errno()),
            Request::SyncWait {
                timeline,
                points,
                flags,
                absolute_timeout_ns,
            } => {
                match self
                    .sync
                    .begin_wait(*timeline, points, *flags, *absolute_timeout_ns)
                {
                    Ok(wait) => {
                        pending.wait = Some(wait);
                        return self.dispatch(backend, pending, now);
                    }
                    Err(error) => Err(error.errno()),
                }
            }
        };
        if result == Err(-16) && !self.lost {
            return self.defer(pending, now);
        }
        self.finish(pending, result.map_err(valid_errno), None);
        None
    }
    fn cancel_prepared(&mut self, job: Job, outputs: OutputTicket) -> Result<(), Errno> {
        self.sync
            .owner_cancel_unpublished_outputs(outputs)
            .map_err(|error| error.errno())?;
        self.client
            .owner_reject_unpublished_submit(job)
            .map_err(life_error)
    }
    fn prepare_submit(
        &mut self,
        backend: &mut B,
        mut pending: Pending,
        now: u64,
    ) -> Option<Pending> {
        let Request::Submit {
            queue,
            in_sync_count,
            syncs,
            ..
        } = pending.call.data.request()
        else {
            unreachable!()
        };
        let vm = match self.client.queue_vm(Id::from_raw(*queue)) {
            Ok(vm) => vm,
            Err(error) => {
                self.finish(pending, Err(life_error(error)), None);
                return None;
            }
        };
        if self.gated(vm, pending.token.sequence) {
            return self.defer(pending, now);
        }
        if self.jobs.len() >= lifetime::MAX_JOBS {
            return self.defer(pending, now);
        }
        let (fence, payload) = match self.sync.owner_new_fence() {
            Ok(fence) => fence,
            Err(error) => {
                self.finish(pending, Err(error.errno()), None);
                return None;
            }
        };
        let prepared = (|| {
            let mut inputs = Vec::new();
            let mut snapshots = Vec::new();
            inputs
                .try_reserve_exact(*in_sync_count as usize)
                .map_err(|_| NO_MEMORY)?;
            snapshots
                .try_reserve_exact(syncs.len())
                .map_err(|_| NO_MEMORY)?;
            for (index, sync) in syncs.iter().enumerate() {
                let snapshot = if index < *in_sync_count as usize {
                    let snapshot = self
                        .sync
                        .resolve(sync.point)
                        .map_err(|error| error.errno())?;
                    inputs.push(snapshot.clone());
                    snapshot
                } else {
                    payload.clone()
                };
                snapshots.push(
                    self.client
                        .owner_capture_sync_payload(sync.point, Lease::Payload(snapshot))
                        .map_err(life_error)?,
                );
            }
            let job = self
                .client
                .prepare_submit(pending.call.data.request(), snapshots)
                .map_err(life_error)?;
            let outputs = match self
                .sync
                .owner_prepare_outputs(&syncs[*in_sync_count as usize..], &payload)
            {
                Ok(outputs) => outputs,
                Err(error) => {
                    self.client
                        .owner_reject_unpublished_submit(job)
                        .map_err(life_error)?;
                    return Err(error.errno());
                }
            };
            Ok((job, outputs, inputs))
        })();
        let (job, outputs, inputs) = match prepared {
            Ok(prepared) => prepared,
            Err(-16) => return self.defer(pending, now),
            Err(errno) => {
                self.finish(pending, Err(errno), None);
                return None;
            }
        };
        let submission = match backend.prepare_submission(
            self.resources(),
            pending.call.data.request(),
            &inputs,
        ) {
            Ok(submission) => submission,
            Err(failure) => {
                if let Some(mut submission) = failure.retained {
                    if let Err(errno) =
                        backend.release_unpublished_submission(self.realm, &mut submission)
                    {
                        self.retained_submissions.push(submission);
                        let _ = self.client.owner_quarantine_job(job, false);
                        let _ = self.sync.owner_quarantine_outputs(outputs);
                        self.disconnect(errno);
                        self.finish(pending, Err(LOST), None);
                        return None;
                    }
                }
                if let Err(errno) = self.cancel_prepared(job, outputs) {
                    self.disconnect(errno);
                }
                if failure.errno == -16 && !self.lost {
                    return self.defer(pending, now);
                }
                self.finish(
                    pending,
                    Err(if self.lost {
                        LOST
                    } else {
                        valid_errno(failure.errno)
                    }),
                    None,
                );
                return None;
            }
        };
        let reply = Self::context(&mut pending);
        self.jobs.push(Work {
            job,
            fence,
            outputs: Some(outputs),
            submission,
            inputs,
            data: pending.call.data,
            bytes: pending.bytes,
            deadline: pending.deadline,
            reply: Some(reply),
            published: false,
            quarantined: false,
            deferred: pending.deferred,
        });
        None
    }
    fn cleanup_closed(&mut self, backend: &mut B) {
        if self.lost {
            return;
        }
        let ids: Vec<_> = if self.closed.is_empty() {
            Vec::new()
        } else {
            let start = self.closed_cursor % self.closed.len();
            let count = self.closed.len().min(MAX_CALLS);
            self.closed_cursor = (start + count) % self.closed.len();
            (0..count)
                .map(|n| self.closed[(start + n) % self.closed.len()].0)
                .collect()
        };
        for id in ids {
            let plans = (|| {
                let mut plans = Vec::new();
                for (vm, bindings) in self.client.owner_vm_bindings() {
                    let count = bindings.iter().filter(|binding| binding.bo == id).count();
                    if count == 0 {
                        continue;
                    }
                    let mut unbinds = Vec::new();
                    unbinds.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
                    unbinds.extend(bindings.iter().filter(|binding| binding.bo == id).map(
                        |binding| Bind {
                            flags: 1,
                            bo: 0,
                            offset: 0,
                            bytes: binding.bytes,
                            address: binding.address,
                        },
                    ));
                    plans.try_reserve(1).map_err(|_| NO_MEMORY)?;
                    plans.push((vm, unbinds));
                }
                Ok::<_, Errno>(plans)
            })();
            let plans = match plans {
                Ok(plans) => plans,
                Err(errno) => {
                    self.disconnect(errno);
                    return;
                }
            };
            for (vm, unbinds) in plans {
                match self.client.prepare_bind(vm, &unbinds) {
                    Ok(ticket) => {
                        if let Err(errno) = self.mutate(backend, ticket) {
                            self.disconnect(errno);
                            return;
                        }
                    }
                    Err(lifetime::Error::Busy) => {}
                    Err(error) => {
                        self.disconnect(life_error(error));
                        return;
                    }
                }
            }
        }
        let _ = self.sweep_closed(backend, None);
    }
    fn drive_jobs(&mut self, backend: &mut B, now: u64) {
        let mut index = 0;
        while index < self.jobs.len() {
            if self.jobs[index].quarantined {
                index += 1;
                continue;
            }
            if !self.jobs[index].published {
                if self.lost {
                    if let Some(reply) = self.jobs[index].reply.take() {
                        self.answer(reply, Err(LOST), None);
                    }
                    index += 1;
                    continue;
                }
                let dependencies_ready = self.jobs[index].inputs.iter().all(Snapshot::is_signaled);
                if !dependencies_ready
                    || self.jobs[index].deferred && now >= self.jobs[index].deadline
                {
                    if now < self.jobs[index].deadline {
                        self.jobs[index].deferred = true;
                        index += 1;
                        continue;
                    }
                    if let Err(errno) = backend.release_unpublished_submission(
                        self.realm,
                        &mut self.jobs[index].submission,
                    ) {
                        self.quarantine_job(index, errno, false);
                        index += 1;
                        continue;
                    }
                    let mut work = self.jobs.swap_remove(index);
                    if let Err(errno) = self.cancel_prepared(work.job, work.outputs.take().unwrap())
                    {
                        self.disconnect(errno);
                    }
                    self.release_bytes(work.bytes);
                    self.answer(
                        work.reply.take().unwrap(),
                        Err(if self.lost { LOST } else { TIMED_OUT }),
                        None,
                    );
                    continue;
                }
                match backend.publish_submission(self.realm, &mut self.jobs[index].submission) {
                    Decision::Committed => {
                        self.jobs[index].published = true;
                        let outputs = self.jobs[index].outputs.take().unwrap();
                        let committed = self
                            .sync
                            .owner_commit_outputs(outputs)
                            .map_err(|error| error.errno())
                            .and_then(|_| {
                                self.client
                                    .owner_mark_submitted(self.jobs[index].job)
                                    .map_err(life_error)
                            });
                        if let Err(errno) = committed {
                            self.quarantine_job(index, errno, false);
                            index += 1;
                            continue;
                        }
                        let reply = self.jobs[index].reply.take().unwrap();
                        self.answer(reply, Ok(Reply::Empty), None);
                    }
                    Decision::RejectedUnpublished(errno) => {
                        if let Err(error) = backend.release_unpublished_submission(
                            self.realm,
                            &mut self.jobs[index].submission,
                        ) {
                            self.quarantine_job(index, error, false);
                            index += 1;
                            continue;
                        }
                        let mut work = self.jobs.swap_remove(index);
                        if let Err(error) =
                            self.cancel_prepared(work.job, work.outputs.take().unwrap())
                        {
                            self.disconnect(error);
                        }
                        if errno == -16 && !self.lost && now < work.deadline {
                            let reply = work.reply.take().unwrap();
                            self.pending.push_back(Pending {
                                call: Call {
                                    data: work.data,
                                    endpoint: reply.endpoint,
                                },
                                token: reply.token,
                                bytes: work.bytes,
                                deadline: work.deadline,
                                wait: None,
                                deferred: true,
                            });
                        } else {
                            self.release_bytes(work.bytes);
                            self.answer(
                                work.reply.take().unwrap(),
                                Err(if self.lost {
                                    LOST
                                } else if errno == -16 {
                                    TIMED_OUT
                                } else {
                                    valid_errno(errno)
                                }),
                                None,
                            );
                        }
                        continue;
                    }
                    Decision::Unknown(errno) => {
                        self.quarantine_job(index, errno, false);
                        index += 1;
                        continue;
                    }
                }
            }
            match backend.poll_submission(self.realm, &mut self.jobs[index].submission) {
                Completion::Pending => index += 1,
                Completion::Verified(proof) => {
                    if let Err(errno) = backend.retire_completed_submission(
                        self.realm,
                        &mut self.jobs[index].submission,
                        proof,
                    ) {
                        self.quarantine_job(index, errno, false);
                        index += 1;
                        continue;
                    }
                    let completed = self
                        .sync
                        .owner_complete_after_verified_completion(&self.jobs[index].fence)
                        .map_err(|error| error.errno())
                        .and_then(|_| {
                            self.client
                                .owner_retire_success(self.jobs[index].job)
                                .map_err(life_error)
                        });
                    if let Err(errno) = completed {
                        self.quarantine_job(index, errno, false);
                        index += 1;
                        continue;
                    }
                    let work = self.jobs.swap_remove(index);
                    self.release_bytes(work.bytes);
                }
                Completion::Fault(errno) => {
                    self.quarantine_job(index, errno, true);
                    index += 1;
                }
                Completion::Unknown(errno) => {
                    self.quarantine_job(index, errno, false);
                    index += 1;
                }
            }
        }
    }
    fn quarantine_job(&mut self, index: usize, errno: Errno, fault: bool) {
        self.jobs[index].quarantined = true;
        let _ = self
            .client
            .owner_quarantine_job(self.jobs[index].job, fault);
        if let Some(outputs) = self.jobs[index].outputs {
            let _ = self.sync.owner_quarantine_outputs(outputs);
        }
        self.disconnect(errno);
        if let Some(reply) = self.jobs[index].reply.take() {
            self.answer(reply, Err(LOST), None);
        }
    }
    /// Bounded nonblocking progress. The caller keeps receiving and dispatching
    /// signals while waits, VM drains or dependency fences remain pending.
    pub fn poll(&mut self, backend: &mut B, now: u64) {
        self.drive_jobs(backend, now);
        self.cleanup_closed(backend);
        let count = self.pending.len();
        for _ in 0..count {
            let pending = self.pending.pop_front().unwrap();
            if let Some(pending) = self.dispatch(backend, pending, now) {
                self.pending.push_back(pending);
            }
        }
        self.drive_jobs(backend, now);
        self.cleanup_closed(backend);
    }
    /// Real supervisor-only recovery path. No packet supplies this proof and
    /// no normal connection/reply close calls it. Failure retains retry state.
    pub fn owner_release_after_quiescence(&mut self, backend: &mut B) -> Result<(), Errno> {
        if !self.leased {
            return Ok(());
        }
        self.disconnect(-5);
        backend
            .verify_connection_quiescence(self.realm)
            .map_err(valid_errno)?;
        while let Some(work) = self.jobs.last_mut() {
            backend
                .release_quiescent_submission(self.realm, &mut work.submission)
                .map_err(valid_errno)?;
            self.jobs.pop();
        }
        while let Some(submission) = self.retained_submissions.last_mut() {
            backend
                .release_quiescent_submission(self.realm, submission)
                .map_err(valid_errno)?;
            self.retained_submissions.pop();
        }
        while let Some(mutation) = self.retained_mutations.last_mut() {
            backend
                .release_quiescent_mutation(self.realm, mutation)
                .map_err(valid_errno)?;
            self.retained_mutations.pop();
        }
        for lease in self.client.owner_release_after_quiescence() {
            if let Lease::Hardware(resource) = lease.as_ref() {
                self.retained_resources.push(resource.clone());
            }
        }
        while let Some(resource) = self.retained_resources.last() {
            backend
                .release_quiescent_resource(self.realm, resource)
                .map_err(valid_errno)?;
            self.retained_resources.pop();
        }
        self.sync.owner_release_after_quiescence();
        for pending in &self.pending {
            if let Some(wait) = pending.wait {
                let _ = self.sync.abandon_wait(wait);
            }
        }
        self.pending.clear();
        self.ready.clear();
        self.active.clear();
        self.closed.clear();
        self.release_bytes(self.bytes);
        self.admission.clients.fetch_sub(1, Ordering::AcqRel);
        self.leased = false;
        Ok(())
    }
}
