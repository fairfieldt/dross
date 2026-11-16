// SPDX-License-Identifier: GPL-2.0-or-later
//! Trusted-owner VM/BO custody. Wire IDs and physical addresses never enter this API.
//!
//! G14 handoff, binding and cached teardown: Aurora fc0a0695 mmu.rs, pgtable.rs.
//! VM windows/access flags: file.rs; timestamp alias: gpu.rs:1503-1515.
//! CPU views are Normal WB throughout; UAT attributes below are device selectors.
use super::*;
use crate::{bo, owner::FlushSnapshot};
use apple_agx::handoff::FlushSlot;

#[path = "bind_set.rs"]
mod bind_set;
#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
#[path = "va.rs"]
mod va;
pub(crate) use bind_set::{BindRange, BindSet, DesiredBind, PreservedBind};
#[path = "rows.rs"]
mod rows;
pub(crate) use rows::LedgerCounts;

const KERNEL_MIN: u64 = 0x20000000;
const TVB_ALIGN: u64 = 0x8000;
const TIMESTAMP_END: u64 = 0xffffffae14000000;
const MAX_FLUSH_BYTES: u64 = u16::MAX as u64 * PAGE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VmId {
    slot: u8,
    generation: u64,
}
impl VmId {
    pub fn slot(self) -> u8 {
        self.slot
    }
    pub fn generation(self) -> u64 {
        self.generation
    }
}
#[must_use = "retain the failed VM token with its realm; no implicit reclaim"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VmCreateFailure {
    pub error: Error,
    pub vm: Option<VmId>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct BackingId(u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MappingId(u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UnmapId(u64);

/// The owner completes this token only after its real queue event/stamp proof.
/// Dropping it does not cancel exposure, decrement a use, or release backing.
#[must_use = "an exposed VM use needs actual completion or remains pinned"]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UseLease {
    nonce: u64,
    vm: VmId,
}
#[must_use = "firmware metadata remains referenced until actual completion"]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OwnerUseLease {
    nonce: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VmConfig {
    start: u64,
    split: u64,
    end: u64,
}
impl VmConfig {
    pub fn new(kernel_start: u64, kernel_end: u64) -> Result<Self, Error> {
        if kernel_start < PAGE
            || kernel_end > UNKNOWN_PAGE
            || kernel_start % PAGE != 0
            || kernel_end % PAGE != 0
            || kernel_end
                .checked_sub(kernel_start)
                .is_none_or(|size| size < KERNEL_MIN)
        {
            return Err(Error::InvalidArgs);
        }
        let start = kernel_start
            .checked_add(TVB_ALIGN - 1)
            .ok_or(Error::OutOfRange)?
            & !(TVB_ALIGN - 1);
        let end = kernel_end & !(TVB_ALIGN - 1);
        let half = ((end - start) / 2) & !(TVB_ALIGN - 1);
        if half == 0 {
            return Err(Error::InvalidArgs);
        }
        Ok(Self {
            start,
            split: start + half,
            end,
        })
    }
    pub fn kernel_range(self) -> (u64, u64) {
        (self.start, self.end)
    }
    fn application_range(self, address: u64, bytes: u64) -> Result<(), Error> {
        let range = protocol(PageRange::new(protocol(GpuVa::new(address))?, bytes))?;
        if address != range.start().raw()
            || address < PAGE
            || range.end_raw() > UNKNOWN_PAGE
            || (address < self.end && self.start < range.end_raw())
        {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GpuAccess {
    Read,
    Write,
    ReadWrite,
}
impl GpuAccess {
    fn protection(self) -> Protection {
        match self {
            Self::Read => Protection::GpuRead,
            Self::Write => Protection::GpuWrite,
            Self::ReadWrite => Protection::GpuReadWrite,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MapRequest {
    pub address: u64,
    pub offset: u64,
    pub bytes: u64,
    pub access: GpuAccess,
    pub single_page: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OwnerRole {
    FirmwarePrivate,
    FirmwareShared,
    FirmwareGpuReadOnly,
    /// TVB blocks, heap metadata, tilemap, preemption, aux framebuffer: GPU-only, Shared2.
    GpuShared,
    /// TVB page/block lists and TPC: firmware+GPU read/write, Cached.
    GpuFirmwareCached,
}
impl OwnerRole {
    fn mapping(self) -> (Protection, MemoryAttr) {
        match self {
            Self::FirmwarePrivate => (Protection::FirmwareReadWrite, MemoryAttr::Cached),
            Self::FirmwareShared => (Protection::FirmwareReadWrite, MemoryAttr::Shared),
            Self::FirmwareGpuReadOnly => (Protection::FirmwareReadWriteGpuRead, MemoryAttr::Cached),
            Self::GpuShared => (Protection::GpuReadWrite, MemoryAttr::Shared),
            Self::GpuFirmwareCached => (Protection::FirmwareGpuReadWrite, MemoryAttr::Cached),
        }
    }
    fn upper_usage(self) -> Option<Usage> {
        match self {
            Self::FirmwarePrivate => Some(Usage::Private),
            Self::FirmwareShared => Some(Usage::Shared),
            Self::FirmwareGpuReadOnly => Some(Usage::GpuReadOnly),
            _ => None,
        }
    }
}

/// Composed backing has one ordinary CPU Memory view, not a fictitious physical span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OwnerBuffer {
    backing: BackingId,
    mapping: MappingId,
    memory: Handle,
    cpu: u64,
    address: u64,
    bytes: u64,
}
impl OwnerBuffer {
    /// A detached value for host tests of bookkeeping; it names no real backing.
    #[cfg(test)]
    pub(crate) fn detached(id: u64, bytes: u64) -> Self {
        Self {
            backing: BackingId(id),
            mapping: MappingId(id),
            memory: Handle(0),
            cpu: 0,
            address: 0,
            bytes,
        }
    }
    pub fn backing(self) -> BackingId {
        self.backing
    }
    pub fn mapping(self) -> MappingId {
        self.mapping
    }
    pub fn memory(self) -> Handle {
        self.memory
    }
    pub fn cpu_address(self) -> u64 {
        self.cpu
    }
    pub fn gpu_address(self) -> u64 {
        self.address
    }
    pub fn len(self) -> u64 {
        self.bytes
    }
    pub fn region(self) -> Result<wire::Region, Error> {
        protocol(wire::Region::new(
            protocol(GpuVa::new(self.address))?,
            self.bytes,
        ))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TimestampAlias {
    pub mapping: MappingId,
    pub address: u64,
    pub bytes: u64,
}
impl TimestampAlias {
    pub fn region(self) -> Result<wire::Region, Error> {
        protocol(wire::Region::new(
            protocol(GpuVa::new(self.address))?,
            self.bytes,
        ))
    }
}
#[must_use = "failed imports return custody of every private pin"]
pub(crate) struct ImportFailure {
    pub error: Error,
    pub backing: bo::Buffer,
}
impl core::fmt::Debug for ImportFailure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ImportFailure")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Realm {
    Vm(VmId),
    Kernel,
    Timestamp,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VmPhase {
    Prepared,
    Published,
    Retired,
    Quarantined,
}
struct ClientVm {
    id: VmId,
    config: VmConfig,
    lower: u64,
    phase: VmPhase,
    root_visible: bool,
    arenas: [Arena; 2],
    uses: Vec<u64>,
    unmap: Option<UnmapId>,
    revision: u64,
    retire_observed: Option<u32>,
}
#[derive(Default)]
struct VmRetireAttempt {
    current: Option<u32>,
    changed: bool,
}
impl VmRetireAttempt {
    /// Called inside the existing peer lock, using that lock's fresh snapshot.
    /// Job completion, context invalidation and cache flush do not detach ASC.
    fn remove<P: Publication>(
        &mut self,
        writer: &mut P,
        root: [u64; 8],
        expected: [u64; 128],
        slot: u8,
        current: u32,
    ) -> Result<(), Error> {
        self.current = Some(current);
        if current == slot as u32 {
            return Err(Error::ShouldWait);
        }
        self.changed = true;
        change_context(writer, root, expected, slot, 0)
    }
}
fn ordinary(backing: &Backing) -> Result<Handle, Error> {
    if backing.released || backing.releasing || backing.uncertain {
        return Err(Error::Busy);
    }
    Ok(backing.memory)
}
struct Backing {
    id: BackingId,
    value: bo::Buffer,
    spans: Vec<bo::Span>,
    memory: Handle,
    bytes: u64,
    cpu: Option<u64>,
    visible: bool,
    uncertain: bool,
    released: bool,
    releasing: bool,
    owner_only: bool,
}
struct Binding {
    id: MappingId,
    realm: Realm,
    backing: BackingId,
    runs: Vec<PteRun>,
    uncertain: bool,
    reservation: Option<va::Reservation>,
}
struct Cut {
    binding: usize,
    remaining: Vec<PteRun>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RetirePhase {
    Prepared,
    Flushing,
    Remove,
    Complete,
    Quarantined,
}
struct Retirement {
    id: UnmapId,
    realm: Realm,
    lower: u64,
    cuts: Vec<Cut>,
    runs: Vec<PteRun>,
    chunks: Vec<PageRange>,
    next_chunk: usize,
    request: Option<FlushRequest>,
    ring_target: Option<u32>,
    ring_consumed: bool,
    phase: RetirePhase,
    error: Option<Error>,
}
struct OwnerUse {
    nonce: u64,
    mappings: Vec<MappingId>,
}

/// Request sequence identifies one exact handoff record and one ring packet.
/// The caller must enqueue the packet exactly once, retain it on uncertainty,
/// and report the actual producer target and observed firmware consumer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FlushRequest {
    pub unmap: UnmapId,
    pub sequence: u64,
    pub slot: u8,
    pub address: u64,
    pub bytes: u64,
    pub packet: [u8; 0x14],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnmapProgress {
    NeedsFirmwareFlush(FlushRequest),
    WaitingFirmware,
    Complete,
}

pub(super) struct Clients {
    next: u64,
    vms: Vec<ClientVm>,
    backings: Vec<Backing>,
    bindings: Vec<Binding>,
    retirements: Vec<Option<Retirement>>,
    owner_uses: Vec<OwnerUse>,
    va: va::Pool,
    /// Allocation/import failures are retained, never silently dropped or reclaimed.
    orphans: Vec<bo::Buffer>,
    timestamp: Arena,
    timestamp_unmap: Option<UnmapId>,
    timestamp_quarantined: bool,
    kernel_unmap: Option<UnmapId>,
    kernel_quarantined: bool,
    identity_uncertain: bool,
    backing_receipts: rows::Recent,
    unmap_receipts: rows::Recent,
}
impl Clients {
    pub(super) fn new() -> Self {
        Self {
            next: 1,
            vms: Vec::new(),
            backings: Vec::new(),
            bindings: Vec::new(),
            retirements: Vec::new(),
            owner_uses: Vec::new(),
            va: va::Pool::new(),
            orphans: Vec::new(),
            timestamp: Arena {
                next: TIMESTAMP_BASE,
                end: TIMESTAMP_END,
            },
            timestamp_unmap: None,
            timestamp_quarantined: false,
            identity_uncertain: false,
            backing_receipts: rows::Recent::new(),
            unmap_receipts: rows::Recent::new(),
            kernel_unmap: None,
            kernel_quarantined: false,
        }
    }
    /// Whether this ledger can go to the next run (RESTART.md, stop step 4a): every VM retired and unused,
    /// nothing bound, in use, being retired or released, no unmap pending or quarantined, identity certain.
    pub(super) fn settled(&self) -> bool {
        self.unsettled().is_none()
    }
    /// The first thing that keeps this ledger from being settled, for the log.
    pub(super) fn unsettled(&self) -> Option<&'static str> {
        let checks: [(bool, &'static str); 9] = [
            (self.vms.iter().all(|vm| {
                vm.phase == VmPhase::Retired && !vm.root_visible && vm.uses.is_empty() && vm.unmap.is_none()
            }), "a VM is not retired"),
            (self.backings.iter().all(|backing| backing.released && !backing.uncertain), "a backing is not released"),
            (self.bindings.iter().all(|binding| binding.runs.is_empty() && !binding.uncertain), "a binding is mapped"),
            // A finished retirement stays in its row as Complete; only an unfinished one holds the ledger
            // (LedgerCounts::pending_retirements counts the same way).
            (self.retirements.iter().flatten().all(|ticket| ticket.phase == RetirePhase::Complete),
             "a retirement is in progress"),
            (self.owner_uses.is_empty(), "an owner use is open"),
            (self.timestamp_unmap.is_none() && !self.timestamp_quarantined, "the timestamp unmap is pending"),
            (self.kernel_unmap.is_none() && !self.kernel_quarantined, "the kernel unmap is pending"),
            (!self.identity_uncertain, "the client identity is uncertain"),
            (true, ""),
        ];
        checks.into_iter().find(|(ok, _)| !ok).map(|(_, why)| why)
    }
    /// A settled ledger for the next run: what it must not repeat. Ids come from `next`, so no retired VM's
    /// generation or receipt is issued again; firmware timestamp addresses come from the arena's cursor.
    /// Retired rows, released backings, receipts and free VA extents stay behind: the next run does not
    /// reuse those ranges, and orphans and table pages stay pinned by the kernel and among the blocks.
    pub(super) fn export(&self, out: &mut Writer) -> Result<(), Error> {
        if !self.settled() {
            return Err(Error::Busy);
        }
        out.u64(self.next).u64(self.timestamp.next).u64(self.timestamp.end);
        Ok(())
    }
    pub(super) fn adopt(from: &mut Reader) -> Result<Self, Error> {
        let mut clients = Self::new();
        let field = |value: Option<u64>| value.ok_or(Error::InvalidArgs);
        let (next, timestamp, end) = (field(from.u64())?, field(from.u64())?, field(from.u64())?);
        if next == 0 || end != TIMESTAMP_END || !(TIMESTAMP_BASE..=TIMESTAMP_END).contains(&timestamp) {
            return Err(Error::InvalidArgs);
        }
        clients.next = next;
        clients.timestamp.next = timestamp;
        Ok(clients)
    }
    fn nonce(&mut self) -> Result<u64, Error> {
        let value = self.next;
        self.next = value.checked_add(1).ok_or(Error::NoResources)?;
        Ok(value)
    }
    pub(super) fn slot_reserved(&self, slot: u8) -> bool {
        self.vms
            .iter()
            .any(|vm| vm.id.slot == slot && vm.phase != VmPhase::Retired)
    }
    fn reserve_binding_row(&mut self) -> Result<usize, Error> {
        if let Some(index) = (0..self.bindings.len()).find(|index| self.binding_reusable(*index)) {
            return Ok(index);
        }
        self.bindings.try_reserve(1).map_err(|_| Error::NoMemory)?;
        Ok(self.bindings.len())
    }
    fn binding_reusable(&self, index: usize) -> bool {
        let binding = &self.bindings[index];
        binding.runs.is_empty()
            && !binding.uncertain
            && binding.reservation.is_none()
            && !self
                .owner_uses
                .iter()
                .any(|lease| lease.mappings.contains(&binding.id))
            && !self.retirements.iter().flatten().any(|ticket| {
                ticket.phase != RetirePhase::Complete
                    && ticket.cuts.iter().any(|cut| cut.binding == index)
            })
    }
    fn put_binding(&mut self, index: usize, binding: Binding) {
        if index == self.bindings.len() {
            self.bindings.push(binding);
        } else {
            self.bindings[index] = binding;
        }
    }
    fn reserve_retirement_row(&mut self) -> Result<usize, Error> {
        if let Some(index) = self.retirements.iter().position(|ticket| {
            ticket
                .as_ref()
                .is_some_and(|ticket| ticket.phase == RetirePhase::Complete)
        }) {
            return Ok(index);
        }
        self.retirements
            .try_reserve(1)
            .map_err(|_| Error::NoMemory)?;
        Ok(self.retirements.len())
    }
    fn put_retirement(&mut self, index: usize, ticket: Retirement) {
        if index == self.retirements.len() {
            self.retirements.push(Some(ticket));
        } else {
            self.retirements[index] = Some(ticket);
        }
    }
    fn prepare_vm<M: Memory>(
        &mut self,
        tables: &mut Tables<M>,
        config: VmConfig,
        legacy: bool,
    ) -> Result<VmId, VmCreateFailure> {
        let admission = (|| {
            let row = self.vms.iter().position(|vm| {
                vm.phase == VmPhase::Retired
                    && !vm.root_visible
                    && vm.uses.is_empty()
                    && vm.unmap.is_none()
            });
            if row.is_none() {
                self.vms.try_reserve(1).map_err(|_| Error::NoMemory)?;
            }
            let slot = (1..64)
                .find(|slot| !self.slot_reserved(*slot) && !(*slot == 1 && legacy))
                .ok_or(Error::NoResources)?;
            Ok((
                row,
                VmId {
                    slot,
                    generation: self.nonce()?,
                },
            ))
        })();
        let (row, id) = admission.map_err(|error| VmCreateFailure { error, vm: None })?;
        // Record the actual reserved slot before any possible private handle or
        // page-table allocation, so failure custody remains attributable.
        let state = ClientVm {
            id,
            config,
            lower: 0,
            phase: VmPhase::Quarantined,
            root_visible: false,
            arenas: [
                Arena {
                    next: config.start,
                    end: config.split,
                },
                Arena {
                    next: config.split,
                    end: config.end,
                },
            ],
            uses: Vec::new(),
            unmap: None,
            revision: 1,
            retire_observed: None,
        };
        if let Some(row) = row {
            self.vms[row] = state;
        } else {
            self.vms.push(state);
        }
        let result = (|| {
            let lower = tables.new_table(1)?;
            self.vm_mut(id)?.lower = lower;
            let dummy = tables.new_dummy()?;
            tables.map_with(
                protocol(GpuVa::new(UNKNOWN_PAGE))?,
                dummy,
                PAGE,
                Protection::GpuReadWrite,
                MemoryAttr::Shared,
                lower,
            )
        })();
        if let Err(error) = result {
            self.quarantine(Realm::Vm(id));
            return Err(VmCreateFailure {
                error,
                vm: Some(id),
            });
        }
        self.vm_mut(id)
            .map_err(|error| VmCreateFailure {
                error,
                vm: Some(id),
            })?
            .phase = VmPhase::Prepared;
        Ok(id)
    }
    fn vm(&self, id: VmId) -> Result<&ClientVm, Error> {
        self.vms
            .iter()
            .find(|vm| vm.id == id)
            .ok_or(Error::NotFound)
    }
    fn vm_mut(&mut self, id: VmId) -> Result<&mut ClientVm, Error> {
        self.vms
            .iter_mut()
            .find(|vm| vm.id == id)
            .ok_or(Error::NotFound)
    }
    fn ready_to_retire_vm(&self, id: VmId) -> Result<(), Error> {
        self.realm_available(Realm::Vm(id))?;
        self.idle(Realm::Vm(id))?;
        if self
            .bindings
            .iter()
            .any(|map| map.realm == Realm::Vm(id) && (!map.runs.is_empty() || map.uncertain))
        {
            return Err(Error::Busy);
        }
        self.va.check_retire_vm(id)
    }
    fn retire_published_vm_with(
        &mut self,
        id: VmId,
        attempt: &mut VmRetireAttempt,
        transaction: impl FnOnce(&mut VmRetireAttempt) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.ready_to_retire_vm(id)?;
        if self.vm(id)?.phase != VmPhase::Published {
            return Err(Error::Busy);
        }
        if let Err(error) = transaction(attempt) {
            if attempt.changed {
                self.identity_uncertain = true;
                self.quarantine(Realm::Vm(id));
            }
            return Err(error);
        }
        self.va.retire_vm(id)?;
        let vm = self.vm_mut(id)?;
        vm.root_visible = false;
        vm.phase = VmPhase::Retired;
        Ok(())
    }
    fn record_retire_observation(&mut self, id: VmId, current: u32) -> Result<bool, Error> {
        let vm = self.vm_mut(id)?;
        let report = current == id.slot as u32 && vm.retire_observed != Some(current);
        vm.retire_observed = Some(current);
        Ok(report)
    }
    fn backing(&self, id: BackingId) -> Result<&Backing, Error> {
        self.backings
            .iter()
            .find(|value| value.id == id)
            .ok_or(Error::NotFound)
    }
    fn backing_mut(&mut self, id: BackingId) -> Result<&mut Backing, Error> {
        self.backings
            .iter_mut()
            .find(|value| value.id == id)
            .ok_or(Error::NotFound)
    }
    fn mark_visible(&mut self, id: BackingId) -> Result<(), Error> {
        let storage = self.backing_mut(id)?;
        storage.uncertain = true;
        if !storage.visible {
            storage.value.owner_mark_may_be_visible()?;
            storage.visible = true;
        }
        Ok(())
    }
    fn realm_available(&self, realm: Realm) -> Result<(), Error> {
        match realm {
            Realm::Vm(id) => {
                let vm = self.vm(id)?;
                if !matches!(vm.phase, VmPhase::Prepared | VmPhase::Published) || vm.unmap.is_some()
                {
                    return Err(Error::Busy);
                }
            }
            Realm::Timestamp if self.timestamp_quarantined || self.timestamp_unmap.is_some() => {
                return Err(Error::Busy);
            }
            Realm::Timestamp => (),
            Realm::Kernel if self.kernel_quarantined || self.kernel_unmap.is_some() => {
                return Err(Error::Busy);
            }
            Realm::Kernel => (),
        }
        Ok(())
    }
    /// Whether the owner may touch the binding at `row` through its CPU view. A pending unmap excludes only the
    /// bindings it cuts: the kernel realm's one unmap at a time is often another realm's queue teardown, while every
    /// running job reads its own queue's stamps and pointers. Refusing those failed every realm on hallow
    /// (results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-0531: a stop retiring Quake's queue while windowd's job
    /// finished). A quarantined realm, or a VM no longer published, still refuses everything.
    fn binding_available(&self, realm: Realm, row: usize) -> Result<(), Error> {
        let pending = match realm {
            Realm::Vm(id) => {
                let vm = self.vm(id)?;
                if !matches!(vm.phase, VmPhase::Prepared | VmPhase::Published) {
                    return Err(Error::Busy);
                }
                vm.unmap
            }
            Realm::Timestamp if self.timestamp_quarantined => return Err(Error::Busy),
            Realm::Timestamp => self.timestamp_unmap,
            Realm::Kernel if self.kernel_quarantined => return Err(Error::Busy),
            Realm::Kernel => self.kernel_unmap,
        };
        let Some(id) = pending else {
            return Ok(());
        };
        let cut = self
            .retirements
            .iter()
            .flatten()
            .find(|retirement| retirement.id == id)
            .is_none_or(|retirement| retirement.cuts.iter().any(|cut| cut.binding == row));
        if cut { Err(Error::Busy) } else { Ok(()) }
    }
    fn idle(&self, realm: Realm) -> Result<(), Error> {
        match realm {
            Realm::Vm(id) if !self.vm(id)?.uses.is_empty() => Err(Error::ShouldWait),
            // Firmware timestamp pointers may belong to any outstanding command.
            Realm::Timestamp | Realm::Kernel if self.vms.iter().any(|vm| !vm.uses.is_empty()) => {
                Err(Error::ShouldWait)
            }
            _ => Ok(()),
        }
    }
    fn retirement_idle(&self, retirement: &Retirement) -> Result<(), Error> {
        self.idle(retirement.realm)?;
        if self.owner_uses.iter().any(|lease| {
            retirement
                .cuts
                .iter()
                .any(|cut| lease.mappings.contains(&self.bindings[cut.binding].id))
        }) {
            return Err(Error::ShouldWait);
        }
        Ok(())
    }
    fn commit_retirement(&mut self, retirement: &mut Retirement) -> Result<(), Error> {
        if retirement.phase != RetirePhase::Complete {
            return Err(Error::Busy);
        }
        let owner = match retirement.realm {
            Realm::Vm(vm) => self.vm(vm)?.unmap,
            Realm::Kernel => self.kernel_unmap,
            Realm::Timestamp => self.timestamp_unmap,
        };
        if owner != Some(retirement.id) {
            return Err(Error::AccessDenied);
        }
        let revision = match retirement.realm {
            Realm::Vm(vm) => Some(
                self.vm(vm)?
                    .revision
                    .checked_add(1)
                    .ok_or(Error::NoResources)?,
            ),
            _ => None,
        };
        for cut in &mut retirement.cuts {
            let reservation = if cut.remaining.is_empty() {
                self.bindings[cut.binding].reservation
            } else {
                None
            };
            if let Some(reservation) = reservation {
                self.va.release(reservation)?;
                self.bindings[cut.binding].reservation = None;
            }
            self.bindings[cut.binding].runs = core::mem::take(&mut cut.remaining);
        }
        match retirement.realm {
            Realm::Vm(vm) => {
                let state = self.vm_mut(vm)?;
                state.unmap = None;
                state.revision = revision.ok_or(Error::AccessDenied)?;
            }
            Realm::Kernel => self.kernel_unmap = None,
            Realm::Timestamp => self.timestamp_unmap = None,
        }
        self.unmap_receipts.record(retirement.id.0);
        Ok(())
    }
    fn quarantine(&mut self, realm: Realm) {
        match realm {
            Realm::Vm(id) => {
                if let Ok(vm) = self.vm_mut(id) {
                    vm.phase = VmPhase::Quarantined;
                }
            }
            Realm::Timestamp => self.timestamp_quarantined = true,
            Realm::Kernel => self.kernel_quarantined = true,
        }
        for binding in &mut self.bindings {
            if binding.realm == realm {
                binding.uncertain = true;
                if let Some(backing) = self
                    .backings
                    .iter_mut()
                    .find(|value| value.id == binding.backing)
                {
                    backing.uncertain = true;
                }
            }
        }
    }
}

fn checked_spans(bytes: u64, spans: &[bo::Span]) -> Result<(), Error> {
    if bytes == 0 || bytes > bo::MAX_BO_BYTES || bytes % PAGE != 0 || spans.is_empty() {
        return Err(Error::InvalidArgs);
    }
    let mut expected = 0;
    for (index, span) in spans.iter().enumerate() {
        if span.offset != expected
            || span.bytes == 0
            || (span.physical | span.bytes) % PAGE != 0
            || span.physical < 1 << 32
            || span
                .physical
                .checked_add(span.bytes)
                .is_none_or(|end| end > PHYSICAL_LIMIT)
            || spans[..index].iter().any(|old| {
                span.physical < old.physical + old.bytes
                    && old.physical < span.physical + span.bytes
            })
        {
            return Err(Error::InvalidArgs);
        }
        expected = expected.checked_add(span.bytes).ok_or(Error::OutOfRange)?;
    }
    if expected != bytes {
        return Err(Error::OutOfRange);
    }
    Ok(())
}

fn runs_for(
    spans: &[bo::Span],
    total: u64,
    address: u64,
    offset: u64,
    bytes: u64,
    single_page: bool,
    protection: Protection,
    attr: MemoryAttr,
) -> Result<Vec<PteRun>, Error> {
    checked_spans(total, spans)?;
    let range = protocol(PageRange::new(protocol(GpuVa::new(address))?, bytes))?;
    if offset % PAGE != 0
        || offset
            .checked_add(if single_page { PAGE } else { bytes })
            .is_none_or(|end| end > total)
    {
        return Err(Error::OutOfRange);
    }
    let mut result = Vec::new();
    result
        .try_reserve_exact(spans.len())
        .map_err(|_| Error::NoMemory)?;
    if single_page {
        let span = spans
            .iter()
            .find(|span| offset >= span.offset && offset < span.offset + span.bytes)
            .ok_or(Error::OutOfRange)?;
        result.push(PteRun {
            address: range.start(),
            physical: span.physical + offset - span.offset,
            bytes,
            repeat: true,
            protection,
            attr,
        });
    } else {
        let end = offset + bytes;
        for span in spans {
            let start = offset.max(span.offset);
            let stop = end.min(span.offset + span.bytes);
            if start < stop {
                result.push(PteRun {
                    address: protocol(GpuVa::new(range.start().raw() + start - offset))?,
                    physical: span.physical + start - span.offset,
                    bytes: stop - start,
                    repeat: false,
                    protection,
                    attr,
                });
            }
        }
    }
    Ok(result)
}

/// Root publication/removal checks the entire inherited and owned ledger both
/// before and after its only permitted slot mutation. No other slot is touched.
fn change_context<P: Publication>(
    writer: &mut P,
    root: [u64; 8],
    expected: [u64; 128],
    slot: u8,
    value: u64,
) -> Result<(), Error> {
    if slot == 0 || slot >= 64 {
        return Err(Error::AccessDenied);
    }
    for (index, word) in root.into_iter().enumerate() {
        if writer.root(index)? != word {
            return Err(Error::AccessDenied);
        }
    }
    for (index, word) in expected.into_iter().enumerate() {
        if writer.context(index)? != word {
            return Err(Error::AccessDenied);
        }
    }
    writer.barrier();
    writer.set_context(slot, value, 0)?;
    writer.barrier();
    writer.invalidate()?;
    writer.barrier();
    for (index, word) in root.into_iter().enumerate() {
        if writer.root(index)? != word {
            return Err(Error::AccessDenied);
        }
    }
    for (index, word) in expected.into_iter().enumerate() {
        let required = if index == slot as usize * 2 {
            value
        } else {
            word
        };
        if writer.context(index)? != required {
            return Err(Error::AccessDenied);
        }
    }
    Ok(())
}

fn clip(run: PteRun, start: u64, end: u64) -> Result<PteRun, Error> {
    if start < run.address.raw() || end > run.address.raw() + run.bytes || start >= end {
        return Err(Error::OutOfRange);
    }
    Ok(PteRun {
        address: protocol(GpuVa::new(start))?,
        physical: run.physical_at(start - run.address.raw()),
        bytes: end - start,
        ..run
    })
}
fn flush_chunks(runs: &[PteRun]) -> Result<Vec<PageRange>, Error> {
    let mut result = Vec::<PageRange>::new();
    for run in runs.iter().filter(|run| run.attr == MemoryAttr::Cached) {
        let mut at = run.address.raw();
        let end = at + run.bytes;
        while at < end {
            // Merge adjacent scatter pieces where the wire length still fits.
            if let Some(last) = result.last_mut() {
                if last.end_raw() == at && last.size() < MAX_FLUSH_BYTES {
                    let added = (end - at).min(MAX_FLUSH_BYTES - last.size());
                    *last = protocol(PageRange::new(last.start(), last.size() + added))?;
                    at += added;
                    continue;
                }
            }
            result.try_reserve(1).map_err(|_| Error::NoMemory)?;
            let size = (end - at).min(MAX_FLUSH_BYTES);
            result.push(protocol(PageRange::new(protocol(GpuVa::new(at))?, size))?);
            at += size;
        }
    }
    Ok(result)
}

/// Injectable ordering/cache boundary. Methods neither wait for a ring nor
/// sleep; a caller releases its UAT borrow before driving transport progress.
trait RetireIo {
    fn verify(&self, runs: &[PteRun], lower: u64) -> Result<(), Error>;
    fn edit(&mut self, runs: &[PteRun], lower: u64, attr: Option<MemoryAttr>) -> Result<(), Error>;
    fn invalidate(&mut self) -> Result<(), Error>;
    fn current(&self) -> Result<u32, Error>;
    fn arm(&self, slot: u8, range: PageRange) -> Result<(), Error>;
    fn record(&self, slot: u8) -> Result<FlushSnapshot, Error>;
    fn finish(&self, slot: u8, range: PageRange) -> Result<(), Error>;
}
struct NativeRetireIo<'a> {
    tables: &'a mut Tables<NativeMemory>,
    preflight: &'a Preflight,
    maintenance: Handle,
    root: [u64; 8],
    ttbat: [u64; 128],
}
impl RetireIo for NativeRetireIo<'_> {
    fn verify(&self, runs: &[PteRun], lower: u64) -> Result<(), Error> {
        self.tables.verify_runs(runs, lower)
    }
    fn edit(&mut self, runs: &[PteRun], lower: u64, attr: Option<MemoryAttr>) -> Result<(), Error> {
        self.tables.edit_runs(runs, lower, attr)
    }
    fn invalidate(&mut self) -> Result<(), Error> {
        self.tables.memory.barrier();
        sys::device_translation_invalidate(self.maintenance)?;
        self.tables.memory.barrier();
        Ok(())
    }
    fn current(&self) -> Result<u32, Error> {
        self.preflight
            .under_owned_handoff(self.root, self.ttbat, |snapshot| {
                Ok(snapshot.current_context)
            })
    }
    fn arm(&self, slot: u8, range: PageRange) -> Result<(), Error> {
        self.preflight.arm_flush(slot, range)
    }
    fn record(&self, slot: u8) -> Result<FlushSnapshot, Error> {
        self.preflight.flush_record(slot)
    }
    fn finish(&self, slot: u8, range: PageRange) -> Result<(), Error> {
        self.preflight.finish_flush(slot, range)
    }
}
impl Retirement {
    fn slot(&self) -> u8 {
        match self.realm {
            Realm::Vm(vm) => vm.slot,
            Realm::Kernel | Realm::Timestamp => 64,
        }
    }
    fn step(&mut self, io: &mut impl RetireIo, bound: bool) -> Result<UnmapProgress, Error> {
        let result = self.advance(io, bound);
        if let Err(error) = result {
            self.phase = RetirePhase::Quarantined;
            self.error = Some(error);
        }
        result
    }
    fn advance(&mut self, io: &mut impl RetireIo, bound: bool) -> Result<UnmapProgress, Error> {
        if self.phase == RetirePhase::Quarantined {
            return Err(self.error.unwrap_or(Error::Busy));
        }
        if self.phase == RetirePhase::Complete {
            return Ok(UnmapProgress::Complete);
        }
        if self.phase == RetirePhase::Prepared {
            if self.runs.is_empty() {
                self.phase = RetirePhase::Complete;
                return Ok(UnmapProgress::Complete);
            }
            io.verify(&self.runs, self.lower)?;
            if !self.chunks.is_empty() {
                let mut cached = Vec::new();
                cached
                    .try_reserve_exact(self.runs.len())
                    .map_err(|_| Error::NoMemory)?;
                cached.extend(
                    self.runs
                        .iter()
                        .filter(|run| run.attr == MemoryAttr::Cached)
                        .copied(),
                );
                io.edit(&cached, self.lower, Some(MemoryAttr::Shared))?;
                // Source teardown's required TLBI between the downgrade and
                // FWCtl is explicit here, including a failure gate.
                io.invalidate()?;
                for run in &mut self.runs {
                    if run.attr == MemoryAttr::Cached {
                        run.attr = MemoryAttr::Shared;
                    }
                }
                let active = if bound { io.current()? } else { u32::MAX };
                // G14 flushes its data cache/TLB when switching user context.
                // The stable slot lease is held throughout this retirement.
                if !bound || (self.slot() != 64 && active != self.slot() as u32) {
                    self.phase = RetirePhase::Remove;
                } else {
                    self.phase = RetirePhase::Flushing;
                }
            } else {
                self.phase = RetirePhase::Remove;
            }
        }
        if self.phase == RetirePhase::Flushing {
            loop {
                if self.next_chunk == self.chunks.len() {
                    self.phase = RetirePhase::Remove;
                    break;
                }
                let range = self.chunks[self.next_chunk];
                if self.request.is_none() {
                    let slot = self.slot();
                    let flush_slot = if slot == 64 {
                        FlushSlot::global()
                    } else {
                        FlushSlot::context(protocol(ContextId::new(slot))?)
                    };
                    let request = FlushRequest {
                        unmap: self.id,
                        sequence: self.next_chunk as u64 + 1,
                        slot,
                        address: range.start().canonical(),
                        bytes: range.size(),
                        packet: protocol(wire::firmware_cache_flush(flush_slot, range))?,
                    };
                    // Construct every fallible wire field before the state=1 store.
                    io.arm(slot, range)?;
                    self.request = Some(request);
                    self.ring_target = None;
                    self.ring_consumed = false;
                    return Ok(UnmapProgress::NeedsFirmwareFlush(request));
                }
                if self.ring_target.is_none() {
                    return Ok(UnmapProgress::NeedsFirmwareFlush(
                        self.request.ok_or(Error::Busy)?,
                    ));
                }
                if !self.ring_consumed {
                    return Ok(UnmapProgress::WaitingFirmware);
                }
                let observed = io.record(self.slot())?;
                if observed.address != range.start().canonical()
                    || observed.bytes != range.size()
                    || !matches!(observed.state, 1 | 2)
                {
                    return Err(Error::AccessDenied);
                }
                if observed.state == 1 {
                    return Ok(UnmapProgress::WaitingFirmware);
                }
                io.finish(self.slot(), range)?;
                self.next_chunk += 1;
                self.request = None;
                self.ring_target = None;
                self.ring_consumed = false;
            }
        }
        if self.phase == RetirePhase::Remove {
            io.edit(&self.runs, self.lower, None)?;
            io.invalidate()?;
            self.phase = RetirePhase::Complete;
        }
        Ok(UnmapProgress::Complete)
    }
    fn queued(&mut self, request: FlushRequest, target: u32) -> Result<(), Error> {
        if self.phase != RetirePhase::Flushing
            || self.request != Some(request)
            || self.ring_target.is_some()
            || target >= 0x100
        {
            return Err(Error::InvalidArgs);
        }
        self.ring_target = Some(target);
        Ok(())
    }
    fn consumed(&mut self, request: FlushRequest, observed: u32) -> Result<bool, Error> {
        if self.phase != RetirePhase::Flushing || self.request != Some(request) || observed >= 0x100
        {
            return Err(Error::InvalidArgs);
        }
        let target = self.ring_target.ok_or(Error::Busy)?;
        if observed == target {
            self.ring_consumed = true;
        }
        Ok(self.ring_consumed)
    }
}

impl Uat {
    pub(crate) fn ledger_counts(&self) -> LedgerCounts {
        let orphan_backing_bytes = self
            .clients
            .orphans
            .iter()
            .fold(0u64, |total, backing| total.saturating_add(backing.bytes()));
        let backing_bytes = self
            .clients
            .backings
            .iter()
            .filter(|backing| !backing.released || backing.uncertain)
            .fold(orphan_backing_bytes, |total, backing| {
                total.saturating_add(backing.bytes)
            });
        let owner_backing_bytes = self
            .clients
            .backings
            .iter()
            .filter(|backing| (!backing.released || backing.uncertain) && backing.owner_only)
            .fold(orphan_backing_bytes, |total, backing| {
                total.saturating_add(backing.bytes)
            });
        LedgerCounts {
            backing_rows: self.clients.backings.len(),
            active_backings: self
                .clients
                .backings
                .iter()
                .filter(|backing| !backing.released || backing.uncertain || backing.cpu.is_some())
                .count(),
            backing_bytes,
            owner_backing_bytes,
            orphan_backings: self.clients.orphans.len(),
            orphan_backing_bytes,
            binding_rows: self.clients.bindings.len(),
            active_bindings: (0..self.clients.bindings.len())
                .filter(|index| !self.clients.binding_reusable(*index))
                .count(),
            retirement_rows: self.clients.retirements.len(),
            pending_retirements: self
                .clients
                .retirements
                .iter()
                .flatten()
                .filter(|ticket| ticket.phase != RetirePhase::Complete)
                .count(),
            vm_rows: self.clients.vms.len(),
            active_vms: self
                .clients
                .vms
                .iter()
                .filter(|vm| vm.phase != VmPhase::Retired || vm.root_visible)
                .count(),
            va_rows: self.clients.va.rows(),
            recent_backing_receipts: self.clients.backing_receipts.len(),
            recent_unmap_receipts: self.clients.unmap_receipts.len(),
            receipt_capacity: rows::RECEIPT_CAPACITY,
        }
    }
    fn diagnose_client_identity(&self, expected: [u64; 8]) {
        // Normal WB reserved RAM only, after the peer lock has been released.
        // A surprising descriptor is evidence, never a new ownership grant.
        if let Ok(actual) = self.root.read(16) {
            if actual != expected[2] {
                println!(
                    "agx uat: root2 identity refusal actual={actual:#x} expected={:#x}",
                    expected[2]
                );
            }
        }
    }
    /// Build the exact expected ledger. Unknown root publication cannot be
    /// repaired by adopting a live TTBAT value; it requires a device reset.
    fn client_identity(&self) -> Result<([u64; 8], [u64; 128]), Error> {
        if !self.published || self.clients.identity_uncertain {
            return Err(Error::Busy);
        }
        let mut root = self.layout.inherited;
        root[2] = protocol(Table::new(self.tables.upper_l2))?.bits();
        let mut ttbat = [0; 128];
        let zero = protocol(ContextId::new(0))?;
        ttbat[0] = protocol(Root::new(self.tables.lower, zero))?.bits();
        ttbat[1] = protocol(Root::new(self.layout.root_base, zero))?.bits();
        if let Some(space) = &self.execution {
            if space.attempted && !space.published {
                return Err(Error::Busy);
            }
            if space.published {
                ttbat[2] = protocol(Root::new(space.lower, protocol(ContextId::new(1))?))?.bits();
            }
        }
        for vm in &self.clients.vms {
            if vm.root_visible {
                let at = vm.id.slot as usize * 2;
                if ttbat[at] != 0 {
                    return Err(Error::AccessDenied);
                }
                ttbat[at] =
                    protocol(Root::new(vm.lower, protocol(ContextId::new(vm.id.slot))?))?.bits();
            }
        }
        Ok((root, ttbat))
    }

    /// Source-standard user slots only, never context0 or an inherited table
    /// hole. A retired slot gets a new incarnation and an entirely owned root.
    pub(crate) fn create_vm(&mut self, config: VmConfig) -> Result<VmId, Error> {
        self.create_vm_owned(config)
            .map_err(|failure| failure.error)
    }
    pub(crate) fn create_vm_owned(&mut self, config: VmConfig) -> Result<VmId, VmCreateFailure> {
        let admission = self.healthy().and_then(|()| {
            if !self.published || self.clients.identity_uncertain {
                Err(Error::Busy)
            } else {
                Ok(())
            }
        });
        admission.map_err(|error| VmCreateFailure { error, vm: None })?;
        self.clients
            .prepare_vm(&mut self.tables, config, self.execution.is_some())
    }

    pub(crate) fn publish_vm(&mut self, preflight: &Preflight, id: VmId) -> Result<(), Error> {
        self.healthy()?;
        self.clients.realm_available(Realm::Vm(id))?;
        let vm = self.clients.vm(id)?;
        if vm.phase != VmPhase::Prepared {
            return Err(Error::Busy);
        }
        let value = protocol(Root::new(vm.lower, protocol(ContextId::new(id.slot))?))?.bits();
        let (root, expected) = self.client_identity()?;
        if expected[id.slot as usize * 2] != 0 {
            return Err(Error::Busy);
        }
        let mut writer = NativePublication {
            root: self.root,
            ttbs: self.ttbs,
            memory: &self.tables.memory,
            maintenance: self.layout.maintenance,
        };
        // The locked callback does not allocate, sleep, log or call RTKit.
        let mut changed = false;
        let result = preflight.under_owned_handoff(root, expected, |snapshot| {
            if snapshot.current_context == id.slot as u32 {
                return Err(Error::Busy);
            }
            changed = true;
            change_context(&mut writer, root, expected, id.slot, value)
        });
        if let Err(error) = result {
            self.diagnose_client_identity(root);
            if changed {
                self.clients.identity_uncertain = true;
                self.clients.quarantine(Realm::Vm(id));
            }
            return Err(error);
        }
        let vm = self.clients.vm_mut(id)?;
        vm.phase = VmPhase::Published;
        vm.root_visible = true;
        Ok(())
    }

    /// The backend must first invalidate GPU contexts referencing this VM.
    /// Checked lower maps, uses, and retirement tickets must be gone. Refuse
    /// the ASC's current context instead of guessing it is idle. Root/table/
    /// dummy storage remains pinned even after this succeeds.
    pub(crate) fn retire_vm(&mut self, preflight: &Preflight, id: VmId) -> Result<(), Error> {
        self.healthy()?;
        self.clients.ready_to_retire_vm(id)?;
        if self.clients.vm(id)?.phase == VmPhase::Prepared {
            self.clients.va.retire_vm(id)?;
            self.clients.vm_mut(id)?.phase = VmPhase::Retired;
            // Never published: no context or TTBAT ever named its tables.
            self.release_retired_vm(id);
            return Ok(());
        }
        let (root, expected) = self.client_identity()?;
        let mut writer = NativePublication {
            root: self.root,
            ttbs: self.ttbs,
            memory: &self.tables.memory,
            maintenance: self.layout.maintenance,
        };
        let mut attempt = VmRetireAttempt::default();
        let result = self
            .clients
            .retire_published_vm_with(id, &mut attempt, |attempt| {
                preflight.under_owned_handoff(root, expected, |snapshot| {
                    attempt.remove(
                        &mut writer,
                        root,
                        expected,
                        id.slot,
                        snapshot.current_context,
                    )
                })
            });
        // Observations come only from the locked callback above. Log after its
        // guard has dropped, once per unchanged state in this VM incarnation.
        if let Some(current) = attempt.current {
            if self.clients.record_retire_observation(id, current)? {
                println!(
                    "agx uat: vm-retire-refused slot={} generation={} current={current}",
                    id.slot, id.generation
                );
            }
        }
        if let Err(error) = result {
            self.diagnose_client_identity(root);
            return Err(error);
        }
        // Retired: its contexts destroyed, its TTBAT pair cleared and the TLB invalidated under the AP lock above.
        self.release_retired_vm(id);
        Ok(())
    }
    /// A retired VM's tables and dummy page go back to the pool for later VMs (`Tables::release_vm`). One that
    /// can't be walked keeps them pinned, as before; the retirement stands either way.
    fn release_retired_vm(&mut self, id: VmId) {
        let Ok(lower) = self.clients.vm(id).map(|vm| vm.lower) else {
            return;
        };
        if lower == 0 {
            return;
        }
        match self.tables.release_vm(lower) {
            Ok(_) => {
                if let Ok(vm) = self.clients.vm_mut(id) {
                    vm.lower = 0;
                }
            }
            Err(error) => println!("agx uat: vm slot={} keeps its tables pinned: {error:?}", id.slot),
        }
    }

    /// Transfer a freshly prepared BO's complete private custody. No caller can
    /// subsequently reclaim its physical chunks behind the UAT ledger.
    pub(crate) fn import_bo(&mut self, value: bo::Buffer) -> Result<BackingId, ImportFailure> {
        let result = (|| {
            self.healthy()?;
            let memory = value.memory()?;
            let bytes = value.bytes();
            let iter = value.spans()?;
            let mut spans = Vec::new();
            spans
                .try_reserve_exact(iter.size_hint().1.ok_or(Error::InvalidArgs)?)
                .map_err(|_| Error::NoMemory)?;
            for span in iter {
                spans.push(span);
            }
            checked_spans(bytes, &spans)?;
            for span in &spans {
                if self
                    .clients
                    .backings
                    .iter()
                    .filter(|old| !old.released)
                    .flat_map(|old| &old.spans)
                    .any(|old| {
                        span.physical < old.physical + old.bytes
                            && old.physical < span.physical + span.bytes
                    })
                    || self.tables.memory.blocks.iter().any(|old| {
                        span.physical < old.physical + old.bytes
                            && old.physical < span.physical + span.bytes
                    })
                {
                    return Err(Error::AccessDenied);
                }
            }
            let row = self
                .clients
                .backings
                .iter()
                .position(|old| old.released && !old.uncertain && old.cpu.is_none());
            if row.is_none() {
                self.clients
                    .backings
                    .try_reserve(1)
                    .map_err(|_| Error::NoMemory)?;
            }
            Ok((row, BackingId(self.clients.nonce()?), memory, bytes, spans))
        })();
        match result {
            Ok((row, id, memory, bytes, spans)) => {
                let backing = Backing {
                    id,
                    value,
                    spans,
                    memory,
                    bytes,
                    cpu: None,
                    visible: false,
                    uncertain: false,
                    released: false,
                    releasing: false,
                    owner_only: false,
                };
                if let Some(row) = row {
                    self.clients.backings[row] = backing;
                } else {
                    self.clients.backings.push(backing);
                }
                Ok(id)
            }
            Err(error) => Err(ImportFailure {
                error,
                backing: value,
            }),
        }
    }
    pub(crate) fn ordinary_memory(&self, id: BackingId) -> Result<Handle, Error> {
        ordinary(self.clients.backing(id)?)
    }
    /// Every backing's row, sorted by id, so a bind set over many bindings looks each one up once.
    pub(crate) fn backing_rows(&self) -> Result<Vec<(BackingId, usize)>, Error> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(self.clients.backings.len())
            .map_err(|_| Error::NoMemory)?;
        rows.extend(
            self.clients
                .backings
                .iter()
                .enumerate()
                .map(|(row, value)| (value.id, row)),
        );
        rows.sort_unstable_by_key(|&(id, _)| id);
        Ok(rows)
    }
    /// The row of `id` in a `backing_rows` index; NotFound as `backing` gives.
    pub(crate) fn backing_row(rows: &[(BackingId, usize)], id: BackingId) -> Result<usize, Error> {
        rows.binary_search_by_key(&id, |&(id, _)| id)
            .map(|at| rows[at].1)
            .map_err(|_| Error::NotFound)
    }
    /// `ordinary_memory` for a backing found at `row` by `backing_row`; the row is checked to still hold `id`.
    pub(crate) fn ordinary_memory_at(&self, row: usize, id: BackingId) -> Result<Handle, Error> {
        ordinary(
            self.clients
                .backings
                .get(row)
                .filter(|value| value.id == id)
                .ok_or(Error::NotFound)?,
        )
    }
    pub(crate) fn backing_size(&self, id: BackingId) -> Result<u64, Error> {
        self.ordinary_memory(id)?;
        Ok(self.clients.backing(id)?.bytes)
    }
    fn invalidate_client_tables(&mut self) -> Result<(), Error> {
        self.tables.memory.barrier();
        sys::device_translation_invalidate(self.layout.maintenance)?;
        self.tables.memory.barrier();
        Ok(())
    }
    fn install_binding(
        &mut self,
        realm: Realm,
        backing: BackingId,
        runs: Vec<PteRun>,
        reservation: Option<va::Reservation>,
    ) -> Result<MappingId, Error> {
        self.healthy()?;
        self.clients.realm_available(realm)?;
        let revision = match realm {
            Realm::Vm(vm) => Some(
                self.clients
                    .vm(vm)?
                    .revision
                    .checked_add(1)
                    .ok_or(Error::NoResources)?,
            ),
            _ => None,
        };
        let lower = match realm {
            Realm::Vm(id) => self.clients.vm(id)?.lower,
            Realm::Kernel | Realm::Timestamp => self.tables.lower,
        };
        self.ordinary_memory(backing)?;
        self.tables.check_empty_runs(&runs, lower)?;
        let index = self.clients.reserve_binding_row()?;
        let id = MappingId(self.clients.nonce()?);
        // Record all aliases and irreversible visibility before any child/PTE
        // can be linked. Errors keep both this ledger entry and its pins.
        self.clients.put_binding(
            index,
            Binding {
                id,
                realm,
                backing,
                runs,
                uncertain: true,
                reservation,
            },
        );
        let result = (|| {
            self.clients.mark_visible(backing)?;
            self.tables
                .map_runs(&self.clients.bindings[index].runs, lower)?;
            // A fixed global invalidation is deliberately conservative and
            // includes tables not yet bound to a context slot.
            self.invalidate_client_tables()
        })();
        if let Err(error) = result {
            self.clients.quarantine(realm);
            return Err(error);
        }
        self.clients.bindings[index].uncertain = false;
        self.clients.backing_mut(backing)?.uncertain = false;
        if let Realm::Vm(vm) = realm {
            self.clients.vm_mut(vm)?.revision = revision.ok_or(Error::AccessDenied)?;
        }
        Ok(id)
    }
    pub(crate) fn map_bo(
        &mut self,
        vm: VmId,
        backing: BackingId,
        request: MapRequest,
    ) -> Result<MappingId, Error> {
        self.clients.realm_available(Realm::Vm(vm))?;
        self.clients
            .vm(vm)?
            .config
            .application_range(request.address, request.bytes)?;
        let storage = self.clients.backing(backing)?;
        if storage.owner_only {
            return Err(Error::AccessDenied);
        }
        let runs = runs_for(
            &storage.spans,
            storage.bytes,
            request.address,
            request.offset,
            request.bytes,
            request.single_page,
            request.access.protection(),
            MemoryAttr::Shared,
        )?;
        self.install_binding(Realm::Vm(vm), backing, runs, None)
    }
    /// Source typed timestamp object alias, never an arbitrary upper-half map.
    /// Offset/range use complete UAT pages; individual timestamps are 8B fields
    /// bounded by the command encoder inside this returned logical extent.
    pub(crate) fn map_timestamp(
        &mut self,
        backing: BackingId,
        offset: u64,
        bytes: u64,
    ) -> Result<TimestampAlias, Error> {
        if !self.published {
            return Err(Error::Busy);
        }
        self.clients.realm_available(Realm::Timestamp)?;
        let storage = self.clients.backing(backing)?;
        if storage.owner_only {
            return Err(Error::AccessDenied);
        }
        // Validate before consuming firmware address space.
        runs_for(
            &storage.spans,
            storage.bytes,
            TIMESTAMP_BASE,
            offset,
            bytes,
            false,
            Protection::FirmwareReadWrite,
            MemoryAttr::Shared,
        )?;
        let nonce = self.clients.nonce()?;
        let reservation = self.clients.va.reserve(
            &mut self.clients.timestamp,
            Realm::Timestamp,
            0,
            bytes,
            PAGE,
            nonce,
        )?;
        let address = reservation.address();
        let storage = self.clients.backing(backing)?;
        let runs = runs_for(
            &storage.spans,
            storage.bytes,
            address,
            offset,
            bytes,
            false,
            Protection::FirmwareReadWrite,
            MemoryAttr::Shared,
        )?;
        let mapping = self.install_binding(Realm::Timestamp, backing, runs, Some(reservation))?;
        Ok(TimestampAlias {
            mapping,
            address,
            bytes,
        })
    }
    /// Whether a job on VM `id` may start now, as far as pending unmaps go: false while the kernel's, the
    /// timestamp's or this VM's own unmap is under way, which `begin_use` and the job's metadata would refuse
    /// once the job is admitted. A quarantined unmap is not waited for: it never ends, and `begin_use` reports it.
    pub(crate) fn admits_use(&self, id: VmId) -> bool {
        let pending = |unmap: &Option<UnmapId>, quarantined: bool| unmap.is_some() && !quarantined;
        !(pending(&self.clients.kernel_unmap, self.clients.kernel_quarantined)
            || pending(&self.clients.timestamp_unmap, self.clients.timestamp_quarantined)
            || self.clients.vm(id).is_ok_and(|vm| vm.unmap.is_some()))
    }
    pub(crate) fn begin_use(&mut self, id: VmId) -> Result<UseLease, Error> {
        self.healthy()?;
        self.clients.realm_available(Realm::Vm(id))?;
        if self.clients.timestamp_unmap.is_some()
            || self.clients.timestamp_quarantined
            || self.clients.kernel_unmap.is_some()
            || self.clients.kernel_quarantined
            || self.clients.vm(id)?.phase != VmPhase::Published
        {
            return Err(Error::Busy);
        }
        let nonce = self.clients.nonce()?;
        let vm = self.clients.vm_mut(id)?;
        vm.uses.try_reserve(1).map_err(|_| Error::NoMemory)?;
        vm.uses.push(nonce);
        Ok(UseLease { nonce, vm: id })
    }
    /// Trusted native completion path only. The caller has checked the actual
    /// queue stamp/event and retained all firmware references through completion.
    /// There is intentionally no boolean from the client or automatic Drop path.
    pub(crate) fn owner_complete_use(&mut self, lease: UseLease) -> Result<(), Error> {
        let vm = self.clients.vm_mut(lease.vm)?;
        let index = vm
            .uses
            .iter()
            .position(|nonce| *nonce == lease.nonce)
            .ok_or(Error::NotFound)?;
        vm.uses.swap_remove(index);
        Ok(())
    }
    pub(crate) fn release_backing(&mut self, id: BackingId) -> Result<(), Error> {
        self.release_backing_with(&mut bo::Native, id)
    }
    fn release_backing_with(
        &mut self,
        backend: &mut impl bo::Backend,
        id: BackingId,
    ) -> Result<(), Error> {
        if self.clients.backing_receipts.contains(id.0) {
            return Ok(());
        }
        if self
            .clients
            .bindings
            .iter()
            .any(|map| map.backing == id && (!map.runs.is_empty() || map.uncertain))
        {
            return Err(Error::Busy);
        }
        let backing = self.clients.backing_mut(id)?;
        if backing.uncertain {
            return Err(Error::Busy);
        }
        if backing.released {
            return Ok(());
        }
        if let Some(cpu) = backing.cpu {
            sys::vm_unmap(cpu, backing.bytes)?;
            backing.cpu = None;
        }
        let result = if backing.releasing {
            backing.value.retry_proven_release(backend)
        } else {
            backing.releasing = true;
            backing.value.owner_release_after_quiescence(backend)
        };
        result?;
        backing.released = true;
        self.clients.backing_receipts.record(id.0);
        Ok(())
    }

    /// One stable Normal WB view of the ordinary composition. This never maps a
    /// caller-supplied physical address or adds an NC alias to coherent RAM.
    pub(crate) fn backing_cpu_address(&mut self, id: BackingId) -> Result<u64, Error> {
        self.ordinary_memory(id)?;
        let backing = self.clients.backing_mut(id)?;
        if let Some(cpu) = backing.cpu {
            return Ok(cpu);
        }
        let cpu = sys::vm_map(backing.memory, 0, backing.bytes, 0, vm::READ | vm::WRITE)?;
        // Record a successful map before inspecting its value; no error path
        // guesses that the kernel mapping can be closed while peers use it.
        backing.cpu = Some(cpu);
        if cpu == 0 || cpu % 4096 != 0 {
            backing.uncertain = true;
            return Err(Error::InvalidArgs);
        }
        Ok(cpu)
    }
    /// Orders earlier CPU stores before the GPU is told about new work. The GPU
    /// is coherent with CPU caches; no cache maintenance.
    pub(crate) fn barrier(&mut self) {
        self.tables.memory.barrier();
    }

    pub(crate) fn publish_backing(
        &mut self,
        id: BackingId,
        offset: u64,
        bytes: u64,
    ) -> Result<(), Error> {
        let size = self.backing_size(id)?;
        if bytes == 0 || offset.checked_add(bytes).is_none_or(|end| end > size) {
            return Err(Error::OutOfRange);
        }
        let cpu = self.backing_cpu_address(id)?;
        self.tables.memory.clean_cpu(cpu + offset, bytes)?;
        self.tables.memory.barrier();
        Ok(())
    }

    fn allocate_owner_at(
        &mut self,
        realm: Realm,
        bytes: u64,
        alignment: u64,
        role: OwnerRole,
    ) -> Result<OwnerBuffer, Error> {
        self.healthy()?;
        self.clients.realm_available(realm)?;
        if !self.published {
            return Err(Error::Busy);
        }
        if bytes == 0
            || bytes > bo::MAX_BO_BYTES
            || !alignment.is_power_of_two()
            || alignment < PAGE
        {
            return Err(Error::InvalidArgs);
        }
        let owned = bytes.checked_add(PAGE - 1).ok_or(Error::OutOfRange)? & !(PAGE - 1);
        let nonce = self.clients.nonce()?;
        let reservation = match realm {
            Realm::Vm(id) => {
                if role.upper_usage().is_some() || alignment < TVB_ALIGN {
                    return Err(Error::InvalidArgs);
                }
                let arena = usize::from(role == OwnerRole::GpuFirmwareCached);
                let index = self
                    .clients
                    .vms
                    .iter()
                    .position(|vm| vm.id == id)
                    .ok_or(Error::NotFound)?;
                self.clients.va.reserve(
                    &mut self.clients.vms[index].arenas[arena],
                    realm,
                    arena,
                    owned,
                    alignment,
                    nonce,
                )?
            }
            Realm::Kernel => {
                let usage = role.upper_usage().ok_or(Error::InvalidArgs)?;
                self.clients.va.reserve(
                    &mut self.arenas[usage.index()],
                    realm,
                    usage.index(),
                    owned,
                    alignment,
                    nonce,
                )?
            }
            Realm::Timestamp => return Err(Error::InvalidArgs),
        };
        let address = reservation.address();
        // Reserve failure custody before beginning any fallible private allocate.
        self.clients
            .orphans
            .try_reserve(1)
            .map_err(|_| Error::NoMemory)?;
        let value = match bo::Buffer::prepare(&mut bo::Native, self.layout.dma, owned) {
            Ok(value) => value,
            Err(failure) => {
                self.clients.orphans.push(failure.backing);
                return Err(failure.error);
            }
        };
        let backing = match self.import_bo(value) {
            Ok(id) => id,
            Err(failure) => {
                self.clients.orphans.push(failure.backing);
                return Err(failure.error);
            }
        };
        self.clients.backing_mut(backing)?.owner_only = true;
        let cpu = self.backing_cpu_address(backing)?;
        let memory = self.ordinary_memory(backing)?;
        let storage = self.clients.backing(backing)?;
        let (protection, attr) = role.mapping();
        let runs = runs_for(
            &storage.spans,
            storage.bytes,
            address,
            0,
            owned,
            false,
            protection,
            attr,
        )?;
        let mapping = self.install_binding(realm, backing, runs, Some(reservation))?;
        Ok(OwnerBuffer {
            backing,
            mapping,
            memory,
            cpu,
            address,
            bytes,
        })
    }
    pub(crate) fn allocate_owner(
        &mut self,
        vm: VmId,
        bytes: u64,
        alignment: u64,
        role: OwnerRole,
    ) -> Result<OwnerBuffer, Error> {
        self.allocate_owner_at(Realm::Vm(vm), bytes, alignment, role)
    }
    pub(crate) fn allocate_firmware_owner(
        &mut self,
        bytes: u64,
        alignment: u64,
        role: OwnerRole,
    ) -> Result<OwnerBuffer, Error> {
        self.allocate_owner_at(Realm::Kernel, bytes, alignment, role)
    }
    fn owned_client_buffer(
        &self,
        buffer: OwnerBuffer,
        offset: u64,
        bytes: u64,
    ) -> Result<u64, Error> {
        if offset
            .checked_add(bytes)
            .is_none_or(|end| end > buffer.bytes)
        {
            return Err(Error::OutOfRange);
        }
        let backing = self.clients.backing(buffer.backing)?;
        if !backing.owner_only
            || backing.memory != buffer.memory
            || backing.cpu != Some(buffer.cpu)
            || backing.uncertain
            || backing.released
            || backing.releasing
        {
            return Err(Error::AccessDenied);
        }
        let row = self
            .clients
            .bindings
            .iter()
            .position(|mapping| mapping.id == buffer.mapping)
            .ok_or(Error::NotFound)?;
        let binding = &self.clients.bindings[row];
        let mapped: u64 = binding.runs.iter().map(|run| run.bytes).sum();
        if binding.backing != buffer.backing
            || binding.uncertain
            || binding
                .runs
                .first()
                .is_none_or(|run| run.address.canonical() != buffer.address)
            || mapped != backing.bytes
        {
            return Err(Error::AccessDenied);
        }
        self.clients.binding_available(binding.realm, row)?;
        buffer.cpu.checked_add(offset).ok_or(Error::OutOfRange)
    }
    pub(crate) fn write_owner(
        &mut self,
        buffer: OwnerBuffer,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        let cpu = self.owned_client_buffer(buffer, offset, bytes.len() as u64)?;
        // Ordinary write-back RAM: a plain copy. Publication's barrier orders it
        // before the GPU or firmware may read it.
        // SAFETY: checked exact retained owner Memory and logical range.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), cpu as *mut u8, bytes.len()) };
        core::sync::atomic::compiler_fence(Ordering::Release);
        Ok(())
    }
    /// Zeroes `bytes` of an owner buffer from `offset`, as `write_owner` with zeros.
    pub(crate) fn zero_owner(
        &mut self,
        buffer: OwnerBuffer,
        offset: u64,
        bytes: u64,
    ) -> Result<(), Error> {
        let cpu = self.owned_client_buffer(buffer, offset, bytes)?;
        // SAFETY: checked exact retained owner Memory and logical range.
        unsafe { core::ptr::write_bytes(cpu as *mut u8, 0, bytes as usize) };
        core::sync::atomic::compiler_fence(Ordering::Release);
        Ok(())
    }
    pub(crate) fn write_owner32(
        &mut self,
        buffer: OwnerBuffer,
        offset: u64,
        value: u32,
    ) -> Result<(), Error> {
        let cpu = self.owned_client_buffer(buffer, offset, 4)?;
        if cpu % 4 != 0 {
            return Err(Error::InvalidArgs);
        }
        // SAFETY: retained RW ordinary Memory and naturally aligned word.
        unsafe { core::sync::atomic::AtomicU32::from_ptr(cpu as *mut u32) }
            .store(value, Ordering::Release);
        Ok(())
    }
    pub(crate) fn read_owner32(&self, buffer: OwnerBuffer, offset: u64) -> Result<u32, Error> {
        let cpu = self.owned_client_buffer(buffer, offset, 4)?;
        if cpu % 4 != 0 {
            return Err(Error::InvalidArgs);
        }
        // SAFETY: bounded coherent WB RAM; a scalar load requires no RW reference.
        let value = unsafe { (cpu as *const u32).read_volatile() };
        io::dma_acquire();
        Ok(value)
    }
    pub(crate) fn write_owner64(
        &mut self,
        buffer: OwnerBuffer,
        offset: u64,
        value: u64,
    ) -> Result<(), Error> {
        let cpu = self.owned_client_buffer(buffer, offset, 8)?;
        if cpu % 8 != 0 {
            return Err(Error::InvalidArgs);
        }
        // SAFETY: retained RW ordinary Memory and naturally aligned word.
        unsafe { AtomicU64::from_ptr(cpu as *mut u64) }.store(value, Ordering::Release);
        Ok(())
    }
    pub(crate) fn read_owner64(&self, buffer: OwnerBuffer, offset: u64) -> Result<u64, Error> {
        let cpu = self.owned_client_buffer(buffer, offset, 8)?;
        if cpu % 8 != 0 {
            return Err(Error::InvalidArgs);
        }
        // SAFETY: checked coherent WB range; no writable reference is needed.
        let value = unsafe { (cpu as *const u64).read_volatile() };
        io::dma_acquire();
        Ok(value)
    }
    pub(crate) fn publish_owner(
        &mut self,
        buffer: OwnerBuffer,
        offset: u64,
        bytes: u64,
    ) -> Result<(), Error> {
        self.owned_client_buffer(buffer, offset, bytes)?;
        self.publish_backing(buffer.backing, offset, bytes)
    }
    pub(crate) fn begin_owner_use(
        &mut self,
        mappings: &[MappingId],
    ) -> Result<OwnerUseLease, Error> {
        self.healthy()?;
        if mappings.is_empty() {
            return Err(Error::InvalidArgs);
        }
        let mut saved = Vec::new();
        saved
            .try_reserve_exact(mappings.len())
            .map_err(|_| Error::NoMemory)?;
        for (index, id) in mappings.iter().enumerate() {
            if mappings[..index].contains(id) {
                return Err(Error::InvalidArgs);
            }
            let map = self
                .clients
                .bindings
                .iter()
                .find(|map| map.id == *id)
                .ok_or(Error::NotFound)?;
            if map.uncertain || map.runs.is_empty() {
                return Err(Error::Busy);
            }
            self.clients.realm_available(map.realm)?;
            if let Realm::Vm(vm) = map.realm {
                if self.clients.vm(vm)?.phase != VmPhase::Published {
                    return Err(Error::Busy);
                }
            }
            saved.push(*id);
        }
        self.clients
            .owner_uses
            .try_reserve(1)
            .map_err(|_| Error::NoMemory)?;
        let nonce = self.clients.nonce()?;
        self.clients.owner_uses.push(OwnerUse {
            nonce,
            mappings: saved,
        });
        Ok(OwnerUseLease { nonce })
    }
    /// Actual native completion/firmware-reference retirement path only.
    pub(crate) fn owner_complete_metadata_use(
        &mut self,
        lease: OwnerUseLease,
    ) -> Result<(), Error> {
        let index = self
            .clients
            .owner_uses
            .iter()
            .position(|item| item.nonce == lease.nonce)
            .ok_or(Error::NotFound)?;
        self.clients.owner_uses.swap_remove(index);
        Ok(())
    }

    fn prepare_client_unmap(
        &mut self,
        realm: Realm,
        address: u64,
        bytes: u64,
    ) -> Result<UnmapId, Error> {
        self.healthy()?;
        self.clients.realm_available(realm)?;
        if let Realm::Vm(vm) = realm {
            self.clients
                .vm(vm)?
                .revision
                .checked_add(1)
                .ok_or(Error::NoResources)?;
        }
        let range = protocol(PageRange::new(protocol(GpuVa::new(address))?, bytes))?;
        let lower = match realm {
            Realm::Vm(id) => self.clients.vm(id)?.lower,
            Realm::Kernel | Realm::Timestamp => self.tables.lower,
        };
        let mut cuts = Vec::new();
        let mut removed = Vec::new();
        for (index, binding) in self
            .clients
            .bindings
            .iter()
            .enumerate()
            .filter(|(_, binding)| binding.realm == realm)
        {
            if binding.uncertain {
                return Err(Error::Busy);
            }
            let mut remaining = Vec::new();
            let mut changed = false;
            remaining
                .try_reserve_exact(binding.runs.len().checked_mul(2).ok_or(Error::OutOfRange)?)
                .map_err(|_| Error::NoMemory)?;
            for run in &binding.runs {
                let start = run.address.raw().max(range.start().raw());
                let end = (run.address.raw() + run.bytes).min(range.end_raw());
                if start >= end {
                    remaining.push(*run);
                    continue;
                }
                changed = true;
                if run.address.raw() < start {
                    remaining.push(clip(*run, run.address.raw(), start)?);
                }
                if end < run.address.raw() + run.bytes {
                    remaining.push(clip(*run, end, run.address.raw() + run.bytes)?);
                }
                removed.try_reserve(1).map_err(|_| Error::NoMemory)?;
                removed.push(clip(*run, start, end)?);
            }
            if changed {
                cuts.try_reserve(1).map_err(|_| Error::NoMemory)?;
                cuts.push(Cut {
                    binding: index,
                    remaining,
                });
            }
        }
        // Bindings need not have been installed in VA order.
        removed.sort_unstable_by_key(|run| run.address.raw());
        self.tables.check_range_ledger(range, &removed, lower)?;
        if !removed.is_empty() {
            self.tables.verify_runs(&removed, lower)?;
        }
        let chunks = flush_chunks(&removed)?;
        let row = self.clients.reserve_retirement_row()?;
        let id = UnmapId(self.clients.nonce()?);
        self.clients.put_retirement(
            row,
            Retirement {
                id,
                realm,
                lower,
                cuts,
                runs: removed,
                chunks,
                next_chunk: 0,
                request: None,
                ring_target: None,
                ring_consumed: false,
                phase: RetirePhase::Prepared,
                error: None,
            },
        );
        // This exclusion is acquired before waiting for existing uses. New
        // submissions cannot race a caller waiting for the last real completion.
        match realm {
            Realm::Vm(vm) => self.clients.vm_mut(vm)?.unmap = Some(id),
            Realm::Kernel => self.clients.kernel_unmap = Some(id),
            Realm::Timestamp => self.clients.timestamp_unmap = Some(id),
        }
        Ok(id)
    }
    /// Application-facing range unbind. It cannot name the driver window,
    /// dummy page, inherited roots, or any upper-half mapping.
    pub(crate) fn begin_unmap(
        &mut self,
        vm: VmId,
        address: u64,
        bytes: u64,
    ) -> Result<UnmapId, Error> {
        self.clients
            .vm(vm)?
            .config
            .application_range(address, bytes)?;
        self.prepare_client_unmap(Realm::Vm(vm), address, bytes)
    }
    /// Typed owner metadata/timestamp/TVB retirement. Completion leases must
    /// cover all containing firmware objects and be released by the owner first.
    pub(crate) fn begin_owner_unmap(&mut self, id: MappingId) -> Result<UnmapId, Error> {
        let binding = self
            .clients
            .bindings
            .iter()
            .find(|map| map.id == id)
            .ok_or(Error::NotFound)?;
        if !self.clients.backing(binding.backing)?.owner_only && binding.realm != Realm::Timestamp {
            return Err(Error::AccessDenied);
        }
        let first = binding
            .runs
            .first()
            .ok_or(Error::NotFound)?
            .address
            .canonical();
        let bytes = binding.runs.iter().try_fold(0u64, |total, run| {
            total.checked_add(run.bytes).ok_or(Error::OutOfRange)
        })?;
        let realm = binding.realm;
        // Each realm has one unmap at a time. Since jobs and other realms' operations overlap, a finished job's
        // metadata and another realm's queue teardown can both want the kernel's; the later one waits for it
        // (results/apple-m2/session/run-277-c44a89db/kmsg-follow-boot2.log: closing Quake failed windowd's
        // realm this way). A quarantined unmap never ends, so it stays an error.
        let held = match realm {
            Realm::Kernel => self.clients.kernel_unmap.is_some() && !self.clients.kernel_quarantined,
            Realm::Timestamp => {
                self.clients.timestamp_unmap.is_some() && !self.clients.timestamp_quarantined
            }
            Realm::Vm(_) => false,
        };
        if held {
            return Err(Error::ShouldWait);
        }
        self.prepare_client_unmap(realm, first, bytes)
    }
    /// The context slot of the client VM an unmap is in, or None for the owner's own mappings.
    pub(crate) fn unmap_scope(&self, id: UnmapId) -> Result<Option<u8>, Error> {
        let index = self.retirement_index(id)?;
        match self.clients.retirements[index].as_ref().ok_or(Error::NotFound)?.realm {
            Realm::Vm(vm) => Ok(Some(vm.slot())),
            Realm::Kernel | Realm::Timestamp => Ok(None),
        }
    }
    fn retirement_index(&self, id: UnmapId) -> Result<usize, Error> {
        self.clients
            .retirements
            .iter()
            .position(|entry| entry.as_ref().is_some_and(|entry| entry.id == id))
            .ok_or(Error::NotFound)
    }
    pub(crate) fn firmware_flush_queued(
        &mut self,
        request: FlushRequest,
        target: u32,
    ) -> Result<(), Error> {
        let index = self.retirement_index(request.unmap)?;
        self.clients.retirements[index]
            .as_mut()
            .ok_or(Error::Busy)?
            .queued(request, target)
    }
    /// Feed the actual FWCtl consumer word. A matching ring pointer alone does
    /// not retire anything: advance_unmap still checks firmware's handoff record.
    pub(crate) fn observe_firmware_flush_consumer(
        &mut self,
        request: FlushRequest,
        observed: u32,
    ) -> Result<bool, Error> {
        let index = self.retirement_index(request.unmap)?;
        self.clients.retirements[index]
            .as_mut()
            .ok_or(Error::Busy)?
            .consumed(request, observed)
    }
    pub(crate) fn advance_unmap(
        &mut self,
        preflight: &Preflight,
        id: UnmapId,
    ) -> Result<UnmapProgress, Error> {
        if self.clients.unmap_receipts.contains(id.0) {
            return Ok(UnmapProgress::Complete);
        }
        let index = self.retirement_index(id)?;
        let retirement = self.clients.retirements[index]
            .as_ref()
            .ok_or(Error::Busy)?;
        if retirement.phase == RetirePhase::Complete {
            return Ok(UnmapProgress::Complete);
        }
        if retirement.phase == RetirePhase::Quarantined {
            return Err(retirement.error.unwrap_or(Error::Busy));
        }
        self.clients.retirement_idle(retirement)?;
        let bound = match retirement.realm {
            Realm::Vm(vm) => self.clients.vm(vm)?.root_visible,
            Realm::Kernel | Realm::Timestamp => true,
        };
        let (root, ttbat) = self.client_identity()?;
        // Even a GPU-only Shared unmap must not reclaim backing against a
        // surprising live root identity. Cached teardown additionally samples
        // the current ASC slot after reprotection and its first TLBI.
        if let Err(error) = preflight.under_owned_handoff(root, ttbat, |_| Ok(())) {
            self.diagnose_client_identity(root);
            self.quarantine_unmap(id, error)?;
            return Err(error);
        }
        // Move the ticket out only while borrowing fields used by the native
        // adapter; the same pre-reserved slot always regains custody on errors.
        let mut retirement = self.clients.retirements[index].take().ok_or(Error::Busy)?;
        let mut result = retirement.step(
            &mut NativeRetireIo {
                tables: &mut self.tables,
                preflight,
                maintenance: self.layout.maintenance,
                root,
                ttbat,
            },
            bound,
        );
        if result == Ok(UnmapProgress::Complete) {
            if let Err(error) = self.clients.commit_retirement(&mut retirement) {
                result = Err(error);
            }
        }
        if let Err(error) = result {
            self.diagnose_client_identity(root);
            retirement.phase = RetirePhase::Quarantined;
            retirement.error = Some(error);
            self.clients.quarantine(retirement.realm);
        }
        self.clients.retirements[index] = Some(retirement);
        result
    }
    /// Owner timeout/transport failure path. Never clear state=1, reset a ring,
    /// cancel a use, remove a possibly cached mapping, or reclaim a private pin.
    pub(crate) fn quarantine_unmap(&mut self, id: UnmapId, error: Error) -> Result<(), Error> {
        let index = self.retirement_index(id)?;
        let ticket = self.clients.retirements[index]
            .as_mut()
            .ok_or(Error::Busy)?;
        if ticket.phase == RetirePhase::Complete {
            return Err(Error::InvalidArgs);
        }
        ticket.phase = RetirePhase::Quarantined;
        ticket.error = Some(error);
        let realm = ticket.realm;
        self.clients.quarantine(realm);
        Ok(())
    }
}
