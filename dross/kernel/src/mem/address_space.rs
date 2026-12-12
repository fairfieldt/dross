//! Native address spaces on hardware-walked tables. The table format and TLB
//! maintenance are the architecture's `paging`; mapping policy is shared here.
use crate::paging::{
    ENTRIES, Entry, FORK_SHARED, KERNEL_ROOT_ENTRY, LEVEL_BITS, ROOT_LEVEL, ROOT_SHIFT, SYNC_EXECUTABLE, USER_ROOT_ENTRIES, after_install, child,
    device_memory_allowed, fault_access, init_user_root, is_table, is_valid, leaf_slot, remap_barrier,
    serve_shootdown, shootdown, sync_executable, sync_icache, table, user_leaf, with_sum, leaf_writable, leaf_read_only,
    flush_page,
};
use crate::{mem, memory::Memory};
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, USER_TOP, rights, vm};
use spin::Mutex;
const PAGE: u64 = 4096;
static NEXT_RETIREMENT: AtomicU64 = AtomicU64::new(1);
/// Audit fault injection: the next page table or leaf entry to fail after this many succeed (-1: none).
#[cfg(feature = "audit-test")]
static TABLES_BEFORE_FAILURE: core::sync::atomic::AtomicI64 = core::sync::atomic::AtomicI64::new(-1);
#[cfg(feature = "audit-test")]
static LEAVES_BEFORE_FAILURE: core::sync::atomic::AtomicI64 = core::sync::atomic::AtomicI64::new(-1);
#[cfg(feature = "audit-test")]
fn inject(counter: &core::sync::atomic::AtomicI64) -> bool {
    counter.load(Ordering::Relaxed) >= 0 && counter.fetch_sub(1, Ordering::Relaxed) == 0
}
struct TableAllocation {
    phys: u64,
    retired: u64,
    _charge: crate::account::Charge,
}
#[derive(Clone)]
struct Mapping {
    len: u64,
    /// None: reserved address space with nothing behind it yet (Linux `PROT_NONE` reservations).
    mem: Option<Arc<Memory>>,
    /// Offset of the mapping's first byte in `mem`.
    offset: u64,
    /// `vm::READ | WRITE | EXECUTE`; 0 maps nothing (no access).
    flags: u64,
    /// Maximum permissions granted when backing entered this address space.
    max_flags: u64,
    /// Rights of the handle the backing came through. `VM_MEMORY` and `PROCESS_LOOKUP` grant no more.
    rights: u32,
    /// Explicit self-VM private anonymous reservation; decommit may discard its backing.
    native_reservation: bool,
    /// Held while the framebuffer is mapped: the kernel log stays off it.
    _display: Option<crate::fbcon::Claim>,
}

struct Inner {
    mappings: BTreeMap<u64, Mapping>,
    /// Where `map` places mappings the caller doesn't place.
    next: u64,
    /// MAPPING_BYTES per mapping, to the space's own account.
    charge: crate::account::Charge,
}

/// Kernel memory a mapping costs: its `Mapping` and key (56 bytes), and its share of a B-tree leaf (11 slots, at
/// least 5 used: up to 11 * 56 / 5 = 123 bytes plus the node header) and of the internal nodes above (an edge
/// pointer per child, a node per 6 or more leaves). A tree at worst occupancy stays under 256 bytes per mapping.
pub const MAPPING_BYTES: u64 = 256;
const _: () = assert!(
    (11 * (8 + core::mem::size_of::<Mapping>()) + 16) / 5 + 12 * 8 / 5 + (core::mem::size_of::<Mapping>() + 8)
        <= MAPPING_BYTES as usize
);
/// Mappings a space may have, as Linux's default vm.max_map_count; past it, changes fail with NoMemory.
pub const MAX_MAPPINGS: usize = 65530;

impl Inner {
    /// Before a change that leaves up to `extra` more mappings: within the limit, and charged. The charge is the
    /// space's account's; exec moves it with the mappings, as it moves the tables' charges.
    fn charge(&mut self, extra: usize) -> Result<(), Error> {
        if self.mappings.len().saturating_add(extra) > MAX_MAPPINGS {
            return Err(Error::NoMemory);
        }
        self.charge.grow(extra as u64 * MAPPING_BYTES)
    }
    /// After it: what the remaining mappings don't need goes back.
    fn settle(&mut self) {
        let need = self.mappings.len() as u64 * MAPPING_BYTES;
        if self.charge.amount() > need {
            drop(self.charge.split(self.charge.amount() - need));
        }
    }
}

pub struct AddressSpace {
    root: u64,
    _root_charge: crate::account::Charge,
    account: Arc<crate::account::Account>,
    tables: Mutex<Vec<TableAllocation>>,
    inner: Mutex<Inner>,
    /// CPUs that may cache this space. RV shootdowns still conservatively broadcast.
    cpus: AtomicU64,
}

/// Owns an unpublished copy until commit; all abandonment paths clean it up
/// without holding shared mapping locks, including cancellation before commit.
pub struct PreparedCopy(AddressSpace);
impl PreparedCopy {
    pub fn aspace(&self) -> &AddressSpace { &self.0 }
}
impl Drop for PreparedCopy {
    fn drop(&mut self) { self.0.discard_copy(); }
}

const AUTO_BASE: u64 = dross_abi::layout::AUTO_BASE;

impl AddressSpace {
    #[cfg(feature = "audit-test")]
    pub fn new() -> Result<AddressSpace, Error> {
        Self::new_in(crate::account::current())
    }
    pub fn new_in(account: Arc<crate::account::Account>) -> Result<AddressSpace, Error> {
        let charge = account.reserve(PAGE)?;
        let root = mem::try_alloc_phys_zeroed(1)?;
        init_user_root(root);
        let mappings = account.reserve(0)?;
        Ok(AddressSpace {
            root,
            _root_charge: charge,
            account,
            tables: Mutex::new(Vec::new()),
            inner: Mutex::new(Inner {
                mappings: BTreeMap::new(),
                next: AUTO_BASE,
                charge: mappings,
            }),
            cpus: AtomicU64::new(0),
        })
    }

    /// Every thread has switched away. Only the root/status page remains.
    pub fn clear(&self) {
        let mappings = {
            let mut inner = self.inner.lock();
            let mappings = core::mem::take(&mut inner.mappings);
            inner.settle();
            mappings
        };
        clear_user_entries(self.root);
        let tables = core::mem::take(&mut *self.tables.lock());
        for allocation in tables {
            mem::free_phys(allocation.phys, 1);
        }
        drop(mappings);
    }

    /// Unlink empty user table branches while mappings are serialized. Frames
    /// stay reserved until this batch's own cross-CPU invalidation completes.
    /// Unlinks page tables left empty by a change to [start, end), and returns the batch to release
    /// after the shootdown, zero if there's none. Only tables over that range can have become empty,
    /// and a process with a large model mapped has thousands of others.
    fn prune_tables(&self, start: u64, end: u64) -> u64 {
        let Ok(batch) =
            NEXT_RETIREMENT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        else {
            return 0;
        };
        let _inner = self.inner.lock();
        let mut allocations = self.tables.lock();
        let mut retired = false;
        fn empty(
            phys: u64,
            level: u32,
            base: u64,
            range: (u64, u64),
            allocations: &mut [TableAllocation],
            batch: u64,
            retired: &mut bool,
        ) -> bool {
            let span = PAGE << (LEVEL_BITS * (level - 1));
            let mut unused = true;
            for (index, entry) in table(phys).iter_mut().enumerate() {
                if !is_valid(*entry) {
                    continue;
                }
                let at = base + index as u64 * span;
                if level > 1 && is_table(*entry) && at < range.1 && at + span > range.0 {
                    let next = child(*entry);
                    if empty(next, level - 1, at, range, allocations, batch, retired) {
                        *entry = 0;
                        allocations
                            .iter_mut()
                            .find(|a| a.phys == next)
                            .unwrap()
                            .retired = batch;
                        *retired = true;
                        continue;
                    }
                }
                unused = false;
            }
            unused
        }
        for (index, entry) in table(self.root)[..USER_ROOT_ENTRIES].iter_mut().enumerate() {
            let at = (index as u64) << ROOT_SHIFT;
            if KERNEL_ROOT_ENTRY == Some(index) || !is_valid(*entry) || at >= end || at + (1 << ROOT_SHIFT) <= start {
                continue;
            }
            let next = child(*entry);
            if empty(
                next,
                ROOT_LEVEL - 1,
                at,
                (start, end),
                &mut allocations,
                batch,
                &mut retired,
            ) {
                *entry = 0;
                allocations
                    .iter_mut()
                    .find(|a| a.phys == next)
                    .unwrap()
                    .retired = batch;
                retired = true;
            }
        }
        if retired { batch } else { 0 }
    }
    fn release_tables(&self, batch: u64) {
        if batch == 0 {
            return;
        }
        let mut allocations = self.tables.lock();
        let mut index = 0;
        while index < allocations.len() {
            if allocations[index].retired == batch {
                let allocation = allocations.swap_remove(index);
                mem::free_phys(allocation.phys, 1);
                drop(allocation);
            } else {
                index += 1;
            }
        }
    }

    /// Pin mapping metadata/backing, then release the source lock before copying.
    /// This preserves lifetime, not a coherent byte snapshot against concurrent
    /// user stores or writes through another memory capability.
    pub fn prepare_copy(
        &self,
        account: Arc<crate::account::Account>,
        table_account: Arc<crate::account::Account>,
        shared: bool,
    ) -> Result<PreparedCopy, Error> {
        if shared {
            // A vfork-style copy maps the same memory objects, with tables of its own: a copy-on-write break in either
            // space would move a frame the other still maps. So the shared pages become this space's alone first,
            // and while the copy holds these objects no fork shares them again (`shares` below).
            // Only memory a fork shared since a pass last found nothing shared there is looked through.
            let writable: Vec<(u64, u64, Arc<Memory>, u64, u64)> = {
                let inner = self.inner.lock();
                let mut ranges = Vec::new();
                ranges.try_reserve_exact(inner.mappings.len()).map_err(|_| Error::NoMemory)?;
                ranges.extend(inner.mappings.iter().filter(|(_, m)| m.flags & (FORK_SHARED | vm::WRITE) == vm::WRITE)
                    .filter_map(|(&addr, m)| m.mem.as_ref().map(|memory| (addr, addr + m.len, memory.clone(), m.offset, memory.shares())))
                    .filter(|(.., generation)| *generation != 0));
                ranges
            };
            for (start, end, memory, offset, generation) in writable {
                self.unshare_range(start, end)?;
                // Whole objects only: a mapping of part of one leaves the rest unchecked.
                if offset == 0 && memory.size() == end - start {
                    memory.shares_gone(generation);
                }
            }
        }
        let mut snapshot = Vec::new();
        let next = loop {
            let count = self.inner.lock().mappings.len();
            snapshot
                .try_reserve_exact(count)
                .map_err(|_| Error::NoMemory)?;
            let inner = self.inner.lock();
            if inner.mappings.len() > snapshot.capacity() {
                drop(inner);
                crate::memory::fork_checkpoint()?;
                continue;
            }
            for (&addr, mapping) in &inner.mappings {
                if mapping.mem.as_ref().is_some_and(|m| !m.is_ram()) {
                    return Err(Error::AccessDenied);
                }
                snapshot.push((addr, mapping.clone()));
            }
            break inner.next;
        };
        // Declared before image: on failure its page references outlive image
        // cleanup, and the index then releases physical frames in bounded batches.
        let mut copies = crate::memory::PageCopies::new();
        // Untouched demand-zero memory that two copied mappings share must stay shared in the copy.
        if !shared {
            copies.note_mappings(snapshot.iter().filter_map(|(_, mapping)| {
                mapping.mem.as_deref().filter(|_| mapping.flags & FORK_SHARED == 0)
            }))?;
        }
        let mut image = Self::new_in(table_account)?;
        image.inner.get_mut().charge(snapshot.len())?;
        // Writable private mappings whose memory nothing but this space holds (here, the mapping and the snapshot)
        // share their resident pages with the copy until either writes them. Others are copied: something else could
        // write their frames, and a copy-on-write break can't move the frame under its mappings.
        let mut shares = Vec::new();
        shares.try_reserve_exact(snapshot.len()).map_err(|_| Error::NoMemory)?;
        shares.extend(snapshot.iter().map(|(_, mapping)| {
            !shared
                && mapping.flags & (FORK_SHARED | vm::WRITE) == vm::WRITE
                && mapping.mem.as_ref().is_some_and(|memory|
                    !memory.claims_display() && Arc::strong_count(memory) <= 2)
        }));
        let result = (|| {
            for (index, (addr, original)) in snapshot.iter().enumerate() {
                crate::memory::fork_checkpoint()?;
                let mut mapping = original.clone();
                // Shared copies are not private native reservations, even if
                // the source VA began as one. They retain their shared backing.
                mapping.native_reservation &= !shared && original.flags & FORK_SHARED == 0;
                if let Some(memory) = &original.mem {
                    if !shared && original.flags & FORK_SHARED == 0 {
                        // Only the mapped window: the rest of the object isn't the child's.
                        mapping.mem = Some(Arc::new(memory.copy_for_fork(
                            original.offset,
                            original.len,
                            account.clone(),
                            &mut copies,
                            shares[index],
                        )?));
                        mapping.offset = 0;
                        mapping._display = None;
                    }
                }
                // The image is exclusively owned here, never loaded or exposed
                // through a Process handle. No mapping lock spans installation.
                let addr = *addr;
                let mut first = 0;
                while first < mapping.len / PAGE {
                    let count =
                        (mapping.len / PAGE - first).min(crate::memory::FORK_WINDOW_PAGES as u64);
                    image.install_unpublished(addr, &mapping, first, count)?;
                    first += count;
                    crate::memory::fork_checkpoint()?;
                }
                image.inner.get_mut().mappings.insert(addr, mapping);
            }
            image.inner.get_mut().next = next;
            Ok(())
        })();
        if let Err(error) = result {
            image.discard_copy();
            return Err(error);
        }
        // This space's own mappings of the shared pages go read-only, so that its next write makes them private. Pages
        // it stores to before the shootdown completes are seen by the copy, as any store made during the fork may be.
        let mut protected = false;
        {
            let inner = self.inner.lock();
            for (_, (addr, original)) in snapshot.iter().enumerate().filter(|(index, _)| shares[*index]) {
                let (Some(memory), Some(now)) = (&original.mem, inner.mappings.get(addr)) else { continue };
                if !now.mem.as_ref().is_some_and(|m| Arc::ptr_eq(m, memory)) {
                    continue;
                }
                for i in 0..original.len / PAGE {
                    if !memory.cow_page(((original.offset / PAGE) + i) as usize) {
                        continue;
                    }
                    if let Ok(slot) = leaf_slot(self.root, addr + i * PAGE, || Err(Error::NotFound)) {
                        // SAFETY: a leaf of this space's tables, under its lock.
                        unsafe {
                            if is_valid(*slot) && leaf_writable(*slot) {
                                *slot = leaf_read_only(*slot);
                                protected = true;
                            }
                        }
                    }
                }
            }
        }
        if protected {
            shootdown(self.cached_on());
        }
        Ok(PreparedCopy(image))
    }

    /// Target emptiness is checked under the same lock as the ownership swap.
    /// The process layer separately excludes live/dying targets and thread start.
    pub fn install_copy(&self, image: &Self) -> Result<(), Error> {
        let mut old = self.inner.lock();
        if !old.mappings.is_empty() || self.cached_on() != 0 {
            return Err(Error::Busy);
        }
        let mut new = image.inner.lock();
        for index in (0..USER_ROOT_ENTRIES).filter(|&index| KERNEL_ROOT_ENTRY != Some(index)) {
            core::mem::swap(&mut table(self.root)[index], &mut table(image.root)[index]);
        }
        core::mem::swap(&mut *old, &mut *new);
        core::mem::swap(&mut *self.tables.lock(), &mut *image.tables.lock());
        drop(new);
        drop(old);
        serve_shootdown();
        shootdown(self.cached_on());
        sync_icache();
        Ok(())
    }

    /// Only an unpublished, exclusively owned copy may use this cleanup path.
    fn discard_copy(&mut self) {
        let mut mappings = core::mem::take(&mut self.inner.get_mut().mappings);
        self.inner.get_mut().settle();
        while let Some((_, mut mapping)) = mappings.pop_first() {
            if let Some(memory) = mapping.mem.take() {
                if let Ok(memory) = Arc::try_unwrap(memory) {
                    memory.discard_copy();
                }
            }
            drop(mapping);
            crate::sched::preemption_window();
        }
        clear_user_entries(self.root);
        let mut tables = core::mem::take(self.tables.get_mut());
        while let Some(allocation) = tables.pop() {
            mem::free_phys(allocation.phys, 1);
            drop(allocation);
            if tables.len() % crate::memory::FORK_WINDOW_PAGES == 0 {
                crate::sched::preemption_window();
            }
        }
    }

    /// Install a fully validated exec image without changing this process's CR3.
    /// The caller has excluded sibling threads before committing the replacement.
    pub fn replace_from(&self, image: &Self) {
        let mut old = self.inner.lock();
        let mut new = image.inner.lock();
        for index in (0..USER_ROOT_ENTRIES).filter(|&index| KERNEL_ROOT_ENTRY != Some(index)) {
            core::mem::swap(&mut table(self.root)[index], &mut table(image.root)[index]);
        }
        core::mem::swap(&mut *old, &mut *new);
        // Table ownership must follow the entries. Otherwise dropping the
        // temporary image frees the new live tables after a successful exec.
        core::mem::swap(&mut *self.tables.lock(), &mut *image.tables.lock());
        drop(new);
        drop(old);
        serve_shootdown();
        shootdown(self.cached_on());
        sync_icache();
    }

    pub fn root(&self) -> u64 {
        self.root
    }

    pub fn loaded_on(&self, cpu: u32) {
        self.cpus.fetch_or(1 << cpu, Ordering::SeqCst);
    }
    /// The scheduler has loaded another root and completed its local sfence.vma.
    pub fn unloaded_on(&self, cpu: u32) {
        self.cpus.fetch_and(!(1 << cpu), Ordering::SeqCst);
    }
    fn cached_on(&self) -> u64 {
        core::sync::atomic::fence(Ordering::SeqCst);
        self.cpus.load(Ordering::SeqCst)
    }

    fn allocate_table(&self) -> Result<u64, Error> {
        #[cfg(feature = "audit-test")]
        if inject(&TABLES_BEFORE_FAILURE) {
            return Err(Error::NoMemory);
        }
        let mut tables = self.tables.lock();
        tables.try_reserve(1).map_err(|_| Error::NoMemory)?;
        let charge = self.account.reserve(PAGE)?;
        let phys = mem::try_alloc_phys_zeroed(1)?;
        tables.push(TableAllocation {
            phys,
            retired: 0,
            _charge: charge,
        });
        Ok(phys)
    }

    /// Writes the page table entries of a mapping at `addr` (or none if it maps nothing).
    fn install(&self, addr: u64, m: &Mapping) -> Result<(), Error> {
        self.install_pages(addr, m, 0, m.len / PAGE)
    }

    /// Installs `count` pages of a mapping at `addr`, from page `first`. A page of paged memory with no frame yet stays
    /// out, for a fault to bring, and one already in is left alone.
    fn install_pages(&self, addr: u64, m: &Mapping, first: u64, count: u64) -> Result<(), Error> {
        self.install_pages_inner(addr, m, first, count, true)
    }
    fn install_unpublished(
        &mut self,
        addr: u64,
        m: &Mapping,
        first: u64,
        count: u64,
    ) -> Result<(), Error> {
        self.install_pages_inner(addr, m, first, count, false)
    }
    fn install_pages_inner(
        &self,
        addr: u64,
        m: &Mapping,
        first: u64,
        count: u64,
        published: bool,
    ) -> Result<(), Error> {
        let Some(memory) = &m.mem else { return Ok(()) };
        if m.flags & (vm::READ | vm::WRITE | vm::EXECUTE) == 0 {
            return Ok(());
        }
        let mut changed = false;
        for i in first..first + count {
            let phys = memory.page_phys(((m.offset + i * PAGE) / PAGE) as usize);
            if memory.is_paged() && phys == 0 {
                continue;
            }
            #[cfg(feature = "audit-test")]
            if inject(&LEAVES_BEFORE_FAILURE) {
                self.uninstall(addr + first * PAGE, (i - first) * PAGE);
                return Err(Error::NoMemory);
            }
            let slot = match leaf_slot(self.root, addr + i * PAGE, || self.allocate_table()) {
                Ok(slot) => slot,
                Err(error) => {
                    self.uninstall(addr + first * PAGE, (i - first) * PAGE);
                    return Err(error);
                }
            };
            unsafe {
                if is_valid(*slot) && memory.is_paged() {
                    continue;
                }
                if is_valid(*slot) {
                    self.uninstall(addr + first * PAGE, (i - first) * PAGE);
                    return Err(Error::Busy);
                }
                if m.flags & vm::EXECUTE != 0 {
                    sync_executable(phys);
                }
                // A page shared copy-on-write is read-only until a write makes it private.
                let index = ((m.offset + i * PAGE) / PAGE) as usize;
                let flags = if m.flags & vm::WRITE != 0 && memory.cow_page(index) { m.flags & !vm::WRITE } else { m.flags };
                *slot = memory_leaf(phys, flags, memory);
                changed = true;
            }
        }
        if changed && published {
            after_install(self.cached_on(), m.flags & vm::EXECUTE != 0);
        }
        Ok(())
    }

    /// Allocate table branches without touching existing leaf entries. A failed
    /// replacement can then reclaim only these empty branches, leaving the old
    /// address space unchanged. Called with `inner` held.
    fn prepare_tables(&self, addr: u64, mapping: &Mapping) -> Result<(), Error> {
        let Some(memory) = &mapping.mem else {
            return Ok(());
        };
        if mapping.flags & (vm::READ | vm::WRITE | vm::EXECUTE) == 0 {
            return Ok(());
        }
        let mut last = None;
        for i in 0..mapping.len / PAGE {
            if memory.is_paged() && memory.page_phys(((mapping.offset / PAGE) + i) as usize) == 0 {
                continue;
            }
            let address = addr + i * PAGE;
            // One leaf table's worth of addresses.
            if last == Some(address >> (12 + LEVEL_BITS)) {
                continue;
            }
            leaf_slot(self.root, address, || self.allocate_table())?;
            last = Some(address >> (12 + LEVEL_BITS));
        }
        Ok(())
    }

    /// A write to a present page: one shared copy-on-write is made private and mapped writable, or one another CPU
    /// already made writable is taken from this CPU's TLB. None if the page isn't present.
    fn write_fault(&self, at: u64) -> Result<Option<bool>, Error> {
        let inner = self.inner.lock();
        let Some((&s, m)) = inner.mappings.range(..=at).next_back() else {
            return Ok(Some(false));
        };
        if at >= s + m.len || m.flags & vm::WRITE == 0 {
            return Ok(Some(false));
        }
        let Some(memory) = m.mem.clone().filter(|memory| memory.writable()) else {
            return Ok(Some(false));
        };
        let index = ((m.offset + (at - s)) / PAGE) as usize;
        let entry = leaf_slot(self.root, at, || Err(Error::NotFound)).map_or(0, |slot| unsafe { *slot });
        if !is_valid(entry) {
            if !memory.page_shared(index) {
                // Marked shared, but its other holders have gone: it stays where it is.
                memory.make_private(index)?;
                return Ok(None);
            }
            // Another write may have just taken its entry away, with TLBs not yet flushed: wait for that too.
            drop(inner);
            shootdown(self.cached_on());
            return self.write_fault_unmapped(at, memory, index);
        }
        // SAFETY: valid, so its tables exist; under the lock.
        let slot = leaf_slot(self.root, at, || Err(Error::NotFound))?;
        let shared = memory.page_shared(index);
        // Writable and shared happens only while a fork is sharing it, before it write-protects this space: a kernel
        // write then makes it private here.
        if leaf_writable(entry) && !shared {
            drop(inner);
            flush_page(at);
            return Ok(Some(true));
        }
        if shared {
            // It may move to another frame. First no CPU may write the old one through this space: a TLB can still
            // hold a writable entry from before the fork that shared it, until that fork's shootdown completes.
            self.uninstall(at, PAGE);
            remap_barrier(self.cached_on());
            drop(inner);
            shootdown(self.cached_on());
            return self.write_fault_unmapped(at, memory, index);
        }
        // Its other holders have gone, or it was never shared: it stays where it is.
        if memory.make_private(index)? {
            // A fork shared it again meanwhile, and the write moved it after all.
            self.uninstall(at, PAGE);
            remap_barrier(self.cached_on());
            drop(inner);
            shootdown(self.cached_on());
            return self.write_fault_unmapped(at, memory, index);
        }
        let phys = memory.page_phys(index);
        // SAFETY: as above.
        unsafe { *slot = memory_leaf(phys,m.flags,&memory) };
        drop(inner);
        flush_page(at);
        Ok(Some(true))
    }

    /// `write_fault`'s second half, with the page's translations gone: makes it private (copying it while nothing can
    /// write it) and maps it writable, if the mapping is still the one that faulted.
    fn write_fault_unmapped(&self, at: u64, memory: Arc<Memory>, index: usize) -> Result<Option<bool>, Error> {
        let inner = self.inner.lock();
        let Some((&s, m)) = inner.mappings.range(..=at).next_back() else {
            return Ok(Some(false));
        };
        if at >= s + m.len || !m.mem.as_ref().is_some_and(|now| Arc::ptr_eq(now, &memory))
            || ((m.offset + (at - s)) / PAGE) as usize != index
        {
            // Changed meanwhile: the program's retry finds what is there now.
            return Ok(Some(true));
        }
        // Protection may have changed while the first half dropped the lock for
        // shootdown, without replacing the backing. Never revive a revoked leaf.
        if m.flags & vm::WRITE == 0 {
            return Ok(Some(false));
        }
        memory.make_private(index)?;
        let slot = leaf_slot(self.root, at, || self.allocate_table())?;
        let phys = memory.page_phys(index);
        // SAFETY: a leaf of this space, under its lock.
        let replaced = unsafe {
            let old = *slot;
            if is_valid(old) {
                // Another thread mapped the old frame, read-only, meanwhile.
                self.uninstall(at, PAGE);
                remap_barrier(self.cached_on());
            }
            if m.flags & vm::EXECUTE != 0 {
                sync_executable(phys);
            }
            *slot = memory_leaf(phys,m.flags,&memory);
            is_valid(old)
        };
        drop(inner);
        if replaced {
            shootdown(self.cached_on());
        }
        flush_page(at);
        Ok(Some(true))
    }

    /// The first page of [ptr, end) shared copy-on-write in a writable mapping, which a kernel write there must first
    /// make private (`unshare`).
    fn cow_mapping(start: u64, m: &Mapping, ptr: u64, end: u64, shared_only: bool) -> Option<u64> {
        let memory = m.mem.as_ref().filter(|memory| m.flags & vm::WRITE != 0 && memory.can_cow())?;
        let mut at = start.max(ptr) & !(PAGE - 1);
        while at < end.min(start + m.len) {
            let index = ((m.offset + (at - start)) / PAGE) as usize;
            if if shared_only { memory.page_shared(index) } else { memory.cow_page(index) } {
                return Some(at);
            }
            at += PAGE;
        }
        None
    }

    fn cow_in(inner: &Inner, ptr: u64, end: u64, shared_only: bool) -> Option<u64> {
        let (&first, _) = inner.mappings.range(..=ptr).next_back()?;
        inner.mappings.range(first..end)
            .find_map(|(&start, m)| Self::cow_mapping(start, m, ptr, end, shared_only))
    }

    /// Makes the page at `at` private before the kernel writes it.
    fn unshare(&self, at: u64) -> Result<(), Error> {
        match self.write_fault(at)? {
            Some(false) => Err(Error::AccessDenied),
            _ => Ok(()),
        }
    }

    /// Makes [ptr, end) private for a kernel write through its frames. A fork may share them again before the write;
    /// the copy then sees it, as it may any store made during a fork.
    fn unshare_range(&self, ptr: u64, end: u64) -> Result<(), Error> {
        loop {
            // Through frames, a page only marked shared can be written where it is.
            let at = Self::cow_in(&self.inner.lock(), ptr, end, true);
            match at {
                Some(at) => self.unshare(at)?,
                None => return Ok(()),
            }
        }
    }

    /// Whether a page is mapped at `addr`, for a fault that may be on an entry another CPU has since installed.
    pub fn present(&self, addr: u64) -> bool {
        leaf_slot(self.root, addr, || Err(Error::NotFound)).is_ok_and(|slot| unsafe { is_valid(*slot) })
    }

    /// A user-mode fault on a page not present. True if it is now there and the program can go on.
    pub fn fault(&self, addr: u64, error: u64) -> bool {
        const WINDOW: u64 = dross_abi::PAGER_CLUSTER;
        let Some(need) = fault_access(error) else {
            return false;
        };
        let at = addr & !(PAGE - 1);
        if need & vm::WRITE != 0 {
            match self.write_fault(at) {
                Ok(Some(handled)) => return handled,
                Ok(None) => {}
                // As for a demand-zero page that can't be paid for, below.
                Err(Error::NoMemory) => {
                    let p = crate::sched::current_process();
                    crate::println!("paging: out of memory for a copy of a page of pid {} ({}) at {:#x}; killed", p.pid(), p.name, at);
                    p.kill(137);
                    return true;
                }
                Err(_) => return false,
            }
        }
        loop {
            let (mem, offset) = {
                let inner = self.inner.lock();
                let Some((&s, m)) = inner.mappings.range(..=addr).next_back() else {
                    return false;
                };
                if addr >= s + m.len || m.flags & need == 0 {
                    return false;
                }
                let Some(mem) = m.mem.clone() else {
                    return false;
                };
                if !mem.is_paged() {
                    // Another CPU may have faulted while a replacement removed
                    // leaf entries, then waited here until rollback restored
                    // them. Retry the now-permitted resident mapping.
                    if leaf_slot(self.root, addr, || Err(Error::NotFound)).is_ok_and(|slot| unsafe { is_valid(*slot) }) {
                        return true;
                    }
                    // Or a write that makes a page private took its entry away for a moment.
                    let index = ((m.offset + (at - s)) / PAGE) as usize;
                    return mem.page_phys(index) != 0 && self.install_pages(s, m, (at - s) / PAGE, 1).is_ok();
                }
                let offset = m.offset + (at - s);
                if mem.page_phys((offset / PAGE) as usize) != 0 {
                    // Memory reclaim looks through was unmapped a page at a time to see what is touched: this page
                    // alone comes back.
                    if mem.reclaimed_any() && !mem.has_pager() {
                        crate::memory::reclaim::STATS.remapped.fetch_add(1, Ordering::Relaxed);
                        return self.install_pages(s, m, (at - s) / PAGE, 1).is_ok();
                    }
                    // With its neighbours, so that a run through the file doesn't fault on every page.
                    let first = at.max(s).saturating_sub(at & (WINDOW - 1)).max(s);
                    let stop = (first + WINDOW).min(s + m.len);
                    return self
                        .install_pages(s, m, (first - s) / PAGE, (stop - first) / PAGE)
                        .is_ok();
                }
                (mem, offset)
            };
            // A page to bring in needs a frame: below reclaim's mark, this thread stores others' pages first.
            crate::memory::reclaim::reserve(PAGE);
            if let Err(_error) = mem.fault_in(offset, PAGE) {
                // Death interrupts pager waits. Complete that cancellation at
                // the trap return, rather than report a spurious access fault.
                // A changed/removed mapping or a live pager failure stays a fault.
                let me = crate::sched::current();
                if me.killed()
                    && self.lookup_mapping(addr).is_some_and(|(mapped, off, flags, ..)| {
                        Arc::ptr_eq(&mapped, &mem)
                            && off == offset + (addr - at)
                            && flags & need != 0
                    })
                {
                    #[cfg(feature = "audit-test")]
                    crate::println!(
                        "paging: page-in cancelled pid {} tid {} address {:#x} access {:#x} error {:?}; mapping retained",
                        crate::sched::current_process().pid(), me.tid, addr, need, _error
                    );
                    return true;
                }
                // Demand-zero memory the account or the machine can't pay for: the process is killed, as Linux's
                // out-of-memory killer would (SIGKILL's status, 137), rather than shown a fault it didn't cause.
                if _error == Error::NoMemory && !mem.has_pager() {
                    let p = crate::sched::current_process();
                    crate::println!(
                        "paging: out of memory for a page of pid {} ({}) at {:#x}; killed",
                        p.pid(), p.name, addr
                    );
                    p.kill(137);
                    return true;
                }
                return false;
            }
        }
    }

    /// With the lock held: the first page in [ptr, end) of a mapping of paged memory with no frame yet, and otherwise
    /// installs those pages, since the kernel is about to touch them and can't take a fault.
    fn prepare_user(
        &self,
        s: u64,
        m: &Mapping,
        ptr: u64,
        end: u64,
    ) -> Result<Option<(Arc<Memory>, u64)>, Error> {
        let Some(mem) = m.mem.as_ref().filter(|mem| mem.is_paged()) else {
            return Ok(None);
        };
        let first = ptr.max(s) & !(PAGE - 1);
        let stop = end.min(s + m.len);
        let mut at = first;
        while at < stop {
            let offset = m.offset + (at - s);
            if mem.page_phys((offset / PAGE) as usize) == 0 {
                return Ok(Some((mem.clone(), offset)));
            }
            at += PAGE;
        }
        self.install_pages(
            s,
            m,
            (first - s) / PAGE,
            (stop.next_multiple_of(PAGE) - first) / PAGE,
        )?;
        Ok(None)
    }

    /// Removes the page table entries of [addr, addr+len). The caller's `finish` flushes every CPU's TLB, this one's
    /// too, before anything unmapped is freed or this thread returns to user mode. Interrupts stay off here, so a
    /// leaf table is cleared in one go instead of walking from the root for each of a large mapping's pages.
    fn uninstall(&self, addr: u64, len: u64) {
        let end = addr + len;
        let mut at = addr;
        'next: while at < end {
            let mut phys = self.root;
            let mut shift = ROOT_SHIFT;
            while shift > 12 {
                let entry = table(phys)[(at >> shift) as usize & (ENTRIES - 1)];
                if !is_valid(entry) || !is_table(entry) {
                    // Nothing mapped below this entry.
                    at = ((at >> shift) + 1) << shift;
                    continue 'next;
                }
                phys = child(entry);
                shift -= LEVEL_BITS;
            }
            let leaf = 12 + LEVEL_BITS;
            let stop = (((at >> leaf) + 1) << leaf).min(end);
            table(phys)[(at >> 12) as usize & (ENTRIES - 1)..][..((stop - at) / PAGE) as usize].fill(0);
            at = stop;
        }
    }

    fn check_range(addr: u64, len: u64) -> Result<u64, Error> {
        let end = addr.checked_add(len).ok_or(Error::OutOfRange)?;
        if addr % PAGE != 0 || len % PAGE != 0 || len == 0 || end > USER_TOP || addr < PAGE
            || dross_abi::layout::in_user_hole(addr, end) {
            return Err(Error::OutOfRange);
        }
        Ok(end)
    }

    /// Picks a free range of `len` bytes (with a guard page after it), past mappings placed by address.
    fn place(inner: &Inner, len: u64) -> Result<u64, Error> {
        // Search one bounded window at a time. A cursor near the address-space
        // ceiling must wrap and reuse unmapped holes, rather than exhaust VA.
        fn gap(inner: &Inner, mut at: u64, limit: u64, len: u64) -> Option<u64> {
            loop {
                if at < PAGE || at.checked_add(len)? > limit {
                    return None;
                }
                let end_with_guard = at.checked_add(len)?.saturating_add(PAGE).min(USER_TOP);
                if dross_abi::layout::in_user_hole(at, end_with_guard) {
                    at = dross_abi::layout::USER_HOLE.1;
                    continue;
                }
                let Some((&start, mapping)) = inner.mappings.range(..end_with_guard).next_back()
                else {
                    return Some(at);
                };
                if start + mapping.len <= at {
                    return Some(at);
                }
                at = start.checked_add(mapping.len)?.checked_add(PAGE)?;
            }
        }
        let cursor = inner.next.clamp(PAGE, USER_TOP);
        let address = gap(inner, cursor, USER_TOP, len)
            .or_else(|| gap(inner, AUTO_BASE, cursor, len))
            .or_else(|| gap(inner, PAGE, AUTO_BASE.min(cursor), len))
            .ok_or(Error::OutOfRange)?;
        Self::check_range(address, len)?;
        Ok(address)
    }

    /// Maps owned backing with its full permission ceiling.
    pub fn map(
        &self,
        mem: Arc<Memory>,
        offset: u64,
        len: u64,
        addr: u64,
        flags: u64,
    ) -> Result<u64, Error> {
        self.map_restricted(
            mem,
            offset,
            len,
            addr,
            flags,
            vm::READ | vm::WRITE | vm::EXECUTE,
            rights::ALL,
        )
    }

    /// Maps delegated backing without permitting later protection changes to add authority.
    pub fn map_restricted(
        &self,
        mem: Arc<Memory>,
        offset: u64,
        len: u64,
        addr: u64,
        flags: u64,
        max_flags: u64,
        rights: u32,
    ) -> Result<u64, Error> {
        self.map_with_limit(mem, offset, len, addr, flags, max_flags, rights, false)
    }

    /// Reserves address space with nothing behind it (no access until `protect` gives it memory).
    pub fn reserve(&self, len: u64, addr: u64, replace: bool) -> Result<u64, Error> {
        self.insert(
            None,
            0,
            len,
            addr,
            0,
            vm::READ | vm::WRITE | vm::EXECUTE,
            rights::ALL,
            replace,
            false,
        )
    }

    /// Sparse private native reservation. Fixed placement never replaces an existing range.
    pub fn reserve_native(&self, len: u64, addr: u64) -> Result<u64, Error> {
        self.insert(None, 0, len, addr, 0, vm::READ | vm::WRITE | vm::EXECUTE,
                    rights::ALL, false, true)
    }

    /// Maps delegated backing, replacing the range (Linux `MAP_FIXED`).
    pub fn map_replace_restricted(
        &self,
        mem: Arc<Memory>,
        offset: u64,
        len: u64,
        addr: u64,
        flags: u64,
        max_flags: u64,
        rights: u32,
    ) -> Result<u64, Error> {
        self.map_with_limit(mem, offset, len, addr, flags, max_flags, rights, true)
    }

    fn map_with_limit(
        &self,
        mem: Arc<Memory>,
        offset: u64,
        len: u64,
        addr: u64,
        flags: u64,
        mut max_flags: u64,
        rights: u32,
        replace: bool,
    ) -> Result<u64, Error> {
        if len == 0
            || offset % PAGE != 0
            || len % PAGE != 0
            || addr % PAGE != 0
            || flags & !(vm::READ | vm::WRITE | vm::EXECUTE | FORK_SHARED) != 0
            || max_flags & !(vm::READ | vm::WRITE | vm::EXECUTE) != 0
        {
            return Err(Error::InvalidArgs);
        }
        if offset.checked_add(len).is_none_or(|e| e > mem.size()) {
            return Err(Error::OutOfRange);
        }
        if mem.is_normal_noncached() {
            if flags & vm::EXECUTE != 0 { return Err(Error::AccessDenied); }
            max_flags &= !vm::EXECUTE;
        }
        if mem.uncached()
            && (flags & vm::EXECUTE != 0
                || !device_memory_allowed(
                    mem.page_phys((offset / PAGE) as usize),
                    len,
                ))
        {
            return Err(Error::AccessDenied);
        }
        if !mem.writable() {
            max_flags &= !vm::WRITE;
        }
        // Writable pages require READ; this interface keeps readable executable mappings.
        let requested = flags & (vm::READ | vm::WRITE | vm::EXECUTE);
        let effective = requested | if requested != 0 { vm::READ } else { 0 };
        if effective & !max_flags != 0 {
            return Err(Error::AccessDenied);
        }
        self.insert(Some(mem), offset, len, addr, flags, max_flags, rights, replace, false)
    }

    fn insert(
        &self,
        mem: Option<Arc<Memory>>,
        offset: u64,
        len: u64,
        addr: u64,
        flags: u64,
        max_flags: u64,
        rights: u32,
        replace: bool,
        native_reservation: bool,
    ) -> Result<u64, Error> {
        let mut inner = self.inner.lock();
        let automatic = addr == 0;
        let addr = if automatic {
            Self::place(&mut inner, len)?
        } else {
            addr
        };
        let end = Self::check_range(addr, len)?;
        // The finite A6003 indicator-check bundle has no display client. Deny
        // even a later display mapping instead of racing a compositor repaint.
        #[cfg(feature="enchilada-wake-peer")]
        if mem.as_ref().is_some_and(|m|m.claims_display() && !m.is_wake_canvas()){return Err(Error::AccessDenied)}
        #[cfg(all(feature="enchilada-indicator-check",not(feature="enchilada-wake-peer")))]
        if mem.as_ref().is_some_and(|m|m.claims_display()){return Err(Error::AccessDenied)}
        let claims_display = mem.as_ref().is_some_and(|m| m.claims_display());
        let mut mapping = Mapping {
            len,
            mem,
            offset,
            flags,
            max_flags,
            rights,
            native_reservation,
            _display: None,
        };
        if !replace {
            if let Some((&start, old)) = inner.mappings.range(..end).next_back() {
                if start + old.len > addr {
                    return Err(Error::Busy);
                }
            }
            inner.charge(1)?;
            let reservation = claims_display.then(crate::fbcon::Claim::reserve);
            if let Err(error) = self.install(addr, &mapping) {
                inner.settle();
                drop(inner);
                self.finish(addr, len, Vec::new());
                // The failed installation's translations are gone before
                // another splash scanline can reach this surface.
                drop(reservation);
                return Err(error);
            }
            if automatic {
                inner.next = end.saturating_add(PAGE).min(USER_TOP);
            }
            mapping._display = reservation.map(|reservation| reservation.commit());
            inner.mappings.insert(addr, mapping);
            inner.settle();
            return Ok(addr);
        }

        // Prepare both edge survivors before mutating any existing Mapping.
        // Range-owned anonymous backing can allocate metadata while slicing.
        let account = &self.account;
        let survivor = |old: &Mapping, skip: u64, len: u64| -> Result<Mapping, Error> {
            let mut mapping = old.clone();
            mapping.offset += skip;
            mapping.len = len;
            if let Some(memory) = &old.mem {
                if let Some(view) = memory.slice_in(mapping.offset, len, account.clone())? {
                    mapping.mem = Some(Arc::new(view));
                    mapping.offset = 0;
                }
            }
            Ok(mapping)
        };
        let first = inner
            .mappings
            .range(..=addr)
            .next_back()
            .map_or(addr, |(&start, _)| start);
        let count = inner
            .mappings
            .range(first..end)
            .filter(|(start, old)| **start + old.len > addr)
            .count();
        let mut previous = Vec::new();
        previous
            .try_reserve_exact(count)
            .map_err(|_| Error::NoMemory)?;
        let mut survivors = Vec::new();
        survivors
            .try_reserve_exact(2)
            .map_err(|_| Error::NoMemory)?;
        for (&start, old) in inner.mappings.range(first..end) {
            if start + old.len <= addr {
                continue;
            }
            if start < addr {
                survivors.push((start, survivor(old, 0, addr - start)?));
            }
            if start + old.len > end {
                survivors.push((end, survivor(old, end - start, start + old.len - end)?));
            }
            previous.push((start, old.clone()));
        }
        inner.charge((1 + survivors.len()).saturating_sub(previous.len()))?;
        if let Err(error) = self.prepare_tables(addr, &mapping) {
            inner.settle();
            drop(inner);
            self.finish(addr, len, Vec::new());
            return Err(error);
        }
        // All backing and table allocations have succeeded. Keep the original
        // mappings in the tree until the replacement's leaf entries commit.
        let reservation = claims_display.then(crate::fbcon::Claim::reserve);
        self.uninstall(addr, len);
        remap_barrier(self.cached_on());
        if let Err(error) = self.install(addr, &mapping) {
            self.uninstall(addr, len);
            remap_barrier(self.cached_on());
            for (start, old) in &previous {
                let from = addr.max(*start);
                let stop = end.min(*start + old.len);
                self.install_pages(*start, old, (from - start) / PAGE, (stop - from) / PAGE)
                    .expect("retained tables restore original mapping");
            }
            inner.settle();
            drop(inner);
            self.finish(addr, len, Vec::new());
            drop(reservation);
            return Err(error);
        }
        for (start, _) in &previous {
            inner.mappings.remove(start);
        }
        for (start, survivor) in survivors {
            inner.mappings.insert(start, survivor);
        }
        mapping._display = reservation.map(|reservation| reservation.commit());
        inner.mappings.insert(addr, mapping);
        if automatic {
            inner.next = end.saturating_add(PAGE).min(USER_TOP);
        }
        inner.settle();
        drop(inner);
        // Old backing survives until every CPU has invalidated old translations.
        self.finish(addr, len, Vec::new());
        drop(previous);
        Ok(addr)
    }

    /// Splits the mappings containing `addr` and `end` (if any) so that mappings start at both. Charged before
    /// anything changes: on failure the tree is as it was.
    fn split_range(&self, inner: &mut Inner, addr: u64, end: u64) -> Result<(), Error> {
        let inside = |inner: &Inner, at: u64| {
            inner
                .mappings
                .range(..at)
                .next_back()
                .is_some_and(|(&s, m)| s + m.len > at)
        };
        let count = inside(inner, addr) as usize + inside(inner, end) as usize;
        if count == 0 {
            return Ok(());
        }
        inner.charge(count)?;
        let first = match self.split(inner, addr) {
            Ok(first) => first,
            Err(e) => {
                inner.settle();
                return Err(e);
            }
        };
        if let Err(e) = self.split(inner, end) {
            // Put back the mapping the first split replaced.
            if let Some((start, original)) = first {
                inner.mappings.remove(&addr);
                inner.mappings.insert(start, original);
            }
            inner.settle();
            return Err(e);
        }
        Ok(())
    }

    /// Splits the mapping containing `at` (if any) so that a mapping starts at `at`; returns the mapping it
    /// replaced. The caller has charged for the extra mapping.
    fn split(&self, inner: &mut Inner, at: u64) -> Result<Option<(u64, Mapping)>, Error> {
        let Some((&s, m)) = inner.mappings.range(..at).next_back() else {
            return Ok(None);
        };
        if s + m.len <= at {
            return Ok(None);
        }
        let mut right = m.clone();
        let left_len = at - s;
        right.len = m.len - left_len;
        right.offset = m.offset + left_len;
        let mut left = m.clone();
        left.len = left_len;
        if let Some(mem) = &m.mem {
            let left_view = mem.slice_in(m.offset, left.len, self.account.clone())?;
            let right_view = mem.slice_in(right.offset, right.len, self.account.clone())?;
            if let (Some(l), Some(r)) = (left_view, right_view) {
                left.mem = Some(Arc::new(l));
                left.offset = 0;
                right.mem = Some(Arc::new(r));
                right.offset = 0;
            }
        }
        let original = inner.mappings.insert(s, left).unwrap();
        inner.mappings.insert(at, right);
        Ok(Some((s, original)))
    }

    fn remove_locked(&self, inner: &mut Inner, addr: u64, len: u64) -> Result<Vec<Mapping>, Error> {
        let end = addr + len;
        self.split_range(inner, addr, end)?;
        let keys: Vec<u64> = inner.mappings.range(addr..end).map(|(&k, _)| k).collect();
        let mut out = Vec::new();
        for k in keys {
            let m = inner.mappings.remove(&k).unwrap();
            self.uninstall(k, m.len);
            out.push(m);
        }
        inner.settle();
        Ok(out)
    }

    /// After the page tables changed: flush the other CPUs' TLBs, then free what was unmapped. Called without
    /// `inner` held, since another CPU may be spinning on it with interrupts off and couldn't take the IPI.
    fn finish(&self, addr: u64, len: u64, removed: Vec<Mapping>) {
        let batch = self.prune_tables(addr, addr + len);
        shootdown(self.cached_on());
        self.release_tables(batch);
        drop(removed);
    }

    /// Release only surviving mappings of this thread-owned backing. Holding
    /// `memory` keeps every frame alive until the final TLB shootdown, without
    /// allocating a temporary removal list. Reused addresses are left alone.
    pub fn release_stack(&self, base: u64, len: u64, memory: &Arc<Memory>) {
        let end = base + len;
        let mut inner = self.inner.lock();
        let mut changed = false;
        loop {
            let key = inner.mappings.range(base..end).find_map(|(&addr, map)| {
                (addr + map.len <= end
                    && map.offset == addr - base
                    && map.mem.as_ref().is_some_and(|m| Arc::ptr_eq(m, memory)))
                .then_some(addr)
            });
            let Some(key) = key else { break };
            let mapping = inner.mappings.remove(&key).unwrap();
            self.uninstall(key, mapping.len);
            drop(mapping);
            changed = true;
        }
        inner.settle();
        drop(inner);
        if changed {
            self.finish(base, len, Vec::new());
        }
    }

    /// Removes the whole mapping that starts at `addr` (dross `VM_UNMAP`).
    pub fn unmap(&self, addr: u64, len: u64) -> Result<(), Error> {
        let mut inner = self.inner.lock();
        match inner.mappings.get(&addr) {
            Some(m) if m.len == len => {}
            _ => return Err(Error::NotFound),
        }
        let removed = self.remove_locked(&mut inner, addr, len)?;
        drop(inner);
        self.finish(addr, len, removed);
        Ok(())
    }

    /// Removes whatever is mapped in [addr, addr+len), splitting mappings at the edges (Linux `munmap`).
    pub fn unmap_range(&self, addr: u64, len: u64) -> Result<(), Error> {
        Self::check_range(addr, len)?;
        let mut inner = self.inner.lock();
        let removed = self.remove_locked(&mut inner, addr, len)?;
        drop(inner);
        self.finish(addr, len, removed);
        Ok(())
    }

    /// Discard only explicit native reservation backing. Validate the whole range
    /// before splitting; delegated, device and shared mappings remain untouched.
    /// Ceilings and handle rights survive, and aliases keep their own backing alive.
    pub fn decommit_native(&self, addr: u64, len: u64) -> Result<(), Error> {
        let end = Self::check_range(addr, len)?;
        let mut inner = self.inner.lock();
        Self::check_protect(&inner, addr, end, 0)?;
        if inner.mappings.range(..end).any(|(&start, mapping)| {
            start + mapping.len > addr && (!mapping.native_reservation || mapping.flags & FORK_SHARED != 0)
        }) {
            return Err(Error::AccessDenied);
        }
        let count = inner.mappings.range(..end).filter(|(start, mapping)| **start + mapping.len > addr).count();
        let mut removed = Vec::new();
        removed.try_reserve_exact(count).map_err(|_| Error::NoMemory)?;
        self.split_range(&mut inner, addr, end)?;
        for (&start, mapping) in inner.mappings.range_mut(addr..end) {
            self.uninstall(start, mapping.len);
            let old = mapping.clone();
            mapping.mem = None;
            mapping.offset = 0;
            mapping.flags = 0;
            removed.push(old);
        }
        drop(inner);
        // Old pages cannot be released while any CPU has a writable/executable TLB entry.
        self.finish(addr, len, removed);
        Ok(())
    }

    /// Changes the access of [addr, addr+len), which must be covered by mappings (Linux `mprotect`). Reserved
    /// ranges get zeroed memory when they first become accessible.
    pub fn protect(&self, addr: u64, len: u64, flags: u64) -> Result<(), Error> {
        let end = Self::check_range(addr, len)?;
        // Backing for reservations is made before `inner` is taken: zeroing gigabytes takes a second, and this CPU
        // keeps taking interrupts meanwhile. The range must then still hold the same reservations, or this tries
        // again; backing that went unused is freed without the lock.
        let mut backing: Vec<(u64, u64, Option<Arc<Memory>>)> = Vec::new();
        let mut wanted: Vec<(u64, u64)> = Vec::new();
        let mut inner = loop {
            let inner = self.inner.lock();
            Self::check_protect(&inner, addr, end, flags)?;
            wanted.clear();
            if flags != 0 {
                for (&s, m) in inner.mappings.range(..end) {
                    if s + m.len > addr && m.mem.is_none() {
                        wanted.try_reserve(1).map_err(|_| Error::NoMemory)?;
                        wanted.push((s.max(addr), (s + m.len).min(end) - s.max(addr)));
                    }
                }
            }
            if wanted.len() == backing.len()
                && wanted.iter().zip(&backing).all(|(w, b)| *w == (b.0, b.1))
            {
                break inner;
            }
            drop(inner);
            backing.clear();
            backing
                .try_reserve_exact(wanted.len())
                .map_err(|_| Error::NoMemory)?;
            for &(start, len) in &wanted {
                let memory = Memory::anonymous_paged_in(len, self.account.clone())?;
                backing.push((start, len, Some(Arc::new(memory))));
            }
        };
        self.split_range(&mut inner, addr, end)?;
        let keys: Vec<u64> = inner.mappings.range(addr..end).map(|(&k, _)| k).collect();
        let mut prepared = Vec::new();
        for &k in &keys {
            let mut m = inner.mappings.get(&k).unwrap().clone();
            if m.mem.is_none() && flags != 0 {
                let made = backing
                    .iter_mut()
                    .find(|(start, len, _)| *start == k && *len == m.len)
                    .and_then(|(_, _, memory)| memory.take())
                    .expect("backing made for every reservation in the range");
                m.mem = Some(made);
                m.offset = 0;
            }
            m.flags = flags | (m.flags & FORK_SHARED);
            prepared.push((k, m));
        }
        for (index, (k, m)) in prepared.iter().enumerate() {
            self.uninstall(*k, m.len);
            remap_barrier(self.cached_on());
            if let Err(e) = self.install(*k, m) {
                // Page tables are retained until this transaction finishes, so restoring the old entries
                // requires no new table frames. Keep new backing alive through the
                // shootdown before returning it to the allocator.
                for (old_k, new) in &prepared[..=index] {
                    self.uninstall(*old_k, new.len);
                    remap_barrier(self.cached_on());
                    let old = inner.mappings.get(old_k).unwrap();
                    self.install(*old_k, old)
                        .expect("restore existing page tables");
                }
                drop(inner);
                self.finish(addr, len, Vec::new());
                drop(prepared);
                return Err(e);
            }
        }
        for (k, m) in prepared {
            inner.mappings.insert(k, m);
        }
        drop(inner);
        self.finish(addr, len, Vec::new());
        Ok(())
    }

    /// `protect`'s checks: [addr, end) covered without holes, and every mapping's ceiling allowing `flags`.
    fn check_protect(inner: &Inner, addr: u64, end: u64, flags: u64) -> Result<(), Error> {
        let mut at = addr;
        for (&s, m) in inner.mappings.range(..end) {
            if s + m.len <= at {
                continue;
            }
            if s > at {
                return Err(Error::NotFound);
            }
            at = s + m.len;
            if at >= end {
                break;
            }
        }
        if at < end {
            return Err(Error::NotFound);
        }
        // Validate every mapping's ceiling before changing any part of the range.
        if flags & !(vm::READ | vm::WRITE | vm::EXECUTE) != 0 {
            return Err(Error::InvalidArgs);
        }
        let effective = flags | if flags != 0 { vm::READ } else { 0 };
        if inner.mappings.range(..end).any(|(&s, m)| {
            s + m.len > addr
                && (effective & !m.max_flags != 0
                    || (flags & vm::WRITE != 0 && m.mem.as_ref().is_some_and(|mm| !mm.writable())))
        }) {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }

    /// For a dump of blocked threads (sched::dump_blocked): up to `most` of the first `words` 8-byte words from user
    /// address `sp` that point into an executable mapping. Read through the backing memory, so from any address space;
    /// None if the lock is held (never waits) or `sp` isn't in mapped RAM.
    pub fn peek_code_words(&self, sp: u64, words: usize, most: usize) -> Option<Vec<u64>> {
        let inner = self.inner.try_lock()?;
        let all = Self::peek_locked(&inner, sp, words)?;
        Some(all.into_iter().filter(|&w| Self::is_code(&inner, w)).take(most).collect())
    }

    /// Up to `words` 8-byte words from user address `at` (8-aligned), within the one mapping holding it, read as
    /// `peek_code_words` reads: never waiting on the lock or on a pager. For a crash report's frame-pointer walk.
    pub fn peek_words(&self, at: u64, words: usize) -> Option<Vec<u64>> {
        Self::peek_locked(&*self.inner.try_lock()?, at, words)
    }

    /// The executable mappings, lowest first, as (start, length, offset in their backing), at most `most` of them:
    /// with a crash report's addresses, they say which loaded object an address is in and where.
    pub fn code_mappings(&self, most: usize) -> Option<Vec<(u64, u64, u64)>> {
        let inner = self.inner.try_lock()?;
        Some(inner.mappings.iter().filter(|(_, m)| m.flags & vm::EXECUTE != 0)
            .map(|(&s, m)| (s, m.len, m.offset)).take(most).collect())
    }

    fn is_code(inner: &Inner, w: u64) -> bool {
        inner.mappings.range(..=w).next_back().is_some_and(|(&s, c)| w < s + c.len && c.flags & vm::EXECUTE != 0)
    }

    fn peek_locked(inner: &Inner, at: u64, words: usize) -> Option<Vec<u64>> {
        if at % 8 != 0 {
            return None;
        }
        let (&start, m) = inner.mappings.range(..=at).next_back()?;
        if at >= start + m.len {
            return None;
        }
        // Never memory a pager fills: reading it could wait for that pager, and this runs on an idle CPU.
        let mem = m.mem.as_ref().filter(|mem| mem.is_ram() && !mem.has_pager())?;
        let len = (((start + m.len - at) / 8).min(words as u64)) * 8;
        let mut bytes = alloc::vec![0u8; len as usize];
        mem.read(m.offset + (at - start), &mut bytes).ok()?;
        Some(bytes.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect())
    }

    /// Runs `f` on user memory [ptr, ptr+len) if mappings cover all of it with the needed access. The lock
    /// keeps them in place meanwhile. This space must be the loaded one.
    pub fn with_user<R>(
        &self,
        ptr: u64,
        len: u64,
        write: bool,
        f: impl FnOnce(*mut u8) -> R,
    ) -> Result<R, Error> {
        if len == 0 {
            let _inner = self.inner.lock();
            return Ok(with_sum(|| f(ptr as *mut u8)));
        }
        let end = ptr.checked_add(len).ok_or(Error::InvalidArgs)?;
        let need = if write { vm::WRITE } else { vm::READ };
        let mut missing;
        loop {
            {
                missing = None;
            }
            let inner = self.inner.lock();
            let mut at = ptr;
            let mut cow = None;
            let (&first, _) = inner
                .mappings
                .range(..=ptr)
                .next_back()
                .ok_or(Error::InvalidArgs)?;
            let mut covered = false;
            for (&s, m) in inner.mappings.range(first..) {
                if s > at {
                    return Err(Error::InvalidArgs);
                }
                let writable = m.mem.as_ref().is_some_and(|mm| mm.writable());
                if m.flags & need == 0 || m.mem.is_none() || (write && !writable) {
                    return Err(Error::InvalidArgs);
                }
                {
                    missing = self.prepare_user(s, m, ptr, end)?;
                    if missing.is_some() {
                        break;
                    }
                }
                if write && cow.is_none() { cow = Self::cow_mapping(s, m, ptr, end, false); }
                at = s + m.len;
                if at >= end {
                    covered = true;
                    break;
                }
            }
            if let Some((mem, offset)) = missing.take() {
                // Not with the lock: this can wait for a disk.
                drop(inner);
                mem.fault_in(offset, PAGE).map_err(|_| Error::InvalidArgs)?;
                continue;
            }
            if !covered {
                return Err(Error::InvalidArgs);
            }
            // The kernel's store to a read-only page would be its own fault. The lock held through `f` keeps a fork
            // from sharing the page again meanwhile.
            if let Some(at) = cow {
                drop(inner);
                self.unshare(at).map_err(|_| Error::InvalidArgs)?;
                continue;
            }
            // The callback may wake an indirect Waiter; its stack is not a closed leaf.
            return Ok(with_sum(|| f(ptr as *mut u8)));
        }
    }

    pub fn prepare_remote(&self, ptr: u64, len: u64, write: bool) -> Result<RemoteBuffer, Error> {
        if len == 0 {
            return Ok(RemoteBuffer {
                parts: Vec::new(),
                len: 0,
            });
        }
        let end = ptr
            .checked_add(len)
            .filter(|&end| end <= USER_TOP)
            .ok_or(Error::OutOfRange)?;
        let need = if write { vm::WRITE } else { vm::READ };
        loop {
            let inner = self.inner.lock();
            let mut missing = None;
            let mut at = ptr;
            let mut cow = None;
            let (&first, _) = inner
                .mappings
                .range(..=ptr)
                .next_back()
                .ok_or(Error::OutOfRange)?;
            for (&start, mapping) in inner.mappings.range(first..) {
                if start > at || mapping.flags & need == 0 {
                    return Err(Error::OutOfRange);
                }
                let _memory = mapping
                    .mem
                    .as_ref()
                    .filter(|m| m.is_ram() && (!write || m.writable()))
                    .ok_or(Error::OutOfRange)?;
                missing = self.prepare_user(start, mapping, ptr, end)?;
                if missing.is_some() {
                    break;
                }
                if write && cow.is_none() { cow = Self::cow_mapping(start, mapping, ptr, end, true); }
                at = start + mapping.len;
                if at >= end {
                    break;
                }
            }
            if let Some((memory, offset)) = missing {
                drop(inner);
                memory.fault_in(offset, PAGE)?;
                continue;
            }
            if at < end {
                return Err(Error::OutOfRange);
            }
            if let Some(at) = cow {
                drop(inner);
                self.unshare(at).map_err(|e| if e == Error::NoMemory { e } else { Error::OutOfRange })?;
                continue;
            }
            let mut parts = Vec::new();
            let mut at = ptr;
            while at < end {
                let (&start, mapping) = inner.mappings.range(..=at).next_back().unwrap();
                let memory = mapping.mem.as_ref().unwrap();
                let offset = mapping.offset + at - start;
                let count = (end - at).min(start + mapping.len - at);
                parts.try_reserve(1).map_err(|_| Error::NoMemory)?;
                parts.push((memory.clone(), offset, count));
                at += count;
            }
            return Ok(RemoteBuffer {
                parts,
                len: len as usize,
            });
        }
    }

    /// Copy resident RAM without switching roots or waiting on the caller's pager.
    /// Device or nonresident memory needs the stopped caller's assistance.
    pub fn copy_resident(&self, ptr: u64, bytes: &mut [u8], write: bool) -> Result<(), Error> {
        if bytes.is_empty() {
            return Ok(());
        }
        let end = ptr.checked_add(bytes.len() as u64)
            .filter(|&end| end <= USER_TOP)
            .ok_or(Error::InvalidArgs)?;
        let need = if write { vm::WRITE } else { vm::READ };
        loop {
            let inner = self.inner.lock();
            let mut at = ptr;
            let mut cow = None;
            let (&first, _) = inner.mappings.range(..=ptr).next_back().ok_or(Error::InvalidArgs)?;
            for (&start, mapping) in inner.mappings.range(first..) {
                if start > at {
                    return Err(Error::InvalidArgs);
                }
                let memory = mapping.mem.as_ref().ok_or(Error::InvalidArgs)?;
                if mapping.flags & need == 0 || (write && !memory.writable()) {
                    return Err(Error::InvalidArgs);
                }
                if !memory.is_ram() {
                    return Err(Error::WrongType);
                }
                if write && cow.is_none() { cow = Self::cow_mapping(start, mapping, ptr, end, true); }
                at = start + mapping.len;
                if at >= end {
                    break;
                }
            }
            if at < end {
                return Err(Error::InvalidArgs);
            }
            if let Some(at) = cow {
                drop(inner);
                self.unshare(at).map_err(|_| Error::InvalidArgs)?;
                continue;
            }
            let mut at = ptr;
            // Nothing is copied until every page is known to be here.
            while at < end {
                let (&start, mapping) = inner.mappings.range(..=at).next_back().unwrap();
                let offset = mapping.offset + at - start;
                let memory = mapping.mem.as_ref().unwrap();
                // A demand-zero page gets its frame here: that doesn't wait. A pager's would, so the caller does it.
                if memory.page_phys((offset / PAGE) as usize) == 0 {
                    memory.fill_zero(offset & !(PAGE - 1), PAGE)?;
                }
                at += (PAGE - offset % PAGE).min(end - at).min(start + mapping.len - at);
            }
            let mut at = ptr;
            let mut done = 0;
            while at < end {
                let (&start, mapping) = inner.mappings.range(..=at).next_back().unwrap();
                let offset = mapping.offset + at - start;
                let count = (PAGE - offset % PAGE).min(end - at).min(start + mapping.len - at) as usize;
                let phys = mapping.mem.as_ref().unwrap().page_phys((offset / PAGE) as usize);
                let remote = mem::virt(phys + offset % PAGE) as *mut u8;
                // SAFETY: the mappings stay valid while this lock is held, and remote is in one resident, permitted page of RAM.
                unsafe {
                    if write {
                        core::ptr::copy_nonoverlapping(bytes[done..].as_ptr(), remote, count);
                    } else {
                        core::ptr::copy_nonoverlapping(remote, bytes[done..].as_mut_ptr(), count);
                    }
                }
                at += count as u64;
                done += count;
            }
            return Ok(());
        }
    }
    /// Copy controlled task memory without loading that task's root. The mapping
    /// lock covers validation and copying; pagers run only after it is released.
    pub fn copy_remote(&self, ptr: u64, bytes: &mut [u8], write: bool) -> Result<(), Error> {
        if bytes.is_empty() {
            return Ok(());
        }
        let end = ptr
            .checked_add(bytes.len() as u64)
            .filter(|&end| end <= dross_abi::USER_TOP)
            .ok_or(Error::InvalidArgs)?;
        let need = if write { vm::WRITE } else { vm::READ };
        loop {
            let inner = self.inner.lock();
            let mut at = ptr;
            let mut cow = None;
            let mut missing = None;
            let (&first, _) = inner
                .mappings
                .range(..=ptr)
                .next_back()
                .ok_or(Error::InvalidArgs)?;
            for (&start, mapping) in inner.mappings.range(first..) {
                if start > at || mapping.flags & need == 0 {
                    return Err(Error::AccessDenied);
                }
                let memory = mapping
                    .mem
                    .as_ref()
                    .filter(|m| m.is_ram() && (!write || m.writable()))
                    .ok_or(Error::AccessDenied)?;
                let _ = memory;
                {
                    missing = self.prepare_user(start, mapping, ptr, end)?;
                    if missing.is_some() {
                        break;
                    }
                }
                if write && cow.is_none() { cow = Self::cow_mapping(start, mapping, ptr, end, true); }
                at = start + mapping.len;
                if at >= end {
                    break;
                }
            }
            if let Some((memory, offset)) = missing {
                drop(inner);
                memory.fault_in(offset, PAGE)?;
                continue;
            }
            if at < end {
                return Err(Error::InvalidArgs);
            }
            if let Some(at) = cow {
                drop(inner);
                self.unshare(at).map_err(|e| if e == Error::NoMemory { e } else { Error::AccessDenied })?;
                continue;
            }
            let mut at = ptr;
            let mut done = 0;
            while at < end {
                let (&start, mapping) = inner.mappings.range(..=at).next_back().unwrap();
                let memory = mapping.mem.as_ref().unwrap();
                let offset = mapping.offset + at - start;
                let count = (PAGE - offset % PAGE)
                    .min(end - at)
                    .min(start + mapping.len - at) as usize;
                let phys = memory.page_phys((offset / PAGE) as usize);
                if phys == 0 {
                    return Err(Error::InvalidArgs);
                }
                let remote = mem::virt(phys + offset % PAGE) as *mut u8;
                // SAFETY: all mappings were validated while this lock is held;
                // remote points into one resident, permitted RAM backing page.
                unsafe {
                    if write {
                        core::ptr::copy_nonoverlapping(bytes[done..].as_ptr(), remote, count);
                    } else {
                        core::ptr::copy_nonoverlapping(remote, bytes[done..].as_mut_ptr(), count);
                    }
                }
                at += count as u64;
                done += count;
            }
            return Ok(());
        }
    }

    /// Bytes of address space in use, and of those with memory behind them.
    /// Validate the delegated executable range before synchronizing instruction visibility.
    pub fn sync_icache(&self, start: u64, end: u64) -> Result<(), Error> {
        self.sync_icache_checked(start, end).map(|_| ())
    }

    fn sync_icache_checked(&self, start: u64, end: u64) -> Result<u64, Error> {
        if start > end || end > USER_TOP {
            return Err(Error::OutOfRange);
        }
        let inner = self.inner.lock();
        let mut at = start;
        while at < end {
            let (&base, mapping) = inner
                .mappings
                .range(..=at)
                .next_back()
                .ok_or(Error::NotFound)?;
            if at >= base + mapping.len || mapping.mem.is_none() || mapping.flags & vm::EXECUTE == 0
            {
                return Err(Error::AccessDenied);
            }
            at = end.min(base + mapping.len);
        }
        if !SYNC_EXECUTABLE {
            drop(inner);
            sync_icache();
            return Ok(0);
        }
        // An empty range means everything executable.
        let (first, last) = if start == end { (0, USER_TOP) } else { (start, end) };
        let mut visited = 0;
        for (&base, mapping) in inner.mappings.range(..last) {
            if base + mapping.len <= first || mapping.flags & vm::EXECUTE == 0 {
                continue;
            }
            let Some(memory) = &mapping.mem else { continue };
            let first_page = first.saturating_sub(base) / PAGE;
            let last_page = (last.min(base + mapping.len) - base).div_ceil(PAGE);
            for page in first_page..last_page {
                visited += 1;
                let phys = memory.page_phys(((mapping.offset + page * PAGE) / PAGE) as usize);
                if phys != 0 {
                    sync_executable(phys);
                }
            }
        }
        drop(inner);
        sync_icache();
        Ok(visited)
    }
    pub fn sizes(&self) -> (u64, u64) {
        let inner = self.inner.lock();
        inner.mappings.values().fold((0, 0), |(all, backed), m| {
            (
                all + m.len,
                backed + if m.mem.is_some() { m.len } else { 0 },
            )
        })
    }

    /// One step of reclaim's pass through this space (`memory/reclaim.rs`): from address `at`, looks at up to `budget`
    /// pages of the mappings reclaim may take pages from, unmapping those touched since the last aging pass when
    /// `aging`, and marking up to `most` to store in `victims` (those aged `store` or more; 0: none). Leaves `at` where
    /// the next step goes on; true once the pass is through the space. A space that maps device memory or the display
    /// is passed over whole: its process keeps its pages.
    pub(crate) fn reclaim_step(
        &self,
        at: &mut u64,
        budget: usize,
        aging: bool,
        store: u8,
        most: usize,
        victims: &mut Vec<crate::memory::reclaim::Victim>,
    ) -> Option<bool> {
        use crate::memory::reclaim::Visit;
        let inner = self.inner.lock();
        if inner.mappings.values().any(|m| m.mem.as_ref().is_some_and(|mem| !mem.is_ram() || mem.claims_display())) {
            return Some(true);
        }
        // Page arrays whose views are all mapped here, each held by its mapping alone: the views it has here.
        let mut views: Vec<(usize, usize)> = Vec::new();
        for memory in inner.mappings.values().filter_map(|m| m.mem.as_ref()) {
            if Arc::strong_count(memory) != 1 {
                continue;
            }
            if let Some(Some((array, _))) = memory.reclaim_kind() {
                match views.iter_mut().find(|(a, _)| *a == array) {
                    Some((_, count)) => *count += 1,
                    None => {
                        views.try_reserve(1).ok()?;
                        views.push((array, 1));
                    }
                }
            }
        }
        let first = inner
            .mappings
            .range(..=*at)
            .next_back()
            .filter(|(start, m)| *at < **start + m.len)
            .map_or(*at, |(start, _)| *start);
        let (mut seen, mut cleared, mut finished) = (0, false, true);
        'mappings: for (&start, m) in inner.mappings.range(first..) {
            let Some(memory) = &m.mem else { continue };
            if Arc::strong_count(memory) != 1 {
                continue;
            }
            match memory.reclaim_kind() {
                None => continue,
                Some(Some((array, all))) if !views.iter().any(|&(a, here)| a == array && here == all) => continue,
                Some(_) => {}
            }
            let pages = m.len / PAGE;
            let mut k = if *at > start { (*at - start) / PAGE } else { 0 };
            while k < pages {
                if seen >= budget || victims.len() >= most {
                    *at = start + k * PAGE;
                    finished = false;
                    break 'mappings;
                }
                seen += 1;
                let index = ((m.offset / PAGE) + k) as usize;
                if let Some(next) = memory.reclaim_skip(index) {
                    k += (next - index) as u64;
                    continue;
                }
                let va = start + k * PAGE;
                let leaf = leaf_slot(self.root, va, || Err(Error::NotFound)).ok();
                // SAFETY: a leaf of this space's tables, under its lock.
                let used = leaf.is_some_and(|slot| unsafe { is_valid(*slot) });
                match Memory::reclaim_visit(memory, index, used, aging, store) {
                    Visit::Leave => {}
                    Visit::Unmap => {
                        // SAFETY: as above; every CPU's translation goes in the shootdown below, before this returns.
                        unsafe { *leaf.unwrap() = 0 };
                        cleared = true;
                    }
                    Visit::Store(victim) => victims.push(victim),
                }
                k += 1;
            }
        }
        drop(inner);
        if cleared {
            shootdown(self.cached_on());
        }
        Some(finished)
    }

    /// For the memory census: each mapping with memory behind it, as (length, memory, offset in it, flags).
    pub fn census_mappings(&self, visit: &mut dyn FnMut(u64, &Memory, u64, u64)) {
        let inner = self.inner.lock();
        for m in inner.mappings.values() {
            if let Some(memory) = &m.mem {
                visit(m.len, memory, m.offset, m.flags);
            }
        }
    }

    /// The frames of its page tables, its root included.
    pub fn table_frames(&self) -> usize {
        self.tables.lock().len() + 1
    }

    /// The memory object and offset behind a user address (for futexes keyed by memory, and checks).
    pub fn lookup(&self, addr: u64) -> Option<(Arc<Memory>, u64)> {
        self.lookup_mapping(addr).map(|(m, off, ..)| (m, off))
    }

    /// The memory object behind a user address, the offset there, the mapping's flags, how many bytes of the
    /// mapping follow the address, and the rights of the handle it was mapped with.
    pub fn lookup_mapping(&self, addr: u64) -> Option<(Arc<Memory>, u64, u64, u64, u32)> {
        let inner = self.inner.lock();
        let (&s, m) = inner.mappings.range(..=addr).next_back()?;
        if addr >= s + m.len {
            return None;
        }
        Some((
            m.mem.clone()?,
            m.offset + (addr - s),
            m.flags,
            s + m.len - addr,
            m.rights,
        ))
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        self.clear();
        mem::free_phys(self.root, 1);
    }
}

pub struct RemoteBuffer {
    parts: Vec<(Arc<Memory>, u64, u64)>,
    len: usize,
}
impl RemoteBuffer {
    pub fn write(&self, bytes: &[u8]) {
        assert_eq!(bytes.len(), self.len);
        let mut done = 0;
        for (memory, offset, len) in &self.parts {
            let mut at = *offset;
            let end = offset + len;
            while at < end {
                let count = (PAGE - at % PAGE).min(end - at) as usize;
                let phys = memory.page_phys((at / PAGE) as usize);
                assert_ne!(phys, 0);
                // SAFETY: resident, writable RAM was validated before publication and its backing is retained.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        bytes[done..].as_ptr(),
                        mem::virt(phys + at % PAGE) as *mut u8,
                        count,
                    );
                }
                done += count;
                at += count as u64;
            }
        }
    }
}
#[cfg(feature = "audit-test")]
pub fn audit_test() {
    let account = crate::account::Account::new(8 << 20);
    let space = AddressSpace::new_in(account.clone()).unwrap();
    let memory = Arc::new(Memory::anonymous_in(8192, false, false, account.clone()).unwrap());
    let before = mem::free_bytes();
    let charged = account.stats()[0];
    // The two pages straddle a table boundary: that takes two leaf tables and every level between them and the
    // root, so three allocations can fail, or two where a directory points straight at them.
    for failure in 0..ROOT_LEVEL.min(3) as i64 {
        mem::fail_after(failure);
        assert!(matches!(
            space.map(memory.clone(), 0, 8192, 0x3ff000, vm::READ),
            Err(Error::NoMemory)
        ));
        mem::fail_after(-1);
        assert_eq!(account.stats()[0], charged);
        assert_eq!(mem::free_bytes(), before);
        space
            .map(memory.clone(), 0, 8192, 0x3ff000, vm::READ)
            .unwrap();
        space.unmap(0x3ff000, 8192).unwrap();
        assert_eq!(account.stats()[0], charged);
        assert_eq!(mem::free_bytes(), before);
    }
    drop(space);
    drop(memory);
    assert_eq!(account.stats()[0], 0);
    crate::println!("paging: page-table allocation rollback and retry passed");
    audit_reservation_account();
    audit_native_reservations();
    audit_icache_overlap();
    audit_address_reuse();
    audit_policy();
    audit_cow_protect();
    audit_resident_copy();
    audit_reclaim();
    audit_injection();
    audit_accounting();
}

#[cfg(feature = "audit-test")]
fn audit_icache_overlap() {
    if !SYNC_EXECUTABLE { return; }
    let account = crate::account::Account::new(2 << 20);
    {
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let length = 2 << 30;
        let memory = Arc::new(Memory::anonymous_paged_in(length, account.clone()).unwrap());
        let base = space.map(memory, 0, length, 0x100000, vm::READ | vm::EXECUTE).unwrap();
        let middle = base + length / 2;
        assert_eq!(space.sync_icache_checked(middle + 7, middle + 8), Ok(1));
        assert_eq!(space.sync_icache_checked(middle + PAGE - 1, middle + PAGE + 1), Ok(2));
        assert_eq!(space.sync_icache_checked(base + length - 1, base + length), Ok(1));
        space.unmap_range(base, length).unwrap();
        let memory = Arc::new(Memory::anonymous_paged_in(4 * PAGE, account.clone()).unwrap());
        space.map(memory, 0, 4 * PAGE, base, vm::READ | vm::EXECUTE).unwrap();
        assert_eq!(space.sync_icache_checked(0, 0), Ok(4));
    }
    assert_eq!(account.stats()[0], 0);
    crate::println!("paging: sparse icache overlap visits requested pages and preserves empty-range convention");
}

#[cfg(feature = "audit-test")]
fn audit_native_reservations() {
    let account = crate::account::Account::new(2 << 20);
    {
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let before = account.stats()[0];
        let base = space.reserve_native(3 * PAGE, 0x100000).unwrap();
        assert_eq!(account.stats()[0] - before, MAPPING_BYTES);
        space.protect(base, 3 * PAGE, vm::READ | vm::WRITE).unwrap();
        let (memory, offset) = space.lookup(base + PAGE).unwrap();
        memory.write(offset, &[0x5a]).unwrap();
        let shared = AddressSpace::new_in(account.clone()).unwrap();
        space.copy_into(&shared, account.clone(), true).unwrap();
        assert!(matches!(shared.decommit_native(base + PAGE, PAGE), Err(Error::AccessDenied)));
        let private = AddressSpace::new_in(account.clone()).unwrap();
        space.copy_into(&private, account.clone(), false).unwrap();
        private.decommit_native(base + PAGE, PAGE).unwrap();
        let mut byte = [0];
        memory.read(offset, &mut byte).unwrap();
        assert_eq!(byte, [0x5a]);
        space.decommit_native(base + PAGE, PAGE).unwrap();
        assert!(space.lookup(base + PAGE).is_none());
        space.protect(base + PAGE, PAGE, vm::READ | vm::WRITE).unwrap();
        let (fresh, offset) = space.lookup(base + PAGE).unwrap();
        fresh.read(offset, &mut byte).unwrap();
        assert_eq!(byte, [0]);
    }
    assert_eq!(account.stats()[0], 0);
    crate::println!("paging: native reservation decommit, shared-copy rejection and accounting passed");
}

/// Each mapping charges MAPPING_BYTES to the space's account, before anything changes.
#[cfg(feature = "audit-test")]
fn audit_accounting() {
    let count = |space: &AddressSpace| space.inner.lock().mappings.len();
    // Room for the root and two mappings.
    let account = crate::account::Account::new(PAGE + 2 * MAPPING_BYTES);
    {
        let space = AddressSpace::new_in(account.clone()).unwrap();
        space.reserve(3 * PAGE, 0x100000, false).unwrap();
        assert_eq!(account.stats()[0], PAGE + MAPPING_BYTES);
        // The middle page needs two more mappings: refused, with nothing split.
        assert_eq!(space.protect(0x101000, PAGE, vm::READ), Err(Error::NoMemory));
        assert_eq!(space.unmap_range(0x101000, PAGE), Err(Error::NoMemory));
        assert_eq!(count(&space), 1);
        assert_eq!(space.sizes(), (3 * PAGE, 0));
        assert_eq!(account.stats()[0], PAGE + MAPPING_BYTES);
        // One more fits: unmapping the first page leaves two.
        space.unmap_range(0x100000, PAGE).unwrap();
        assert_eq!(count(&space), 1);
        space.protect(0x101000, PAGE, 0).unwrap();
        assert_eq!(count(&space), 2);
        assert_eq!(account.stats()[0], PAGE + 2 * MAPPING_BYTES);
        assert_eq!(space.reserve(PAGE, 0x200000, false), Err(Error::NoMemory));
        space.unmap_range(0x101000, 2 * PAGE).unwrap();
        assert_eq!(account.stats()[0], PAGE);
    }
    assert_eq!(account.stats()[0], 0);
    {
        // A split of range-owned memory charges its views to the space, not to whoever runs.
        let account = crate::account::Account::new(1 << 20);
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let memory = Arc::new(Memory::anonymous_paged_in(4 * PAGE, account.clone()).unwrap());
        space.map(memory.clone(), 0, 4 * PAGE, 0x400000, vm::READ).unwrap();
        // Demand-zero: touched, so that each page has a frame to free.
        memory.write(0, &[1; 4 * PAGE as usize]).unwrap();
        drop(memory);
        let before = account.stats()[0];
        let current = crate::account::current();
        let elsewhere = current.stats()[0];
        space.unmap_range(0x401000, PAGE).unwrap();
        assert_eq!(current.stats()[0], elsewhere);
        // Two views and a mapping more; a page, and the whole object's metadata (the views replaced it), less.
        assert_eq!(
            account.stats()[0],
            before + 2 * crate::memory::VIEW_METADATA + MAPPING_BYTES - PAGE - (crate::memory::VIEW_METADATA + 8)
        );
    }
    {
        // The limit: MAX_MAPPINGS adjacent reservations, then NoMemory for another and for a split.
        let space = AddressSpace::new_in(crate::account::Account::new(64 << 20)).unwrap();
        space.reserve(3 * PAGE, 0x100000, false).unwrap();
        for i in 1..MAX_MAPPINGS as u64 {
            space.reserve(PAGE, 0x103000 + (i - 1) * PAGE, false).unwrap();
        }
        let end = 0x103000 + (MAX_MAPPINGS as u64 - 1) * PAGE;
        assert_eq!(space.reserve(PAGE, end, false), Err(Error::NoMemory));
        assert_eq!(space.protect(0x101000, PAGE, vm::READ), Err(Error::NoMemory));
        assert_eq!(count(&space), MAX_MAPPINGS);
        space.unmap_range(0x100000, end - 0x100000).unwrap();
        assert_eq!(count(&space), 0);
    }
    crate::println!("paging: mappings charged to their space, limit {} and quota refuse cleanly", MAX_MAPPINGS);
}

#[cfg(feature = "audit-test")]
impl AddressSpace {
    /// Fork (`shared` false) or vfork into an empty `child`, as PROCESS_COPY_SPACE does.
    fn copy_into(&self, child: &Self, account: Arc<crate::account::Account>, shared: bool) -> Result<(), Error> {
        let image = self.prepare_copy(account, child.account.clone(), shared)?;
        crate::memory::fork_checkpoint()?;
        child.install_copy(image.aspace())
    }
    /// The leaf entry for `addr`, if it maps a page.
    fn leaf(&self, addr: u64) -> Option<Entry> {
        let slot = leaf_slot(self.root, addr, || Err(Error::NotFound)).ok()?;
        // SAFETY: a leaf of this space's tables, read while no other thread uses the space.
        let entry = unsafe { *slot };
        is_valid(entry).then_some(entry)
    }
}


#[cfg(feature = "audit-test")]
fn audit_policy() {
    let account = crate::account::Account::new(16 << 20);
    {
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let first = Arc::new(Memory::anonymous_paged_in(3 * PAGE, account.clone()).unwrap());
        let second = Arc::new(Memory::anonymous_paged_in(PAGE, account.clone()).unwrap());
        let memory = Arc::new(Memory::composed(alloc::vec![first, second], None).unwrap());
        space
            .map_restricted(
                memory,
                0,
                4 * PAGE,
                0x400000,
                vm::READ | vm::WRITE,
                vm::READ | vm::WRITE,
                rights::ALL,
            )
            .unwrap();
        space
            .copy_remote(0x400000 + 3 * PAGE - 2, &mut [1, 2, 3, 4], true)
            .unwrap();
        let mut check = [0; 4];
        space
            .copy_remote(0x400000 + 3 * PAGE - 2, &mut check, false)
            .unwrap();
        assert_eq!(check, [1, 2, 3, 4]);
        assert!(matches!(
            space.protect(0x400000, PAGE, vm::EXECUTE),
            Err(Error::AccessDenied)
        ));
        space.protect(0x401000, PAGE, vm::READ).unwrap();
        assert!(space.copy_remote(0x401000, &mut [9], true).is_err());
        let child = AddressSpace::new_in(account.clone()).unwrap();
        space.copy_into(&child, account.clone(), false).unwrap();
        child.copy_remote(0x400000, &mut [42], true).unwrap();
        space.copy_remote(0x400000, &mut check[..1], false).unwrap();
        assert_eq!(check[0], 0);
        let borrowed = AddressSpace::new_in(account.clone()).unwrap();
        space.copy_into(&borrowed, account.clone(), true).unwrap();
        borrowed.copy_remote(0x400000, &mut [17], true).unwrap();
        space.copy_remote(0x400000, &mut check[..1], false).unwrap();
        assert_eq!(check[0], 17);
        space.unmap_range(0x401000, 2 * PAGE).unwrap();
        assert!(space.lookup(0x401000).is_none());
        assert!(space.lookup(0x400000).is_some() && space.lookup(0x403000).is_some());
        assert_eq!(space.sizes().0, 2 * PAGE);
        space.reserve(PAGE, 0x500000, false).unwrap();
        assert!(space.copy_remote(0x500000, &mut check[..1], false).is_err());
        space.protect(0x500000, PAGE, vm::READ | vm::WRITE).unwrap();
        space.copy_remote(0x500000, &mut [31], true).unwrap();
        space.copy_remote(0x500000, &mut check[..1], false).unwrap();
        assert_eq!(check[0], 31);
    }
    assert_eq!(account.stats()[0], 0);
    {
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let old = Arc::new(Memory::anonymous_in(PAGE, false, false, account.clone()).unwrap());
        old.write(0, &[73]).unwrap();
        // The last page a leaf table maps, on every architecture (a table spans 2 MiB or 4): the replacement's
        // second page needs the next table.
        space
            .map(old, 0, PAGE, 0x3ff000, vm::READ | vm::WRITE)
            .unwrap();
        let new = Arc::new(Memory::anonymous_in(2 * PAGE, false, false, account.clone()).unwrap());
        let charged = account.stats()[0];
        let free = mem::free_bytes();
        mem::fail_after(0);
        let result = space.map_replace_restricted(new, 0, 2 * PAGE, 0x3ff000, vm::READ, vm::READ, rights::ALL);
        mem::fail_after(-1);
        assert!(matches!(result, Err(Error::NoMemory)));
        assert!(account.stats()[0] <= charged);
        assert!(mem::free_bytes() >= free);
        let mut check = [0];
        space.copy_remote(0x3ff000, &mut check, false).unwrap();
        assert_eq!(check, [73]);
        assert!(space.lookup(0x400000).is_none());
        let image = AddressSpace::new_in(account.clone()).unwrap();
        let memory = Arc::new(Memory::anonymous_in(PAGE, false, false, account.clone()).unwrap());
        memory.write(0, &[99]).unwrap();
        image.map(memory, 0, PAGE, 0x600000, vm::READ).unwrap();
        space.replace_from(&image);
        assert!(space.lookup(0x3ff000).is_none());
        space.copy_remote(0x600000, &mut check, false).unwrap();
        assert_eq!(check, [99]);
    }
    assert_eq!(account.stats()[0], 0);
    crate::println!(
        "paging: Unix range, composed pages, fork/vfork, permissions and atomic replacement passed"
    );
}

#[cfg(feature = "audit-test")]
fn audit_cow_protect() {
    let account = crate::account::Account::new(4 << 20);
    for flags in [0, vm::READ] {
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let child = AddressSpace::new_in(account.clone()).unwrap();
        let memory = Arc::new(Memory::anonymous_paged_in(PAGE, account.clone()).unwrap());
        memory.write(0, &[0x5a]).unwrap();
        let base = space.map(memory, 0, PAGE, 0x100000, vm::READ | vm::WRITE).unwrap();
        space.copy_into(&child, account.clone(), false).unwrap();
        let (memory, offset) = space.lookup(base).unwrap();
        assert_eq!(offset, 0);
        assert!(memory.page_shared(0));
        let physical = memory.page_phys(0);
        // Deterministically take the second half after protect won the gap
        // between the first half's unlock/shootdown and its new lock.
        space.protect(base, PAGE, flags).unwrap();
        let leaf = space.leaf(base);
        assert_eq!(space.write_fault_unmapped(base, memory.clone(), 0), Ok(Some(false)));
        assert_eq!(space.leaf(base), leaf);
        assert_eq!(memory.page_phys(0), physical);
        assert!(memory.page_shared(0));
        // Restoring write access still permits the real CoW break.
        space.protect(base, PAGE, vm::READ | vm::WRITE).unwrap();
        assert_eq!(space.write_fault_unmapped(base, memory.clone(), 0), Ok(Some(true)));
        assert!(space.leaf(base).is_some_and(leaf_writable));
        assert_ne!(memory.page_phys(0), physical);
        let mut byte = [0];
        child.copy_remote(base, &mut byte, false).unwrap();
        assert_eq!(byte, [0x5a]);
    }
    assert_eq!(account.stats()[0], 0);
    crate::println!("paging: CoW completion respects concurrent protection revocation");
}

#[cfg(feature = "audit-test")]
fn audit_resident_copy() {
    let account = crate::account::Account::new(16 << 20);
    {
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let resident = Arc::new(Memory::anonymous_in(2 * PAGE, false, false, account.clone()).unwrap());
        resident.write(PAGE, &[37]).unwrap();
        resident.write(2 * PAGE - 1, &[73]).unwrap();
        // A nonzero backing offset must be applied to direct physical copies.
        space.map(resident.clone(), PAGE, PAGE, 0x400000, vm::READ | vm::WRITE).unwrap();
        let mut byte = [0];
        space.copy_resident(0x400000, &mut byte, false).unwrap();
        assert_eq!(byte, [37]);
        let (pager, peer) = crate::ipc::ChannelEnd::try_pair_in(account.clone()).unwrap();
        let missing = Arc::new(Memory::paged(PAGE, pager, 1, account.clone()).unwrap());
        space.map(missing.clone(), 0, PAGE, 0x401000, vm::READ | vm::WRITE).unwrap();
        // Preflight prevents a partial write and never requests the missing page.
        assert_eq!(space.copy_resident(0x400fff, &mut [1, 2], true), Err(Error::WrongType));
        space.copy_resident(0x400fff, &mut byte, false).unwrap();
        assert_eq!(byte, [73]);
        assert_eq!(missing.page_phys(0), 0);
        assert!(matches!(peer.read(64, 0, 0), Err(crate::ipc::ReadError::Wait(crate::sched::WaitError::TimedOut))));
        assert_eq!(space.copy_resident(USER_TOP, &mut byte, false), Err(Error::InvalidArgs));
        assert_eq!(space.copy_resident(u64::MAX, &mut [0; 2], false), Err(Error::InvalidArgs));
        assert_eq!(space.copy_resident(u64::MAX, &mut [], true), Ok(()));
        space.unmap(0x401000, PAGE).unwrap();
        space.map(resident.clone(), 0, PAGE, 0x401000, vm::READ | vm::WRITE).unwrap();
        space.copy_resident(0x400fff, &mut [4, 5], true).unwrap();
        let mut pair = [0; 2];
        space.copy_resident(0x400fff, &mut pair, false).unwrap();
        assert_eq!(pair, [4, 5]);
        space.protect(0x401000, PAGE, vm::READ).unwrap();
        assert_eq!(space.copy_resident(0x400fff, &mut [8, 9], true), Err(Error::InvalidArgs));
        space.copy_resident(0x400fff, &mut pair, false).unwrap();
        assert_eq!(pair, [4, 5]);
    }
    assert_eq!(account.stats()[0], 0);
    crate::println!("paging: resident copy offsets, permissions, no partial writes and pager fallback passed");
}

/// One whole reclaim pass over `space`: the pages it marked to store. Without storing, a few pages a step, as the idle
/// loop's steps go; storing, in one step, as the victims' references would keep the next step off the memory.
#[cfg(feature = "audit-test")]
fn reclaim_pass(space: &AddressSpace, aging: bool, store: u8) -> Vec<crate::memory::reclaim::Victim> {
    let (mut at, mut victims) = (0, Vec::new());
    let budget = if store == 0 { 3 } else { 4096 };
    while space.reclaim_step(&mut at, budget, aging, store, 64, &mut victims) == Some(false) {
        assert!(at != 0 && store == 0);
    }
    victims
}

#[cfg(feature = "audit-test")]
fn audit_reclaim() {
    use crate::memory::{reclaim, reclaim::STATS, store};
    use crate::paging::{FAULT_READ, FAULT_WRITE};
    const BASE: u64 = 0x400000;
    const PAGES: usize = 8;
    let page = PAGE as usize;
    let count = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
    // Pages of zeroes, of words, of noise (which doesn't compress) and of a ramp, twice over.
    let mut expect = alloc::vec![0u8; PAGES * page];
    let mut seed = 0x2545_f491u32;
    for (i, contents) in expect.chunks_mut(page).enumerate() {
        for (j, byte) in contents.iter_mut().enumerate() {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *byte = match i % 4 {
                0 => 0,
                1 => b"idle pages go to the store "[j % 27],
                2 => (seed >> 24) as u8,
                _ => (j / 64 + i) as u8,
            };
        }
    }
    let read = |space: &AddressSpace, pages: usize| {
        let mut bytes = alloc::vec![0u8; pages * page];
        space.copy_remote(BASE, &mut bytes, false).unwrap();
        bytes
    };
    let account = crate::account::Account::new(16 << 20);
    let (stored, blocks) = (count(&STATS.stored), store::stats());
    {
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let memory = Arc::new(Memory::anonymous_in((PAGES * page) as u64, false, false, account.clone()).unwrap());
        memory.write(0, &expect).unwrap();
        space.map(memory, 0, (PAGES * page) as u64, BASE, vm::READ | vm::WRITE).unwrap();
        let charged = account.stats()[0];
        // The first pass takes every translation away and stores nothing; a touch maps its page again.
        let unmapped = count(&STATS.unmapped);
        assert!(reclaim_pass(&space, true, 0).is_empty());
        assert_eq!(count(&STATS.unmapped), unmapped + PAGES as u64);
        assert!((0..PAGES).all(|i| space.leaf(BASE + (i * page) as u64).is_none()));
        let remapped = count(&STATS.remapped);
        assert!(space.fault(BASE + 3 * PAGE, FAULT_READ));
        assert!(space.leaf(BASE + 3 * PAGE).is_some());
        assert_eq!(count(&STATS.remapped), remapped + 1);
        // The second marks the pages untouched since; of those, all but noise are stored, zeroes taking no room.
        let (zeroes, incompressible) = (count(&STATS.zeroes), count(&STATS.incompressible));
        let victims = reclaim_pass(&space, true, 1);
        assert_eq!(victims.len(), PAGES - 1);
        assert_eq!(reclaim::audit_store(victims), 5);
        assert_eq!(count(&STATS.stored), stored + 5);
        assert_eq!(count(&STATS.zeroes), zeroes + 2);
        assert_eq!(count(&STATS.incompressible), incompressible + 2);
        assert_eq!(store::stats().0, blocks.0 + 3);
        {
            let (memory, _) = space.lookup(BASE).unwrap();
            assert!(memory.is_paged());
            assert_eq!((0..PAGES).filter(|&i| memory.page_phys(i) == 0).count(), 5);
            // Held by more than its mapping: reclaim leaves it, translations and all.
            assert!(space.fault(BASE + 3 * PAGE, FAULT_READ));
            assert!(reclaim_pass(&space, true, 1).is_empty());
            assert!(space.leaf(BASE + 3 * PAGE).is_some());
        }
        assert_eq!(account.stats()[0], charged);
        // A fault restores its page and maps it; a kernel copy restores the rest.
        let restored = count(&STATS.restored);
        assert!(space.fault(BASE + PAGE, FAULT_READ));
        assert!(space.fault(BASE + 5 * PAGE, FAULT_WRITE));
        assert!(space.leaf(BASE + PAGE).is_some() && space.leaf(BASE + 5 * PAGE).is_some());
        assert_eq!(count(&STATS.restored), restored + 2);
        assert!(read(&space, PAGES) == expect);
        assert_eq!(count(&STATS.restored), restored + 5);
        assert_eq!((count(&STATS.stored), store::stats()), (stored, blocks));
        // A page touched while it is being stored is taken back, and stays as it was.
        reclaim_pass(&space, true, 0);
        let victims = reclaim_pass(&space, true, 1);
        assert!(!victims.is_empty());
        let taken = count(&STATS.taken_back);
        assert!(space.fault(BASE + 7 * PAGE, FAULT_WRITE));
        assert_eq!(count(&STATS.taken_back), taken + 1);
        reclaim::audit_store(victims);
        assert!(space.leaf(BASE + 7 * PAGE).is_some());
        let (memory, _) = space.lookup(BASE).unwrap();
        assert_ne!(memory.page_phys(7), 0);
        drop(memory);
        assert!(read(&space, PAGES) == expect);
        // Written through the kernel after a store, and dropped with pages stored.
        reclaim_pass(&space, true, 0);
        reclaim::audit_store(reclaim_pass(&space, true, 1));
        assert!(count(&STATS.stored) > stored);
        space.copy_remote(BASE + 4 * PAGE, &mut expect[page..2 * page].to_vec(), true).unwrap();
        let mut back = alloc::vec![0u8; page];
        space.copy_remote(BASE + 4 * PAGE, &mut back, false).unwrap();
        assert!(back[..] == expect[page..2 * page]);
        reclaim_pass(&space, true, 0);
        reclaim::audit_store(reclaim_pass(&space, true, 1));
        assert!(count(&STATS.stored) > stored);
    }
    assert_eq!((count(&STATS.stored), store::stats()), (stored, blocks));
    assert_eq!(account.stats()[0], 0);
    {
        // Linux memory: a page array's view. Its untouched pages have no frames, and stay so.
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let memory = Arc::new(Memory::anonymous_paged_in(4 * PAGE, account.clone()).unwrap());
        memory.write(0, &expect[page..2 * page]).unwrap();
        memory.write(PAGE, &expect[3 * page..4 * page]).unwrap();
        space.map(memory, 0, 4 * PAGE, BASE, vm::READ | vm::WRITE).unwrap();
        let mut want = alloc::vec![0u8; 4 * page];
        want[..page].copy_from_slice(&expect[page..2 * page]);
        want[page..2 * page].copy_from_slice(&expect[3 * page..4 * page]);
        assert!(reclaim_pass(&space, true, 1).is_empty());
        assert_eq!(reclaim::audit_store(reclaim_pass(&space, true, 1)), 2);
        assert_eq!(count(&STATS.stored), stored + 2);
        // A fork copies the contents back from the store; pages shared with it stay. (Reading the untouched pages
        // gave them frames, of zeroes: those go.)
        let child = AddressSpace::new_in(account.clone()).unwrap();
        space.copy_into(&child, account.clone(), false).unwrap();
        assert_eq!(count(&STATS.stored), stored);
        assert!(read(&space, 4) == want && read(&child, 4) == want);
        let passes = |space: &AddressSpace| (0..3).map(|_| reclaim::audit_store(reclaim_pass(space, true, 1))).sum::<u64>();
        assert_eq!(passes(&space), 2);
        {
            let (memory, _) = space.lookup(BASE).unwrap();
            assert!(memory.page_shared(0) && memory.page_shared(1));
            assert_eq!((memory.page_phys(2), memory.page_phys(3)), (0, 0));
        }
        // The fork gone, they are this array's alone again, stored, and written.
        drop(child);
        assert_eq!(passes(&space), 2);
        assert_eq!(count(&STATS.stored), stored + 4);
        space.copy_remote(BASE + PAGE, &mut want[page..2 * page].to_vec(), true).unwrap();
        want[..page].fill(0x5a);
        space.copy_remote(BASE, &mut want[..page].to_vec(), true).unwrap();
        assert!(read(&space, 4) == want);
        assert_eq!(count(&STATS.stored), stored);
    }
    assert_eq!((count(&STATS.stored), store::stats()), (stored, blocks));
    assert_eq!(account.stats()[0], 0);
    crate::println!(
        "paging: reclaim ages, stores, restores, takes back and leaves held and forked pages ({} us per restore)",
        reclaim::restore_percentile(500) / 1000
    );
}

#[cfg(feature = "audit-test")]
fn audit_reservation_account() {
    // The root and one mapping.
    let account = crate::account::Account::new(PAGE + MAPPING_BYTES);
    {
        let space = AddressSpace::new_in(account.clone()).unwrap();
        space.reserve(PAGE, 0x100000, false).unwrap();
        assert!(matches!(
            space.protect(0x100000, PAGE, vm::READ | vm::WRITE),
            Err(Error::NoMemory)
        ));
        assert_eq!(space.sizes(), (PAGE, 0));
        assert!(space.lookup(0x100000).is_none());
        assert_eq!(account.stats()[0], PAGE + MAPPING_BYTES);
    }
    assert_eq!(account.stats()[0], 0);
    crate::println!("paging: reserved backing obeys controlled task account quota");
}

#[cfg(feature = "audit-test")]
fn audit_address_reuse() {
    let account = crate::account::Account::new(1 << 20);
    {
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let memory =
            Arc::new(Memory::anonymous_in(2 * PAGE, false, false, account.clone()).unwrap());
        let first = space.map(memory.clone(), 0, 2 * PAGE, 0, vm::READ).unwrap();
        space.unmap(first, 2 * PAGE).unwrap();
        space.inner.lock().next = USER_TOP - PAGE;
        let reused = space.map(memory.clone(), 0, 2 * PAGE, 0, vm::READ).unwrap();
        assert_eq!(reused, first);
        space.unmap(reused, 2 * PAGE).unwrap();
        space.inner.lock().next = AUTO_BASE;
        mem::fail_after(0);
        let failed = space.map(memory.clone(), 0, 2 * PAGE, 0, vm::READ);
        mem::fail_after(-1);
        assert!(matches!(failed, Err(Error::NoMemory)));
        assert_eq!(space.inner.lock().next, AUTO_BASE);
        assert_eq!(
            space.map(memory.clone(), 0, 2 * PAGE, 0, vm::READ).unwrap(),
            AUTO_BASE
        );
        space.unmap(AUTO_BASE, 2 * PAGE).unwrap();
        // Everything a process may have: around USER_HOLE where there is one, which a reservation can't take.
        let (hole, hole_end) = dross_abi::layout::USER_HOLE;
        if hole == hole_end {
            space.reserve(USER_TOP - PAGE, PAGE, false).unwrap();
        } else {
            assert_eq!(space.reserve(USER_TOP - PAGE, PAGE, false), Err(Error::OutOfRange));
            space.reserve(hole - PAGE, PAGE, false).unwrap();
            space.reserve(USER_TOP - hole_end, hole_end, false).unwrap();
        }
        let before = space.inner.lock().next;
        assert!(matches!(
            space.map(memory, 0, PAGE, 0, vm::READ),
            Err(Error::OutOfRange)
        ));
        assert_eq!(space.inner.lock().next, before);
    }
    let (hole, hole_end) = dross_abi::layout::USER_HOLE;
    if hole != hole_end {
        // The kernel's part of the user half (RV64's image identity mapping): placement steps over it, and a mapping
        // asked for there is refused.
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let memory = Arc::new(Memory::anonymous_in(2 * PAGE, false, false, account.clone()).unwrap());
        space.inner.lock().next = hole - PAGE;
        let placed = space.map(memory.clone(), 0, 2 * PAGE, 0, vm::READ).unwrap();
        assert!(placed >= hole_end, "placement inside the kernel's range: {placed:#x}");
        assert_eq!(space.map(memory.clone(), 0, PAGE, hole, vm::READ), Err(Error::OutOfRange));
        assert_eq!(space.map(memory.clone(), 0, 2 * PAGE, hole - PAGE, vm::READ), Err(Error::OutOfRange));
        space.unmap(placed, 2 * PAGE).unwrap();
        let high = space.map(memory, 0, PAGE, USER_TOP - PAGE, vm::READ).unwrap();
        assert_eq!(high, USER_TOP - PAGE);
        space.unmap(high, PAGE).unwrap();
    }
    assert_eq!(account.stats()[0], 0);
    crate::println!(
        "paging: automatic mappings reuse holes after wrap, preserve failed cursors and reject full spaces"
    );
}

/// Fault injection on table and leaf entries, ported from the x86 VM; runs before user processes exist.
#[cfg(feature = "audit-test")]
fn audit_injection() {
    use crate::paging::{FAULT_READ, FAULT_WRITE, leaf_writable};
    let present = |space: &AddressSpace, addr| space.leaf(addr).is_some();
    let read_only = |space: &AddressSpace, addr| space.leaf(addr).is_some_and(|e| !leaf_writable(e));
    let writable = |space: &AddressSpace, addr| space.leaf(addr).is_some_and(leaf_writable);
    // The range crosses a leaf table boundary: fail each table allocation below the root (ROOT_LEVEL of them),
    // including the allocation after the first page has already been installed.
    for fail_after in 0..ROOT_LEVEL as i64 {
        let account = crate::account::Account::new(64 * PAGE);
        let s = AddressSpace::new_in(account.clone()).unwrap();
        let m = Arc::new(Memory::anonymous_in(2 * PAGE, false, false, account.clone()).unwrap());
        let before = account.stats()[0];
        TABLES_BEFORE_FAILURE.store(fail_after, Ordering::Relaxed);
        let failed = s.map(m.clone(), 0, 2 * PAGE, 0x3ff000, vm::READ);
        TABLES_BEFORE_FAILURE.store(-1, Ordering::Relaxed);
        assert!(matches!(failed, Err(Error::NoMemory)));
        assert!(!present(&s, 0x3ff000) && !present(&s, 0x400000));
        assert!(s.lookup(0x3ff000).is_none() && s.lookup(0x400000).is_none());
        assert_eq!(account.stats()[0], before);
        s.map(m.clone(), 0, 2 * PAGE, 0x3ff000, vm::READ).unwrap();
        assert!(present(&s, 0x3ff000) && present(&s, 0x400000));
        s.unmap(0x3ff000, 2 * PAGE).unwrap();
        assert_eq!(account.stats()[0], before);
        drop(m);
        drop(s);
        assert_eq!(account.stats()[0], 0);
    }
    crate::println!(
        "recovery: all {} page-table allocation failures roll back and retry",
        ROOT_LEVEL
    );
    // Replace only the second half of an existing mapping, extending across a
    // root boundary. Fail each new table of the branch, then each replacement
    // leaf installation to exercise restoration after commit has started.
    let branch = ROOT_LEVEL as i64 - 1;
    for fail_after in 0..branch + 2 {
        let account = crate::account::Account::new(64 * PAGE);
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let old = Arc::new(Memory::anonymous_in(2 * PAGE, false, false, account.clone()).unwrap());
        let replacement =
            Arc::new(Memory::anonymous_in(2 * PAGE, false, false, account.clone()).unwrap());
        old.write(PAGE, &[0x31]).unwrap();
        replacement.write(0, &[0x52]).unwrap();
        let boundary = 1u64 << ROOT_SHIFT;
        space
            .map_restricted(
                old.clone(),
                0,
                2 * PAGE,
                boundary - 2 * PAGE,
                vm::READ,
                vm::READ,
                rights::ALL,
            )
            .unwrap();
        let before = account.stats()[0];
        TABLES_BEFORE_FAILURE.store(
            if fail_after < branch { fail_after } else { -1 },
            Ordering::Relaxed,
        );
        LEAVES_BEFORE_FAILURE.store(
            if fail_after >= branch { fail_after - branch } else { -1 },
            Ordering::Relaxed,
        );
        let result = space.map_replace_restricted(
            replacement.clone(),
            0,
            2 * PAGE,
            boundary - PAGE,
            vm::READ | vm::WRITE,
            vm::READ | vm::WRITE,
            rights::ALL,
        );
        TABLES_BEFORE_FAILURE.store(-1, Ordering::Relaxed);
        LEAVES_BEFORE_FAILURE.store(-1, Ordering::Relaxed);
        assert!(matches!(result, Err(Error::NoMemory)));
        let (original, offset, flags, remaining, _) =
            space.lookup_mapping(boundary - 2 * PAGE).unwrap();
        assert!(Arc::ptr_eq(&original, &old));
        assert_eq!((offset, flags, remaining), (0, vm::READ, 2 * PAGE));
        assert!(space.lookup(boundary).is_none());
        assert!(!present(&space, boundary));
        assert!(read_only(&space, boundary - PAGE));
        let mut byte = [0];
        space
            .copy_remote(boundary - PAGE, &mut byte, false)
            .unwrap();
        assert_eq!(byte, [0x31]);
        assert!(space.fault(boundary - PAGE, FAULT_READ));
        assert!(!space.fault(boundary - PAGE, FAULT_WRITE));
        assert_eq!(account.stats()[0], before);
        space
            .map_replace_restricted(
                replacement.clone(),
                0,
                2 * PAGE,
                boundary - PAGE,
                vm::READ | vm::WRITE,
                vm::READ | vm::WRITE,
                rights::ALL,
            )
            .unwrap();
        space
            .copy_remote(boundary - PAGE, &mut byte, false)
            .unwrap();
        assert_eq!(byte, [0x52]);
        assert!(present(&space, boundary));
        assert!(read_only(&space, boundary - 2 * PAGE));
        space.unmap_range(boundary - 2 * PAGE, 3 * PAGE).unwrap();
        drop(original);
        drop(old);
        drop(replacement);
        drop(space);
        assert_eq!(account.stats()[0], 0);
    }
    crate::println!("paging: fixed replacement allocation failures preserve mappings and retry");

    let s = AddressSpace::new().unwrap();
    let m = Arc::new(Memory::anonymous(PAGE, false, false).unwrap());
    s.map(m, 0, PAGE, 0x3ff000, vm::READ).unwrap();
    // Resident memory with no access yet: making it accessible installs it, in a leaf table not there yet. (A
    // reservation's backing is demand-zero now, and installs nothing.)
    let hidden = Arc::new(Memory::anonymous(PAGE, false, false).unwrap());
    s.map(hidden, 0, PAGE, 0x400000, 0).unwrap();
    TABLES_BEFORE_FAILURE.store(0, Ordering::Relaxed);
    assert!(matches!(
        s.protect(0x3ff000, 2 * PAGE, vm::READ | vm::WRITE),
        Err(Error::NoMemory)
    ));
    TABLES_BEFORE_FAILURE.store(-1, Ordering::Relaxed);
    assert!(present(&s, 0x3ff000) && !present(&s, 0x400000));
    assert_eq!(s.lookup_mapping(0x3ff000).unwrap().2, vm::READ);
    assert!(read_only(&s, 0x3ff000));
    assert_eq!(s.lookup_mapping(0x400000).unwrap().2, 0);
    s.protect(0x3ff000, 2 * PAGE, vm::READ | vm::WRITE).unwrap();
    assert!(present(&s, 0x400000));
    assert!(writable(&s, 0x3ff000));
    // The object's metadata and its one chunk's, besides its pages once touched.
    let chunk = crate::memory::CHUNK_METADATA;
    let account = crate::account::Account::new(4 * PAGE + crate::memory::VIEW_METADATA + 8 + chunk);
    let space = AddressSpace::new().unwrap();
    let memory = Memory::anonymous_paged_in(4 * PAGE, account.clone()).unwrap();
    memory.write(0, &[1; 4 * PAGE as usize]).unwrap();
    space
        .map(
            Arc::new(memory),
            0,
            4 * PAGE,
            0x100000,
            vm::READ | vm::WRITE,
        )
        .unwrap();
    space.unmap_range(0x101000, 2 * PAGE).unwrap();
    assert_eq!(account.stats()[0], 2 * PAGE + chunk);
    assert!(space.lookup(0x100000).is_some() && space.lookup(0x103000).is_some());
    assert!(space.lookup(0x101000).is_none());
    space.clear();
    assert_eq!(account.stats()[0], 0);
    let explicit = Arc::new(Memory::anonymous_in(4 * PAGE, false, false, account.clone()).unwrap());
    space
        .map(explicit.clone(), 0, 4 * PAGE, 0x100000, vm::READ)
        .unwrap();
    space.unmap_range(0x101000, 2 * PAGE).unwrap();
    assert_eq!(account.stats()[0], 4 * PAGE);
    space.clear();
    assert_eq!(account.stats()[0], 4 * PAGE);
    drop(explicit);
    assert_eq!(account.stats()[0], 0);
    {
        let a = AddressSpace::new().unwrap();
        let child = AddressSpace::new().unwrap();
        let parent_account =
            crate::account::Account::new(4 * PAGE + crate::memory::VIEW_METADATA + 8 + chunk);
        let child_account = crate::account::Account::new(4 * PAGE);
        let memory =
            Arc::new(Memory::anonymous_paged_in(4 * PAGE, parent_account.clone()).unwrap());
        memory.write(0, &[1; 4 * PAGE as usize]).unwrap();
        a.map(memory.clone(), 0, 4 * PAGE, 0x100000, vm::READ | vm::WRITE)
            .unwrap();
        a.map(memory, 0, PAGE, 0x200000, vm::READ | vm::WRITE)
            .unwrap();
        a.unmap_range(0x102000, 2 * PAGE).unwrap();
        a.copy_into(&child, child_account.clone(), false).unwrap();
        let (first, off) = child.lookup(0x100000).unwrap();
        let (alias, alias_off) = child.lookup(0x200000).unwrap();
        assert_eq!(
            first.page_phys((off / PAGE) as usize),
            alias.page_phys((alias_off / PAGE) as usize)
        );
        // The two pages still mapped, once each: the unmapped half of the object isn't copied.
        assert_eq!(child_account.stats()[0], 2 * PAGE);
        child.clear();
        drop(first);
        drop(alias);
        assert_eq!(child_account.stats()[0], 0);
        a.clear();
        assert_eq!(parent_account.stats()[0], 0);
    }
    let account = crate::account::Account::new(128 << 10);
    let sparse = AddressSpace::new_in(account.clone()).unwrap();
    let page = Arc::new(Memory::anonymous_in(PAGE, false, false, account.clone()).unwrap());
    // Up to 16 root entries, each its own branch (RV64 has one beyond the first).
    for index in (1..=16u64.min(USER_TOP.div_ceil(1 << ROOT_SHIFT) - 1)).filter(|&i| KERNEL_ROOT_ENTRY != Some(i as usize)) {
        let addr = index << ROOT_SHIFT;
        sparse.map(page.clone(), 0, PAGE, addr, vm::READ).unwrap();
        assert!(account.stats()[0] > 2 * PAGE);
        sparse.unmap(addr, PAGE).unwrap();
        assert_eq!(account.stats()[0], 2 * PAGE);
    }
    drop(page);
    drop(sparse);
    assert_eq!(account.stats()[0], 0);
    {
        let account = crate::account::Account::new(128 << 10);
        let running = AddressSpace::new_in(account.clone()).unwrap();
        let image = AddressSpace::new_in(account.clone()).unwrap();
        let memory = Arc::new(Memory::anonymous_in(PAGE, false, false, account.clone()).unwrap());
        running
            .map(memory.clone(), 0, PAGE, 0x100000, vm::READ)
            .unwrap();
        image
            .map(memory.clone(), 0, PAGE, 1 << ROOT_SHIFT, vm::READ)
            .unwrap();
        running.replace_from(&image);
        drop(image);
        assert!(present(&running, 1 << ROOT_SHIFT));
        running.unmap(1 << ROOT_SHIFT, PAGE).unwrap();
        assert_eq!(account.stats()[0], 2 * PAGE);
        drop(memory);
        drop(running);
        assert_eq!(account.stats()[0], 0);
        crate::println!("paging: exec replacement retains live table ownership");
    }
    crate::println!("paging: physical overhead charged and empty branches reclaimed");
    crate::println!("paging: partial anonymous unmap reclamation tests passed");
    let restricted = AddressSpace::new().unwrap();
    let memory = Arc::new(Memory::anonymous(3 * PAGE, false, false).unwrap());
    restricted
        .map_restricted(memory, 0, 3 * PAGE, 0x100000, vm::READ, vm::READ, rights::ALL)
        .unwrap();
    restricted.protect(0x101000, PAGE, 0).unwrap();
    assert!(matches!(
        restricted.protect(0x100000, 3 * PAGE, vm::READ | vm::WRITE),
        Err(Error::AccessDenied)
    ));
    assert!(matches!(
        restricted.protect(0x101000, PAGE, vm::EXECUTE),
        Err(Error::AccessDenied)
    ));
    restricted.protect(0x100000, 3 * PAGE, vm::READ).unwrap();
    {
        let child = AddressSpace::new().unwrap();
        restricted
            .copy_into(&child, crate::account::Account::new(3 * PAGE), false)
            .unwrap();
        assert!(matches!(
            child.protect(0x100000, PAGE, vm::READ | vm::WRITE),
            Err(Error::AccessDenied)
        ));
        let borrowed = AddressSpace::new().unwrap();
        restricted
            .copy_into(&borrowed, borrowed.account.clone(), true)
            .unwrap();
        assert!(matches!(
            borrowed.protect(0x101000, PAGE, vm::READ | vm::EXECUTE),
            Err(Error::AccessDenied)
        ));
    }
    crate::println!("paging: delegated mapping permission checks passed");
    crate::println!("paging: allocation failure rollback tests passed");
}

/// NC is a backing property, never a userspace-selected mapping flag.
fn memory_leaf(physical: u64, flags: u64, memory: &Memory) -> Entry {
    #[cfg(target_arch = "aarch64")]
    if memory.is_normal_noncached() { return crate::paging::user_noncached_leaf(physical,flags); }
    user_leaf(physical,flags,memory.uncached(),memory.is_device_display())
}

/// The VM fixture uses RAM for scanout, whereas the real phone and M2 expose
/// a device-backed surface. Cache attributes and ownership are independent.
#[cfg(all(target_arch = "aarch64", feature = "audit-test"))]
pub fn audit_ram_scanout() {
    let account = crate::account::Account::new(64 * PAGE);
    let mut memory = Memory::anonymous_in(2 * PAGE, true, false, account.clone()).unwrap();
    let physical = memory.page_phys(0);
    memory.mark_scanout_ram();
    let ram = Arc::new(memory);
    let window = Memory::window(ram.clone(), PAGE, PAGE).unwrap();
    let device = Arc::new(Memory::display(0x1000_0000, 2 * PAGE));
    let device_window = Memory::window(device.clone(), PAGE, PAGE).unwrap();
    let flags = vm::READ | vm::WRITE;
    for (memory, address) in [(&ram, physical), (&window, physical + PAGE)] {
        assert!(memory.claims_display() && memory.is_ram() && !memory.is_device_display());
        assert_eq!(memory_leaf(address, flags, memory), user_leaf(address, flags, false, false));
        assert!(matches!(Memory::composed(alloc::vec![memory.clone()], None), Err(Error::WrongType)));
        assert_eq!(memory.write_ram(0, &[1]), Err(Error::AccessDenied));
        assert!(!memory.is_private_output(memory.size()));
    }
    for memory in [&device, &device_window] {
        let address = memory.page_phys(0);
        assert!(memory.claims_display() && !memory.is_ram() && memory.is_device_display());
        assert_eq!(memory_leaf(address, flags, memory), user_leaf(address, flags, false, true));
        assert!(matches!(Memory::composed(alloc::vec![memory.clone()], None), Err(Error::WrongType)));
    }
    assert_ne!(user_leaf(physical, flags, false, false), user_leaf(physical, flags, false, true));

    let space = AddressSpace::new_in(account.clone()).unwrap();
    let at = 0x10_0000;
    assert!(!crate::fbcon::claimed());
    let display_bytes = (160u64 * 120 * 4).next_multiple_of(PAGE);
    let mut fake = Memory::anonymous_in(display_bytes, true, false, account.clone()).unwrap();
    fake.mark_scanout_ram();
    let fb = bootinfo::Framebuffer {
        base: fake.page_phys(0), size: display_bytes, width: 160, height: 120,
        stride: 160, format: bootinfo::PixelFormat::Bgr,
    };
    let fake = Arc::new(fake);
    let backing = Arc::downgrade(&fake);
    let console = crate::fbcon::Console::in_ram(&fb, fake, bootinfo::splash::Rotation::Normal).unwrap();
    crate::log::init_framebuffer(console);
    assert!(crate::fbcon::audit_splash_active());
    crate::log::audit_emergency_fallback(&fb);
    assert!(crate::fbcon::audit_splash_active());

    let ordinary = Arc::new(Memory::anonymous_in(PAGE, true, false, account.clone()).unwrap());
    space.map(ordinary, 0, PAGE, at, flags).unwrap();
    assert!(matches!(space.map(ram.clone(), 0, PAGE, at, flags), Err(Error::Busy)));
    space.unmap(at, PAGE).unwrap();
    assert!(!crate::fbcon::claimed());
    assert!(crate::fbcon::audit_splash_active() && backing.upgrade().is_some());
    mem::fail_after(0);
    let failed = space.map(ram.clone(), 0, PAGE, 0x4000_0000, flags);
    mem::fail_after(-1);
    assert!(matches!(failed, Err(Error::NoMemory)));
    assert!(!crate::fbcon::claimed());
    assert!(crate::fbcon::audit_splash_active() && backing.upgrade().is_some());

    space.map(ram, 0, 2 * PAGE, at, flags).unwrap();
    assert!(crate::fbcon::claimed());
    assert!(!crate::fbcon::audit_splash_active() && backing.upgrade().is_none());
    space.unmap_range(at, PAGE).unwrap();
    assert!(crate::fbcon::claimed());
    let private = AddressSpace::new_in(account.clone()).unwrap();
    space.copy_into(&private, account.clone(), false).unwrap();
    {
        let inner = private.inner.lock();
        let copied = &inner.mappings[&(at + PAGE)];
        let memory = copied.mem.as_ref().unwrap();
        assert!(!memory.claims_display() && copied._display.is_none());
        assert_ne!(memory.page_phys(0), physical + PAGE);
    }
    let shared = AddressSpace::new_in(account.clone()).unwrap();
    space.copy_into(&shared, account.clone(), true).unwrap();
    assert!(shared.inner.lock().mappings[&(at + PAGE)]._display.is_some());
    space.unmap(at + PAGE, PAGE).unwrap();
    assert!(crate::fbcon::claimed());
    shared.unmap(at + PAGE, PAGE).unwrap();
    drop(shared);
    assert!(!crate::fbcon::claimed());
    drop(private);
    let alias = space.map(window, 0, PAGE, at, flags).unwrap();
    assert!(crate::fbcon::claimed());
    space.unmap(alias, PAGE).unwrap();
    assert!(!crate::fbcon::claimed());
    drop(space);
    assert_eq!(account.stats()[0], 0);
    crate::println!("paging: RAM scanout cache attributes, composition, mapping rollback, fork and claim retirement passed");
}

/// Empties a process root's user entries, leaving the kernel's (KERNEL_ROOT_ENTRY) in place.
fn clear_user_entries(root: u64) {
    for (index, entry) in table(root)[..USER_ROOT_ENTRIES].iter_mut().enumerate() {
        if KERNEL_ROOT_ENTRY != Some(index) {
            *entry = 0;
        }
    }
}
