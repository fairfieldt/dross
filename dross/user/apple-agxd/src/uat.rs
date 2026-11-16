// SPDX-License-Identifier: GPL-2.0-or-later
//! Owned T8112 UAT tables and pinned firmware buffers. No backing is reclaimed here.
//!
//! The inherited root is never an allocator. Its first two entries belong to
//! firmware; only the confirmed-empty index 2 is linked to our detached tree.
//!
//! Source: Aurora fc0a069587a6588426d9d9a87b6ad45389ef629d,
//! drivers/gpu/drm/asahi/{mmu.rs,pgtable.rs,gpu.rs,hw/t8112.rs}.
//! See apple-agx/OPERATIONAL.md and results/apple-m2/20261110-preflight/agx-uat-bootstrap/.
//! Per-client lifetime/flush qualification: uat/OWNERSHIP.md and
//! results/apple-m2/20261110-preflight/agx-uat-ownership/.
use crate::owner::{Preflight, PublicationLayout};
use alloc::{format, vec::Vec};
use apple_agx::{
    bootstrap as wire,
    uat::{
        self as encoding, ContextId, GpuVa, Leaf, MemoryAttr, PageRange, Protection, Root, Table,
    },
};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, dma, io, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, service::{Reader, Writer}, sys};

const PAGE: u64 = encoding::PAGE_SIZE;
const PHYSICAL_LIMIT: u64 = 1 << 40;
// Fixed custody policy for the reset epoch, including bootstrap buffers and
// retired table/dummy pages. This is not a reclamation or quiescence proof.
// Rationale and CPU qualification: results/apple-m2/20261110-preflight/agx-lifecycle-next/.
const MAX_RETAINED_BYTES: u64 = 64 << 20;
/// Where every firmware block's CPU view goes, one after another with a page between: a fixed window, so the
/// next run can map a handed-over block at the same address and every copied CPU address stays valid
/// (RESTART.md). Automatic placement starts at layout::AUTO_BASE and stays far below it.
const CPU_WINDOW: u64 = 0x0000_6000_0000_0000;
const PHYSICAL_MASK: u64 = 0x0000_ffff_ffff_c000;
pub const TIMESTAMP_BASE: u64 = 0xffffffae10000000;
pub const UNKNOWN_PAGE: u64 = 0x7fffff8000;
pub const BUFFER_MANAGER_GPU: u64 = 0x2000000000;
pub const EXECUTION_USC_BASE: u64 = 0x1100000000;
const BUFFER_MANAGER_FIRMWARE: u64 = 0xffffffaeffff0000;
const IO_START: u64 = 0xffffffaf00000000;
const IO_END: u64 = 0xffffffb000000000;

#[path = "uat/client.rs"]
mod client;
pub(crate) use client::{
    BackingId, BindRange, BindSet, DesiredBind, FlushRequest, GpuAccess, ImportFailure,
    LedgerCounts, MapRequest, MappingId, OwnerBuffer, OwnerRole, OwnerUseLease, PreservedBind,
    TimestampAlias, UnmapId, UnmapProgress, UseLease, VmConfig, VmCreateFailure, VmId,
};

fn protocol<T>(value: Result<T, apple_agx::Error>) -> Result<T, Error> {
    value.map_err(|_| Error::InvalidArgs)
}
fn owned_window(word: u64, owned_l2: u64) -> Result<u64, Error> {
    if word & 3 != 3 || word & PHYSICAL_MASK != owned_l2 {
        return Err(Error::AccessDenied);
    }
    Ok(word)
}
fn rounded(bytes: u64) -> Result<u64, Error> {
    if bytes == 0 || bytes > dma::private::MAX_ALLOCATION {
        return Err(Error::OutOfRange);
    }
    bytes
        .checked_add(PAGE - 1)
        .map(|value| value & !(PAGE - 1))
        .ok_or(Error::OutOfRange)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Block {
    memory: Handle,
    cpu: u64,
    physical: u64,
    bytes: u64,
}

/// Metadata is copyable; neither a Buffer nor its owner implicitly closes,
/// unmaps or reclaims firmware-visible backing. Kernel private custody pins it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer {
    block: Block,
    address: GpuVa,
    used: u64,
    space: u8,
}
impl Buffer {
    pub fn memory(self) -> Handle {
        self.block.memory
    }
    pub fn cpu_address(self) -> u64 {
        self.block.cpu
    }
    pub fn physical_base(self) -> u64 {
        self.block.physical
    }
    pub fn owned_len(self) -> u64 {
        self.block.bytes
    }
    pub fn len(self) -> u64 {
        self.used
    }
    pub fn gpu_address(self) -> u64 {
        self.address.canonical()
    }
    pub(crate) fn region(self) -> Result<wire::Region, Error> {
        protocol(wire::Region::new(self.address, self.used))
    }
}

/// Injectable owned-memory operations. No public raw-physical map is exposed.
pub(crate) trait Memory {
    fn allocate(&mut self, bytes: u64) -> Result<Block, Error>;
    fn read64(&self, physical: u64, offset: u64) -> Result<u64, Error>;
    fn write64(&mut self, physical: u64, offset: u64, value: u64) -> Result<(), Error>;
    fn publish(&mut self, physical: u64, offset: u64, bytes: u64) -> Result<(), Error>;
    fn barrier(&mut self);
}

#[derive(Clone, Copy)]
struct TablePage {
    physical: u64,
    level: u8,
}
/// Exact physical-base lookup only. The custody vector remains append-only;
/// entries are published only after the allocation's normal validation.
#[derive(Default)]
struct PhysicalIndex {
    entries: Vec<(u64, usize)>,
}
fn physical_position<T>(
    entries: &[T],
    physical: u64,
    key: impl FnMut(&T) -> u64,
) -> Result<usize, usize> {
    entries.binary_search_by_key(&physical, key)
}
impl PhysicalIndex {
    fn reserve_one(&mut self) -> Result<(), Error> {
        self.entries.try_reserve(1).map_err(|_| Error::NoMemory)
    }
    fn insert_reserved(&mut self, physical: u64, index: usize) -> Result<(), Error> {
        let position = match physical_position(&self.entries, physical, |entry| entry.0) {
            Ok(_) => return Err(Error::InvalidArgs),
            Err(position) => position,
        };
        // No allocation is permitted after private DMA custody was acquired.
        if self.entries.len() == self.entries.capacity() {
            return Err(Error::NoMemory);
        }
        self.entries.insert(position, (physical, index));
        Ok(())
    }
    fn lookup(&self, physical: u64) -> Option<usize> {
        physical_position(&self.entries, physical, |entry| entry.0)
            .ok()
            .map(|position| self.entries[position].1)
    }
}

struct Tables<M: Memory> {
    memory: M,
    /// Every page that is, or was, a table. Level 0: free for reuse (`free`).
    pages: Vec<TablePage>,
    lower: u64,
    upper_l2: u64,
    /// Pages of retired VMs that no root reaches, taken before any new allocation (`release_vm`): without them,
    /// every VM a client opened kept its tables pinned until reset, and agxd's 64 MiB of blocks ran out after a few
    /// dozen app launches or about 16 restarts (results/apple-m2/m2-gpu/agxd-fence).
    free: Vec<u64>,
}

/// Owner-created physical runs. These never cross the service boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PteRun {
    address: GpuVa,
    physical: u64,
    bytes: u64,
    repeat: bool,
    protection: Protection,
    attr: MemoryAttr,
}
impl PteRun {
    fn physical_at(self, offset: u64) -> u64 {
        self.physical + if self.repeat { 0 } else { offset }
    }
}
impl<M: Memory> Tables<M> {
    fn new(memory: M) -> Result<Self, Error> {
        let mut tables = Self {
            memory,
            pages: Vec::new(),
            lower: 0,
            upper_l2: 0,
            free: Vec::new(),
        };
        tables.lower = tables.new_table(1)?;
        tables.upper_l2 = tables.new_table(2)?;
        Ok(tables)
    }
    fn new_table(&mut self, level: u8) -> Result<u64, Error> {
        if level != 0 && let Some(physical) = self.take_free()? {
            let position = physical_position(&self.pages, physical, |page| page.physical)
                .map_err(|_| Error::InvalidArgs)?;
            self.pages[position].level = level;
            return Ok(physical);
        }
        self.pages.try_reserve(1).map_err(|_| Error::NoMemory)?;
        let block = self.memory.allocate(PAGE)?;
        if block.bytes != PAGE
            || block.physical == 0
            || block.physical % PAGE != 0
            || block
                .physical
                .checked_add(PAGE)
                .is_none_or(|end| end > PHYSICAL_LIMIT)
        {
            return Err(Error::InvalidArgs);
        }
        let position = match physical_position(&self.pages, block.physical, |page| page.physical) {
            Ok(_) => return Err(Error::InvalidArgs),
            Err(position) => position,
        };
        for offset in (0..PAGE).step_by(8) {
            if self.memory.read64(block.physical, offset)? != 0 {
                return Err(Error::InvalidArgs);
            }
        }
        self.memory.publish(block.physical, 0, PAGE)?;
        self.memory.barrier();
        // Capacity was reserved before allocation; insertion cannot allocate.
        self.pages.insert(
            position,
            TablePage {
                physical: block.physical,
                level,
            },
        );
        Ok(block.physical)
    }
    /// A free page, zeroed and cleaned to the point of coherence before anything can name it. Its record stays in
    /// `pages` at level 0 until the caller gives it one.
    fn take_free(&mut self) -> Result<Option<u64>, Error> {
        let Some(physical) = self.free.pop() else {
            return Ok(None);
        };
        let position = physical_position(&self.pages, physical, |page| page.physical)
            .map_err(|_| Error::InvalidArgs)?;
        if self.pages[position].level != 0 {
            return Err(Error::InvalidArgs);
        }
        for offset in (0..PAGE).step_by(8) {
            self.memory.write64(physical, offset, 0)?;
        }
        self.memory.publish(physical, 0, PAGE)?;
        self.memory.barrier();
        Ok(Some(physical))
    }
    /// A page for a VM's dummy mapping (UNKNOWN_PAGE): a free one, taken out of `pages` (it is not a table), else a
    /// new block.
    fn new_dummy(&mut self) -> Result<u64, Error> {
        if let Some(physical) = self.take_free()? {
            let position = physical_position(&self.pages, physical, |page| page.physical)
                .map_err(|_| Error::InvalidArgs)?;
            self.pages.remove(position);
            return Ok(physical);
        }
        let block = self.memory.allocate(PAGE)?;
        self.memory.publish(block.physical, 0, PAGE)?;
        self.memory.barrier();
        Ok(block.physical)
    }
    /// Every table under `root`, a table of `level`, with the root first.
    fn tree(&self, root: u64, level: u8, out: &mut Vec<u64>) -> Result<(), Error> {
        out.try_reserve(1).map_err(|_| Error::NoMemory)?;
        out.push(root);
        if level < 3 {
            for index in 0..(PAGE / 8) as usize {
                if let Some(child) = self.child(root, index, level + 1)? {
                    self.tree(child, level + 1, out)?;
                }
            }
        }
        Ok(())
    }
    /// A retired VM's tables and dummy page go to the free pool. Only once the VM is retired: every GPU context
    /// naming it destroyed, its TTBAT pair cleared and the TLB invalidated under the AP lock (`Uat::retire_vm`), so
    /// no walk reaches them; a page is zeroed and cleaned before it is used again (`take_free`). Nothing is taken
    /// out of `pages` until all of the tree is known, so a malformed tree frees nothing.
    fn release_vm(&mut self, root: u64) -> Result<usize, Error> {
        let dummy = match self.lookup_with(protocol(GpuVa::new(UNKNOWN_PAGE))?, root)? {
            0 => None,
            word => Some(word & PHYSICAL_MASK),
        };
        let mut tables = Vec::new();
        self.tree(root, 1, &mut tables)?;
        let total = tables.len() + usize::from(dummy.is_some());
        self.free.try_reserve(total).map_err(|_| Error::NoMemory)?;
        if dummy.is_some() {
            self.pages.try_reserve(1).map_err(|_| Error::NoMemory)?;
        }
        for &physical in &tables {
            let position = physical_position(&self.pages, physical, |page| page.physical)
                .map_err(|_| Error::InvalidArgs)?;
            self.pages[position].level = 0;
            self.free.push(physical);
        }
        if let Some(physical) = dummy
            && let Err(position) = physical_position(&self.pages, physical, |page| page.physical)
        {
            self.pages.insert(position, TablePage { physical, level: 0 });
            self.free.push(physical);
        }
        Ok(total)
    }
    /// After adopting a handoff: every table page no root of this owner reaches (the retired VMs of the run before)
    /// is free. Client VMs are all retired by then: a run hands over only once every realm has.
    fn reclaim_unreachable(&mut self, roots: &[(u64, u8)]) -> Result<usize, Error> {
        let mut reached = Vec::new();
        for &(root, level) in roots {
            self.tree(root, level, &mut reached)?;
        }
        reached.sort_unstable();
        self.free.clear();
        self.free.try_reserve(self.pages.len()).map_err(|_| Error::NoMemory)?;
        for page in &mut self.pages {
            if reached.binary_search(&page.physical).is_err() {
                page.level = 0;
                self.free.push(page.physical);
            }
        }
        Ok(self.free.len())
    }
    fn child(&self, parent: u64, index: usize, level: u8) -> Result<Option<u64>, Error> {
        let word = self.memory.read64(parent, index as u64 * 8)?;
        if word == 0 {
            return Ok(None);
        }
        let physical = word & PHYSICAL_MASK;
        if word & 3 != 3 || !self.owns_table(physical, level) {
            return Err(Error::AccessDenied);
        }
        Ok(Some(physical))
    }
    fn owns_table(&self, physical: u64, level: u8) -> bool {
        physical_position(&self.pages, physical, |page| page.physical)
            .is_ok_and(|position| self.pages[position].level == level)
    }
    fn ensure_child(&mut self, parent: u64, index: usize, level: u8) -> Result<u64, Error> {
        if let Some(physical) = self.child(parent, index, level)? {
            return Ok(physical);
        }
        let physical = self.new_table(level)?;
        // new_table completed initialization/PoC maintenance before this parent
        // can name the child. Every descriptor store is naturally aligned u64.
        let descriptor = protocol(Table::new(physical))?.bits();
        self.memory.write64(parent, index as u64 * 8, descriptor)?;
        self.memory.publish(parent, index as u64 * 8, 8)?;
        self.memory.barrier();
        Ok(physical)
    }
    fn start_with(&self, address: GpuVa, lower: u64) -> Result<(u64, usize, usize), Error> {
        let [half, l1, l2, l3] = address.indices();
        match half {
            0 if self.owns_table(lower, 1) => Ok((lower, l2, l3)),
            1 if l1 == 2 => Ok((self.upper_l2, l2, l3)),
            _ => Err(Error::AccessDenied),
        }
    }
    #[cfg(test)]
    fn lookup(&self, address: GpuVa) -> Result<u64, Error> {
        self.lookup_with(address, self.lower)
    }
    fn lookup_with(&self, address: GpuVa, lower: u64) -> Result<u64, Error> {
        let (mut table, l2, l3) = self.start_with(address, lower)?;
        let indices = address.indices();
        if indices[0] == 0 {
            let Some(child) = self.child(table, indices[1], 2)? else {
                return Ok(0);
            };
            table = child;
        }
        let Some(child) = self.child(table, l2, 3)? else {
            return Ok(0);
        };
        self.memory.read64(child, l3 as u64 * 8)
    }
    fn map(
        &mut self,
        address: GpuVa,
        physical: u64,
        bytes: u64,
        protection: Protection,
        attr: MemoryAttr,
    ) -> Result<(), Error> {
        self.map_with(address, physical, bytes, protection, attr, self.lower)
    }
    fn map_with(
        &mut self,
        address: GpuVa,
        physical: u64,
        bytes: u64,
        protection: Protection,
        attr: MemoryAttr,
        lower: u64,
    ) -> Result<(), Error> {
        let range = protocol(PageRange::new(address, bytes))?;
        if bytes > dma::private::MAX_ALLOCATION
            || physical == 0
            || physical % PAGE != 0
            || physical
                .checked_add(bytes)
                .is_none_or(|end| end > PHYSICAL_LIMIT)
        {
            return Err(Error::OutOfRange);
        }
        self.start_with(address, lower)?;
        self.start_with(protocol(GpuVa::new(range.end_raw() - 1))?, lower)?;
        // Refuse aliases before changing any leaf. An allocation failure during
        // the later insertion poisons the enclosing Uat; it is never rolled back.
        for offset in (0..bytes).step_by(PAGE as usize) {
            if self.lookup_with(protocol(GpuVa::new(address.raw() + offset))?, lower)? != 0 {
                return Err(Error::Busy);
            }
        }
        for offset in (0..bytes).step_by(PAGE as usize) {
            let va = protocol(GpuVa::new(address.raw() + offset))?;
            let indices = va.indices();
            let (mut table, l2, l3) = self.start_with(va, lower)?;
            if indices[0] == 0 {
                table = self.ensure_child(table, indices[1], 2)?;
            }
            let leaf_table = self.ensure_child(table, l2, 3)?;
            let leaf = protocol(Leaf::new(
                physical + offset,
                protection,
                attr,
                indices[0] == 0,
            ))?
            .bits();
            self.memory.write64(leaf_table, l3 as u64 * 8, leaf)?;
            self.memory.publish(leaf_table, l3 as u64 * 8, 8)?;
            self.memory.barrier();
        }
        Ok(())
    }

    fn validate_runs(&self, runs: &[PteRun], lower: u64) -> Result<(), Error> {
        if runs.is_empty() {
            return Err(Error::InvalidArgs);
        }
        for (index, run) in runs.iter().enumerate() {
            let range = protocol(PageRange::new(run.address, run.bytes))?;
            let physical_bytes = if run.repeat { PAGE } else { run.bytes };
            if run.physical < 1 << 32
                || run.physical % PAGE != 0
                || run
                    .physical
                    .checked_add(physical_bytes)
                    .is_none_or(|end| end > PHYSICAL_LIMIT)
                || runs[..index].iter().any(|old| {
                    run.address.raw() < old.address.raw() + old.bytes
                        && old.address.raw() < range.end_raw()
                })
            {
                return Err(Error::OutOfRange);
            }
            self.start_with(run.address, lower)?;
            self.start_with(protocol(GpuVa::new(range.end_raw() - 1))?, lower)?;
        }
        Ok(())
    }

    /// Validate the complete scatter/repeated-page plan before any leaf changes.
    /// Empty owned children are published before their parents; all children are
    /// allocated before the first data leaf. A later failure is retained.
    fn map_runs(&mut self, runs: &[PteRun], lower: u64) -> Result<(), Error> {
        self.check_empty_runs(runs, lower)?;
        for run in runs {
            for offset in (0..run.bytes).step_by(PAGE as usize) {
                let va = protocol(GpuVa::new(run.address.raw() + offset))?;
                let indices = va.indices();
                let (mut parent, l2, _) = self.start_with(va, lower)?;
                if indices[0] == 0 {
                    parent = self.ensure_child(parent, indices[1], 2)?;
                }
                self.ensure_child(parent, l2, 3)?;
            }
        }
        for run in runs {
            for offset in (0..run.bytes).step_by(PAGE as usize) {
                let va = protocol(GpuVa::new(run.address.raw() + offset))?;
                let (table, index) = self.leaf_location(va, lower)?;
                let word = protocol(Leaf::new(
                    run.physical_at(offset),
                    run.protection,
                    run.attr,
                    va.indices()[0] == 0,
                ))?
                .bits();
                self.memory.write64(table, index as u64 * 8, word)?;
                self.memory.publish(table, index as u64 * 8, 8)?;
            }
        }
        self.memory.barrier();
        Ok(())
    }

    fn check_empty_runs(&self, runs: &[PteRun], lower: u64) -> Result<(), Error> {
        self.validate_runs(runs, lower)?;
        for run in runs {
            for offset in (0..run.bytes).step_by(PAGE as usize) {
                if self.lookup_with(protocol(GpuVa::new(run.address.raw() + offset))?, lower)? != 0
                {
                    return Err(Error::Busy);
                }
            }
        }
        Ok(())
    }

    fn leaf_location(&self, address: GpuVa, lower: u64) -> Result<(u64, usize), Error> {
        let indices = address.indices();
        let (mut table, l2, l3) = self.start_with(address, lower)?;
        if indices[0] == 0 {
            table = self.child(table, indices[1], 2)?.ok_or(Error::NotFound)?;
        }
        Ok((self.child(table, l2, 3)?.ok_or(Error::NotFound)?, l3))
    }

    /// The leaf table that holds `address`'s leaf, if its tables exist: what `lookup_with` reads through.
    fn leaf_table(&self, address: GpuVa, lower: u64) -> Result<Option<u64>, Error> {
        let (mut table, l2, _) = self.start_with(address, lower)?;
        let indices = address.indices();
        if indices[0] == 0 {
            let Some(child) = self.child(table, indices[1], 2)? else {
                return Ok(None);
            };
            table = child;
        }
        self.child(table, l2, 3)
    }

    fn verify_runs(&self, runs: &[PteRun], lower: u64) -> Result<(), Error> {
        self.validate_runs(runs, lower)?;
        // The same words as a lookup per page, but the leaf table is found once per 32 MiB it covers: every bind
        // proves the VM's whole mapping three times, at about 1.5 ms each for a browser
        // (results/servo-network/hallow-6834bded2-browser24).
        let mut cached: Option<(u64, Option<u64>)> = None;
        for run in runs {
            for offset in (0..run.bytes).step_by(PAGE as usize) {
                let va = protocol(GpuVa::new(run.address.raw() + offset))?;
                let expected = protocol(Leaf::new(
                    run.physical_at(offset),
                    run.protection,
                    run.attr,
                    va.indices()[0] == 0,
                ))?
                .bits();
                let key = va.raw() >> 25;
                let table = match cached {
                    Some((cached_key, table)) if cached_key == key => table,
                    _ => {
                        let table = self.leaf_table(va, lower)?;
                        cached = Some((key, table));
                        table
                    }
                };
                let word = match table {
                    Some(table) => self.memory.read64(table, va.indices()[3] as u64 * 8)?,
                    None => 0,
                };
                if word != expected {
                    return Err(Error::AccessDenied);
                }
            }
        }
        Ok(())
    }

    /// Walk only allocated subtrees, so removing a mostly empty user VA range
    /// does not scan hundreds of GiB page by page. Every nonzero target leaf
    /// must belong to the exact retirement plan; unknown words are preserved.
    /// `runs` must be sorted by address and disjoint: each mapped page finds its run by binary search, where a
    /// scan of every run made a bind change against a VM of 1,100 bindings cost milliseconds per stage
    /// (results/apple-m2/m2-gpu/agxd-bind-cost/host-timing.txt).
    fn check_range_ledger(
        &self,
        range: PageRange,
        runs: &[PteRun],
        lower: u64,
    ) -> Result<(), Error> {
        if runs
            .windows(2)
            .any(|pair| pair[0].address.raw() + pair[0].bytes > pair[1].address.raw())
        {
            return Err(Error::InvalidArgs);
        }
        let mut at = range.start().raw();
        while at < range.end_raw() {
            let va = protocol(GpuVa::new(at))?;
            let indices = va.indices();
            let (mut table, l2, _) = self.start_with(va, lower)?;
            if indices[0] == 0 {
                let Some(child) = self.child(table, indices[1], 2)? else {
                    at = (((at >> 36) + 1) << 36).min(range.end_raw());
                    continue;
                };
                table = child;
            }
            let Some(leaf) = self.child(table, l2, 3)? else {
                at = (((at >> 25) + 1) << 25).min(range.end_raw());
                continue;
            };
            let stop = (((at >> 25) + 1) << 25).min(range.end_raw());
            while at < stop {
                let index = ((at >> 14) & 2047) * 8;
                let word = self.memory.read64(leaf, index)?;
                if word != 0 {
                    let run = runs
                        .get(runs.partition_point(|run| run.address.raw() + run.bytes <= at))
                        .filter(|run| at >= run.address.raw())
                        .ok_or(Error::AccessDenied)?;
                    let expected = protocol(Leaf::new(
                        run.physical_at(at - run.address.raw()),
                        run.protection,
                        run.attr,
                        indices[0] == 0,
                    ))?
                    .bits();
                    if word != expected {
                        return Err(Error::AccessDenied);
                    }
                }
                at += PAGE;
            }
        }
        Ok(())
    }

    /// Reprotect or remove only the exact leaves named by the ownership ledger.
    /// An unexpected word refuses the whole edit before the first store.
    fn edit_runs(
        &mut self,
        runs: &[PteRun],
        lower: u64,
        attr: Option<MemoryAttr>,
    ) -> Result<(), Error> {
        self.verify_runs(runs, lower)?;
        for run in runs {
            for offset in (0..run.bytes).step_by(PAGE as usize) {
                let va = protocol(GpuVa::new(run.address.raw() + offset))?;
                let (table, index) = self.leaf_location(va, lower)?;
                let word = match attr {
                    Some(attr) => protocol(Leaf::new(
                        run.physical_at(offset),
                        run.protection,
                        attr,
                        va.indices()[0] == 0,
                    ))?
                    .bits(),
                    None => 0,
                };
                self.memory.write64(table, index as u64 * 8, word)?;
                self.memory.publish(table, index as u64 * 8, 8)?;
            }
        }
        self.memory.barrier();
        Ok(())
    }
}

fn map_firmware_io<M: Memory>(tables: &mut Tables<M>) -> Result<[GpuVa; 12], Error> {
    let mut next_va = IO_START;
    let mut addresses = [protocol(GpuVa::new(IO_START))?; 12];
    for (index, request) in wire::IO_REGIONS.iter().enumerate() {
        let offset = request.physical & (PAGE - 1);
        let bytes = rounded(offset + request.bytes as u64)?;
        let next = next_va
            .checked_add(bytes)
            .and_then(|value| value.checked_add(PAGE))
            .ok_or(Error::OutOfRange)?;
        if next > IO_END {
            return Err(Error::NoResources);
        }
        // Closed board whitelist, with firmware-only permissions. This never
        // derives a CPU view or accepts a caller-supplied physical address.
        tables.map(
            protocol(GpuVa::new(next_va))?,
            request.physical - offset,
            bytes,
            if request.writable {
                Protection::FirmwareReadWrite
            } else {
                Protection::FirmwareRead
            },
            MemoryAttr::Device,
        )?;
        addresses[index] = protocol(GpuVa::new(next_va + offset))?;
        next_va = next;
    }
    Ok(addresses)
}

struct NativeMemory {
    resource: Handle,
    blocks: Vec<Block>,
    block_index: PhysicalIndex,
    source_views: Vec<(Handle, u64, u64)>,
    line: u64,
    /// The next free address in CPU_WINDOW.
    window: u64,
}
fn cache_line_minimum(minimum: u64, local: u64) -> Result<u64, Error> {
    // Each CPU view is 4 KiB aligned. A larger align-down stride could name
    // an unmapped address before its first page during DC CVAC.
    if !minimum.is_power_of_two() || !(4..=4096).contains(&minimum) || minimum > local {
        return Err(Error::InvalidArgs);
    }
    Ok(minimum)
}
impl NativeMemory {
    fn new(resource: Handle, minimum: u64) -> Result<Self, Error> {
        #[cfg(target_arch = "aarch64")]
        let line = {
            let ctr: u64;
            // SAFETY: dross enables SCTLR_EL1.UCT for native EL0.
            unsafe {
                core::arch::asm!("mrs {ctr}, ctr_el0", ctr = out(reg) ctr, options(nostack, preserves_flags));
            }
            4u64 << ((ctr >> 16) & 15)
        };
        #[cfg(not(target_arch = "aarch64"))]
        return Err(Error::NotSupported);
        #[cfg(target_arch = "aarch64")]
        {
            let line = cache_line_minimum(minimum, line)?;
            Ok(Self {
                resource,
                blocks: Vec::new(),
                block_index: PhysicalIndex::default(),
                source_views: Vec::new(),
                line,
                window: CPU_WINDOW,
            })
        }
    }
    fn block(&self, physical: u64, offset: u64, bytes: u64) -> Result<Block, Error> {
        let index = self
            .block_index
            .lookup(physical)
            .ok_or(Error::AccessDenied)?;
        let block = self
            .blocks
            .get(index)
            .filter(|block| block.physical == physical)
            .copied()
            .ok_or(Error::AccessDenied)?;
        if offset
            .checked_add(bytes)
            .is_none_or(|end| end > block.bytes)
            || block.cpu == 0
        {
            return Err(Error::OutOfRange);
        }
        Ok(block)
    }
    /// Every block for the next run (RESTART.md): its CPU address, physical base, size, whether lookups find
    /// it, and its memory. Blocks that failed their checks go too: their custody is kept, not their use.
    fn export(&self, out: &mut Writer) {
        out.u64(self.window).u64(self.blocks.len() as u64);
        for (index, block) in self.blocks.iter().enumerate() {
            let indexed = self.block_index.lookup(block.physical) == Some(index);
            out.u64(block.cpu).u64(block.physical).u64(block.bytes).u64(indexed as u64).handle(block.memory);
        }
    }
    /// The previous run's blocks, each mapped again at its old CPU address in the window. Any difference from
    /// what `export` wrote, or an address already taken, refuses the whole handoff.
    fn adopt(resource: Handle, minimum: u64, from: &mut Reader) -> Result<Self, Error> {
        let mut memory = Self::new(resource, minimum)?;
        let window = from.u64().ok_or(Error::InvalidArgs)?;
        let count = usize::try_from(from.u64().ok_or(Error::InvalidArgs)?).map_err(|_| Error::InvalidArgs)?;
        if !(CPU_WINDOW..=CPU_WINDOW + 2 * MAX_RETAINED_BYTES).contains(&window) || count > (MAX_RETAINED_BYTES / PAGE) as usize {
            return Err(Error::InvalidArgs);
        }
        memory.blocks.try_reserve(count).map_err(|_| Error::NoMemory)?;
        memory.block_index.entries.try_reserve(count).map_err(|_| Error::NoMemory)?;
        memory.window = window;
        for index in 0..count {
            let field = |value: Option<u64>| value.ok_or(Error::InvalidArgs);
            let (cpu, physical, bytes) = (field(from.u64())?, field(from.u64())?, field(from.u64())?);
            let indexed = field(from.u64())? != 0;
            let handle = from.handle().ok_or(Error::InvalidArgs)?;
            memory.blocks.push(Block { memory: handle, cpu: 0, physical, bytes });
            if sys::mem_size(handle)? != bytes {
                return Err(Error::InvalidArgs);
            }
            if cpu != 0 {
                if cpu < CPU_WINDOW || cpu.checked_add(bytes).is_none_or(|end| end > window) {
                    return Err(Error::InvalidArgs);
                }
                if sys::vm_map(handle, 0, bytes, cpu, vm::READ | vm::WRITE)? != cpu {
                    return Err(Error::InvalidArgs);
                }
                memory.blocks[index].cpu = cpu;
            }
            if indexed {
                if cpu == 0 {
                    return Err(Error::InvalidArgs);
                }
                memory.block_index.insert_reserved(physical, index)?;
            }
        }
        Ok(memory)
    }
    fn clean_cpu(&self, address: u64, bytes: u64) -> Result<(), Error> {
        let end = address.checked_add(bytes).ok_or(Error::OutOfRange)?;
        #[cfg(target_arch = "aarch64")]
        {
            let mut at = address & !(self.line - 1);
            while at < end {
                // SAFETY: this range is retained Normal WB RAM, never MMIO.
                unsafe {
                    core::arch::asm!("dc cvac, {at}", at = in(reg) at, options(nostack, preserves_flags));
                }
                at += self.line;
            }
            Ok(())
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = end;
            Err(Error::NotSupported)
        }
    }
}
impl Memory for NativeMemory {
    fn allocate(&mut self, bytes: u64) -> Result<Block, Error> {
        let bytes = rounded(bytes)?;
        // Count every acquired block, including failed validation/map attempts.
        // VM retirement never refunds this budget: its physical tables remain
        // pinned. Refuse before metadata growth or any private DMA allocation.
        self.blocks
            .iter()
            .try_fold(bytes, |total, block| total.checked_add(block.bytes))
            .filter(|total| *total <= MAX_RETAINED_BYTES)
            .ok_or(Error::NoMemory)?;
        self.blocks.try_reserve(1).map_err(|_| Error::NoMemory)?;
        self.block_index.reserve_one()?;
        let (memory, physical) = sys::dma_private_buffer_create(self.resource, bytes)?;
        // Save custody immediately; no later failure closes this handle or
        // reclaims its kernel pin. Even a failed map waits for supervisor reset.
        self.blocks.push(Block {
            memory,
            cpu: 0,
            physical,
            bytes,
        });
        let index = self.blocks.len() - 1;
        if physical < 1 << 32
            || physical % PAGE != 0
            || physical
                .checked_add(bytes)
                .is_none_or(|end| end > PHYSICAL_LIMIT)
            || self.blocks[..index]
                .iter()
                .any(|old| physical < old.physical + old.bytes && old.physical < physical + bytes)
            || sys::mem_size(memory)? != bytes
        {
            return Err(Error::InvalidArgs);
        }
        let at = self.window;
        self.window = at.checked_add(bytes + PAGE).ok_or(Error::OutOfRange)?;
        let cpu = sys::vm_map(memory, 0, bytes, at, vm::READ | vm::WRITE)?;
        self.blocks[index].cpu = cpu;
        if cpu != at {
            return Err(Error::InvalidArgs);
        }
        // SAFETY: this fresh private allocation is exclusive to the CPU and no
        // GPU VA has named it. The private allocation API promises zero bytes.
        let initial = unsafe { core::slice::from_raw_parts(cpu as *const u8, bytes as usize) };
        if initial.iter().any(|value| *value != 0) {
            return Err(Error::InvalidArgs);
        }
        self.block_index.insert_reserved(physical, index)?;
        Ok(self.blocks[index])
    }
    fn read64(&self, physical: u64, offset: u64) -> Result<u64, Error> {
        let block = self.block(physical, offset, 8)?;
        if offset % 8 != 0 {
            return Err(Error::InvalidArgs);
        }
        // SAFETY: retained owned RAM, aligned scalar read; no writable-reference
        // precondition is imposed on a load.
        let value = unsafe { ((block.cpu + offset) as *const u64).read_volatile() };
        io::dma_acquire();
        Ok(value)
    }
    fn write64(&mut self, physical: u64, offset: u64, value: u64) -> Result<(), Error> {
        let block = self.block(physical, offset, 8)?;
        if offset % 8 != 0 {
            return Err(Error::InvalidArgs);
        }
        // SAFETY: owned RAM is mapped RW and each descriptor is aligned u64.
        unsafe { AtomicU64::from_ptr((block.cpu + offset) as *mut u64) }
            .store(value, Ordering::Release);
        Ok(())
    }
    fn publish(&mut self, physical: u64, offset: u64, bytes: u64) -> Result<(), Error> {
        let block = self.block(physical, offset, bytes)?;
        self.clean_cpu(block.cpu + offset, bytes)
    }
    fn barrier(&mut self) {
        io::device_fence();
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Usage {
    Private,
    Shared,
    SharedReadOnly,
    Rtkit,
    GpuReadOnly,
}
impl Usage {
    fn index(self) -> usize {
        match self {
            Self::Private => 0,
            Self::Shared => 1,
            Self::SharedReadOnly => 2,
            Self::Rtkit => 3,
            Self::GpuReadOnly => 4,
        }
    }
    fn mapping(self) -> (Protection, MemoryAttr) {
        match self {
            Self::Private => (Protection::FirmwareReadWrite, MemoryAttr::Cached),
            Self::SharedReadOnly => (Protection::FirmwareRead, MemoryAttr::Shared),
            Self::GpuReadOnly => (Protection::FirmwareReadWriteGpuRead, MemoryAttr::Cached),
            _ => (Protection::FirmwareReadWrite, MemoryAttr::Shared),
        }
    }
}
struct Arena {
    next: u64,
    end: u64,
}
impl Arena {
    fn reserve(&mut self, bytes: u64) -> Result<GpuVa, Error> {
        self.reserve_aligned(rounded(bytes)?, PAGE)
    }
    fn reserve_aligned(&mut self, bytes: u64, alignment: u64) -> Result<GpuVa, Error> {
        if bytes == 0 || bytes % PAGE != 0 || !alignment.is_power_of_two() || alignment < PAGE {
            return Err(Error::InvalidArgs);
        }
        let address = self
            .next
            .checked_add(alignment - 1)
            .ok_or(Error::OutOfRange)?
            & !(alignment - 1);
        let end = address
            .checked_add(bytes)
            .and_then(|end| end.checked_add(PAGE))
            .ok_or(Error::OutOfRange)?;
        if end > self.end {
            return Err(Error::NoResources);
        }
        let address = protocol(GpuVa::new(address))?;
        self.next = end;
        Ok(address)
    }
}

#[derive(Clone, Copy)]
struct Borrowed {
    _memory: Handle,
    cpu: u64,
    _physical: u64,
    bytes: u64,
}
impl Borrowed {
    fn map(memory: Handle, physical: u64, bytes: u64) -> Result<Self, Error> {
        if sys::mem_size(memory)? != bytes {
            return Err(Error::InvalidArgs);
        }
        let cpu = sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE)?;
        if cpu == 0 || cpu % 4096 != 0 {
            return Err(Error::InvalidArgs);
        }
        Ok(Self {
            _memory: memory,
            cpu,
            _physical: physical,
            bytes,
        })
    }
    fn read(self, offset: u64) -> Result<u64, Error> {
        if offset % 8 != 0 || offset.checked_add(8).is_none_or(|end| end > self.bytes) {
            return Err(Error::OutOfRange);
        }
        // SAFETY: retained WB mapping and aligned, bounded scalar read.
        let word = unsafe { ((self.cpu + offset) as *const u64).read_volatile() };
        io::dma_acquire();
        Ok(word)
    }
    fn write(self, offset: u64, word: u64) -> Result<(), Error> {
        if offset % 8 != 0 || offset.checked_add(8).is_none_or(|end| end > self.bytes) {
            return Err(Error::OutOfRange);
        }
        // SAFETY: the separate publication Memory capability maps this RAM RW.
        unsafe { AtomicU64::from_ptr((self.cpu + offset) as *mut u64) }
            .store(word, Ordering::Release);
        Ok(())
    }
}

/// Only fixed root-index2 and context0 stores are available through this trait.
trait Publication {
    fn root(&self, index: usize) -> Result<u64, Error>;
    fn context(&self, word: usize) -> Result<u64, Error>;
    fn set_window(&mut self, word: u64) -> Result<(), Error>;
    fn set_context0(&mut self, lower: u64, upper: u64) -> Result<(), Error>;
    fn set_context1(&mut self, lower: u64) -> Result<(), Error>;
    fn set_context(&mut self, slot: u8, lower: u64, upper: u64) -> Result<(), Error> {
        match (slot, upper) {
            (0, _) => self.set_context0(lower, upper),
            (1, 0) => self.set_context1(lower),
            _ => Err(Error::NotSupported),
        }
    }
    fn barrier(&mut self);
    fn invalidate(&mut self) -> Result<(), Error>;
}
fn publish<P: Publication>(
    writer: &mut P,
    inherited: [u64; 8],
    lower: u64,
    upper_l2: u64,
    upper_root: u64,
) -> Result<(), Error> {
    if inherited[2] != 0 {
        return Err(Error::Busy);
    }
    for (index, expected) in inherited.into_iter().enumerate() {
        if writer.root(index)? != expected {
            return Err(Error::Busy);
        }
    }
    for index in 0..128 {
        if writer.context(index)? != 0 {
            return Err(Error::Busy);
        }
    }
    let window = protocol(Table::new(upper_l2))?.bits();
    let slot = protocol(ContextId::new(0))?;
    let lower = protocol(Root::new(lower, slot))?.bits();
    let upper = protocol(Root::new(upper_root, slot))?.bits();
    writer.barrier();
    writer.set_window(window)?;
    writer.barrier();
    writer.set_context0(lower, upper)?;
    writer.barrier();
    writer.invalidate()?;
    writer.barrier();
    for (index, expected) in inherited.into_iter().enumerate() {
        if writer.root(index)? != if index == 2 { window } else { expected } {
            return Err(Error::Busy);
        }
    }
    for index in 0..128 {
        if writer.context(index)?
            != match index {
                0 => lower,
                1 => upper,
                _ => 0,
            }
        {
            return Err(Error::Busy);
        }
    }
    Ok(())
}
fn publish_execution<P: Publication>(
    writer: &mut P,
    expected_root: [u64; 8],
    context0: [u64; 2],
    lower: u64,
) -> Result<(), Error> {
    for (index, expected) in expected_root.into_iter().enumerate() {
        if writer.root(index)? != expected {
            return Err(Error::Busy);
        }
    }
    for index in 0..128 {
        if writer.context(index)? != if index < 2 { context0[index] } else { 0 } {
            return Err(Error::Busy);
        }
    }
    let lower = protocol(Root::new(lower, protocol(ContextId::new(1))?))?.bits();
    writer.barrier();
    writer.set_context1(lower)?; // G14 application upper word stays zero.
    writer.barrier();
    writer.invalidate()?;
    writer.barrier();
    for (index, expected) in expected_root.into_iter().enumerate() {
        if writer.root(index)? != expected {
            return Err(Error::Busy);
        }
    }
    for index in 0..128 {
        if writer.context(index)?
            != match index {
                0 | 1 => context0[index],
                2 => lower,
                _ => 0,
            }
        {
            return Err(Error::Busy);
        }
    }
    Ok(())
}
struct NativePublication<'a> {
    root: Borrowed,
    ttbs: Borrowed,
    memory: &'a NativeMemory,
    maintenance: Handle,
}
impl Publication for NativePublication<'_> {
    fn root(&self, index: usize) -> Result<u64, Error> {
        self.root.read(index as u64 * 8)
    }
    fn context(&self, index: usize) -> Result<u64, Error> {
        self.ttbs.read(index as u64 * 8)
    }
    fn set_window(&mut self, word: u64) -> Result<(), Error> {
        self.root.write(16, word)?;
        self.memory.clean_cpu(self.root.cpu + 16, 8)
    }
    fn set_context0(&mut self, lower: u64, upper: u64) -> Result<(), Error> {
        self.ttbs.write(0, lower)?;
        self.ttbs.write(8, upper)?;
        self.memory.clean_cpu(self.ttbs.cpu, 16)
    }
    fn set_context1(&mut self, lower: u64) -> Result<(), Error> {
        self.ttbs.write(16, lower)?;
        self.ttbs.write(24, 0)?;
        self.memory.clean_cpu(self.ttbs.cpu + 16, 16)
    }
    fn set_context(&mut self, slot: u8, lower: u64, upper: u64) -> Result<(), Error> {
        if slot >= 64 || (slot != 0 && upper != 0) {
            return Err(Error::OutOfRange);
        }
        let offset = slot as u64 * 16;
        self.ttbs.write(offset, lower)?;
        self.ttbs.write(offset + 8, upper)?;
        self.memory.clean_cpu(self.ttbs.cpu + offset, 16)
    }
    fn barrier(&mut self) {
        io::device_fence();
    }
    fn invalidate(&mut self) -> Result<(), Error> {
        sys::device_translation_invalidate(self.maintenance)
    }
}

/// All owned allocations stay pinned on errors; publication failure poisons the
/// instance. The supervisor resets the whole device before any later reclaim.
struct Execution {
    lower: u64,
    arenas: [Arena; 2],
    buffers: Vec<Buffer>,
    attempted: bool,
    published: bool,
}
pub struct Uat {
    tables: Tables<NativeMemory>,
    layout: PublicationLayout,
    root: Borrowed,
    ttbs: Borrowed,
    arenas: [Arena; 5],
    buffers: Vec<Buffer>,
    io_addresses: Option<[GpuVa; 12]>,
    published: bool,
    publication_attempted: bool,
    poisoned: bool,
    graph_ready: bool,
    execution: Option<Execution>,
    clients: client::Clients,
}
/// The owner arenas' first addresses and ends, in Usage order.
const ARENAS: [(u64, u64); 5] = [
    (0xffffffa000000000, 0xffffffa600000000),
    (0xffffffa800000000, 0xffffffaa00000000),
    (0xffffffaa00000000, 0xffffffac00000000),
    (0xffffffae00000000, 0xffffffae10000000),
    (0xffffffa600000000, 0xffffffa800000000),
];
fn write_buffer(out: &mut Writer, buffer: &Buffer) {
    out.u64(buffer.block.physical).u64(buffer.address.raw()).u64(buffer.used).u64(buffer.space.into());
}
/// A Buffer the previous run wrote, on the block this run adopted at the same physical base.
fn read_buffer(memory: &NativeMemory, from: &mut Reader) -> Result<Buffer, Error> {
    let field = |value: Option<u64>| value.ok_or(Error::InvalidArgs);
    let (physical, address, used, space) = (field(from.u64())?, field(from.u64())?, field(from.u64())?, field(from.u64())?);
    let block = memory.block(physical, 0, used)?;
    let space = u8::try_from(space).map_err(|_| Error::InvalidArgs)?;
    Ok(Buffer { block, address: GpuVa::new(address).map_err(|_| Error::InvalidArgs)?, used, space })
}
/// An arena the previous run wrote: the same end, its cursor between its first address and its end.
fn read_arena(from: &mut Reader, first: u64, end: u64) -> Result<Arena, Error> {
    let next = from.u64().ok_or(Error::InvalidArgs)?;
    if from.u64() != Some(end) || !(first..=end).contains(&next) || next % PAGE != 0 {
        return Err(Error::InvalidArgs);
    }
    Ok(Arena { next, end })
}
impl Uat {
    /// What both a first start and an adopting one take from the bootstrap: the supported firmware, the
    /// publication layout, the root and TTB views and the cache line minimum.
    fn inputs(b: &Bootstrap, preflight: &Preflight) -> Result<(PublicationLayout, Borrowed, Borrowed, u64), Error> {
        if b.value("firmware-io-policy") != Some("t8112-g14g-v1")
            || b.value_u64("chip") != Some(0x8112)
            || b.value_u64("firmware-major") != Some(13)
            || b.value_u64("firmware-minor") != Some(5)
            || b.value_u64("firmware-patch") != Some(0)
        {
            return Err(Error::NotSupported);
        }
        let layout = preflight.publication_layout()?;
        let root = Borrowed::map(
            b.handle("pagetables-write").ok_or(Error::NotFound)?,
            layout.root_base,
            layout.root_size,
        )?;
        let ttbs = Borrowed::map(
            b.handle("ttbs-write").ok_or(Error::NotFound)?,
            layout.ttbs_base,
            layout.ttbs_size,
        )?;
        let minimum = b.value_u64("cpu-data-cache-line-min").ok_or(Error::NotFound)?;
        Ok((layout, root, ttbs, minimum))
    }
    pub fn prepare(b: &Bootstrap, preflight: &Preflight) -> Result<Self, Error> {
        let (layout, root, ttbs, minimum) = Self::inputs(b, preflight)?;
        let memory = NativeMemory::new(layout.dma, minimum)?;
        let tables = Tables::new(memory)?;
        Ok(Self {
            tables,
            layout,
            root,
            ttbs,
            arenas: ARENAS.map(|(next, end)| Arena { next, end }),
            buffers: Vec::new(),
            io_addresses: None,
            published: false,
            publication_attempted: false,
            poisoned: false,
            graph_ready: false,
            execution: None,
            clients: client::Clients::new(),
        })
    }
    /// The epoch's address translation for the next run (RESTART.md): the client ledger, every block, the
    /// table pages, the arenas' cursors, the firmware buffers and the owner's execution space. Only a
    /// published, healthy UAT with a settled ledger goes.
    /// What keeps this UAT from going to the next run now, for the log; None when it can.
    pub(crate) fn not_ready_to_hand_over(&self) -> Option<&'static str> {
        if !self.published || !self.graph_ready {
            Some("the UAT is not published")
        } else if self.poisoned {
            Some("the UAT is poisoned")
        } else {
            self.clients.unsettled()
        }
    }
    pub(crate) fn export(&self, out: &mut Writer) -> Result<(), Error> {
        if !self.published || self.poisoned || !self.graph_ready {
            return Err(Error::Busy);
        }
        self.clients.export(out)?;
        self.tables.memory.export(out);
        out.u64(self.tables.pages.len() as u64);
        for page in &self.tables.pages {
            out.u64(page.physical).u64(page.level.into());
        }
        out.u64(self.tables.lower).u64(self.tables.upper_l2);
        for arena in &self.arenas {
            out.u64(arena.next).u64(arena.end);
        }
        out.u64(self.buffers.len() as u64);
        for buffer in &self.buffers {
            write_buffer(out, buffer);
        }
        match &self.io_addresses {
            Some(addresses) => {
                out.u64(1);
                for address in addresses {
                    out.u64(address.raw());
                }
            }
            None => {
                out.u64(0);
            }
        }
        out.u64(self.publication_attempted.into());
        match &self.execution {
            Some(execution) => {
                out.u64(1).u64(execution.lower).u64(execution.attempted.into()).u64(execution.published.into());
                for arena in &execution.arenas {
                    out.u64(arena.next).u64(arena.end);
                }
                out.u64(execution.buffers.len() as u64);
                for buffer in &execution.buffers {
                    write_buffer(out, buffer);
                }
            }
            None => {
                out.u64(0);
            }
        }
        Ok(())
    }
    /// The previous run's UAT, as `export` wrote it, on this run's bootstrap. The tables stay where the
    /// firmware already reads them; nothing is published again.
    pub fn adopt(b: &Bootstrap, preflight: &Preflight, from: &mut Reader) -> Result<Self, Error> {
        let (layout, root, ttbs, minimum) = Self::inputs(b, preflight)?;
        let field = |value: Option<u64>| value.ok_or(Error::InvalidArgs);
        let count = |value: Option<u64>, limit: usize| {
            usize::try_from(field(value)?).ok().filter(|n| *n <= limit).ok_or(Error::InvalidArgs)
        };
        let clients = client::Clients::adopt(from)?;
        let memory = NativeMemory::adopt(layout.dma, minimum, from)?;
        let mut pages = Vec::new();
        for _ in 0..count(from.u64(), memory.blocks.len())? {
            let (physical, level) = (field(from.u64())?, field(from.u64())?);
            memory.block(physical, 0, PAGE)?;
            pages.push(TablePage { physical, level: u8::try_from(level).map_err(|_| Error::InvalidArgs)? });
        }
        // The preflight followed only the granted tables: each link it found out of them must be a page handed over.
        for &child in &preflight.owned_links[..preflight.owned_link_count] {
            if !pages.iter().any(|page| page.physical == child) {
                println!("agx uat: adopted tables link {child:#x}, which no handed-over table page is");
                return Err(Error::AccessDenied);
            }
        }
        let (lower, upper_l2) = (field(from.u64())?, field(from.u64())?);
        if !pages.iter().any(|page| page.physical == lower) || !pages.iter().any(|page| page.physical == upper_l2) {
            return Err(Error::InvalidArgs);
        }
        let mut arenas = ARENAS.map(|(next, end)| Arena { next, end });
        for (arena, (first, end)) in arenas.iter_mut().zip(ARENAS) {
            *arena = read_arena(from, first, end)?;
        }
        let mut buffers = Vec::new();
        for _ in 0..count(from.u64(), memory.blocks.len())? {
            buffers.push(read_buffer(&memory, from)?);
        }
        let io_addresses = match field(from.u64())? {
            0 => None,
            1 => {
                let mut addresses = [GpuVa::new(0).map_err(|_| Error::InvalidArgs)?; 12];
                for address in &mut addresses {
                    *address = GpuVa::new(field(from.u64())?).map_err(|_| Error::InvalidArgs)?;
                }
                Some(addresses)
            }
            _ => return Err(Error::InvalidArgs),
        };
        let publication_attempted = field(from.u64())? != 0;
        let execution = match field(from.u64())? {
            0 => None,
            1 => {
                let lower = field(from.u64())?;
                let (attempted, published) = (field(from.u64())? != 0, field(from.u64())? != 0);
                let first = [(EXECUTION_USC_BASE + 0x10000, EXECUTION_USC_BASE + (1 << 32)), (0x1500000000, 0x1600000000)];
                let arenas = [read_arena(from, first[0].0, first[0].1)?, read_arena(from, first[1].0, first[1].1)?];
                let mut buffers = Vec::new();
                for _ in 0..count(from.u64(), memory.blocks.len())? {
                    buffers.push(read_buffer(&memory, from)?);
                }
                Some(Execution { lower, arenas, buffers, attempted, published })
            }
            _ => return Err(Error::InvalidArgs),
        };
        let mut tables = Tables { memory, pages, lower, upper_l2, free: Vec::new() };
        let mut roots = [(lower, 1), (upper_l2, 2), (0, 0)];
        if let Some(execution) = &execution {
            roots[2] = (execution.lower, 1);
        }
        let freed = tables.reclaim_unreachable(&roots[..if execution.is_some() { 3 } else { 2 }])?;
        if freed > 0 {
            println!("agx uat: {freed} table pages of retired VMs free for reuse");
        }
        Ok(Self {
            tables,
            layout,
            root,
            ttbs,
            arenas,
            buffers,
            io_addresses,
            published: true,
            publication_attempted,
            poisoned: false,
            graph_ready: true,
            execution,
            clients,
        })
    }
    /// A firmware buffer this UAT recorded, by its GPU address: how the graph and RTKit find theirs again in
    /// an adopted UAT.
    /// The graph and RTKit record `gpu_address()`, the canonical form, so an upper-half buffer is found by either
    /// (results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-1243: by its raw address only, the graph's first buffer
    /// was not found and the adoption stopped at TablesPrepared).
    pub(crate) fn recorded(&self, address: u64) -> Result<Buffer, Error> {
        self.buffers
            .iter()
            .find(|buffer| buffer.address.canonical() == address || buffer.address.raw() == address)
            .copied()
            .ok_or(Error::InvalidArgs)
    }
    pub fn published(&self) -> bool {
        self.published
    }
    pub fn publication_attempted(&self) -> bool {
        self.publication_attempted
    }
    pub fn poisoned(&self) -> bool {
        self.poisoned
    }
    pub fn execution_published(&self) -> bool {
        self.execution.as_ref().is_some_and(|space| space.published)
    }
    pub const fn execution_usc_base(&self) -> u64 {
        EXECUTION_USC_BASE
    }
    pub(crate) fn poison(&mut self) {
        self.poisoned = true;
    }
    pub(crate) fn begin_graph(&self) -> Result<(), Error> {
        self.healthy()?;
        if self.published || self.publication_attempted || self.graph_ready {
            Err(Error::Busy)
        } else {
            Ok(())
        }
    }
    pub(crate) fn finish_graph(&mut self) -> Result<(), Error> {
        self.begin_graph()?;
        self.graph_ready = true;
        Ok(())
    }
    pub fn owned_bytes(&self) -> u64 {
        self.tables
            .memory
            .blocks
            .iter()
            .map(|block| block.bytes)
            .sum()
    }
    pub fn table_pages(&self) -> usize {
        self.tables.pages.len()
    }
    pub(crate) fn ttbat_physical(&self) -> u64 {
        self.layout.ttbs_base
    }
    fn healthy(&self) -> Result<(), Error> {
        if self.poisoned {
            Err(Error::Busy)
        } else {
            Ok(())
        }
    }
    fn mapping(
        &mut self,
        address: GpuVa,
        block: Block,
        protection: Protection,
        attr: MemoryAttr,
    ) -> Result<(), Error> {
        self.tables.memory.publish(block.physical, 0, block.bytes)?;
        self.tables.memory.barrier();
        let result = self
            .tables
            .map(address, block.physical, block.bytes, protection, attr);
        if result.is_err() {
            self.poisoned = true;
        }
        result?;
        if self.published {
            self.tables.memory.barrier();
            if let Err(error) = sys::device_translation_invalidate(self.layout.maintenance) {
                self.poisoned = true;
                return Err(error);
            }
            self.tables.memory.barrier();
        }
        Ok(())
    }
    pub(crate) fn allocate(&mut self, bytes: usize, usage: Usage) -> Result<Buffer, Error> {
        self.healthy()?;
        self.buffers.try_reserve(1).map_err(|_| Error::NoMemory)?;
        let address = self.arenas[usage.index()].reserve(bytes as u64)?;
        let block = self.tables.memory.allocate(bytes as u64)?;
        let (protection, attr) = usage.mapping();
        self.mapping(address, block, protection, attr)?;
        let buffer = Buffer {
            block,
            address,
            used: bytes as u64,
            space: 0,
        };
        self.buffers.push(buffer);
        Ok(buffer)
    }
    pub fn allocate_rtkit(&mut self, bytes: usize, access: u64) -> Result<Buffer, Error> {
        if access != dma::READ && access != (dma::READ | dma::WRITE) {
            return Err(Error::NotSupported);
        }
        if !self.published {
            return Err(Error::Busy);
        }
        if access == (dma::READ | dma::WRITE) {
            return self.allocate(bytes, Usage::Rtkit);
        }
        self.healthy()?;
        self.buffers.try_reserve(1).map_err(|_| Error::NoMemory)?;
        let address = self.arenas[Usage::Rtkit.index()].reserve(bytes as u64)?;
        let block = self.tables.memory.allocate(bytes as u64)?;
        self.mapping(address, block, Protection::FirmwareRead, MemoryAttr::Shared)?;
        let buffer = Buffer {
            block,
            address,
            used: bytes as u64,
            space: 0,
        };
        self.buffers.push(buffer);
        Ok(buffer)
    }
    pub fn allocate_firmware_private(&mut self, bytes: usize) -> Result<Buffer, Error> {
        self.allocate(bytes, Usage::Private)
    }
    pub fn allocate_firmware_shared(&mut self, bytes: usize) -> Result<Buffer, Error> {
        self.allocate(bytes, Usage::Shared)
    }
    pub fn allocate_gpu_readonly(&mut self, bytes: usize) -> Result<Buffer, Error> {
        self.allocate(bytes, Usage::GpuReadOnly)
    }
    pub fn prepare_execution(&mut self) -> Result<(), Error> {
        self.healthy()?;
        if !self.published || self.execution.is_some() || self.clients.slot_reserved(1) {
            return Err(Error::Busy);
        }
        let result = (|| {
            let lower = self.tables.new_table(1)?;
            let mut buffers = Vec::new();
            buffers.try_reserve(1).map_err(|_| Error::NoMemory)?;
            let block = self.tables.memory.allocate(PAGE)?;
            let address = protocol(GpuVa::new(UNKNOWN_PAGE))?;
            self.tables.map_with(
                address,
                block.physical,
                PAGE,
                Protection::GpuReadWrite,
                MemoryAttr::Shared,
                lower,
            )?;
            buffers.push(Buffer {
                block,
                address,
                used: PAGE,
                space: 1,
            });
            Ok(Execution {
                lower,
                // Fixed first-owner VA conventions from pinned m1n1 context.py.
                // They are not an application's future address-allocation API.
                arenas: [
                    Arena {
                        next: EXECUTION_USC_BASE + 0x10000,
                        end: EXECUTION_USC_BASE + (1 << 32),
                    },
                    Arena {
                        next: 0x1500000000,
                        end: 0x1600000000,
                    },
                ],
                buffers,
                attempted: false,
                published: false,
            })
        })();
        match result {
            Ok(space) => {
                self.execution = Some(space);
                Ok(())
            }
            Err(error) => {
                self.poisoned = true;
                Err(error)
            }
        }
    }
    fn allocate_execution(&mut self, bytes: usize, code: bool) -> Result<Buffer, Error> {
        self.healthy()?;
        let result = (|| {
            let execution = self.execution.as_mut().ok_or(Error::NotFound)?;
            if execution.attempted && !execution.published {
                return Err(Error::Busy);
            }
            execution
                .buffers
                .try_reserve(1)
                .map_err(|_| Error::NoMemory)?;
            let address = execution.arenas[usize::from(!code)].reserve(bytes as u64)?;
            let lower = execution.lower;
            let published = execution.published;
            let block = self.tables.memory.allocate(bytes as u64)?;
            self.tables.memory.publish(block.physical, 0, block.bytes)?;
            self.tables.memory.barrier();
            self.tables.map_with(
                address,
                block.physical,
                block.bytes,
                if code {
                    Protection::GpuRead
                } else {
                    Protection::GpuReadWrite
                },
                MemoryAttr::Shared,
                lower,
            )?;
            if published {
                self.tables.memory.barrier();
                sys::device_translation_invalidate(self.layout.maintenance)?;
                self.tables.memory.barrier();
            }
            let buffer = Buffer {
                block,
                address,
                used: bytes as u64,
                space: 1,
            };
            self.execution.as_mut().unwrap().buffers.push(buffer);
            Ok(buffer)
        })();
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }
    pub fn allocate_execution_code(&mut self, bytes: usize) -> Result<Buffer, Error> {
        self.allocate_execution(bytes, true)
    }
    pub fn allocate_execution_data(&mut self, bytes: usize) -> Result<Buffer, Error> {
        self.allocate_execution(bytes, false)
    }
    /// The reset-bounded guard test may target only a confirmed empty page
    /// immediately following its own complete backing, never an arbitrary VA.
    pub(crate) fn execution_guard(&self, buffer: Buffer) -> Result<u64, Error> {
        if buffer.space != 1 {
            return Err(Error::AccessDenied);
        }
        let block = self.owned(buffer, 0, buffer.len())?;
        let address = buffer
            .gpu_address()
            .checked_add(block.bytes)
            .ok_or(Error::OutOfRange)?;
        let execution = self.execution.as_ref().ok_or(Error::NotFound)?;
        if self
            .tables
            .lookup_with(protocol(GpuVa::new(address))?, execution.lower)?
            != 0
        {
            return Err(Error::Busy);
        }
        Ok(address)
    }
    pub fn publish_execution(&mut self, preflight: &Preflight) -> Result<(), Error> {
        self.healthy()?;
        if !self.published {
            return Err(Error::Busy);
        }
        let space = self.execution.as_mut().ok_or(Error::NotFound)?;
        if space.attempted || space.published {
            return Err(Error::Busy);
        }
        // Execution tables already published each child/PTE as they were built.
        // Only these newly owned execution buffers need a final payload clean.
        for buffer in &space.buffers {
            self.tables
                .memory
                .publish(buffer.block.physical, 0, buffer.block.bytes)?;
        }
        self.tables.memory.barrier();
        space.attempted = true;
        let lower = space.lower;
        let mut root = self.layout.inherited;
        // Revalidate ownership and preserve auxiliary bits on our existing
        // descriptor just as the source table walker does. Never replace it.
        root[2] = owned_window(self.root.read(16)?, self.tables.upper_l2)?;
        let slot0 = protocol(ContextId::new(0))?;
        let context0 = [
            protocol(Root::new(self.tables.lower, slot0))?.bits(),
            protocol(Root::new(self.layout.root_base, slot0))?.bits(),
        ];
        let mut writer = NativePublication {
            root: self.root,
            ttbs: self.ttbs,
            memory: &self.tables.memory,
            maintenance: self.layout.maintenance,
        };
        let result = preflight.under_execution_handoff_lock(root, context0, || {
            publish_execution(&mut writer, root, context0, lower)
        });
        if let Err(error) = result {
            self.poisoned = true;
            return Err(error);
        }
        self.execution.as_mut().unwrap().published = true;
        println!("agx uat: execution slot1 bound, upper0; context0 and inherited root preserved");
        Ok(())
    }
    fn owned(&self, buffer: Buffer, offset: u64, bytes: u64) -> Result<Block, Error> {
        let buffers = match buffer.space {
            0 => &self.buffers,
            1 => &self.execution.as_ref().ok_or(Error::AccessDenied)?.buffers,
            _ => return Err(Error::AccessDenied),
        };
        if !buffers.contains(&buffer) {
            return Err(Error::AccessDenied);
        }
        if offset
            .checked_add(bytes)
            .is_none_or(|end| end > buffer.used)
        {
            return Err(Error::OutOfRange);
        }
        self.tables
            .memory
            .block(buffer.block.physical, offset, bytes)
    }
    pub(crate) fn write(&mut self, buffer: Buffer, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        self.healthy()?;
        let block = self.owned(buffer, offset, bytes.len() as u64)?;
        for (index, byte) in bytes.iter().enumerate() {
            // SAFETY: bounded, retained owned RAM; volatile avoids forming a
            // Rust mutable slice while an external firmware peer may read it.
            unsafe {
                ((block.cpu + offset + index as u64) as *mut u8).write_volatile(*byte);
            }
        }
        Ok(())
    }
    pub(crate) fn read32(&self, buffer: Buffer, offset: u64) -> Result<u32, Error> {
        let block = self.owned(buffer, offset, 4)?;
        if offset % 4 != 0 {
            return Err(Error::InvalidArgs);
        }
        // SAFETY: retained owned RAM and aligned scalar read.
        let value = unsafe { ((block.cpu + offset) as *const u32).read_volatile() };
        io::dma_acquire();
        Ok(value)
    }
    pub(crate) fn read_bytes(
        &self,
        buffer: Buffer,
        offset: u64,
        out: &mut [u8],
    ) -> Result<(), Error> {
        let block = self.owned(buffer, offset, out.len() as u64)?;
        for (index, byte) in out.iter_mut().enumerate() {
            // SAFETY: bounded retained buffer; no references alias a live peer.
            *byte = unsafe { ((block.cpu + offset + index as u64) as *const u8).read_volatile() };
        }
        io::dma_acquire();
        Ok(())
    }
    pub(crate) fn write32(&mut self, buffer: Buffer, offset: u64, value: u32) -> Result<(), Error> {
        self.healthy()?;
        let block = self.owned(buffer, offset, 4)?;
        if offset % 4 != 0 {
            return Err(Error::InvalidArgs);
        }
        // SAFETY: owned RAM is RW and this protocol field is aligned u32.
        unsafe { core::sync::atomic::AtomicU32::from_ptr((block.cpu + offset) as *mut u32) }
            .store(value, Ordering::Release);
        Ok(())
    }
    pub(crate) fn publish_buffer(
        &mut self,
        buffer: Buffer,
        offset: u64,
        bytes: u64,
    ) -> Result<(), Error> {
        let block = self.owned(buffer, offset, bytes)?;
        self.tables.memory.publish(block.physical, offset, bytes)?;
        self.tables.memory.barrier();
        Ok(())
    }
    pub(crate) fn copy_blob(
        &mut self,
        b: &Bootstrap,
        name: &str,
        bytes: usize,
        usage: Usage,
    ) -> Result<Buffer, Error> {
        if self.published {
            return Err(Error::Busy);
        }
        let memory = b.handle(name).ok_or(Error::NotFound)?;
        let size = b
            .value_u64(&format!("{name}-size"))
            .ok_or(Error::InvalidArgs)?;
        if b.value_u64(&format!("{name}-used")) != Some(bytes as u64)
            || size < bytes as u64
            || size > 1 << 20
            || sys::mem_size(memory)? != size
        {
            return Err(Error::InvalidArgs);
        }
        self.tables
            .memory
            .source_views
            .try_reserve(1)
            .map_err(|_| Error::NoMemory)?;
        let cpu = sys::vm_map(memory, 0, size, 0, vm::READ)?;
        self.tables.memory.source_views.push((memory, cpu, size));
        if cpu == 0 {
            return Err(Error::InvalidArgs);
        }
        let buffer = self.allocate(bytes, usage)?;
        // Original calibration reservations are immutable inputs, never live
        // firmware objects. Copy only the exact payload, leaving owned padding zero.
        for offset in 0..bytes as u64 {
            let byte = unsafe { ((cpu + offset) as *const u8).read_volatile() };
            unsafe {
                ((buffer.cpu_address() + offset) as *mut u8).write_volatile(byte);
            }
        }
        Ok(buffer)
    }
    pub(crate) fn buffer_manager(&mut self) -> Result<(Buffer, wire::Region), Error> {
        self.healthy()?;
        self.buffers.try_reserve(1).map_err(|_| Error::NoMemory)?;
        let block = self.tables.memory.allocate(PAGE)?;
        let address = protocol(GpuVa::new(BUFFER_MANAGER_FIRMWARE))?;
        self.mapping(
            address,
            block,
            Protection::FirmwareReadWrite,
            MemoryAttr::Shared,
        )?;
        self.mapping(
            protocol(GpuVa::new(BUFFER_MANAGER_GPU))?,
            block,
            Protection::GpuReadWrite,
            MemoryAttr::Shared,
        )?;
        let buffer = Buffer {
            block,
            address,
            used: PAGE,
            space: 0,
        };
        self.buffers.push(buffer);
        Ok((
            buffer,
            protocol(wire::Region::new(
                protocol(GpuVa::new(BUFFER_MANAGER_GPU))?,
                PAGE,
            ))?,
        ))
    }
    pub(crate) fn firmware_io(&mut self) -> Result<[GpuVa; 12], Error> {
        self.healthy()?;
        if self.published {
            return Err(Error::Busy);
        }
        if let Some(addresses) = self.io_addresses {
            return Ok(addresses);
        }
        let result = map_firmware_io(&mut self.tables);
        if result.is_err() {
            self.poisoned = true;
        }
        let addresses = result?;
        self.io_addresses = Some(addresses);
        Ok(addresses)
    }
    pub fn publish_context0(&mut self, preflight: &Preflight) -> Result<(), Error> {
        self.healthy()?;
        if self.published || self.publication_attempted || !self.graph_ready {
            return Err(Error::Busy);
        }
        // Complete every owned table/data store before publishing a borrowed link.
        for index in 0..self.tables.memory.blocks.len() {
            let block = self.tables.memory.blocks[index];
            self.tables.memory.publish(block.physical, 0, block.bytes)?;
        }
        self.tables.memory.barrier();
        self.publication_attempted = true;
        let mut writer = NativePublication {
            root: self.root,
            ttbs: self.ttbs,
            memory: &self.tables.memory,
            maintenance: self.layout.maintenance,
        };
        let result = preflight.under_handoff_lock(|_| {
            publish(
                &mut writer,
                self.layout.inherited,
                self.tables.lower,
                self.tables.upper_l2,
                self.layout.root_base,
            )
        });
        if let Err(error) = result {
            self.poisoned = true;
            return Err(error);
        }
        self.published = true;
        println!(
            "agx uat: context0 published; inherited entries0/1 preserved, {} owned table pages, {:#x} pinned bytes",
            self.table_pages(),
            self.owned_bytes()
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap::{Graph, GraphMemory};
    use alloc::vec;

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Event {
        Alloc(u64, u64),
        Word(u64, u64, u64),
        Bytes(u64, u64, u64),
        Clean(u64, u64, u64),
        Barrier,
        Root(u64),
        Context(u64, u64),
        Execution(u64),
        Invalidate,
    }
    struct Record {
        block: Block,
        words: Vec<u64>,
    }
    struct Recorder {
        records: Vec<Record>,
        events: Vec<Event>,
        next: u64,
        dirty: bool,
    }
    impl Recorder {
        fn new() -> Self {
            Self {
                records: Vec::new(),
                events: Vec::new(),
                next: 0x810000000,
                dirty: false,
            }
        }
        fn record(&self, physical: u64) -> Result<&Record, Error> {
            self.records
                .iter()
                .find(|record| record.block.physical == physical)
                .ok_or(Error::AccessDenied)
        }
        fn record_mut(&mut self, physical: u64) -> Result<&mut Record, Error> {
            self.records
                .iter_mut()
                .find(|record| record.block.physical == physical)
                .ok_or(Error::AccessDenied)
        }
        fn bytes(&self, block: Block, offset: u64, size: usize) -> Vec<u8> {
            let record = self.record(block.physical).unwrap();
            (offset as usize..offset as usize + size)
                .map(|index| (record.words[index / 8] >> (index % 8 * 8)) as u8)
                .collect()
        }
        fn put(&mut self, block: Block, offset: u64, bytes: &[u8]) -> Result<(), Error> {
            if offset + bytes.len() as u64 > block.bytes {
                return Err(Error::OutOfRange);
            }
            let record = self.record_mut(block.physical)?;
            for (index, byte) in bytes.iter().enumerate() {
                let index = offset as usize + index;
                let shift = index % 8 * 8;
                record.words[index / 8] =
                    (record.words[index / 8] & !(255u64 << shift)) | ((*byte as u64) << shift);
            }
            self.events
                .push(Event::Bytes(block.physical, offset, bytes.len() as u64));
            Ok(())
        }
    }
    impl Memory for Recorder {
        fn allocate(&mut self, bytes: u64) -> Result<Block, Error> {
            let bytes = rounded(bytes)?;
            let mut words = vec![0; bytes as usize / 8];
            if self.dirty {
                words[0] = 1;
            }
            let block = Block {
                memory: Handle(100 + self.records.len() as u32),
                cpu: words.as_mut_ptr() as u64,
                physical: self.next,
                bytes,
            };
            self.next += bytes + PAGE;
            self.records.push(Record { block, words });
            self.events.push(Event::Alloc(block.physical, bytes));
            Ok(block)
        }
        fn read64(&self, physical: u64, offset: u64) -> Result<u64, Error> {
            let record = self.record(physical)?;
            if offset % 8 != 0 || offset + 8 > record.block.bytes {
                return Err(Error::OutOfRange);
            }
            Ok(record.words[offset as usize / 8])
        }
        fn write64(&mut self, physical: u64, offset: u64, word: u64) -> Result<(), Error> {
            let record = self.record_mut(physical)?;
            if offset % 8 != 0 || offset + 8 > record.block.bytes {
                return Err(Error::OutOfRange);
            }
            record.words[offset as usize / 8] = word;
            self.events.push(Event::Word(physical, offset, word));
            Ok(())
        }
        fn publish(&mut self, physical: u64, offset: u64, bytes: u64) -> Result<(), Error> {
            if offset + bytes > self.record(physical)?.block.bytes {
                return Err(Error::OutOfRange);
            }
            self.events.push(Event::Clean(physical, offset, bytes));
            Ok(())
        }
        fn barrier(&mut self) {
            self.events.push(Event::Barrier);
        }
    }

    #[test]
    fn tables_map_boundaries_without_overwriting_or_following_foreign_pages() {
        let mut tables = Tables::new(Recorder::new()).unwrap();
        let start = GpuVa::new(0xffffffa001ffc000).unwrap();
        tables
            .map(
                start,
                0x900000000,
                2 * PAGE,
                Protection::FirmwareReadWrite,
                MemoryAttr::Cached,
            )
            .unwrap();
        for index in 0..2 {
            let va = GpuVa::new(start.raw() + index * PAGE).unwrap();
            assert_eq!(
                tables.lookup(va).unwrap(),
                Leaf::new(
                    0x900000000 + index * PAGE,
                    Protection::FirmwareReadWrite,
                    MemoryAttr::Cached,
                    false
                )
                .unwrap()
                .bits()
            );
        }
        let before: Vec<Vec<u64>> = tables
            .memory
            .records
            .iter()
            .map(|record| record.words.clone())
            .collect();
        assert_eq!(
            tables.map(
                start,
                0x910000000,
                2 * PAGE,
                Protection::FirmwareReadWrite,
                MemoryAttr::Cached
            ),
            Err(Error::Busy)
        );
        assert_eq!(
            before,
            tables
                .memory
                .records
                .iter()
                .map(|record| record.words.clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            tables.map(
                GpuVa::new(0xffffff8000000000).unwrap(),
                0x920000000,
                PAGE,
                Protection::FirmwareReadWrite,
                MemoryAttr::Shared
            ),
            Err(Error::AccessDenied)
        );
        let foreign = 0xdfff7c000;
        tables
            .memory
            .write64(tables.upper_l2, 10 * 8, foreign | 0x403)
            .unwrap();
        let foreign_va = GpuVa::new(0xffffffa000000000 + 10 * (1 << 25)).unwrap();
        assert_eq!(tables.lookup(foreign_va), Err(Error::AccessDenied));
        assert_eq!(
            tables.memory.read64(tables.upper_l2, 10 * 8),
            Ok(foreign | 0x403)
        );
    }

    #[test]
    fn owned_parent_is_three_and_child_zero_clean_barrier_precedes_link() {
        let mut tables = Tables::new(Recorder::new()).unwrap();
        tables
            .map(
                GpuVa::new(0xffffffa000000000).unwrap(),
                0x900000000,
                PAGE,
                Protection::FirmwareReadWrite,
                MemoryAttr::Shared,
            )
            .unwrap();
        let word = tables.memory.read64(tables.upper_l2, 0).unwrap();
        let child = word & PHYSICAL_MASK;
        assert_eq!(word, child | 3); // Aurora pgtable.rs:702; AF belongs to leaves.
        let link = tables
            .memory
            .events
            .iter()
            .position(|event| *event == Event::Word(tables.upper_l2, 0, child | 3))
            .unwrap();
        let clean = tables
            .memory
            .events
            .iter()
            .position(|event| *event == Event::Clean(child, 0, PAGE))
            .unwrap();
        assert!(clean < link);
        assert!(tables.memory.events[clean + 1..link].contains(&Event::Barrier));
        // Aurora's walker tests the descriptor type and owned page address,
        // rather than rewriting auxiliary bits on an existing parent. Match
        // that behavior and preserve an existing AF bit on an owned parent.
        tables
            .memory
            .write64(tables.upper_l2, 0, word | (1 << 10))
            .unwrap();
        tables
            .map(
                GpuVa::new(0xffffffa000004000).unwrap(),
                0x900004000,
                PAGE,
                Protection::FirmwareReadWrite,
                MemoryAttr::Shared,
            )
            .unwrap();
        assert_ne!(
            tables
                .lookup(GpuVa::new(0xffffffa000004000).unwrap())
                .unwrap(),
            0
        );
        assert_eq!(
            tables.memory.read64(tables.upper_l2, 0),
            Ok(word | (1 << 10))
        );
        let mut dirty = Recorder::new();
        dirty.dirty = true;
        assert_eq!(Tables::new(dirty).err(), Some(Error::InvalidArgs));
    }

    #[test]
    fn buffer_manager_aliases_share_backing_with_distinct_permissions_and_ng() {
        let mut tables = Tables::new(Recorder::new()).unwrap();
        let low = GpuVa::new(BUFFER_MANAGER_GPU).unwrap();
        let high = GpuVa::new(BUFFER_MANAGER_FIRMWARE).unwrap();
        tables
            .map(
                low,
                0x900000000,
                PAGE,
                Protection::GpuReadWrite,
                MemoryAttr::Shared,
            )
            .unwrap();
        tables
            .map(
                high,
                0x900000000,
                PAGE,
                Protection::FirmwareReadWrite,
                MemoryAttr::Shared,
            )
            .unwrap();
        let low_pte = tables.lookup(low).unwrap();
        let high_pte = tables.lookup(high).unwrap();
        assert_eq!(low_pte & PHYSICAL_MASK, high_pte & PHYSICAL_MASK);
        assert_ne!(low_pte & (1 << 11), 0);
        assert_eq!(high_pte & (1 << 11), 0);
        assert_eq!(
            low_pte,
            Leaf::new(
                0x900000000,
                Protection::GpuReadWrite,
                MemoryAttr::Shared,
                true
            )
            .unwrap()
            .bits()
        );
        assert_eq!(
            high_pte,
            Leaf::new(
                0x900000000,
                Protection::FirmwareReadWrite,
                MemoryAttr::Shared,
                false
            )
            .unwrap()
            .bits()
        );
    }

    #[test]
    fn firmware_io_is_closed_device_only_and_matches_all_twelve_permissions() {
        let mut tables = Tables::new(Recorder::new()).unwrap();
        let addresses = map_firmware_io(&mut tables).unwrap();
        for (address, request) in addresses.into_iter().zip(wire::IO_REGIONS) {
            let base = GpuVa::new(address.raw() & !(PAGE - 1)).unwrap();
            let pte = tables.lookup(base).unwrap();
            let protection = if request.writable {
                Protection::FirmwareReadWrite
            } else {
                Protection::FirmwareRead
            };
            assert_eq!(
                pte,
                Leaf::new(
                    request.physical & !(PAGE - 1),
                    protection,
                    MemoryAttr::Device,
                    false
                )
                .unwrap()
                .bits()
            );
            assert_eq!(address.raw() & (PAGE - 1), request.physical & (PAGE - 1));
        }
    }

    #[test]
    fn execution_root_keeps_equal_lower_addresses_in_distinct_owned_trees() {
        let mut tables = Tables::new(Recorder::new()).unwrap();
        let address = GpuVa::new(0x1100010000).unwrap();
        tables
            .map(
                address,
                0x900000000,
                PAGE,
                Protection::GpuReadWrite,
                MemoryAttr::Shared,
            )
            .unwrap();
        let kernel_words = tables.memory.record(tables.lower).unwrap().words.clone();
        let execution = tables.new_table(1).unwrap();
        assert_eq!(tables.lookup_with(address, execution), Ok(0));
        tables
            .map_with(
                address,
                0x910000000,
                PAGE,
                Protection::GpuRead,
                MemoryAttr::Shared,
                execution,
            )
            .unwrap();
        assert_eq!(tables.lookup(address).unwrap() & PHYSICAL_MASK, 0x900000000);
        let leaf = tables.lookup_with(address, execution).unwrap();
        assert_eq!(
            leaf,
            Leaf::new(0x910000000, Protection::GpuRead, MemoryAttr::Shared, true)
                .unwrap()
                .bits()
        );
        assert_eq!(
            tables.memory.record(tables.lower).unwrap().words,
            kernel_words
        );
    }

    struct RootRecorder {
        roots: [u64; 8],
        contexts: [u64; 128],
        events: Vec<Event>,
        fail_invalidate: bool,
    }
    impl RootRecorder {
        fn new() -> Self {
            Self {
                roots: [0xdfff7c403, 0xdfff84403, 0, 0, 0, 0, 0, 0],
                contexts: [0; 128],
                events: Vec::new(),
                fail_invalidate: false,
            }
        }
    }
    impl Publication for RootRecorder {
        fn root(&self, index: usize) -> Result<u64, Error> {
            Ok(self.roots[index])
        }
        fn context(&self, index: usize) -> Result<u64, Error> {
            Ok(self.contexts[index])
        }
        fn set_window(&mut self, word: u64) -> Result<(), Error> {
            self.roots[2] = word;
            self.events.push(Event::Root(word));
            Ok(())
        }
        fn set_context0(&mut self, low: u64, high: u64) -> Result<(), Error> {
            self.contexts[0] = low;
            self.contexts[1] = high;
            self.events.push(Event::Context(low, high));
            Ok(())
        }
        fn set_context1(&mut self, low: u64) -> Result<(), Error> {
            self.contexts[2] = low;
            self.contexts[3] = 0;
            self.events.push(Event::Execution(low));
            Ok(())
        }
        fn barrier(&mut self) {
            self.events.push(Event::Barrier);
        }
        fn invalidate(&mut self) -> Result<(), Error> {
            self.events.push(Event::Invalidate);
            if self.fail_invalidate {
                Err(Error::TimedOut)
            } else {
                Ok(())
            }
        }
    }
    #[test]
    fn publication_preserves_firmware_bytes_and_orders_root_context_and_tlbi() {
        let mut writer = RootRecorder::new();
        let inherited = writer.roots;
        publish(
            &mut writer,
            inherited,
            0x810000000,
            0x810004000,
            0xdfff74000,
        )
        .unwrap();
        assert_eq!(&writer.roots[..2], &inherited[..2]);
        assert_eq!(&writer.roots[3..], &inherited[3..]);
        assert_eq!(writer.contexts[0], 0x810000001);
        assert_eq!(writer.contexts[1], 0xdfff74001);
        assert!(writer.contexts[2..].iter().all(|word| *word == 0));
        assert_eq!(
            writer.events,
            vec![
                Event::Barrier,
                Event::Root(0x810004003),
                Event::Barrier,
                Event::Context(0x810000001, 0xdfff74001),
                Event::Barrier,
                Event::Invalidate,
                Event::Barrier
            ]
        );
    }
    #[test]
    fn publication_refuses_nonfresh_state_and_never_rolls_back_on_uncertain_tlbi() {
        let mut writer = RootRecorder::new();
        let inherited = writer.roots;
        writer.contexts[126] = 1;
        assert_eq!(
            publish(
                &mut writer,
                inherited,
                0x810000000,
                0x810004000,
                0xdfff74000
            ),
            Err(Error::Busy)
        );
        assert!(writer.events.is_empty());
        writer.contexts[126] = 0;
        writer.roots[0] ^= 8;
        assert_eq!(
            publish(
                &mut writer,
                inherited,
                0x810000000,
                0x810004000,
                0xdfff74000
            ),
            Err(Error::Busy)
        );
        assert!(writer.events.is_empty());
        writer.roots = inherited;
        writer.fail_invalidate = true;
        assert_eq!(
            publish(
                &mut writer,
                inherited,
                0x810000000,
                0x810004000,
                0xdfff74000
            ),
            Err(Error::TimedOut)
        );
        assert_eq!(writer.roots[0], inherited[0]);
        assert_eq!(writer.roots[1], inherited[1]);
        assert_eq!(writer.roots[2], 0x810004003);
        assert_eq!(writer.contexts[0], 0x810000001);
        assert_eq!(writer.events.last(), Some(&Event::Invalidate));
    }

    #[test]
    fn execution_publication_preserves_kernel_state_and_is_irreversible_on_tlbi_failure() {
        let mut writer = RootRecorder::new();
        let inherited = writer.roots;
        publish(
            &mut writer,
            inherited,
            0x810000000,
            0x810004000,
            0xdfff74000,
        )
        .unwrap();
        writer.roots[2] |= 1 << 10;
        let root = writer.roots;
        assert_eq!(owned_window(root[2], 0x810004000), Ok(root[2]));
        assert_eq!(owned_window(root[2], 0x910004000), Err(Error::AccessDenied));
        let context0 = [writer.contexts[0], writer.contexts[1]];
        writer.events.clear();
        publish_execution(&mut writer, root, context0, 0x820000000).unwrap();
        let lower = 0x1000820000001;
        assert_eq!(writer.roots, root);
        assert_eq!(&writer.contexts[..4], &[context0[0], context0[1], lower, 0]);
        assert!(writer.contexts[4..].iter().all(|word| *word == 0));
        assert_eq!(
            writer.events,
            &[
                Event::Barrier,
                Event::Execution(lower),
                Event::Barrier,
                Event::Invalidate,
                Event::Barrier
            ]
        );
        writer.contexts[2] = 0;
        writer.contexts[4] = 3;
        writer.events.clear();
        assert_eq!(
            publish_execution(&mut writer, root, context0, 0x820000000),
            Err(Error::Busy)
        );
        assert!(writer.events.is_empty());
        writer.contexts[4] = 0;
        writer.fail_invalidate = true;
        assert_eq!(
            publish_execution(&mut writer, root, context0, 0x820000000),
            Err(Error::TimedOut)
        );
        assert_eq!(writer.contexts[2], lower);
        assert_eq!(writer.roots, root);
        assert_eq!(&writer.contexts[..2], &context0);
    }

    struct GraphRecorder {
        tables: Tables<Recorder>,
        buffers: Vec<Buffer>,
        arenas: [Arena; 5],
        ready: bool,
        published: bool,
        poisoned: bool,
        fail_publish: Option<u64>,
    }
    impl GraphRecorder {
        fn new() -> Self {
            Self {
                tables: Tables::new(Recorder::new()).unwrap(),
                buffers: Vec::new(),
                arenas: [
                    Arena {
                        next: 0xffffffa000000000,
                        end: 0xffffffa600000000,
                    },
                    Arena {
                        next: 0xffffffa800000000,
                        end: 0xffffffaa00000000,
                    },
                    Arena {
                        next: 0xffffffaa00000000,
                        end: 0xffffffac00000000,
                    },
                    Arena {
                        next: 0xffffffae00000000,
                        end: 0xffffffae10000000,
                    },
                    Arena {
                        next: 0xffffffa600000000,
                        end: 0xffffffa800000000,
                    },
                ],
                ready: false,
                published: false,
                poisoned: false,
                fail_publish: None,
            }
        }
        fn buffer(&self, address: u64) -> Buffer {
            *self
                .buffers
                .iter()
                .find(|buffer| buffer.gpu_address() == address)
                .unwrap()
        }
        fn data(&self, buffer: Buffer) -> Vec<u8> {
            self.tables
                .memory
                .bytes(buffer.block, 0, buffer.used as usize)
        }
        fn add(
            &mut self,
            bytes: usize,
            address: GpuVa,
            protection: Protection,
            attr: MemoryAttr,
        ) -> Result<Buffer, Error> {
            let block = self.tables.memory.allocate(bytes as u64)?;
            self.tables
                .map(address, block.physical, block.bytes, protection, attr)?;
            let buffer = Buffer {
                block,
                address,
                used: bytes as u64,
                space: 0,
            };
            self.buffers.push(buffer);
            Ok(buffer)
        }
    }
    impl GraphMemory for GraphRecorder {
        fn begin(&self) -> Result<(), Error> {
            if self.ready || self.poisoned || self.published {
                Err(Error::Busy)
            } else {
                Ok(())
            }
        }
        fn finish(&mut self) -> Result<(), Error> {
            self.begin()?;
            self.ready = true;
            Ok(())
        }
        fn poison(&mut self) {
            self.poisoned = true;
        }
        fn command_ready(&self) -> bool {
            self.ready && self.published && !self.poisoned
        }
        fn allocate(&mut self, bytes: usize, usage: Usage) -> Result<Buffer, Error> {
            let address = self.arenas[usage.index()].reserve(bytes as u64)?;
            let (protection, attr) = usage.mapping();
            self.add(bytes, address, protection, attr)
        }
        fn blob(
            &mut self,
            _: &Bootstrap,
            name: &str,
            bytes: usize,
            usage: Usage,
        ) -> Result<Buffer, Error> {
            let buffer = self.allocate(bytes, usage)?;
            let mut data: Vec<u8> = (0..bytes).map(|index| (index * 37 + 19) as u8).collect();
            if name == "hw-cal-b" {
                data[wire::HW_B_CHIP_ID..wire::HW_B_CHIP_ID + 4]
                    .copy_from_slice(&0x8112u32.to_le_bytes());
            }
            self.write(buffer, 0, &data)?;
            Ok(buffer)
        }
        fn io(&mut self) -> Result<[GpuVa; 12], Error> {
            map_firmware_io(&mut self.tables)
        }
        fn manager(&mut self) -> Result<(Buffer, wire::Region), Error> {
            let buffer = self.add(
                PAGE as usize,
                GpuVa::new(BUFFER_MANAGER_FIRMWARE).unwrap(),
                Protection::FirmwareReadWrite,
                MemoryAttr::Shared,
            )?;
            self.tables.map(
                GpuVa::new(BUFFER_MANAGER_GPU).unwrap(),
                buffer.block.physical,
                PAGE,
                Protection::GpuReadWrite,
                MemoryAttr::Shared,
            )?;
            Ok((
                buffer,
                wire::Region::new(GpuVa::new(BUFFER_MANAGER_GPU).unwrap(), PAGE).unwrap(),
            ))
        }
        fn ttbat(&self) -> u64 {
            0xdfffe0000
        }
        fn write(&mut self, buffer: Buffer, offset: u64, bytes: &[u8]) -> Result<(), Error> {
            if offset + bytes.len() as u64 > buffer.used {
                return Err(Error::OutOfRange);
            }
            self.tables.memory.put(buffer.block, offset, bytes)
        }
        fn read(&self, buffer: Buffer, offset: u64, out: &mut [u8]) -> Result<(), Error> {
            if offset + out.len() as u64 > buffer.used {
                return Err(Error::OutOfRange);
            }
            out.copy_from_slice(&self.tables.memory.bytes(buffer.block, offset, out.len()));
            Ok(())
        }
        fn read32(&self, buffer: Buffer, offset: u64) -> Result<u32, Error> {
            let mut bytes = [0; 4];
            self.read(buffer, offset, &mut bytes)?;
            Ok(u32::from_le_bytes(bytes))
        }
        fn write32(&mut self, buffer: Buffer, offset: u64, value: u32) -> Result<(), Error> {
            self.write(buffer, offset, &value.to_le_bytes())
        }
        fn publish(&mut self, buffer: Buffer, offset: u64, bytes: u64) -> Result<(), Error> {
            if self.fail_publish == Some(buffer.gpu_address()) {
                return Err(Error::TimedOut);
            }
            self.tables
                .memory
                .publish(buffer.block.physical, offset, bytes)?;
            self.tables.memory.barrier();
            Ok(())
        }
    }
    fn word(bytes: &[u8], offset: usize) -> u64 {
        u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
    }

    #[test]
    fn graph_has_backed_required_pointers_exact_stats_scratch_and_empty_rings() {
        let mut memory = GraphRecorder::new();
        let boot = Bootstrap::parse(b"", &[]);
        let graph = Graph::build_with(&mut memory, &boot).unwrap();
        let initial = memory.data(memory.buffer(graph.initdata_gpu_address()));
        let runtime = memory.data(memory.buffer(graph.runtime_gpu_address()));
        assert_eq!(word(&initial, 0x18), graph.runtime_gpu_address());
        assert_eq!(word(&initial, 0x20), graph.globals().gpu_address());
        assert_eq!(word(&initial, 0x28), graph.firmware_status().gpu_address());
        for offset in [8, 0x18, 0x20, 0x28] {
            assert!(
                memory
                    .buffers
                    .iter()
                    .any(|buffer| buffer.gpu_address() == word(&initial, offset))
            );
        }
        for offset in [
            0x170, 0x178, 0x180, 0x188, 0x190, 0x198, 0x1a0, 0x1a8, 0x1b0, 0x1b8, 0x1c0, 0x1c8,
            0x21c,
        ] {
            assert!(
                memory
                    .buffers
                    .iter()
                    .any(|buffer| buffer.gpu_address() == word(&runtime, offset)),
                "backing at {offset:x}"
            );
        }
        assert_eq!(word(&runtime, 0x214), BUFFER_MANAGER_GPU);
        assert_eq!(&runtime[0x6b38..0x6b3c], &0xffu32.to_le_bytes());
        assert!(runtime[0x224..0x6b38].iter().all(|byte| *byte == 0));
        for index in 0..17 {
            let state = memory.buffer(word(&runtime, index * 16));
            let ring = memory.buffer(word(&runtime, index * 16 + 8));
            assert!(memory.data(state).iter().all(|byte| *byte == 0));
            assert!(memory.data(ring).iter().all(|byte| *byte == 0));
        }
        let status = memory.data(graph.firmware_status());
        let fwctl_state = memory.buffer(word(&status, 0));
        let fwctl_ring = memory.buffer(word(&status, 8));
        assert!(memory.data(fwctl_state).iter().all(|byte| *byte == 0));
        assert!(memory.data(fwctl_ring).iter().all(|byte| *byte == 0));
        assert!(status[16..].iter().all(|byte| *byte == 0));
        let fragment = memory.data(memory.buffer(word(&runtime, 0x178)));
        // Aurora deliberately overallocates its opaque stats records. The
        // actual mapped zeroed backing covers its larger source definitions.
        assert!(memory.buffer(word(&runtime, 0x170)).owned_len() >= 0x3004);
        assert!(memory.buffer(word(&runtime, 0x178)).owned_len() >= 0x1124);
        assert!(memory.buffer(word(&runtime, 0x180)).owned_len() >= 0x3000);
        for (index, byte) in fragment.iter().enumerate() {
            assert_eq!(
                *byte,
                if (0x108..0x10c).contains(&index) || (0x120..0x124).contains(&index) {
                    255
                } else {
                    0
                }
            );
        }
        for offset in [
            0x170, 0x180, 0x190, 0x198, 0x1b0, 0x1b8, 0x1c0, 0x1c8, 0x21c,
        ] {
            assert!(
                memory
                    .data(memory.buffer(word(&runtime, offset)))
                    .iter()
                    .all(|byte| *byte == 0)
            );
        }
        let b = memory.data(graph.calibration_b());
        for index in 0..b.len() {
            let patch = (wire::HW_B_UNKNOWN_PAGE..wire::HW_B_TIMESTAMP_BASE + 8).contains(&index)
                || (wire::HW_B_IO_MAPPINGS..wire::HW_B_SRAM_POINTER + 8).contains(&index)
                || (wire::HW_B_TTBAT_PHYSICAL..wire::HW_B_TTBAT_PHYSICAL + 8).contains(&index)
                || (wire::HW_B_CHIP_ID..wire::HW_B_CHIP_ID + 4).contains(&index);
            if !patch {
                assert_eq!(b[index], (index * 37 + 19) as u8);
            }
        }
        assert!(memory.ready);
        assert!(!memory.published);
        assert!(!memory.poisoned);
    }

    #[test]
    fn closed_device_control_queues_data_before_wptr_and_refuses_full_or_bad_indices() {
        let mut memory = GraphRecorder::new();
        let boot = Bootstrap::parse(b"", &[]);
        let mut graph = Graph::build_with(&mut memory, &boot).unwrap();
        assert_eq!(graph.initialize_with(&mut memory), Err(Error::Busy));
        memory.published = true;
        let runtime = memory.data(memory.buffer(graph.runtime_gpu_address()));
        let state = memory.buffer(word(&runtime, 12 * 16));
        let ring = memory.buffer(word(&runtime, 12 * 16 + 8));
        memory.write32(state, 0, 1).unwrap();
        let count = memory.tables.memory.events.len();
        assert_eq!(graph.initialize_with(&mut memory), Err(Error::ShouldWait));
        assert_eq!(memory.tables.memory.events.len(), count);
        memory.write32(state, 0, 0).unwrap();
        let start = memory.tables.memory.events.len();
        assert_eq!(graph.initialize_with(&mut memory), Ok(1));
        assert_eq!(&memory.data(ring)[..64], &wire::device_control_initialize());
        assert_eq!(
            &memory.tables.memory.events[start..],
            &[
                Event::Bytes(ring.block.physical, 0, 64),
                Event::Clean(ring.block.physical, 0, 64),
                Event::Barrier,
                Event::Bytes(state.block.physical, 0x20, 4),
                Event::Clean(state.block.physical, 0x20, 4),
                Event::Barrier,
            ]
        );
        memory.write32(state, 0, 256).unwrap();
        assert_eq!(graph.initialize_with(&mut memory), Err(Error::InvalidArgs));
        assert!(memory.poisoned);
    }

    #[test]
    fn submission_vote_compute_pipe_and_event_ack_are_separately_ordered() {
        use apple_agx::{event, queue};
        let mut memory = GraphRecorder::new();
        let mut graph = Graph::build_with(&mut memory, &Bootstrap::parse(b"", &[])).unwrap();
        memory.published = true;
        memory
            .write32(
                graph.globals(),
                queue::GLOBALS_PENDING_SUBMISSIONS as u64,
                0,
            )
            .unwrap();
        let start = memory.tables.memory.events.len();
        graph.begin_submission_with(&mut memory).unwrap();
        assert_eq!(
            &memory.tables.memory.events[start..],
            &[
                Event::Bytes(
                    graph.globals().physical_base(),
                    queue::GLOBALS_PENDING_SUBMISSIONS as u64,
                    4
                ),
                Event::Clean(
                    graph.globals().physical_base(),
                    queue::GLOBALS_PENDING_SUBMISSIONS as u64,
                    4
                ),
                Event::Barrier,
            ]
        );
        assert_eq!(graph.begin_submission_with(&mut memory), Err(Error::Busy));
        let info = memory
            .allocate(queue::QUEUE_INFO_BYTES, Usage::Private)
            .unwrap();
        graph
            .queue_compute_with(
                &mut memory,
                crate::bootstrap::ComputeKick {
                    info,
                    layout: queue::RingLayout::new(256).unwrap(),
                    priority: queue::Priority::new(2).unwrap(),
                    write_pointer: 1,
                    event: event::Slot::new(0).unwrap(),
                    is_new: true,
                },
            )
            .unwrap();
        let runtime = memory.data(memory.buffer(graph.runtime_gpu_address()));
        let pipe_state = memory.buffer(word(&runtime, 8 * 16));
        assert_eq!(memory.read32(pipe_state, 0x20), Ok(1));
        let dc_state = memory.buffer(word(&runtime, 12 * 16));
        assert_eq!(memory.read32(dc_state, 0x20), Ok(0));
        let event_state = memory.buffer(word(&runtime, 13 * 16));
        let event_ring = memory.buffer(word(&runtime, 13 * 16 + 8));
        let mut packet = [0u8; event::MESSAGE_BYTES];
        packet[0] = 1;
        packet[4] = 1;
        memory.write(event_ring, 0, &packet).unwrap();
        memory.write32(event_state, 0x20, 1).unwrap();
        assert!(
            matches!(graph.poll_event_with(&mut memory),Ok(Some(event::Event::Flag {firing,..})) if firing.contains(event::Slot::new(0).unwrap()))
        );
        assert_eq!(memory.read32(event_state, 0), Ok(1));
        assert_eq!(graph.poll_event_with(&mut memory), Ok(None));
        memory.write32(event_state, 0x20, 256).unwrap();
        let start = memory.tables.memory.events.len();
        assert_eq!(graph.poll_event_with(&mut memory), Err(Error::InvalidArgs));
        assert_eq!(memory.tables.memory.events.len(), start);
        assert!(memory.poisoned);
    }

    #[test]
    fn render_pipes_and_fwctl_publish_exact_ring_bytes_before_their_own_wptr() {
        use crate::bootstrap::QueueKick;
        use apple_agx::{event, mailbox::QueueKind, queue};
        let mut memory = GraphRecorder::new();
        let mut graph = Graph::build_with(&mut memory, &Bootstrap::parse(b"", &[])).unwrap();
        memory.published = true;
        let runtime = memory.data(memory.buffer(graph.runtime_gpu_address()));
        let info = memory
            .allocate(queue::QUEUE_INFO_BYTES, Usage::Private)
            .unwrap()
            .region()
            .unwrap();
        for (kind, index) in [(QueueKind::Tiler, 6), (QueueKind::Render, 7)] {
            let state = memory.buffer(word(&runtime, index * 16));
            let ring = memory.buffer(word(&runtime, index * 16 + 8));
            let start = memory.tables.memory.events.len();
            assert_eq!(
                graph.queue_pipeline_with(
                    &mut memory,
                    QueueKick {
                        kind,
                        info,
                        layout: queue::RingLayout::new(256).unwrap(),
                        priority: queue::Priority::new(2).unwrap(),
                        write_pointer: 1,
                        event: event::Slot::new(7).unwrap(),
                        is_new: true,
                    }
                ),
                Ok(1)
            );
            let packet = memory.data(ring);
            assert_eq!(
                u32::from_le_bytes(packet[..4].try_into().unwrap()),
                kind as u32
            );
            assert_eq!(word(&packet, 4), info.address().canonical());
            assert_eq!(memory.read32(state, 0x20), Ok(1));
            assert_eq!(
                &memory.tables.memory.events[start..],
                &[
                    Event::Bytes(ring.block.physical, 0, 64),
                    Event::Clean(ring.block.physical, 0, 64),
                    Event::Barrier,
                    Event::Bytes(state.block.physical, 0x20, 4),
                    Event::Clean(state.block.physical, 0x20, 4),
                    Event::Barrier,
                ]
            );
        }
        let status = memory.data(graph.firmware_status());
        let state = memory.buffer(word(&status, 0));
        let ring = memory.buffer(word(&status, 8));
        let packet = wire::firmware_cache_flush(
            apple_agx::handoff::FlushSlot::global(),
            PageRange::new(GpuVa::new(0xffffffa000000000).unwrap(), 3 * PAGE).unwrap(),
        )
        .unwrap();
        memory.write32(state, 0, 1).unwrap();
        let start = memory.tables.memory.events.len();
        assert_eq!(
            graph.queue_firmware_control_with(&mut memory, packet),
            Err(Error::ShouldWait)
        );
        assert_eq!(memory.tables.memory.events.len(), start);
        memory.write32(state, 0, 0).unwrap();
        let start = memory.tables.memory.events.len();
        assert_eq!(
            graph.queue_firmware_control_with(&mut memory, packet),
            Ok(1)
        );
        assert_eq!(&memory.data(ring)[..0x14], &packet);
        assert!(memory.data(ring)[0x14..].iter().all(|byte| *byte == 0));
        assert_eq!(
            &memory.tables.memory.events[start..],
            &[
                Event::Bytes(ring.block.physical, 0, 0x14),
                Event::Clean(ring.block.physical, 0, 0x14),
                Event::Barrier,
                Event::Bytes(state.block.physical, 0x10, 4),
                Event::Clean(state.block.physical, 0x10, 4),
                Event::Barrier,
            ]
        );
        assert_eq!(graph.firmware_control_consumer_with(&memory), Ok(0));
        memory.write32(state, 0, 1).unwrap();
        assert_eq!(graph.firmware_control_consumer_with(&memory), Ok(1));
        memory.fail_publish = Some(ring.gpu_address());
        assert_eq!(
            graph.queue_firmware_control_with(&mut memory, packet),
            Err(Error::TimedOut)
        );
        assert_eq!(memory.read32(state, 0x10), Ok(1));
        assert!(memory.poisoned);
    }
}
