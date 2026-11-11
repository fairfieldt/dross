//! Binary/timeline syncobj state, not a GPU executor or retirement authority.
//!
//! The owner serializes short calls to `Engine`; a pending wait is a ticket,
//! never a lock held across sleeping. Payloads captured by waits/transfers/jobs
//! survive later reset/signal/destroy. Host operations replace public payloads;
//! only the private owner fence method can complete a hardware payload.
//!
//! Semantics follow DRM syncobjs and dma-fence chains. Timeline payloads flatten
//! their pending leaf dependencies rather than holding a recursive fence graph.
//! The wire intentionally excludes sync-file/eventfd/import/export/deadline hints.
use crate::{
    lifetime::Id,
    wire::{self, Point, SubmitSync},
};
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

pub const WAIT_ALL: u32 = 1;
pub const WAIT_FOR_SUBMIT: u32 = 2;
pub const WAIT_AVAILABLE: u32 = 4;
pub const MAX_WAITS: usize = 64;
pub const MAX_WAIT_ENTRIES: usize = 4096;
pub const MAX_METADATA_BYTES: usize = 16 << 20;
pub const MAX_HARDWARE_FENCES: usize = 4096;
static NEXT_ENGINE: AtomicU64 = AtomicU64::new(1);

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
}
impl Error {
    pub fn errno(self) -> i32 {
        match self {
            Self::Invalid => -22,
            Self::Handle => -2,
            Self::Busy => -16,
            Self::Lost => -5,
            Self::Budget | Self::NoMemory => -12,
            Self::Foreign | Self::Stale => -22,
        }
    }
}
type Result<T> = core::result::Result<T, Error>;

struct Budget {
    bytes: AtomicUsize,
    fences: AtomicUsize,
}
struct Charge {
    budget: Arc<Budget>,
    bytes: usize,
    fences: usize,
}
impl Budget {
    fn take(self: &Arc<Self>, bytes: usize, fences: usize) -> Result<Charge> {
        self.bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_add(bytes).filter(|n| *n <= MAX_METADATA_BYTES)
            })
            .map_err(|_| Error::Budget)?;
        if self
            .fences
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_add(fences).filter(|n| *n <= MAX_HARDWARE_FENCES)
            })
            .is_err()
        {
            self.bytes.fetch_sub(bytes, Ordering::AcqRel);
            return Err(Error::Budget);
        }
        Ok(Charge {
            budget: self.clone(),
            bytes,
            fences,
        })
    }
}
impl Drop for Charge {
    fn drop(&mut self) {
        self.budget.bytes.fetch_sub(self.bytes, Ordering::AcqRel);
        self.budget.fences.fetch_sub(self.fences, Ordering::AcqRel);
    }
}
struct HardwareLeaf {
    id: u64,
    signaled: AtomicBool,
    _charge: Charge,
}
struct Completion {
    leaves: Vec<Arc<HardwareLeaf>>,
    _charge: Charge,
}
impl Completion {
    fn signaled(&self) -> bool {
        self.leaves
            .iter()
            .all(|l| l.signaled.load(Ordering::Acquire))
    }
}
#[derive(Clone)]
struct ChainEntry {
    sequence: u64,
    previous_sequence: u64,
    context: u64,
    own: Arc<Completion>,
    completion: Arc<Completion>,
}
struct Chain {
    tail: Option<Arc<Completion>>,
    entries: Vec<ChainEntry>,
    _charge: Charge,
}
#[derive(Clone)]
enum Shape {
    Plain(Arc<Completion>),
    Chain { data: Arc<Chain>, index: usize },
}

/// An immutable sync payload, suitable for retention by the owner's job lease.
/// Its signaled state never proves that a different job or mapping is retired.
#[derive(Clone)]
pub struct Snapshot {
    realm: u64,
    shape: Shape,
}
impl Snapshot {
    fn completion(&self) -> &Arc<Completion> {
        match &self.shape {
            Shape::Plain(c) => c,
            Shape::Chain { data, index } => &data.entries[*index].completion,
        }
    }
    pub fn is_signaled(&self) -> bool {
        self.completion().signaled()
    }
    fn query(&self, last_submitted: bool) -> u64 {
        match &self.shape {
            Shape::Plain(_) => 0,
            Shape::Chain { data, index } => {
                if last_submitted {
                    return data.entries[*index].sequence;
                }
                let context = data.entries[*index].context;
                let mut last = *index;
                while let Some(previous) = data.previous(last) {
                    if data.entries[previous].context != context {
                        break;
                    }
                    last = previous;
                }
                let entry = &data.entries[last];
                if entry.completion.signaled() {
                    entry.sequence
                } else {
                    entry.previous_sequence
                }
            }
        }
    }
}
impl Chain {
    fn previous(&self, index: usize) -> Option<usize> {
        self.entries[..index]
            .iter()
            .rposition(|entry| !entry.own.signaled())
    }
}

/// Private trusted-owner token, never encoded or granted to an application.
pub struct OwnerFence {
    realm: u64,
    leaf: Arc<HardwareLeaf>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wait {
    realm: u64,
    sequence: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputTicket {
    realm: u64,
    sequence: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitStatus {
    Pending,
    Ready { first_signaled: u32 },
    Expired,
}
impl WaitStatus {
    /// DRM service expiration is ETIME, not a transport/reply timeout.
    pub fn expiration_errno(self) -> Option<i32> {
        if self == Self::Expired {
            Some(-62)
        } else {
            None
        }
    }
}
struct Object {
    open: bool,
    current: Option<Snapshot>,
    reservation: Option<u64>,
    _charge: Charge,
}
struct WaitEntry {
    object: u32,
    point: u64,
    snapshot: Option<Snapshot>,
}
struct PendingWait {
    entries: Vec<WaitEntry>,
    flags: u32,
    deadline: i64,
    _charge: Charge,
}
struct Update {
    object: u32,
    payload: Snapshot,
}
struct OutputPlan {
    updates: Vec<Update>,
    _charge: Charge,
}

pub struct Engine {
    realm: u64,
    next_sequence: u64,
    next_context: AtomicU64,
    last_name: u32,
    lost: bool,
    budget: Arc<Budget>,
    signaled: Snapshot,
    objects: BTreeMap<u32, Object>,
    waits: BTreeMap<u64, PendingWait>,
    wait_entries: usize,
    plans: BTreeMap<u64, OutputPlan>,
}
impl Engine {
    pub fn new() -> Result<Self> {
        let realm = NEXT_ENGINE
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .map_err(|_| Error::Budget)?;
        let budget = Arc::new(Budget {
            bytes: AtomicUsize::new(0),
            fences: AtomicUsize::new(0),
        });
        let charge = budget.take(core::mem::size_of::<Completion>() + 32, 0)?;
        let signaled = Snapshot {
            realm,
            shape: Shape::Plain(Arc::new(Completion {
                leaves: Vec::new(),
                _charge: charge,
            })),
        };
        Ok(Self {
            realm,
            next_sequence: 0,
            next_context: AtomicU64::new(1),
            last_name: 0,
            lost: false,
            budget,
            signaled,
            objects: BTreeMap::new(),
            waits: BTreeMap::new(),
            wait_entries: 0,
            plans: BTreeMap::new(),
        })
    }
    fn live(&self) -> Result<()> {
        if self.lost { Err(Error::Lost) } else { Ok(()) }
    }
    fn sequence(&mut self) -> Result<u64> {
        self.next_sequence = self.next_sequence.checked_add(1).ok_or(Error::Budget)?;
        Ok(self.next_sequence)
    }
    pub fn metadata_bytes(&self) -> usize {
        self.budget.bytes.load(Ordering::Acquire)
    }
    pub fn hardware_fences(&self) -> usize {
        self.budget.fences.load(Ordering::Acquire)
    }
    pub fn pending_waits(&self) -> usize {
        self.waits.len()
    }
    pub fn pending_outputs(&self) -> usize {
        self.plans.len()
    }
    pub fn is_lost(&self) -> bool {
        self.lost
    }
    fn object(&self, id: u32) -> Result<&Object> {
        self.objects
            .get(&id)
            .filter(|o| o.open)
            .ok_or(Error::Handle)
    }
    fn writable(&self, id: u32) -> Result<&Object> {
        let o = self.object(id)?;
        if o.reservation.is_some() {
            Err(Error::Busy)
        } else {
            Ok(o)
        }
    }
    /// Use the existing lifetime core's fresh sync Id. Names cannot be reused.
    /// Publish both cores before returning a successful create reply.
    pub fn owner_insert(&mut self, id: Id, initially_signaled: bool) -> Result<()> {
        self.live()?;
        let id = id.raw();
        if id == 0 || id <= self.last_name {
            return Err(Error::Invalid);
        }
        if self.objects.len() >= crate::lifetime::MAX_OBJECTS {
            return Err(Error::Budget);
        }
        let charge = self.budget.take(core::mem::size_of::<Object>() + 64, 0)?;
        self.objects.insert(
            id,
            Object {
                open: true,
                current: initially_signaled.then(|| self.signaled.clone()),
                reservation: None,
                _charge: charge,
            },
        );
        self.last_name = id;
        Ok(())
    }
    pub fn destroy(&mut self, id: Id) -> Result<()> {
        self.live()?;
        self.writable(id.raw())?;
        self.objects.get_mut(&id.raw()).unwrap().open = false;
        self.collect_closed();
        Ok(())
    }
    fn resolve_from(signaled: &Snapshot, payload: &Snapshot, point: u64) -> Option<Snapshot> {
        if point == 0 {
            return Some(payload.clone());
        }
        let Shape::Chain { data, index } = &payload.shape else {
            return None;
        };
        if point > data.entries[*index].sequence {
            return None;
        }
        // Like chain walking, completed *contained* fences are skipped even
        // when an earlier dependency is still pending. Keep the containing
        // chain's previous sequence threshold when deciding where to stop.
        let mut index = *index;
        let context = data.entries[index].context;
        loop {
            if data.entries[index].context != context
                || data.entries[index].previous_sequence < point
            {
                return Some(Snapshot {
                    realm: payload.realm,
                    shape: Shape::Chain {
                        data: data.clone(),
                        index,
                    },
                });
            }
            let Some(previous) = data.previous(index) else {
                if let Some(tail) = &data.tail {
                    if !tail.signaled() {
                        return Some(Snapshot {
                            realm: payload.realm,
                            shape: Shape::Plain(tail.clone()),
                        });
                    }
                }
                return Some(signaled.clone());
            };
            index = previous;
        }
    }
    /// For actual submit inputs and transfer: missing publication is Invalid.
    /// WAIT_FOR_SUBMIT is implemented by begin_wait, not a fabricated fence.
    pub fn resolve(&self, point: Point) -> Result<Snapshot> {
        self.live()?;
        let current = self
            .object(point.handle)?
            .current
            .as_ref()
            .ok_or(Error::Invalid)?;
        Self::resolve_from(&self.signaled, current, point.value).ok_or(Error::Invalid)
    }
    fn completion(
        &self,
        previous: Option<&Snapshot>,
        incoming: &Snapshot,
    ) -> Result<Arc<Completion>> {
        if incoming.realm != self.realm {
            return Err(Error::Foreign);
        }
        let mut leaves = Vec::new();
        let upper = previous
            .map_or(0, |p| p.completion().leaves.len())
            .checked_add(incoming.completion().leaves.len())
            .ok_or(Error::Budget)?;
        if upper > MAX_HARDWARE_FENCES * 2 {
            return Err(Error::Budget);
        }
        leaves
            .try_reserve_exact(upper)
            .map_err(|_| Error::NoMemory)?;
        for completion in previous
            .into_iter()
            .map(Snapshot::completion)
            .chain(core::iter::once(incoming.completion()))
        {
            for leaf in &completion.leaves {
                if !leaf.signaled.load(Ordering::Acquire) {
                    leaves.push(leaf.clone());
                }
            }
        }
        leaves.sort_unstable_by_key(|leaf| leaf.id);
        leaves.dedup_by_key(|leaf| leaf.id);
        if leaves.is_empty() {
            return Ok(self.signaled.completion().clone());
        }
        let bytes = core::mem::size_of::<Completion>()
            + 32
            + leaves.capacity() * core::mem::size_of::<Arc<HardwareLeaf>>();
        let charge = self.budget.take(bytes, 0)?;
        Ok(Arc::new(Completion {
            leaves,
            _charge: charge,
        }))
    }
    fn append(
        &self,
        previous: Option<&Snapshot>,
        point: u64,
        incoming: &Snapshot,
    ) -> Result<Snapshot> {
        let completion = self.completion(previous, incoming)?;
        let mut sequence = point;
        let mut previous_sequence = 0;
        let mut context = None;
        let mut tail = None;
        let mut entries = Vec::new();
        if let Some(Snapshot {
            shape: Shape::Chain { data, index },
            ..
        }) = previous
        {
            sequence = sequence.max(data.entries[*index].sequence);
            if point > data.entries[*index].sequence {
                previous_sequence = data.entries[*index].sequence;
                context = Some(data.entries[*index].context);
            }
            // A duplicate/backward point begins a new chain context, retaining
            // all previous dependencies but not inventing completed progress.
            let existing = &data.entries[..=*index];
            // Chain walking can discard a completed contained fence even if
            // its earlier dependencies are pending. Flat entries retain their
            // original context/previous sequence, and full completion sets keep
            // every pending dependency after the intermediate node disappears.
            let retained = existing
                .iter()
                .filter(|entry| !entry.own.signaled())
                .count();
            entries
                .try_reserve_exact(retained + 1)
                .map_err(|_| Error::NoMemory)?;
            entries.extend(
                existing
                    .iter()
                    .filter(|entry| !entry.own.signaled())
                    .cloned(),
            );
            tail = data.tail.as_ref().filter(|tail| !tail.signaled()).cloned();
        } else if let Some(previous) = previous {
            if !previous.is_signaled() {
                tail = Some(previous.completion().clone());
            }
        }
        let context = match context {
            Some(context) => context,
            None => self
                .next_context
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
                .map_err(|_| Error::Budget)?,
        };
        if entries.len() >= wire::MAX_ARRAY {
            return Err(Error::Budget);
        }
        if entries.capacity() == 0 {
            entries.try_reserve_exact(1).map_err(|_| Error::NoMemory)?;
        }
        entries.push(ChainEntry {
            sequence,
            previous_sequence,
            context,
            own: incoming.completion().clone(),
            completion,
        });
        let charge = self.budget.take(
            core::mem::size_of::<Chain>()
                + 32
                + entries.capacity() * core::mem::size_of::<ChainEntry>(),
            0,
        )?;
        let index = entries.len() - 1;
        Ok(Snapshot {
            realm: self.realm,
            shape: Shape::Chain {
                data: Arc::new(Chain {
                    tail,
                    entries,
                    _charge: charge,
                }),
                index,
            },
        })
    }
    fn updates(&self, points: &[SubmitSync], incoming: &Snapshot) -> Result<Vec<Update>> {
        self.live()?;
        if points.len() > wire::MAX_ARRAY {
            return Err(Error::Budget);
        }
        if incoming.realm != self.realm {
            return Err(Error::Foreign);
        }
        let mut updates: Vec<Update> = Vec::new();
        updates
            .try_reserve_exact(points.len())
            .map_err(|_| Error::NoMemory)?;
        let mut proposed = BTreeMap::<u32, Snapshot>::new();
        for point in points {
            let o = self.writable(point.point.handle)?;
            if !point.timeline && point.point.value != 0 {
                return Err(Error::Invalid);
            }
            let previous = proposed.get(&point.point.handle).or(o.current.as_ref());
            let payload = if point.timeline {
                self.append(previous, point.point.value, incoming)?
            } else {
                incoming.clone()
            };
            proposed.insert(point.point.handle, payload.clone());
            updates.push(Update {
                object: point.point.handle,
                payload,
            });
        }
        Ok(updates)
    }
    fn publish(&mut self, updates: Vec<Update>) {
        for update in updates {
            self.objects.get_mut(&update.object).unwrap().current = Some(update.payload.clone());
            // Capture publication immediately. Waiting until poll would let a
            // subsequent reset/replacement silently change a wait's payload.
            for wait in self.waits.values_mut() {
                for entry in &mut wait.entries {
                    if entry.object == update.object && entry.snapshot.is_none() {
                        entry.snapshot =
                            Self::resolve_from(&self.signaled, &update.payload, entry.point);
                    }
                }
            }
        }
    }
    pub fn reset(&mut self, handles: &[u32]) -> Result<()> {
        self.live()?;
        if handles.is_empty() || handles.len() > wire::MAX_ARRAY {
            return Err(Error::Invalid);
        }
        for id in handles {
            self.writable(*id)?;
        }
        for id in handles {
            self.objects.get_mut(id).unwrap().current = None;
        }
        Ok(())
    }
    pub fn signal(&mut self, timeline: bool, points: &[Point]) -> Result<()> {
        if points.is_empty() || points.len() > wire::MAX_ARRAY {
            return Err(Error::Invalid);
        }
        let points: Vec<_> = points
            .iter()
            .map(|point| SubmitSync {
                timeline,
                point: *point,
            })
            .collect();
        let updates = self.updates(&points, &self.signaled)?;
        self.publish(updates);
        Ok(())
    }
    pub fn transfer(&mut self, source: Point, destination: Point) -> Result<()> {
        let payload = self.resolve(source)?;
        let updates = self.updates(
            &[SubmitSync {
                timeline: destination.value != 0,
                point: destination,
            }],
            &payload,
        )?;
        self.publish(updates);
        Ok(())
    }
    pub fn query(&self, handles: &[u32], last_submitted: bool) -> Result<Vec<u64>> {
        self.live()?;
        if handles.is_empty() || handles.len() > wire::MAX_ARRAY {
            return Err(Error::Invalid);
        }
        let mut values = Vec::new();
        values
            .try_reserve_exact(handles.len())
            .map_err(|_| Error::NoMemory)?;
        for id in handles {
            values.push(
                self.object(*id)?
                    .current
                    .as_ref()
                    .map_or(0, |p| p.query(last_submitted)),
            );
        }
        Ok(values)
    }
    /// Preallocate private fence metadata; this does not start or accept a job.
    pub fn owner_new_fence(&mut self) -> Result<(OwnerFence, Snapshot)> {
        self.live()?;
        let id = self.sequence()?;
        let charge = self
            .budget
            .take(core::mem::size_of::<HardwareLeaf>() + 32, 1)?;
        let leaf = Arc::new(HardwareLeaf {
            id,
            signaled: AtomicBool::new(false),
            _charge: charge,
        });
        let mut leaves = Vec::new();
        leaves.try_reserve_exact(1).map_err(|_| Error::NoMemory)?;
        leaves.push(leaf.clone());
        let charge = self.budget.take(
            core::mem::size_of::<Completion>()
                + 32
                + leaves.capacity() * core::mem::size_of::<Arc<HardwareLeaf>>(),
            0,
        )?;
        let payload = Snapshot {
            realm: self.realm,
            shape: Shape::Plain(Arc::new(Completion {
                leaves,
                _charge: charge,
            })),
        };
        Ok((
            OwnerFence {
                realm: self.realm,
                leaf,
            },
            payload,
        ))
    }
    /// Call only after actual checked completion of this fence's hardware work.
    /// It does not retire lifetime::Job, unmap memory, or reclaim DMA backing.
    pub fn owner_complete_after_verified_completion(&mut self, fence: &OwnerFence) -> Result<()> {
        if fence.realm != self.realm {
            return Err(Error::Foreign);
        }
        fence.leaf.signaled.store(true, Ordering::Release);
        Ok(())
    }
    /// Reserve output syncs and all allocation before the owner publishes work.
    pub fn owner_prepare_outputs(
        &mut self,
        points: &[SubmitSync],
        incoming: &Snapshot,
    ) -> Result<OutputTicket> {
        if self.plans.len() >= crate::lifetime::MAX_JOBS {
            return Err(Error::Budget);
        }
        let updates = self.updates(points, incoming)?;
        let charge = self.budget.take(
            core::mem::size_of::<OutputPlan>()
                + 64
                + updates.capacity() * core::mem::size_of::<Update>(),
            0,
        )?;
        let sequence = self.sequence()?;
        for update in &updates {
            self.objects.get_mut(&update.object).unwrap().reservation = Some(sequence);
        }
        self.plans.insert(
            sequence,
            OutputPlan {
                updates,
                _charge: charge,
            },
        );
        Ok(OutputTicket {
            realm: self.realm,
            sequence,
        })
    }
    fn plan(&self, ticket: OutputTicket) -> Result<&OutputPlan> {
        if ticket.realm != self.realm {
            return Err(Error::Foreign);
        }
        self.plans.get(&ticket.sequence).ok_or(Error::Stale)
    }
    /// Only after actual backend acceptance; this is not a submit implementation.
    pub fn owner_commit_outputs(&mut self, ticket: OutputTicket) -> Result<()> {
        self.live()?;
        self.plan(ticket)?;
        let plan = self.plans.remove(&ticket.sequence).unwrap();
        for update in &plan.updates {
            self.objects.get_mut(&update.object).unwrap().reservation = None;
        }
        self.publish(plan.updates);
        Ok(())
    }
    /// Safe only if work was never published. Uncertainty must quarantine.
    pub fn owner_cancel_unpublished_outputs(&mut self, ticket: OutputTicket) -> Result<()> {
        self.live()?;
        self.plan(ticket)?;
        let plan = self.plans.remove(&ticket.sequence).unwrap();
        for update in plan.updates {
            self.objects.get_mut(&update.object).unwrap().reservation = None;
        }
        Ok(())
    }
    pub fn owner_quarantine_outputs(&mut self, ticket: OutputTicket) -> Result<()> {
        self.plan(ticket)?;
        self.disconnect();
        Ok(())
    }
    pub fn begin_wait(
        &mut self,
        timeline: bool,
        points: &[Point],
        flags: u32,
        deadline: i64,
    ) -> Result<Wait> {
        self.live()?;
        if points.is_empty()
            || points.len() > wire::MAX_ARRAY
            || flags & !7 != 0
            || !timeline && flags & WAIT_AVAILABLE != 0
        {
            return Err(Error::Invalid);
        }
        if self.waits.len() >= MAX_WAITS
            || self
                .wait_entries
                .checked_add(points.len())
                .is_none_or(|n| n > MAX_WAIT_ENTRIES)
        {
            return Err(Error::Budget);
        }
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(points.len())
            .map_err(|_| Error::NoMemory)?;
        for point in points {
            if !timeline && point.value != 0 {
                return Err(Error::Invalid);
            }
            let o = self.object(point.handle)?;
            let snapshot = o
                .current
                .as_ref()
                .and_then(|p| Self::resolve_from(&self.signaled, p, point.value));
            if snapshot.is_none() && flags & (WAIT_FOR_SUBMIT | WAIT_AVAILABLE) == 0 {
                return Err(Error::Invalid);
            }
            entries.push(WaitEntry {
                object: point.handle,
                point: point.value,
                snapshot,
            });
        }
        let charge = self.budget.take(
            core::mem::size_of::<PendingWait>()
                + 64
                + entries.capacity() * core::mem::size_of::<WaitEntry>(),
            0,
        )?;
        let sequence = self.sequence()?;
        self.wait_entries += entries.len();
        self.waits.insert(
            sequence,
            PendingWait {
                entries,
                flags,
                deadline,
                _charge: charge,
            },
        );
        Ok(Wait {
            realm: self.realm,
            sequence,
        })
    }
    fn check_wait(&self, wait: Wait) -> Result<&PendingWait> {
        if wait.realm != self.realm {
            return Err(Error::Foreign);
        }
        self.waits.get(&wait.sequence).ok_or(Error::Stale)
    }
    fn remove_wait(&mut self, wait: Wait) {
        let pending = self.waits.remove(&wait.sequence).unwrap();
        self.wait_entries -= pending.entries.len();
        self.collect_closed();
    }
    /// Pending is not a reply. Caller releases its lock, arranges wakeup/timer,
    /// then polls again. Check conditions before the deadline, including zero-time probes.
    pub fn poll_wait(&mut self, wait: Wait, monotonic_now: i64) -> Result<WaitStatus> {
        let pending = self.check_wait(wait)?;
        if self.lost {
            self.remove_wait(wait);
            return Err(Error::Lost);
        }
        let available = pending.flags & WAIT_AVAILABLE != 0;
        let mut first = None;
        let mut ready = 0;
        for (index, entry) in pending.entries.iter().enumerate() {
            if entry
                .snapshot
                .as_ref()
                .is_some_and(|s| available || s.is_signaled())
            {
                first.get_or_insert(index as u32);
                ready += 1;
            }
        }
        let status =
            if ready == pending.entries.len() || ready != 0 && pending.flags & WAIT_ALL == 0 {
                WaitStatus::Ready {
                    first_signaled: first.unwrap(),
                }
            } else if monotonic_now >= pending.deadline {
                WaitStatus::Expired
            } else {
                WaitStatus::Pending
            };
        if status != WaitStatus::Pending {
            self.remove_wait(wait);
        }
        Ok(status)
    }
    /// Drops only wait metadata after a reply endpoint is gone; never cancels GPU work.
    pub fn abandon_wait(&mut self, wait: Wait) -> Result<()> {
        self.check_wait(wait)?;
        self.remove_wait(wait);
        Ok(())
    }
    fn collect_closed(&mut self) {
        self.objects.retain(|id, object| {
            object.open
                || object.reservation.is_some()
                || self.waits.values().any(|wait| {
                    wait.entries
                        .iter()
                        .any(|e| e.object == *id && e.snapshot.is_none())
                })
        });
    }
    /// No fence becomes signaled and no lifetime/DMA custody changes on channel loss.
    pub fn disconnect(&mut self) {
        self.lost = true;
    }
    /// The trusted owner has independently proved quiescence/reset. This only
    /// releases sync metadata; lifetime and DMA reclamation remain separate.
    pub fn owner_release_after_quiescence(&mut self) {
        self.disconnect();
        self.plans.clear();
        self.objects.clear();
        // Wait tickets remain pollable as Lost, not counterfeit completions.
    }
}
