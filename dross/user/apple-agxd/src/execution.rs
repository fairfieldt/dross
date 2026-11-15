// SPDX-License-Identifier: GPL-2.0-or-later
//! Serialized native G14/13.5 execution. Preparation is host-only; exposed work
//! and cache retirement keep their leases and power vote until actual proof.
use crate::{
    bootstrap::Graph,
    owner::Preflight,
    submission::{self, Operation, Plan},
    uat::{
        FlushRequest, MappingId, OwnerBuffer, OwnerRole, OwnerUseLease, Uat, UnmapId, UseLease,
        VmId,
    },
};
use alloc::{collections::VecDeque, rc::Rc, vec::Vec};
use apple_agx::{bootstrap::Region, event, mailbox::QueueKind, queue, render};
use core::cell::RefCell;
use dross_abi::Error;

#[path = "execution/context.rs"]
mod context;
#[path = "execution/encode.rs"]
mod encode;
#[cfg(feature = "inject-fault")]
#[path = "execution/inject.rs"]
mod inject;
#[path = "execution/progress.rs"]
mod progress;
#[cfg(test)]
#[path = "execution/tests.rs"]
mod tests;

const OPERATION_NS: u64 = 5_000_000_000;
const LOWER_ALIGN: u64 = 0x8000;
const UPPER_ALIGN: u64 = 0x4000;
const RING_ENTRIES: u32 = 0x500;
/// Bounds on a queue's idle metadata pool; beyond them buffers are unmapped as before.
const SPARE_COUNT: usize = 512;
const SPARE_BYTES: u64 = 64 << 20;
const PIPE_KINDS: [QueueKind; 3] = [QueueKind::Tiler, QueueKind::Render, QueueKind::Compute];

pub(crate) type QueueRef = Rc<RefCell<Queue>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// No device mutation occurred. Busy can be deferred without rollback.
    Rejected(Error),
    /// Any exposed/uncertain operation retains every remaining pin and vote.
    Unknown(Error),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    Pending,
    Complete,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Publish {
    Busy,
    Published,
}
pub(crate) enum JobProgress {
    Pending,
    Complete(CompletionProof),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ResolvedTime {
    pub object: render::TimestampObject,
    pub mapping: MappingId,
}
#[derive(Clone, Copy, Debug)]
pub(crate) enum ResolvedCommandTimes {
    Compute([Option<ResolvedTime>; 2]),
    Render {
        vertex: [Option<ResolvedTime>; 2],
        fragment: [Option<ResolvedTime>; 2],
    },
}

/// A proof is created only after actual GPU completion AND metadata retirement.
/// It is neither clonable nor constructible by an application or host signal.
pub(crate) struct CompletionProof {
    queue: QueueRef,
    ticket: u64,
    /// The job's work was ended by a GPU fault, timeout or channel error, and the firmware recovered: its realm
    /// must go, while every other realm carries on.
    pub faulted: bool,
}

pub(crate) struct Queue {
    vm: VmId,
    priority: queue::Priority,
    generation: u32,
    usc_base: u64,
    jobs: usize,
    closing: bool,
    retired: bool,
    memory: Option<QueueMemory>,
    retirement: Option<QueueRetirement>,
}
impl Queue {
    /// No private DMA, UAT, timestamp alias or firmware action happens here.
    pub fn prepare(
        vm: VmId,
        drm_priority: u8,
        generation: u32,
        usc_base: u64,
    ) -> Result<QueueRef, Error> {
        if drm_priority > 3
            || generation == 0
            || usc_base == 0
            || usc_base % UPPER_ALIGN != 0
            || usc_base
                .checked_add(1 << 32)
                .is_none_or(|end| end > apple_agx::uat::HALF_SIZE)
        {
            return Err(Error::InvalidArgs);
        }
        let priority = priority(drm_priority)?;
        Ok(Rc::new(RefCell::new(Self {
            vm,
            priority,
            generation,
            usc_base,
            jobs: 0,
            closing: false,
            retired: false,
            memory: None,
            retirement: None,
        })))
    }
    pub fn vm(&self) -> VmId {
        self.vm
    }
    pub fn usc_base(&self) -> u64 {
        self.usc_base
    }
}

pub(crate) struct Job {
    queue: QueueRef,
    plan: Plan,
    times: Vec<ResolvedCommandTimes>,
    phase: JobPhase,
    ticket: u64,
    running: Option<Running>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobPhase {
    Prepared,
    Running,
    Retiring,
    Completed,
    Retired,
    Unknown,
}
impl Job {
    /// Owns only a validated immutable host plan and owner-resolved aliases.
    pub fn prepare(
        queue: QueueRef,
        plan: Plan,
        times: Vec<ResolvedCommandTimes>,
    ) -> Result<Self, Error> {
        if times.len() != plan.commands().len()
            || plan.commands().is_empty()
            || plan.commands().len() > 64
        {
            return Err(Error::InvalidArgs);
        }
        {
            let mut q = queue.borrow_mut();
            if q.closing || q.retired || plan.usc_base() != q.usc_base {
                return Err(Error::Busy);
            }
            encode::validate_times(&plan, &times)?;
            for command in plan.commands() {
                if let Operation::Render { parameters, .. } = command.operation() {
                    render::TilePlan::new(parameters).map_err(|_| Error::InvalidArgs)?;
                }
            }
            q.jobs = q.jobs.checked_add(1).ok_or(Error::OutOfRange)?;
        }
        Ok(Self {
            queue,
            plan,
            times,
            phase: JobPhase::Prepared,
            ticket: 0,
            running: None,
        })
    }
    pub fn exposed(&self) -> bool {
        matches!(
            self.phase,
            JobPhase::Running | JobPhase::Retiring | JobPhase::Completed | JobPhase::Unknown
        )
    }
    /// Host-only service retirement. No syscall, cache action or hardware wait.
    pub fn retire(mut self, proof: CompletionProof) -> Result<(), Error> {
        if self.phase != JobPhase::Completed
            || self.ticket != proof.ticket
            || !Rc::ptr_eq(&self.queue, &proof.queue)
        {
            return Err(Error::AccessDenied);
        }
        let mut q = self.queue.borrow_mut();
        q.jobs = q.jobs.checked_sub(1).ok_or(Error::InvalidArgs)?;
        self.phase = JobPhase::Retired;
        Ok(())
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        // Unpublished rollback changes host bookkeeping only. Dropping exposed
        // use tokens never ends a UAT lease or proves cancellation/quiescence.
        if self.phase == JobPhase::Prepared {
            let mut q = self.queue.borrow_mut();
            q.jobs = q.jobs.checked_sub(1).expect("prepared job count");
        }
    }
}

struct Pipe {
    kind: QueueKind,
    slot: event::Slot,
    state: OwnerBuffer,
    ring: OwnerBuffer,
    info: OwnerBuffer,
    scratch: OwnerBuffer,
    wptr: u32,
    /// Ring entries written for jobs that have not been detached yet.
    pending: u32,
    stamp: event::StampValue,
    sequence: u64,
    new: bool,
}
struct Tvb {
    slot: render::BufferSlot,
    capacity: render::TvbCapacity,
    info: OwnerBuffer,
    pages: OwnerBuffer,
    list: OwnerBuffer,
    control: OwnerBuffer,
    counter: OwnerBuffer,
    stats: OwnerBuffer,
    kernel: OwnerBuffer,
    blocks: Vec<OwnerBuffer>,
    initialized: bool,
}
/// An idle, still-mapped metadata buffer and the request it was made for.
struct Spare {
    role: OwnerRole,
    bytes: u64,
    buffer: OwnerBuffer,
}
/// One job's per-command metadata, with the role and size each was requested at.
#[derive(Default)]
struct Metadata {
    buffers: Vec<OwnerBuffer>,
    keys: Vec<(OwnerRole, u64)>,
}
impl Metadata {
    /// After the job's completion proof and the end of its uses, keep what fits
    /// in the queue's pool; what remains must be unmapped.
    fn recycle(&mut self, spare: &mut Vec<Spare>) {
        let mut held: u64 = spare.iter().map(|s| s.buffer.len()).sum();
        let mut rest = Vec::new();
        for (buffer, (role, bytes)) in self.buffers.drain(..).zip(self.keys.drain(..)) {
            if spare.len() < SPARE_COUNT
                && held + buffer.len() <= SPARE_BYTES
                && spare.try_reserve(1).is_ok()
            {
                held += buffer.len();
                spare.push(Spare {
                    role,
                    bytes,
                    buffer,
                });
            } else {
                rest.push(buffer);
            }
        }
        self.buffers = rest;
    }
}
struct QueueMemory {
    pipes: [Pipe; 3],
    context: OwnerBuffer,
    notifier_list: OwnerBuffer,
    notifier: OwnerBuffer,
    threshold: OwnerBuffer,
    shared_stamps: OwnerBuffer,
    firmware_stamps: OwnerBuffer,
    tvb: Tvb,
    buffers: Vec<OwnerBuffer>,
    /// Idle metadata from completed jobs; unmapped with `buffers` at queue retirement.
    spare: Vec<Spare>,
    leases: Vec<OwnerUseLease>,
    threshold_value: u64,
    counter: u64,
}
struct StageTarget {
    pipe: usize,
    target: event::StampValue,
    wptr: u32,
    seen: bool,
    /// The slot's event count when this target was exposed.
    mark: u64,
    last_index: u32,
}
struct CommandImage {
    rings: Vec<RingEntries>,
    targets: Vec<StageTarget>,
}
struct RingEntries {
    pipe: usize,
    start: u32,
    pointers: Vec<u64>,
}
struct Running {
    images: Vec<CommandImage>,
    next: usize,
    /// Every image was exposed at once; `next` names the last one.
    batched: bool,
    metadata: Metadata,
    vm_use: Option<UseLease>,
    owner_use: Option<OwnerUseLease>,
    retirement: Retirement,
    /// Its work was ended by a fault and recovered; it finishes without a completion stamp.
    faulted: bool,
    /// Measurement only (m2/agxd-fence-measure): when the job started and when its completion was proven.
    started: u64,
    proven: u64,
}
struct QueueRetirement {
    invalidation: Option<u32>,
    retirement: Retirement,
    started: u64,
}
struct Retirement {
    index: usize,
    current: Option<UnmapId>,
    flush: Option<FlushRequest>,
    /// Steps taken, and those that found the unmap waiting for GPU uses or another unmap.
    passes: u32,
    waits: u32,
}
impl Retirement {
    fn new() -> Self {
        Self {
            index: 0,
            current: None,
            flush: None,
            passes: 0,
            waits: 0,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OperationKey {
    Queue(usize),
    Unmap(UnmapId),
    Materialize(usize),
}
/// What an exclusive operation touches: one client VM, by its context slot, or (None) the owner's own mappings,
/// which every job may read. Only jobs on the same VM wait for an operation on a client VM, so one realm's queue
/// retirement or unmap does not stop another realm's work.
pub(crate) type Scope = Option<u8>;
struct Active {
    key: OperationKey,
    deadline: u64,
    external: Retirement,
    scope: Scope,
}
/// A published job. Jobs on different queues overlap; on one queue only
/// compute-only jobs do, since the compute ring runs them in order.
struct InFlight {
    ticket: u64,
    queue: usize,
    compute: bool,
    deadline: u64,
    /// The context slot of the job's VM.
    slot: u8,
}
/// Whether an operation of `scope` must wait for `jobs`: those on its VM, or all of them for the owner's own.
fn conflicts(jobs: &[InFlight], scope: Scope) -> bool {
    jobs.iter()
        .any(|job| scope.is_none_or(|slot| job.slot == slot))
}
/// Whether an operation of `scope` holds back a job on VM `slot`.
fn holds_back(scope: Scope, slot: u8) -> bool {
    scope.is_none_or(|held| held == slot)
}
/// Whether a job on `queue` may join `jobs`: below the limit, and on its own
/// queue only alongside compute-only jobs when it is compute-only itself.
fn admits(jobs: &[InFlight], queue: usize, compute: bool) -> bool {
    jobs.len() < MAX_IN_FLIGHT
        && !jobs
            .iter()
            .any(|job| job.queue == queue && !(job.compute && compute))
}
/// Most jobs in flight at once, and most unconsumed TVB growth requests.
const MAX_IN_FLIGHT: usize = 32;
const MAX_GROWS: usize = 128;
/// How long a waiting exclusive operation holds back new jobs.
const DRAIN_NS: u64 = 50_000_000;

pub(crate) struct Engine<'a> {
    preflight: &'a Preflight,
    graph: &'a mut Graph,
    kit: &'a mut apple_rtkit::Rtkit,
    space: Rc<RefCell<Uat>>,
    /// An exclusive operation (queue setup or retirement, unmap); never
    /// alongside jobs.
    active: Option<Active>,
    jobs: Vec<InFlight>,
    /// Until this time no job is admitted, so a waiting exclusive operation
    /// sees the jobs in flight finish.
    /// A waiting exclusive operation's scope, and until when it holds back new jobs it would wait for.
    drain: Option<(Scope, u64)>,
    failed: Option<Error>,
    next: u64,
    event_slots: [bool; 128],
    buffer_slots: [bool; 127],
    /// Events seen per event slot; a target is seen once its slot's count
    /// passes the count when it was exposed.
    fired: [u64; 128],
    /// TVB growth requests (context, buffer slot, counter) awaiting their job.
    grows: VecDeque<(apple_agx::uat::ContextId, u32, u32)>,
    /// Event slots whose work a GPU fault, timeout or channel error ended (Aurora gpu.rs mark_pending_events and
    /// handle_channel_error). The job on the slot ends its work and fails only its own realm.
    faults: Vec<SlotFault>,
    /// The firmware halted on a fault or timeout: it must be resumed by this time (Aurora gpu.rs recover).
    halt: Option<u64>,
    /// Measurement only (m2/agxd-fence-measure).
    pub(crate) measure: Measure,
}
/// Measurement only (m2/agxd-fence-measure): per report interval, jobs completed, those whose metadata could not
/// all go back to the pool (each such buffer is a firmware unmap), and the time from a job's start to its proven
/// completion and from there to its end.
#[derive(Default)]
pub(crate) struct Measure {
    pub jobs: u64,
    pub unmapping: u64,
    pub buffers: u64,
    pub run_ns: u64,
    pub retire_ns: u64,
    pub max_run_ns: u64,
    pub next_report: u64,
}
/// One faulted event slot. A channel error is recovered with RecoverChannel, sent by the slot's job; a fault or
/// timeout by resuming the halted firmware.
struct SlotFault {
    slot: u32,
    value: u32,
    channel: Option<QueueKind>,
    token: Option<u32>,
    since: u64,
}
/// How long the firmware may take to report itself halted after a fault event (Aurora HALT_ENTER_TIMEOUT).
const HALT_NS: u64 = 100_000_000;
/// A faulted slot that no job claims within this time is dropped.
const FAULT_CLAIM_NS: u64 = 2_000_000_000;
impl<'a> Engine<'a> {
    pub fn new(
        preflight: &'a Preflight,
        graph: &'a mut Graph,
        kit: &'a mut apple_rtkit::Rtkit,
        space: Rc<RefCell<Uat>>,
    ) -> Self {
        Self {
            preflight,
            graph,
            kit,
            space,
            active: None,
            jobs: Vec::new(),
            drain: None,
            failed: None,
            next: 1,
            event_slots: [false; 128],
            buffer_slots: [false; 127],
            fired: [0; 128],
            grows: VecDeque::new(),
            faults: Vec::new(),
            halt: None,
            measure: Measure::default(),
        }
    }
    /// What the next run must carry on from (RESTART.md): the id counter, which event and buffer slots are
    /// taken, and the events seen per slot. Only with no job, operation or growth request outstanding.
    /// What keeps the epoch from going to the next run now, for the log; None when it can.
    pub fn not_ready_to_hand_over(&self) -> Option<&'static str> {
        if self.busy() {
            Some("a GPU operation or job is in flight")
        } else if !self.grows.is_empty() {
            Some("a TVB growth request is open")
        } else if self.kit.has_queued() {
            Some("firmware messages are queued")
        } else {
            self.space.borrow().not_ready_to_hand_over()
        }
    }
    pub fn hand_over(&self, out: &mut dross_rt::service::Writer) -> Result<(), Error> {
        if self.busy() || !self.grows.is_empty() {
            return Err(Error::Busy);
        }
        out.u64(self.next);
        let bits = |slots: &[bool]| {
            slots
                .iter()
                .enumerate()
                .fold([0u64; 2], |mut words, (n, taken)| {
                    words[n / 64] |= u64::from(*taken) << (n % 64);
                    words
                })
        };
        for word in bits(&self.event_slots)
            .into_iter()
            .chain(bits(&self.buffer_slots))
        {
            out.u64(word);
        }
        for count in self.fired {
            out.u64(count);
        }
        Ok(())
    }
    pub fn resume(&mut self, from: &mut dross_rt::service::Reader) -> Result<(), Error> {
        let mut field = || from.u64().ok_or(Error::InvalidArgs);
        self.next = field()?;
        let words = [field()?, field()?, field()?, field()?];
        if self.next == 0 || words[3] >> 63 != 0 {
            return Err(Error::InvalidArgs);
        }
        for (n, slot) in self.event_slots.iter_mut().enumerate() {
            *slot = words[n / 64] >> (n % 64) & 1 != 0;
        }
        for (n, slot) in self.buffer_slots.iter_mut().enumerate() {
            *slot = words[2 + n / 64] >> (n % 64) & 1 != 0;
        }
        for count in &mut self.fired {
            *count = field()?;
        }
        Ok(())
    }
    /// An exclusive operation is under way.
    pub fn operating(&self) -> bool {
        self.active.is_some()
    }
    /// Whether an exclusive operation must wait: jobs or another operation run.
    pub fn busy(&self) -> bool {
        self.failed.is_some()
            || self.active.is_some()
            || !self.jobs.is_empty()
            || !self.faults.is_empty()
            || self.halt.is_some()
    }
    /// Whether a job on VM `slot` may be published now; `publish` applies the per-queue rule.
    pub fn can_publish(&self, slot: u8) -> bool {
        self.failed.is_none()
            && self
                .active
                .as_ref()
                .is_none_or(|op| !holds_back(op.scope, slot))
            && self.jobs.len() < MAX_IN_FLIGHT
            && self.drain.is_none_or(|(scope, until)| {
                !holds_back(scope, slot) || dross_rt::sys::clock() >= until
            })
    }
    /// For a caller that wants to start an exclusive operation of `scope`: whether it must wait, for another
    /// operation or for jobs on its VM. While those jobs run, new ones on that VM are held back for a bounded time.
    pub fn exclusive_busy(&mut self, scope: Scope) -> bool {
        if self.failed.is_some() || self.active.is_some() {
            return true;
        }
        if conflicts(&self.jobs, scope) {
            if self.drain.is_none_or(|(held, _)| held != scope) {
                self.drain = Some((scope, dross_rt::sys::clock().saturating_add(DRAIN_NS)));
            }
            return true;
        }
        false
    }
    pub fn owner_step(&mut self, now: u64) -> Result<(), Failure> {
        progress::owner_step(self, now)
    }
    pub fn materialize_queue(&mut self, queue: &QueueRef) -> Result<Progress, Failure> {
        encode::materialize(self, queue)
    }
    pub fn publish(&mut self, job: &mut Job) -> Result<Publish, Failure> {
        encode::publish(self, job)
    }
    pub fn poll(&mut self, job: &mut Job) -> Result<JobProgress, Failure> {
        progress::poll(self, job)
    }
    pub fn retire_queue(&mut self, queue: &QueueRef) -> Result<Progress, Failure> {
        progress::retire_queue(self, queue)
    }
    pub fn retire_unmap(&mut self, id: UnmapId) -> Result<Progress, Failure> {
        progress::retire_unmap(self, id)
    }
    /// Start an exclusive operation of `scope`. The power vote is shared: whichever of an operation or a job
    /// starts first takes it, and the last of them to finish gives it back.
    fn begin(&mut self, key: OperationKey, scope: Scope) -> Result<(), Failure> {
        if let Some(error) = self.failed {
            return Err(Failure::Unknown(error));
        }
        if self.active.is_some() || conflicts(&self.jobs, scope) {
            return Err(Failure::Rejected(Error::Busy));
        }
        let deadline = dross_rt::sys::clock()
            .checked_add(OPERATION_NS)
            .ok_or(Failure::Rejected(Error::OutOfRange))?;
        self.drain = None;
        let vote = self.jobs.is_empty();
        self.active = Some(Active {
            key,
            deadline,
            external: Retirement::new(),
            scope,
        });
        if vote {
            let result = self
                .graph
                .begin_device_operation(&mut self.space.borrow_mut());
            if let Err(error) = result {
                return Err(self.unknown(error));
            }
        }
        let kick = apple_agx::mailbox::kick_firmware();
        self.kit.send(kick.endpoint(), kick.word());
        Ok(())
    }
    /// Admit a job. The power vote is taken by the first job in flight and
    /// held until the last one finishes.
    fn begin_job(
        &mut self,
        ticket: u64,
        queue: usize,
        compute: bool,
        slot: u8,
    ) -> Result<(), Failure> {
        if let Some(error) = self.failed {
            return Err(Failure::Unknown(error));
        }
        if self
            .active
            .as_ref()
            .is_some_and(|op| holds_back(op.scope, slot))
            || !admits(&self.jobs, queue, compute)
        {
            return Err(Failure::Rejected(Error::Busy));
        }
        let deadline = dross_rt::sys::clock()
            .checked_add(OPERATION_NS)
            .ok_or(Failure::Rejected(Error::OutOfRange))?;
        self.jobs
            .try_reserve(1)
            .map_err(|_| Failure::Rejected(Error::NoMemory))?;
        if self.jobs.is_empty() && self.active.is_none() {
            let result = self
                .graph
                .begin_device_operation(&mut self.space.borrow_mut());
            if let Err(error) = result {
                return Err(self.unknown(error));
            }
        }
        self.jobs.push(InFlight {
            ticket,
            queue,
            compute,
            deadline,
            slot,
        });
        let kick = apple_agx::mailbox::kick_firmware();
        self.kit.send(kick.endpoint(), kick.word());
        Ok(())
    }
    fn finish_job(&mut self, ticket: u64) -> Result<(), Failure> {
        let index = self
            .jobs
            .iter()
            .position(|job| job.ticket == ticket)
            .ok_or(Failure::Rejected(Error::AccessDenied))?;
        if self.jobs.len() == 1 && self.active.is_none() {
            let result = self
                .graph
                .owner_finish_device_operation(&mut self.space.borrow_mut());
            if let Err(error) = result {
                return Err(self.unknown(error));
            }
        }
        self.jobs.swap_remove(index);
        Ok(())
    }
    fn job_deadline(&mut self, ticket: u64) -> Result<(), Failure> {
        if let Some(error) = self.failed {
            return Err(Failure::Unknown(error));
        }
        match self.jobs.iter().find(|job| job.ticket == ticket) {
            Some(job) if dross_rt::sys::clock() < job.deadline => Ok(()),
            _ => Err(self.unknown(Error::TimedOut)),
        }
    }
    fn finish(&mut self) -> Result<(), Failure> {
        if self.jobs.is_empty() {
            let result = self
                .graph
                .owner_finish_device_operation(&mut self.space.borrow_mut());
            if let Err(error) = result {
                return Err(self.unknown(error));
            }
        }
        self.active = None;
        Ok(())
    }
    fn unknown(&mut self, error: Error) -> Failure {
        self.failed = Some(error);
        Failure::Unknown(error)
    }
    fn deadline(&mut self) -> Result<(), Failure> {
        if let Some(error) = self.failed {
            return Err(Failure::Unknown(error));
        }
        if self
            .active
            .as_ref()
            .is_none_or(|op| dross_rt::sys::clock() >= op.deadline)
        {
            return Err(self.unknown(Error::TimedOut));
        }
        Ok(())
    }
}
fn protocol<T>(value: Result<T, apple_agx::Error>) -> Result<T, Error> {
    value.map_err(|_| Error::InvalidArgs)
}
fn priority(drm: u8) -> Result<queue::Priority, Error> {
    if drm > 3 {
        return Err(Error::InvalidArgs);
    }
    protocol(queue::Priority::new(3 - drm))
}
/// Whether a stage is complete. Later jobs on the same pipe may already be
/// published (`write` past `tail`) and even finished (`stamp` past `target`),
/// so both are "reached or passed": the stamp lies between the target and the
/// latest stamp issued on the pipe, and the read pointer has consumed through
/// `tail`, counting back from the current write pointer.
fn stage_complete(
    seen: bool,
    stamp: u32,
    target: u32,
    latest: u32,
    read: u32,
    done: u32,
    write: u32,
    tail: u32,
) -> Result<bool, Error> {
    if read >= RING_ENTRIES || done >= RING_ENTRIES || write >= RING_ENTRIES || tail >= RING_ENTRIES
    {
        return Err(Error::InvalidArgs);
    }
    let (stamp, target, latest) = (
        event::StampValue::from_raw(stamp),
        event::StampValue::from_raw(target),
        event::StampValue::from_raw(latest),
    );
    if latest.delta(target) < 0 {
        return Err(Error::InvalidArgs);
    }
    let reached = (stamp.raw() ^ target.raw()) & 0xff == 0
        && stamp.delta(target) >= 0
        && stamp.delta(latest) <= 0;
    let behind = |position: u32| (write + RING_ENTRIES - position) % RING_ENTRIES;
    Ok(seen && reached && behind(read) <= behind(tail))
}
fn event_error(event: event::Event) -> Option<Error> {
    match event {
        event::Event::Fault { .. } | event::Event::ChannelError { .. } => Some(Error::InvalidArgs),
        event::Event::Timeout { .. } => Some(Error::TimedOut),
        event::Event::Unknown { .. } => Some(Error::NotSupported),
        event::Event::Flag { .. } | event::Event::GrowTvb { .. } => None,
    }
}
fn command_steps(operation: &Operation) -> u64 {
    match operation {
        Operation::Compute { .. } => 1,
        Operation::Render { .. } => 2,
    }
}
fn notifier_target(current: u64, image: &CommandImage) -> Result<u64, Error> {
    // Source notifiers suppress events until their threshold is reached. The
    // serializer exposes one image at a time, so future images must be absent
    // from this count or the first event could wait on an unpublished command.
    let count = match image.targets.as_slice() {
        [target] if target.pipe == 2 => 1,
        [vertex, fragment] if vertex.pipe == 0 && fragment.pipe == 1 => 2,
        _ => return Err(Error::InvalidArgs),
    };
    current.checked_add(count).ok_or(Error::OutOfRange)
}
fn region(address: u64, bytes: u64) -> Result<Region, Error> {
    protocol(Region::new(
        protocol(apple_agx::uat::GpuVa::new(address))?,
        bytes,
    ))
}
fn sub(buffer: OwnerBuffer, offset: u64, bytes: u64) -> Result<Region, Error> {
    if offset
        .checked_add(bytes)
        .is_none_or(|end| end > buffer.len())
    {
        return Err(Error::OutOfRange);
    }
    region(
        buffer
            .gpu_address()
            .checked_add(offset)
            .ok_or(Error::OutOfRange)?,
        bytes,
    )
}
