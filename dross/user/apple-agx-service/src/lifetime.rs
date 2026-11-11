//! Per-connection object names, immutable submission snapshots and custody.
//! Every `owner_*` publication/commit is called by the trusted owner only after
//! the corresponding real backend operation. None executes hardware, resolves
//! timeline fences, signals completion, or manufactures an operational reply.
//! `R` is an owner-side resource lease. Its destructor must not reclaim hardware
//! backing: explicit proven-quiescent reclamation remains the owner's duty.
use crate::wire::{self, Bind, GRANULE, Point, Request};
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};

pub const MAX_OBJECTS: usize = 4096;
pub const MAX_JOBS: usize = 64;
pub const MAX_PENDING_BYTES: usize = 16 << 20;
static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Handle,
    Busy,
    Lost,
    Budget,
    NoMemory,
    Foreign,
    Stale,
    WrongState,
}
type Result<T> = core::result::Result<T, Error>;
/// Publication failure returns the real backend lease for explicit rollback.
pub struct PublishError<R> {
    pub error: Error,
    pub resource: R,
}
impl<R> core::fmt::Debug for PublishError<R> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PublishError")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}
type Published<R> = core::result::Result<Id, PublishError<R>>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Id(u32);
impl Id {
    pub fn raw(self) -> u32 {
        self.0
    }
    pub fn from_raw(raw: u32) -> Self {
        Self(raw)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    client: u64,
    sequence: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    client: u64,
    sequence: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    Prepared,
    Running,
    Unknown,
    Faulted,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub vm_start: u64,
    pub vm_end: u64,
    pub kernel_min_bytes: u64,
    pub allocation_budget: u64,
    pub max_commands: u32,
    pub max_attachments: u32,
}
impl Limits {
    fn validate(self) -> Result<()> {
        if self.vm_start >= self.vm_end
            || (self.vm_start | self.vm_end | self.kernel_min_bytes) % GRANULE != 0
            || self.kernel_min_bytes == 0
            || self.kernel_min_bytes > self.vm_end - self.vm_start
            || self.allocation_budget < GRANULE
            || self.max_commands == 0
            || self.max_commands as usize > wire::MAX_COMMANDS
            || self.max_attachments as usize > wire::MAX_ATTACHMENTS
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub bo: Id,
    pub address: u64,
    pub bytes: u64,
    pub offset: u64,
    pub flags: u32,
}
struct Vm {
    kernel_start: u64,
    kernel_end: u64,
    bindings: Vec<Mapping>,
    mutation: Option<u64>,
}
enum Kind {
    Vm(Vm),
    Bo { size: u64, private_vm: Option<Id> },
    Queue { vm: Id },
    Timestamp { bo: Id, offset: u64, bytes: u64 },
    Sync { revision: u64 },
}
struct Object<R> {
    resource: Arc<R>,
    open: bool,
    kind: Kind,
}
enum Mutation {
    Bind { vm: Id, bindings: Vec<Mapping> },
    DestroyVm { vm: Id },
    DestroyQueue { queue: Id },
    UnbindObject { object: Id },
}
pub enum MutationView<'a> {
    Bind { vm: Id, bindings: &'a [Mapping] },
    DestroyVm { vm: Id },
    DestroyQueue { queue: Id },
    UnbindObject { object: Id },
}
struct PendingMutation<R> {
    mutation: Mutation,
    _leases: Vec<Arc<R>>,
}
/// The backend resolved this exact point/version. Resetting or destroying the
/// public name does not release the captured payload lease.
pub struct SyncSnapshot<R> {
    client: u64,
    pub point: Point,
    pub revision: u64,
    _object: Arc<R>,
    payload: Arc<R>,
}
impl<R> Clone for SyncSnapshot<R> {
    fn clone(&self) -> Self {
        Self {
            client: self.client,
            point: self.point,
            revision: self.revision,
            _object: self._object.clone(),
            payload: self.payload.clone(),
        }
    }
}
impl<R> SyncSnapshot<R> {
    pub fn payload(&self) -> &R {
        &self.payload
    }
}
struct JobRecord<R> {
    vm: Id,
    queue: Id,
    state: JobState,
    _leases: Vec<Arc<R>>,
    _syncs: Vec<SyncSnapshot<R>>,
    commands: Vec<u8>,
    bos: Vec<Id>,
    objects: Vec<Id>,
    charged_bytes: usize,
}

pub struct Client<R> {
    epoch: u64,
    limits: Limits,
    next_id: u32,
    next_sequence: u64,
    lost: bool,
    allocated: u64,
    objects: BTreeMap<u32, Object<R>>,
    mutations: BTreeMap<u64, PendingMutation<R>>,
    jobs: BTreeMap<u64, JobRecord<R>>,
    pending_bytes: usize,
}
impl<R> Client<R> {
    pub fn new(limits: Limits) -> Result<Self> {
        limits.validate()?;
        let epoch = NEXT_CLIENT
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .map_err(|_| Error::Budget)?;
        Ok(Self {
            epoch,
            limits,
            next_id: 0,
            next_sequence: 0,
            lost: false,
            allocated: 0,
            objects: BTreeMap::new(),
            mutations: BTreeMap::new(),
            jobs: BTreeMap::new(),
            pending_bytes: 0,
        })
    }
    pub fn is_lost(&self) -> bool {
        self.lost
    }
    pub fn allocation_bytes(&self) -> u64 {
        self.allocated
    }
    pub fn active_jobs(&self) -> usize {
        self.jobs.len()
    }
    pub fn pending_bytes(&self) -> usize {
        self.pending_bytes
    }
    fn live(&self) -> Result<()> {
        if self.lost { Err(Error::Lost) } else { Ok(()) }
    }
    fn sequence(&mut self) -> Result<u64> {
        self.next_sequence = self.next_sequence.checked_add(1).ok_or(Error::Budget)?;
        Ok(self.next_sequence)
    }
    fn publish(&mut self, kind: Kind, resource: R) -> Published<R> {
        if self.lost {
            return Err(PublishError {
                error: Error::Lost,
                resource,
            });
        }
        if self.objects.len() >= MAX_OBJECTS {
            return Err(PublishError {
                error: Error::Budget,
                resource,
            });
        }
        let Some(next) = self.next_id.checked_add(1) else {
            return Err(PublishError {
                error: Error::Budget,
                resource,
            });
        };
        self.next_id = next;
        let id = Id(self.next_id);
        self.objects.insert(
            id.0,
            Object {
                resource: Arc::new(resource),
                open: true,
                kind,
            },
        );
        Ok(id)
    }
    fn object(&self, id: Id) -> Result<&Object<R>> {
        self.objects
            .get(&id.0)
            .filter(|o| o.open)
            .ok_or(Error::Handle)
    }
    fn vm(&self, id: Id) -> Result<&Vm> {
        match &self.object(id)?.kind {
            Kind::Vm(vm) => Ok(vm),
            _ => Err(Error::Handle),
        }
    }
    fn idle_vm(&self, id: Id) -> Result<&Vm> {
        let vm = self.vm(id)?;
        if vm.mutation.is_some() || self.jobs.values().any(|j| j.vm == id) {
            return Err(Error::Busy);
        }
        Ok(vm)
    }
    pub fn bindings(&self, vm: Id) -> Result<&[Mapping]> {
        Ok(&self.vm(vm)?.bindings)
    }
    /// Authoritative open queue-to-VM relation in this client namespace.
    pub fn queue_vm(&self, queue: Id) -> Result<Id> {
        match self.object(queue)?.kind {
            Kind::Queue { vm } => Ok(vm),
            _ => Err(Error::Handle),
        }
    }
    /// Owner-only read view for deferred closed-BO unbind. It grants no public
    /// mapping query or mutation and never includes another client's records.
    pub fn owner_vm_bindings(&self) -> impl Iterator<Item = (Id, &[Mapping])> {
        self.objects
            .iter()
            .filter_map(|(&id, object)| match &object.kind {
                Kind::Vm(vm) if object.open => Some((Id(id), vm.bindings.as_slice())),
                _ => None,
            })
    }
    /// Owner-only retained lease lookup. Public-name validation still goes
    /// through the typed prepare/query methods; no wire request exposes `R`.
    pub fn owner_resource(&self, id: Id) -> Result<&R> {
        self.objects
            .get(&id.0)
            .map(|o| o.resource.as_ref())
            .ok_or(Error::Handle)
    }
    pub fn owner_publish_vm(
        &mut self,
        kernel_start: u64,
        kernel_end: u64,
        resource: R,
    ) -> Published<R> {
        if (kernel_start | kernel_end) % GRANULE != 0
            || kernel_start < self.limits.vm_start
            || kernel_end > self.limits.vm_end
            || kernel_start >= kernel_end
            || kernel_end - kernel_start < self.limits.kernel_min_bytes
        {
            return Err(PublishError {
                error: Error::Invalid,
                resource,
            });
        }
        self.publish(
            Kind::Vm(Vm {
                kernel_start,
                kernel_end,
                bindings: Vec::new(),
                mutation: None,
            }),
            resource,
        )
    }
    /// Real BO allocation has already succeeded; size is the entire private-granule grant.
    pub fn owner_publish_bo(
        &mut self,
        requested_size: u64,
        flags: u32,
        vm: Option<Id>,
        resource: R,
    ) -> Published<R> {
        let size = match rounded_bo_size(requested_size) {
            Ok(size) => size,
            Err(error) => return Err(PublishError { error, resource }),
        };
        if flags & !3 != 0 || vm.is_some() != (flags & 2 != 0) {
            return Err(PublishError {
                error: Error::Invalid,
                resource,
            });
        }
        if let Some(vm) = vm {
            match self.vm(vm) {
                Ok(v) if v.mutation.is_none() => {}
                Ok(_) => {
                    return Err(PublishError {
                        error: Error::Busy,
                        resource,
                    });
                }
                Err(error) => return Err(PublishError { error, resource }),
            }
        }
        let Some(total) = self
            .allocated
            .checked_add(size)
            .filter(|&n| n <= self.limits.allocation_budget)
        else {
            return Err(PublishError {
                error: Error::Budget,
                resource,
            });
        };
        let id = self.publish(
            Kind::Bo {
                size,
                private_vm: vm,
            },
            resource,
        )?;
        self.allocated = total;
        Ok(id)
    }
    pub fn bo_size(&self, bo: Id) -> Result<u64> {
        match self.object(bo)?.kind {
            Kind::Bo { size, .. } => Ok(size),
            _ => Err(Error::Handle),
        }
    }
    pub fn owner_publish_queue(
        &mut self,
        vm: Id,
        priority: u32,
        usc_base: u64,
        resource: R,
    ) -> Published<R> {
        let v = match self.vm(vm) {
            Ok(v) => v,
            Err(error) => return Err(PublishError { error, resource }),
        };
        if v.mutation.is_some() {
            return Err(PublishError {
                error: Error::Busy,
                resource,
            });
        }
        let Some(end) = usc_base.checked_add(1 << 32) else {
            return Err(PublishError {
                error: Error::Invalid,
                resource,
            });
        };
        if priority > 1
            || usc_base % GRANULE != 0
            || usc_base < self.limits.vm_start
            || end > self.limits.vm_end
            || overlaps(usc_base, end, v.kernel_start, v.kernel_end)
        {
            return Err(PublishError {
                error: Error::Invalid,
                resource,
            });
        }
        self.publish(Kind::Queue { vm }, resource)
    }
    pub fn owner_publish_timestamp(
        &mut self,
        bo: Id,
        offset: u64,
        bytes: u64,
        resource: R,
    ) -> Published<R> {
        if !self.jobs.is_empty() || !self.mutations.is_empty() {
            return Err(PublishError {
                error: Error::Busy,
                resource,
            });
        }
        let size = match self.bo_size(bo) {
            Ok(size) => size,
            Err(error) => return Err(PublishError { error, resource }),
        };
        if bytes == 0
            || offset % 8 != 0
            || bytes % 8 != 0
            || offset.checked_add(bytes).is_none_or(|end| end > size)
        {
            return Err(PublishError {
                error: Error::Invalid,
                resource,
            });
        }
        self.publish(Kind::Timestamp { bo, offset, bytes }, resource)
    }
    pub fn timestamp_range(&self, id: Id) -> Result<(Id, u64, u64)> {
        match self.object(id)?.kind {
            Kind::Timestamp { bo, offset, bytes } => Ok((bo, offset, bytes)),
            _ => Err(Error::Handle),
        }
    }
    pub fn owner_publish_sync(&mut self, resource: R) -> Published<R> {
        self.publish(Kind::Sync { revision: 0 }, resource)
    }
    /// Snapshot resolution (binary/chain/timeline point) belongs to the real sync backend.
    pub fn owner_capture_sync_payload(&self, point: Point, payload: R) -> Result<SyncSnapshot<R>> {
        let o = self.object(Id(point.handle))?;
        let Kind::Sync { revision } = o.kind else {
            return Err(Error::Handle);
        };
        Ok(SyncSnapshot {
            client: self.epoch,
            point,
            revision,
            _object: o.resource.clone(),
            payload: Arc::new(payload),
        })
    }
    /// After a real reset/signal/transfer changed a visible syncobj payload.
    /// This never changes private job state or permits hardware retirement.
    pub fn owner_note_sync_replaced(&mut self, sync: Id) -> Result<()> {
        self.live()?;
        let o = self
            .objects
            .get_mut(&sync.0)
            .filter(|o| o.open)
            .ok_or(Error::Handle)?;
        let Kind::Sync { revision } = &mut o.kind else {
            return Err(Error::Handle);
        };
        *revision = revision.checked_add(1).ok_or(Error::Budget)?;
        Ok(())
    }
    pub fn owner_capture_transfer(
        &self,
        source: Point,
        destination: Point,
        payload: R,
    ) -> Result<SyncSnapshot<R>> {
        self.live()?;
        if !matches!(self.object(Id(destination.handle))?.kind, Kind::Sync { .. }) {
            return Err(Error::Handle);
        }
        self.owner_capture_sync_payload(source, payload)
    }
    /// Closes a sync name; captured payloads/jobs retain their independent leases.
    pub fn close_sync(&mut self, sync: Id) -> Result<()> {
        self.live()?;
        if !matches!(self.object(sync)?.kind, Kind::Sync { .. }) {
            return Err(Error::Handle);
        }
        self.objects.remove(&sync.0);
        Ok(())
    }
    /// GEM_CLOSE removes only the public name. Any required UAT unbind is a
    /// separate ticketed backend mutation, blocked while the VM owns work.
    pub fn close_bo(&mut self, bo: Id) -> Result<()> {
        self.live()?;
        self.bo_size(bo)?;
        self.objects.get_mut(&bo.0).unwrap().open = false;
        Ok(())
    }
    pub fn prepare_queue_destroy(&mut self, queue: Id) -> Result<Ticket> {
        self.live()?;
        if !matches!(self.object(queue)?.kind, Kind::Queue { .. }) {
            return Err(Error::Handle);
        }
        if self.jobs.values().any(|j| j.queue == queue)
            || self
                .mutations
                .values()
                .any(|p| matches!(p.mutation,Mutation::DestroyQueue{queue:q}if q==queue))
        {
            return Err(Error::Busy);
        }
        self.reserve_mutation(Mutation::DestroyQueue { queue }, None, Vec::new())
    }
    pub fn prepare_bind(&mut self, vm: Id, binds: &[Bind]) -> Result<Ticket> {
        self.live()?;
        let v = self.idle_vm(vm)?;
        if binds.len() > wire::MAX_ARRAY {
            return Err(Error::Budget);
        }
        let mut next = v.bindings.clone();
        for b in binds {
            let end = b.address.checked_add(b.bytes).ok_or(Error::Invalid)?;
            if b.bytes == 0
                || (b.address | b.offset | b.bytes) % GRANULE != 0
                || b.flags & !15 != 0
                || b.address < self.limits.vm_start
                || end > self.limits.vm_end
                || overlaps(b.address, end, v.kernel_start, v.kernel_end)
            {
                return Err(Error::Invalid);
            }
            let unbind = b.flags & 1 != 0;
            if unbind {
                if b.flags != 1 || b.bo != 0 || b.offset != 0 {
                    return Err(Error::Invalid);
                }
            } else {
                if b.flags & 6 == 0 {
                    return Err(Error::Invalid);
                }
                let bo = self.object(Id(b.bo))?;
                let Kind::Bo { size, private_vm } = bo.kind else {
                    return Err(Error::Handle);
                };
                if private_vm.is_some_and(|other| other != vm) {
                    return Err(Error::Foreign);
                }
                let span = if b.flags & 8 != 0 { GRANULE } else { b.bytes };
                if b.offset.checked_add(span).is_none_or(|end| end > size) {
                    return Err(Error::Invalid);
                }
            }
            next = remove_range(next, b.address, end)?;
            if !unbind {
                next.push(Mapping {
                    bo: Id(b.bo),
                    address: b.address,
                    bytes: b.bytes,
                    offset: b.offset,
                    flags: b.flags,
                })
            }
            if next.len() > wire::MAX_ARRAY {
                return Err(Error::Budget);
            }
        }
        next.sort_by_key(|b| b.address);
        let other_bindings: usize = self
            .objects
            .iter()
            .filter_map(|(&id, o)| {
                if id == vm.0 {
                    None
                } else {
                    match &o.kind {
                        Kind::Vm(v) => {
                            // An independently prepared VM can grow before
                            // either backend commits. Reserve its larger old
                            // or proposed set so commit ordering cannot exceed
                            // the client's total mapping bound.
                            let proposed = v
                                .mutation
                                .and_then(|sequence| self.mutations.get(&sequence))
                                .and_then(|pending| match &pending.mutation {
                                    Mutation::Bind { bindings, .. } => Some(bindings.len()),
                                    _ => None,
                                })
                                .unwrap_or(0);
                            Some(v.bindings.len().max(proposed))
                        }
                        _ => None,
                    }
                }
            })
            .sum();
        if other_bindings
            .checked_add(next.len())
            .is_none_or(|n| n > wire::MAX_ARRAY)
        {
            return Err(Error::Budget);
        }
        let mut leases = Vec::new();
        for b in &next {
            leases.push(
                self.objects
                    .get(&b.bo.0)
                    .ok_or(Error::Handle)?
                    .resource
                    .clone(),
            );
        }
        self.reserve_mutation(Mutation::Bind { vm, bindings: next }, Some(vm), leases)
    }
    pub fn prepare_vm_destroy(&mut self, vm: Id) -> Result<Ticket> {
        self.live()?;
        self.idle_vm(vm)?;
        if self
            .objects
            .values()
            .any(|o| matches!(o.kind,Kind::Queue{vm:other}if other==vm))
        {
            return Err(Error::Busy);
        }
        self.reserve_mutation(Mutation::DestroyVm { vm }, Some(vm), Vec::new())
    }
    pub fn prepare_object_unbind(&mut self, object: Id) -> Result<Ticket> {
        self.live()?;
        self.timestamp_range(object)?;
        if self.jobs.values().any(|j| j.objects.contains(&object))
            || self
                .mutations
                .values()
                .any(|p| matches!(p.mutation, Mutation::UnbindObject { .. }))
        {
            return Err(Error::Busy);
        }
        self.reserve_mutation(Mutation::UnbindObject { object }, None, Vec::new())
    }
    fn reserve_mutation(
        &mut self,
        mutation: Mutation,
        vm: Option<Id>,
        leases: Vec<Arc<R>>,
    ) -> Result<Ticket> {
        let sequence = self.sequence()?;
        if let Some(vm) = vm {
            let Kind::Vm(v) = &mut self.objects.get_mut(&vm.0).ok_or(Error::Handle)?.kind else {
                return Err(Error::Handle);
            };
            v.mutation = Some(sequence);
        }
        self.mutations.insert(
            sequence,
            PendingMutation {
                mutation,
                _leases: leases,
            },
        );
        Ok(Ticket {
            client: self.epoch,
            sequence,
        })
    }
    fn ticket(&self, t: Ticket) -> Result<&PendingMutation<R>> {
        if t.client != self.epoch {
            return Err(Error::Foreign);
        }
        self.mutations.get(&t.sequence).ok_or(Error::Stale)
    }
    pub fn owner_mutation_view(&self, t: Ticket) -> Result<MutationView<'_>> {
        Ok(match &self.ticket(t)?.mutation {
            Mutation::Bind { vm, bindings } => MutationView::Bind { vm: *vm, bindings },
            Mutation::DestroyVm { vm } => MutationView::DestroyVm { vm: *vm },
            Mutation::DestroyQueue { queue } => MutationView::DestroyQueue { queue: *queue },
            Mutation::UnbindObject { object } => MutationView::UnbindObject { object: *object },
        })
    }
    /// Only after the owner actually applied and invalidated the requested UAT/special mapping mutation.
    pub fn owner_commit_mutation(&mut self, t: Ticket) -> Result<Option<Arc<R>>> {
        self.live()?;
        self.ticket(t)?;
        let pending = self.mutations.remove(&t.sequence).unwrap();
        match pending.mutation {
            Mutation::Bind { vm, bindings } => {
                let Kind::Vm(v) = &mut self.objects.get_mut(&vm.0).ok_or(Error::Handle)?.kind
                else {
                    return Err(Error::Handle);
                };
                if v.mutation != Some(t.sequence) {
                    return Err(Error::Stale);
                }
                v.bindings = bindings;
                v.mutation = None;
                Ok(None)
            }
            Mutation::DestroyVm { vm } => Ok(Some(
                self.objects.remove(&vm.0).ok_or(Error::Handle)?.resource,
            )),
            Mutation::DestroyQueue { queue } => Ok(Some(
                self.objects.remove(&queue.0).ok_or(Error::Handle)?.resource,
            )),
            Mutation::UnbindObject { object } => Ok(Some(
                self.objects
                    .remove(&object.0)
                    .ok_or(Error::Handle)?
                    .resource,
            )),
        }
    }
    /// Only before any hardware publication. Uncertain publication must quarantine instead.
    pub fn owner_cancel_unpublished_mutation(&mut self, t: Ticket) -> Result<()> {
        self.live()?;
        self.ticket(t)?;
        let pending = self.mutations.remove(&t.sequence).unwrap();
        match pending.mutation {
            Mutation::Bind { vm, .. } | Mutation::DestroyVm { vm } => {
                let Kind::Vm(v) = &mut self.objects.get_mut(&vm.0).ok_or(Error::Handle)?.kind
                else {
                    return Err(Error::Handle);
                };
                if v.mutation != Some(t.sequence) {
                    return Err(Error::Stale);
                }
                v.mutation = None;
            }
            Mutation::DestroyQueue { .. } | Mutation::UnbindObject { .. } => {}
        }
        Ok(())
    }
    pub fn owner_quarantine_mutation(&mut self, t: Ticket) -> Result<()> {
        self.ticket(t)?;
        self.lost = true;
        Ok(())
    }
    /// Captures the entire reachable mapping set, not the optional attachment hints.
    /// Reserves VM ownership before the backend can publish anything; a prepare is not submit success.
    pub fn prepare_submit(
        &mut self,
        request: &Request,
        snapshots: Vec<SyncSnapshot<R>>,
    ) -> Result<Job> {
        self.live()?;
        let Request::Submit {
            queue,
            in_sync_count,
            syncs,
            commands,
        } = request
        else {
            return Err(Error::Invalid);
        };
        let queue = Id(*queue);
        let Kind::Queue { vm } = self.object(queue)?.kind else {
            return Err(Error::Handle);
        };
        let v = self.vm(vm)?;
        if v.mutation.is_some()
            || self.mutations.values().any(|p| {
                matches!(p.mutation, Mutation::UnbindObject { .. })
                    || matches!(p.mutation,Mutation::DestroyQueue{queue:q}if q==queue)
            })
        {
            return Err(Error::Busy);
        }
        if v.bindings
            .iter()
            .any(|b| self.objects.get(&b.bo.0).is_none_or(|o| !o.open))
        {
            return Err(Error::Busy);
        }
        let counts = wire::inspect_commands(commands).map_err(|_| Error::Invalid)?;
        if counts.render + counts.compute > self.limits.max_commands as usize
            || counts.max_attachment_list > self.limits.max_attachments as usize
            || *in_sync_count as usize > syncs.len()
            || syncs.len() > wire::MAX_ARRAY
        {
            return Err(Error::Invalid);
        }
        let timestamp_count = self
            .objects
            .values()
            .filter(|o| matches!(o.kind, Kind::Timestamp { .. }))
            .count();
        // Conservative allowance includes doubled Vec capacity for all captured
        // leases/names, not just the command bytes. R itself remains owner-held.
        let metadata = (syncs.len() * core::mem::size_of::<SyncSnapshot<R>>()
            + (2 + v.bindings.len() + timestamp_count * 2) * core::mem::size_of::<Arc<R>>()
            + (v.bindings.len() + timestamp_count * 2) * core::mem::size_of::<Id>()
            + core::mem::size_of::<JobRecord<R>>())
            * 2;
        let charged_bytes = commands.len().checked_add(metadata).ok_or(Error::Budget)?;
        if self.jobs.len() >= MAX_JOBS
            || self
                .pending_bytes
                .checked_add(charged_bytes)
                .is_none_or(|n| n > MAX_PENDING_BYTES)
        {
            return Err(Error::Budget);
        }
        if syncs.len() != snapshots.len() {
            return Err(Error::Invalid);
        }
        for (s, p) in syncs.iter().zip(&snapshots) {
            if p.client != self.epoch {
                return Err(Error::Foreign);
            }
            if s.point != p.point || !s.timeline && s.point.value != 0 {
                return Err(Error::Invalid);
            }
            if !matches!(self.object(Id(s.point.handle))?.kind, Kind::Sync { .. }) {
                return Err(Error::Handle);
            }
        }
        let mut bos = Vec::new();
        let mut objects = Vec::new();
        let mut leases = Vec::new();
        leases.push(self.objects.get(&vm.0).unwrap().resource.clone());
        leases.push(self.objects.get(&queue.0).unwrap().resource.clone());
        for b in &v.bindings {
            if !bos.contains(&b.bo) {
                bos.push(b.bo);
                leases.push(
                    self.objects
                        .get(&b.bo.0)
                        .ok_or(Error::Handle)?
                        .resource
                        .clone(),
                );
            }
        }
        for (&id, o) in &self.objects {
            if let Kind::Timestamp { bo, .. } = o.kind {
                objects.push(Id(id));
                leases.push(o.resource.clone());
                if !bos.contains(&bo) {
                    bos.push(bo);
                    leases.push(
                        self.objects
                            .get(&bo.0)
                            .ok_or(Error::Handle)?
                            .resource
                            .clone(),
                    );
                }
            }
        }
        let sequence = self.sequence()?;
        let mut copy = Vec::new();
        copy.try_reserve_exact(commands.len())
            .map_err(|_| Error::NoMemory)?;
        copy.extend_from_slice(commands);
        self.pending_bytes += charged_bytes;
        self.jobs.insert(
            sequence,
            JobRecord {
                vm,
                queue,
                state: JobState::Prepared,
                _leases: leases,
                _syncs: snapshots,
                commands: copy,
                bos,
                objects,
                charged_bytes,
            },
        );
        Ok(Job {
            client: self.epoch,
            sequence,
        })
    }
    fn job(&self, job: Job) -> Result<&JobRecord<R>> {
        if job.client != self.epoch {
            return Err(Error::Foreign);
        }
        self.jobs.get(&job.sequence).ok_or(Error::Stale)
    }
    pub fn job_state(&self, job: Job) -> Result<JobState> {
        Ok(self.job(job)?.state)
    }
    pub fn job_bo_count(&self, job: Job) -> Result<usize> {
        Ok(self.job(job)?.bos.len())
    }
    pub fn job_commands(&self, job: Job) -> Result<&[u8]> {
        Ok(&self.job(job)?.commands)
    }
    pub fn owner_mark_submitted(&mut self, job: Job) -> Result<()> {
        self.live()?;
        if self.job(job)?.state != JobState::Prepared {
            return Err(Error::WrongState);
        }
        self.jobs.get_mut(&job.sequence).unwrap().state = JobState::Running;
        Ok(())
    }
    pub fn owner_reject_unpublished_submit(&mut self, job: Job) -> Result<()> {
        self.live()?;
        if self.job(job)?.state != JobState::Prepared {
            return Err(Error::WrongState);
        }
        self.remove_job(job);
        Ok(())
    }
    fn remove_job(&mut self, job: Job) {
        let record = self.jobs.remove(&job.sequence).unwrap();
        self.pending_bytes -= record.charged_bytes;
    }
    /// Real checked completion and hardware backing safety are owner obligations.
    /// No syncobj signal/transfer/reset, public packet, or descriptor close calls this.
    pub fn owner_retire_success(&mut self, job: Job) -> Result<()> {
        if self.job(job)?.state != JobState::Running {
            return Err(Error::WrongState);
        }
        self.remove_job(job);
        Ok(())
    }
    pub fn owner_quarantine_job(&mut self, job: Job, fault: bool) -> Result<()> {
        self.job(job)?;
        self.jobs.get_mut(&job.sequence).unwrap().state = if fault {
            JobState::Faulted
        } else {
            JobState::Unknown
        };
        self.lost = true;
        Ok(())
    }
    /// Channel loss quarantines the whole realm. Dropping an fd alias alone is not channel loss.
    pub fn disconnect(&mut self) {
        self.lost = true;
    }
    /// Trusted owner has stopped all writers, proved hardware quiescence/reset
    /// and removed this client's hardware mappings. Only now release quarantined leases.
    pub fn owner_release_after_quiescence(&mut self) -> Vec<Arc<R>> {
        self.lost = true;
        self.jobs.clear();
        self.mutations.clear();
        self.pending_bytes = 0;
        self.allocated = 0;
        core::mem::take(&mut self.objects)
            .into_values()
            .map(|o| o.resource)
            .collect()
    }
    /// Backend has completed any deferred unbind. Return closed, unreferenced BO
    /// leases to its explicit reclamation path; never reclaim through Drop.
    pub fn owner_take_closed_unreferenced_bos(&mut self) -> Vec<Arc<R>> {
        self.owner_take_closed_unreferenced_bos_up_to(usize::MAX)
    }
    fn bo_referenced(&self, id: Id) -> bool {
        self.objects.values().any(|o| match &o.kind {
            Kind::Vm(vm) => vm.bindings.iter().any(|b| b.bo == id),
            Kind::Timestamp { bo, .. } => *bo == id,
            _ => false,
        }) || self.jobs.values().any(|j| j.bos.contains(&id))
            || self.mutations.values().any(|p| match &p.mutation {
                Mutation::Bind { bindings, .. } => bindings.iter().any(|b| b.bo == id),
                _ => false,
            })
    }
    /// Remove only this exact proven-unreferenced closed BO. This also permits
    /// metadata rollback after its unpublished backend lease was released,
    /// without reclaiming unrelated closed BOs or returning a live public name.
    pub fn owner_take_closed_unreferenced_bo(&mut self, id: Id) -> Option<Arc<R>> {
        if self.lost
            || !self
                .objects
                .get(&id.0)
                .is_some_and(|o| !o.open && matches!(o.kind, Kind::Bo { .. }))
            || self.bo_referenced(id)
        {
            return None;
        }
        let object = self.objects.remove(&id.0).unwrap();
        if let Kind::Bo { size, .. } = object.kind {
            self.allocated -= size;
        }
        Some(object.resource)
    }
    /// A bounded owner turn must not remove more leases than its explicit
    /// release budget. Unselected records retain all lifetime accounting.
    pub fn owner_take_closed_unreferenced_bos_up_to(&mut self, limit: usize) -> Vec<Arc<R>> {
        if self.lost || limit == 0 {
            return Vec::new();
        }
        let ids: Vec<_> = self
            .objects
            .iter()
            .filter_map(|(&id, o)| matches!(o.kind, Kind::Bo { .. }).then_some((id, o)))
            .filter(|(id, o)| !o.open && !self.bo_referenced(Id(*id)))
            .map(|(id, _)| id)
            .take(limit)
            .collect();
        let mut out = Vec::new();
        for id in ids {
            let o = self.objects.remove(&id).unwrap();
            if let Kind::Bo { size, .. } = o.kind {
                self.allocated -= size;
            }
            out.push(o.resource);
        }
        out
    }
}
pub fn rounded_bo_size(size: u64) -> Result<u64> {
    if size == 0 {
        return Err(Error::Invalid);
    }
    size.checked_add(GRANULE - 1)
        .map(|n| n / GRANULE * GRANULE)
        .ok_or(Error::Invalid)
}
fn overlaps(a: u64, b: u64, c: u64, d: u64) -> bool {
    a < d && c < b
}
fn remove_range(old: Vec<Mapping>, start: u64, end: u64) -> Result<Vec<Mapping>> {
    let mut next = Vec::new();
    next.try_reserve(old.len().saturating_add(1))
        .map_err(|_| Error::NoMemory)?;
    for b in old {
        let stop = b.address.checked_add(b.bytes).ok_or(Error::Invalid)?;
        if !overlaps(start, end, b.address, stop) {
            next.push(b);
            continue;
        }
        if b.address < start {
            let mut left = b.clone();
            left.bytes = start - b.address;
            next.push(left)
        }
        if stop > end {
            let mut right = b;
            let removed = end - right.address;
            right.address = end;
            right.bytes = stop - end;
            if right.flags & 8 == 0 {
                right.offset = right.offset.checked_add(removed).ok_or(Error::Invalid)?;
            }
            next.push(right)
        }
    }
    Ok(next)
}
