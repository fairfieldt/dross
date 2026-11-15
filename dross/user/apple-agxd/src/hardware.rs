// SPDX-License-Identifier: GPL-2.0-or-later
//! Trusted native hardware owner. Public object admission remains exclusively
//! in service::Resources; the retained records below index actual owner custody,
//! never client-selected global IDs. Drop never unpins private DMA.
use crate::{
    bo,
    bootstrap::Graph,
    broker::diagnostics,
    execution,
    owner::Preflight,
    service,
    uat::{BackingId, TimestampAlias, Uat, VmId},
};
use alloc::{rc::Rc, vec::Vec};
use apple_agx::{identity::Identity, params};
use core::cell::RefCell;
use dross_abi::Error;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use service::{Backend, Errno, RealmId};

#[path = "hardware/create.rs"]
mod create;
#[path = "hardware/mutation.rs"]
mod mutation;
#[path = "hardware/quota.rs"]
mod quota;
#[path = "hardware/submission.rs"]
mod submission;

pub(crate) use mutation::Mutation;
pub(crate) use submission::Submission;
const MAX_RECORDS: usize = service::MAX_CONNECTIONS * apple_agx_service::lifetime::MAX_OBJECTS;

pub(crate) struct Resource {
    record: Rc<Record>,
}
struct Record {
    owner: u64,
    realm: RealmId,
    state: RefCell<State>,
    charge: RefCell<Option<quota::Charge>>,
}
struct Vm {
    id: VmId,
    published: bool,
    retired: bool,
    uncertain: bool,
}
struct Bo {
    raw: Option<bo::Buffer>,
    backing: Option<BackingId>,
    bytes: u64,
    private_vm: Option<VmId>,
    uncertain: bool,
}
struct Queue {
    queue: execution::QueueRef,
    materialized: bool,
    retired: bool,
}
struct Timestamp {
    backing: BackingId,
    offset: u64,
    bytes: u64,
    alias: Option<TimestampAlias>,
    logical_address: Option<u64>,
    retired: bool,
    uncertain: bool,
}
enum State {
    Vacant,
    Vm(Vm),
    Bo(Bo),
    Queue(Queue),
    Timestamp(Timestamp),
    Released,
}

/// Construct inside Probe::with_ready: the Probe owns live Graph/RTKit storage
/// for this borrow, and must retain the entire epoch on any uncertain failure.
pub(crate) struct Hardware<'a> {
    preflight: &'a Preflight,
    space: Rc<RefCell<Uat>>,
    engine: execution::Engine<'a>,
    dma: Handle,
    timestamp: Handle,
    parameters: params::Parameters,
    quota: quota::Quota,
    records: Vec<Rc<Record>>,
    changes: Vec<Rc<RefCell<mutation::Change>>>,
    submissions: Vec<Rc<RefCell<submission::JobState>>>,
    serial: Option<u64>,
    closes: Vec<mutation::Close>,
    next: u64,
    generation: u32,
    failed: Option<Error>,
    /// Realms whose job a GPU fault ended; the service loses each (owner_service).
    faulted: Vec<RealmId>,
    timings: diagnostics::Observer,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Diagnostics {
    pub owned_bytes: u64,
    pub table_pages: usize,
    pub ledger: crate::uat::LedgerCounts,
    pub records: usize,
    pub submissions: usize,
    pub changes: usize,
    pub reserved_client_bytes: u64,
    pub timings: diagnostics::Observer,
}
impl<'a> Hardware<'a> {
    pub fn diagnostics(&self) -> Diagnostics {
        let memory = self.space.borrow();
        Diagnostics {
            owned_bytes: memory.owned_bytes(),
            table_pages: memory.table_pages(),
            ledger: memory.ledger_counts(),
            records: self.records.len(),
            submissions: self.submissions.len(),
            changes: self.changes.len(),
            reserved_client_bytes: self.quota.bytes(),
            timings: self.timings,
        }
    }
    pub fn owner_step(&mut self, now: u64) -> Result<(), Error> {
        let started = diagnostics::clock();
        if let Some(error) = self.failed {
            return Err(error);
        }
        mutation::prune(self);
        let result = match self.engine.owner_step(now) {
            Ok(()) => Ok(()),
            Err(failure) => {
                let (error, _) = self.failure(failure);
                Err(error)
            }
        };
        self.timings.finish(
            "owner_step",
            0,
            None,
            0,
            started,
            result.as_ref().err().copied().map(errno),
        );
        result
    }
    pub fn new(
        boot: &Bootstrap,
        preflight: &'a Preflight,
        identity: Identity,
        space: Rc<RefCell<Uat>>,
        graph: &'a mut Graph,
        kit: &'a mut apple_rtkit::Rtkit,
    ) -> Result<Self, Error> {
        if boot.value_u64("chip") != Some(0x8112)
            || boot.value("firmware-io-policy") != Some("t8112-g14g-v1")
            || boot.value_u64("firmware-major") != Some(13)
            || boot.value_u64("firmware-minor") != Some(5)
            || boot.value_u64("firmware-patch") != Some(0)
        {
            return Err(Error::NotSupported);
        }
        let layout = preflight.publication_layout()?;
        let dma = boot.handle("dma").ok_or(Error::NotFound)?;
        let timestamp = boot.handle("timestamp").ok_or(Error::NotFound)?;
        if dma != layout.dma || dma.0 == 0 || timestamp.0 == 0 {
            return Err(Error::AccessDenied);
        }
        let parameters = {
            let memory = space.borrow();
            if !memory.published() || memory.poisoned() {
                return Err(Error::Busy);
            }
            if memory.owned_bytes() > quota::OWNER_HEADROOM {
                return Err(Error::NoMemory);
            }
            let mut a = zeroed(apple_agx::bootstrap::HW_CAL_A_BYTES)?;
            let mut b = zeroed(apple_agx::bootstrap::HW_CAL_B_BYTES)?;
            let mut globals = zeroed(apple_agx::bootstrap::GLOBALS_BYTES)?;
            memory.read_bytes(graph.calibration_a(), 0, &mut a)?;
            memory.read_bytes(graph.calibration_b(), 0, &mut b)?;
            memory.read_bytes(graph.globals(), 0, &mut globals)?;
            let calibration =
                params::Calibration::decode(&a, &b, &globals).map_err(|_| Error::InvalidArgs)?;
            println!(
                "agx hardware: calibrated max={}kHz shader-soft-faults={}",
                calibration.max_frequency_khz, calibration.shader_soft_faults
            );
            params::Parameters::new(identity, calibration).map_err(|_| Error::InvalidArgs)?
        };
        // A capability-guarded physical device counter is mandatory. Scheduler
        // CLOCK and an inferred frequency are never substituted for it.
        sys::device_timestamp(timestamp)?;
        let mut records = Vec::new();
        records
            .try_reserve_exact(MAX_RECORDS)
            .map_err(|_| Error::NoMemory)?;
        let mut changes = Vec::new();
        changes
            .try_reserve_exact(service::MAX_CONNECTIONS * service::MAX_CALLS)
            .map_err(|_| Error::NoMemory)?;
        let mut submissions = Vec::new();
        submissions
            .try_reserve_exact(service::MAX_CONNECTIONS * apple_agx_service::lifetime::MAX_JOBS)
            .map_err(|_| Error::NoMemory)?;
        let mut closes = Vec::new();
        closes
            .try_reserve_exact(service::MAX_CONNECTIONS)
            .map_err(|_| Error::NoMemory)?;
        Ok(Self {
            preflight,
            engine: execution::Engine::new(preflight, graph, kit, space.clone()),
            space,
            dma,
            timestamp,
            parameters,
            quota: quota::Quota::new().map_err(quota_error)?,
            records,
            changes,
            submissions,
            serial: None,
            closes,
            next: 1,
            generation: 1,
            failed: None,
            faulted: Vec::new(),
            timings: diagnostics::Observer::default(),
        })
    }
    /// A close or an exclusive operation (a queue's or an unmap's teardown) is under way: each of its firmware round
    /// trips is a pass, and not all of them raise the mailbox interrupt.
    pub(crate) fn tearing_down(&self) -> bool {
        !self.closes.is_empty() || self.engine.operating()
    }
    /// A realm whose job a GPU fault ended, for the service to lose.
    pub(crate) fn take_faulted(&mut self) -> Option<RealmId> {
        self.faulted.pop()
    }
    /// The owner's counters and the engine's slots for the next run (RESTART.md). Only when idle.
    /// What keeps the owner and its epoch from going to the next run now, for the log; None when they can.
    pub(crate) fn not_ready_to_hand_over(&self) -> Option<&'static str> {
        if self.failed.is_some() {
            Some("the owner failed")
        } else if !self.submissions.is_empty() {
            Some("a submission is open")
        } else if !self.changes.is_empty() {
            Some("a mutation is open")
        } else if !self.closes.is_empty() {
            Some("a close is open")
        } else {
            self.engine.not_ready_to_hand_over()
        }
    }
    pub(crate) fn hand_over(&self, out: &mut dross_rt::service::Writer) -> Result<(), Error> {
        if self.failed.is_some()
            || !self.submissions.is_empty()
            || !self.changes.is_empty()
            || !self.closes.is_empty()
        {
            return Err(Error::Busy);
        }
        out.u64(self.next).u64(self.generation.into());
        self.engine.hand_over(out)
    }
    pub(crate) fn resume(&mut self, from: &mut dross_rt::service::Reader) -> Result<(), Error> {
        let (next, generation) = (
            from.u64().ok_or(Error::InvalidArgs)?,
            from.u64().ok_or(Error::InvalidArgs)?,
        );
        self.next = next;
        self.generation = u32::try_from(generation).map_err(|_| Error::InvalidArgs)?;
        self.engine.resume(from)
    }
    fn live(&self) -> Result<(), Error> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        let memory = self.space.borrow();
        if memory.poisoned() || !memory.published() {
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn nonce(&mut self) -> Result<u64, Error> {
        let nonce = self.next;
        self.next = self.next.checked_add(1).ok_or(Error::NoResources)?;
        Ok(nonce)
    }
    fn generation(&mut self) -> Result<u32, Error> {
        let generation = self.generation;
        self.generation = self.generation.checked_add(1).ok_or(Error::NoResources)?;
        Ok(generation)
    }
    /// Reserve custody metadata BEFORE any private allocation/device mutation.
    fn record(&mut self, realm: RealmId) -> Result<Resource, Error> {
        if self.records.len() >= MAX_RECORDS {
            return Err(Error::NoResources);
        }
        let record = Rc::new(Record {
            owner: self.nonce()?,
            realm,
            state: RefCell::new(State::Vacant),
            charge: RefCell::new(None),
        });
        self.records.push(record.clone());
        Ok(Resource { record })
    }
    fn checked<'r>(&self, realm: RealmId, resource: &'r Resource) -> Result<&'r Rc<Record>, Error> {
        if resource.record.realm != realm
            || !self
                .records
                .iter()
                .any(|record| Rc::ptr_eq(record, &resource.record))
        {
            return Err(Error::AccessDenied);
        }
        Ok(&resource.record)
    }
    fn backing(
        &self,
        realm: RealmId,
        resource: &Resource,
        vm: Option<VmId>,
    ) -> Result<BackingId, Error> {
        let record = self.checked(realm, resource)?;
        match &*record.state.borrow() {
            State::Bo(bo)
                if !bo.uncertain
                    && bo
                        .private_vm
                        .is_none_or(|private| vm.is_none_or(|vm| private == vm)) =>
            {
                bo.backing.ok_or(Error::Busy)
            }
            _ => Err(Error::AccessDenied),
        }
    }
    fn vm(&self, realm: RealmId, resource: &Resource) -> Result<VmId, Error> {
        let record = self.checked(realm, resource)?;
        match &*record.state.borrow() {
            State::Vm(vm) if vm.published && !vm.retired && !vm.uncertain => Ok(vm.id),
            _ => Err(Error::AccessDenied),
        }
    }
    fn released(&mut self, record: &Rc<Record>) -> Result<(), Error> {
        if let Some(charge) = record.charge.borrow_mut().as_mut() {
            self.quota.release(charge).map_err(quota_error)?;
        }
        record.charge.borrow_mut().take();
        *record.state.borrow_mut() = State::Released;
        self.records.retain(|old| !Rc::ptr_eq(old, record));
        Ok(())
    }
    /// Fails the whole owner, saying where: every realm loses the GPU, so the first line must name the site.
    #[track_caller]
    fn fail(&mut self, error: Error) {
        if self.failed.is_none() {
            let site = core::panic::Location::caller();
            println!(
                "agx hardware: first unknown error={error:?} site={}:{}",
                site.file(),
                site.line()
            );
        }
        self.failed = Some(error);
    }
    #[track_caller]
    fn failure(&mut self, failure: execution::Failure) -> (Error, bool) {
        match failure {
            execution::Failure::Rejected(error) => (error, false),
            execution::Failure::Unknown(error) => {
                if self.failed.is_none() {
                    let site = core::panic::Location::caller();
                    println!(
                        "agx hardware: first unknown error={error:?} site={}:{}",
                        site.file(),
                        site.line()
                    );
                }
                self.failed = Some(error);
                (error, true)
            }
        }
    }
}

impl Backend for Hardware<'_> {
    type Resource = Resource;
    type Mutation = Mutation;
    type Submission = Submission;
    type CompletionProof = execution::CompletionProof;
    type BoMemory = dross_rt::owned::Memory;
    fn contract(&mut self) -> Result<service::Contract, Errno> {
        self.live().map_err(errno)?;
        Ok(service::Contract {
            hello: apple_agx_service::wire::Hello {
                uapi_sha256: apple_agx_service::wire::MESA_UAPI_SHA256,
                features: apple_agx_service::wire::REQUIRED_MESA_FEATURES,
                major: 1,
                minor: 0,
                patch: 0,
                name: "asahi".into(),
                date: "".into(),
                description: "Dross native G14G".into(),
                compatible: "apple,agx-g14g".into(),
            },
            limits: apple_agx_service::lifetime::Limits {
                vm_start: params::VM_START,
                vm_end: params::VM_END,
                kernel_min_bytes: params::VM_KERNEL_MIN_BYTES,
                allocation_budget: quota::PER_CLIENT,
                max_commands: params::MAX_COMMANDS,
                max_attachments: params::MAX_ATTACHMENTS,
            },
        })
    }
    fn parameters(&mut self, bytes: u32) -> Result<(u32, Vec<u8>), Errno> {
        self.live().map_err(errno)?;
        let prefix = self.parameters.prefix(bytes);
        let mut copy = Vec::new();
        copy.try_reserve_exact(prefix.len()).map_err(|_| -12)?;
        copy.extend_from_slice(prefix);
        Ok((params::BYTES as u32, copy))
    }
    fn capability(&mut self, capability: u64) -> Result<u64, Errno> {
        self.live().map_err(errno)?;
        // These are implemented CPU sync-engine semantics, not inferred GPU
        // capabilities. No fd import/export or unrelated DRM cap is advertised.
        match capability {
            0x13 | 0x14 => Ok(1),
            _ => Err(-95),
        }
    }
    fn gpu_time(&mut self) -> Result<u64, Errno> {
        self.live().map_err(errno)?;
        sys::device_timestamp(self.timestamp).map_err(errno)
    }
    fn prepare_create(
        &mut self,
        realm: RealmId,
        recipe: service::Create<'_, Resource>,
    ) -> Result<Resource, service::PrepareFailure<Resource>> {
        if mutation::closed(self, realm) {
            return Err(service::PrepareFailure {
                errno: -19,
                retained: None,
            });
        }
        let site = match &recipe {
            service::Create::Vm { .. } => "prepare_vm",
            service::Create::Bo { .. } => "prepare_bo",
            service::Create::BoImport { .. } => "prepare_bo_import",
            service::Create::Queue { .. } => "prepare_queue",
            service::Create::Timestamp { .. } => "prepare_timestamp",
        };
        let started = diagnostics::clock();
        let result = create::prepare(self, realm, recipe);
        self.timings.finish(
            site,
            realm.raw(),
            None,
            0,
            started,
            result.as_ref().err().map(|failure| failure.errno),
        );
        result
    }
    fn commit_create(
        &mut self,
        realm: RealmId,
        _id: apple_agx_service::lifetime::Id,
        kind: service::ObjectKind,
        resource: &Resource,
    ) -> service::Decision {
        let started = diagnostics::clock();
        let result = create::commit(self, realm, kind, resource);
        self.timings.finish(
            "commit_create",
            realm.raw(),
            None,
            0,
            started,
            decision_error(&result),
        );
        result
    }
    fn release_unpublished_resource(
        &mut self,
        realm: RealmId,
        resource: &Resource,
    ) -> Result<(), Errno> {
        let started = diagnostics::clock();
        let result = create::release(self, realm, resource, true).map_err(errno);
        self.timings.finish(
            "release_unpublished_resource",
            realm.raw(),
            None,
            0,
            started,
            result.as_ref().err().copied(),
        );
        result
    }
    fn release_quiescent_resource(
        &mut self,
        realm: RealmId,
        resource: &Resource,
    ) -> Result<(), Errno> {
        let started = diagnostics::clock();
        let result = create::release(self, realm, resource, false).map_err(errno);
        self.timings.finish(
            "release_quiescent_resource",
            realm.raw(),
            None,
            0,
            started,
            result.as_ref().err().copied(),
        );
        result
    }
    fn bo_memory(&mut self, realm: RealmId, resource: &Resource) -> Result<Self::BoMemory, Errno> {
        let started = diagnostics::clock();
        let result = create::memory(self, realm, resource).map_err(errno);
        self.timings.finish(
            "bo_memory",
            realm.raw(),
            None,
            0,
            started,
            result.as_ref().err().copied(),
        );
        result
    }
    fn prepare_mutation(
        &mut self,
        resources: service::Resources<'_, Resource>,
        view: apple_agx_service::lifetime::MutationView<'_>,
    ) -> Result<Mutation, service::PrepareFailure<Mutation>> {
        let realm = resources.realm();
        let started = diagnostics::clock();
        let result = mutation::prepare(self, resources, view);
        self.timings.finish(
            "prepare_mutation",
            realm.raw(),
            None,
            0,
            started,
            result.as_ref().err().map(|failure| failure.errno),
        );
        result
    }
    fn commit_mutation(&mut self, realm: RealmId, mutation: &mut Mutation) -> service::Decision {
        let started = diagnostics::clock();
        let result = mutation::commit(self, realm, mutation);
        self.timings.finish(
            "commit_mutation",
            realm.raw(),
            None,
            0,
            started,
            decision_error(&result),
        );
        result
    }
    fn finish_committed_mutation(
        &mut self,
        realm: RealmId,
        mutation: &mut Mutation,
    ) -> service::MutationProgress {
        let started = diagnostics::clock();
        let result = mutation::finish(self, realm, mutation);
        let error = match &result {
            service::MutationProgress::Fault(errno) | service::MutationProgress::Unknown(errno) => {
                Some(*errno)
            }
            _ => None,
        };
        self.timings
            .finish("finish_mutation", realm.raw(), None, 0, started, error);
        result
    }
    fn release_unpublished_mutation(
        &mut self,
        realm: RealmId,
        mutation: &mut Mutation,
    ) -> Result<(), Errno> {
        mutation::release(self, realm, mutation, true).map_err(errno)
    }
    fn release_quiescent_mutation(
        &mut self,
        realm: RealmId,
        mutation: &mut Mutation,
    ) -> Result<(), Errno> {
        mutation::release(self, realm, mutation, false).map_err(errno)
    }
    fn prepare_submission(
        &mut self,
        resources: service::Resources<'_, Resource>,
        request: &apple_agx_service::wire::Request,
        inputs: &[apple_agx_service::sync::Snapshot],
    ) -> Result<Submission, service::PrepareFailure<Submission>> {
        let realm = resources.realm();
        let started = diagnostics::clock();
        let result = submission::prepare(self, resources, request, inputs);
        self.timings.finish(
            "prepare_submission",
            realm.raw(),
            Some(request.op()),
            0,
            started,
            result.as_ref().err().map(|failure| failure.errno),
        );
        result
    }
    fn publish_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Submission,
    ) -> service::Decision {
        let started = diagnostics::clock();
        let result = submission::publish(self, realm, submission);
        self.timings.finish(
            "publish_submission",
            realm.raw(),
            None,
            0,
            started,
            decision_error(&result),
        );
        result
    }
    fn release_unpublished_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Submission,
    ) -> Result<(), Errno> {
        submission::release(self, realm, submission, true).map_err(errno)
    }
    fn poll_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Submission,
    ) -> service::Completion<Self::CompletionProof> {
        let started = diagnostics::clock();
        let result = submission::poll(self, realm, submission);
        let error = match &result {
            service::Completion::Fault(errno) | service::Completion::Unknown(errno) => Some(*errno),
            _ => None,
        };
        self.timings
            .finish("poll_submission", realm.raw(), None, 0, started, error);
        result
    }
    fn retire_completed_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Submission,
        proof: Self::CompletionProof,
    ) -> Result<(), Errno> {
        submission::retire(self, realm, submission, proof).map_err(errno)
    }
    fn release_quiescent_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Submission,
    ) -> Result<(), Errno> {
        submission::release(self, realm, submission, false).map_err(errno)
    }
    fn verify_connection_quiescence(&mut self, realm: RealmId) -> Result<(), Errno> {
        let started = diagnostics::clock();
        let result = mutation::verify(self, realm).map_err(errno);
        self.timings.finish(
            "verify_quiescence",
            realm.raw(),
            None,
            0,
            started,
            result.as_ref().err().copied(),
        );
        result
    }
}
fn decision_error(value: &service::Decision) -> Option<Errno> {
    match value {
        service::Decision::Committed => None,
        service::Decision::RejectedUnpublished(errno) | service::Decision::Unknown(errno) => {
            Some(*errno)
        }
    }
}
fn zeroed(bytes: usize) -> Result<Vec<u8>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(bytes).map_err(|_| Error::NoMemory)?;
    v.resize(bytes, 0);
    Ok(v)
}
fn quota_error(error: quota::Error) -> Error {
    match error {
        quota::Error::Invalid => Error::InvalidArgs,
        quota::Error::Limit | quota::Error::NoMemory => Error::NoMemory,
    }
}
fn errno(error: Error) -> Errno {
    match error {
        Error::NoMemory | Error::NoResources => -12,
        Error::Busy | Error::ShouldWait => -16,
        Error::NotSupported => -95,
        Error::NotFound => -2,
        Error::AccessDenied => -13,
        Error::TimedOut => -110,
        Error::PeerClosed => -19,
        _ => -22,
    }
}
