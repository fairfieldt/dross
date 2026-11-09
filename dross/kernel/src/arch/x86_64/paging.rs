//! Address spaces. Every process's PML4 shares the kernel half (slots 256-511) with the kernel's own table;
//! those slots all point at PDPTs allocated at boot, so later kernel mappings show up everywhere. The user half
//! (below `USER_TOP`) holds mappings of memory objects, each kept alive by the address space while mapped.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, USER_TOP, vm};
use spin::Mutex;
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags as F, PhysFrame,
    Size4KiB, Translate,
};
use x86_64::{PhysAddr, VirtAddr};

use crate::mem::{self, virt};
use crate::memory::Memory;
use crate::{apic, cpu, interrupts};

const PAGE: u64 = 4096;
/// Internal mapping metadata; never installed as a hardware permission.
pub const FORK_SHARED: u64 = 1 << 63;
static KERNEL_PML4: AtomicU64 = AtomicU64::new(0);

pub fn kernel_pml4() -> u64 {
    KERNEL_PML4.load(Ordering::Relaxed)
}

fn table(phys: u64) -> &'static mut [u64; 512] {
    // SAFETY: page tables are frames in the direct map.
    unsafe { &mut *(virt(phys) as *mut [u64; 512]) }
}

/// After the APs are up: drop the identity map and give every kernel-half slot a PDPT.
pub fn init_kernel_space() {
    let pml4 = x86_64::registers::control::Cr3::read()
        .0
        .start_address()
        .as_u64();
    let t = table(pml4);
    t[..256].fill(0);
    for slot in 256..512 {
        if t[slot] & 1 == 0 {
            t[slot] = mem::alloc_phys_zeroed(1) | (F::PRESENT | F::WRITABLE).bits();
        }
    }
    KERNEL_PML4.store(pml4, Ordering::Relaxed);
    x86_64::instructions::tlb::flush_all();
    crate::println!(
        "paging: identity map gone, kernel half shared from {:#x}",
        pml4
    );
}

struct TableAllocation {
    phys: u64,
    retired: u64,
    _charge: crate::account::Charge,
}
struct TableFrames<'a>(&'a AddressSpace);
static NEXT_RETIREMENT: AtomicU64 = AtomicU64::new(1);

#[cfg(feature = "audit-test")]
static TABLES_BEFORE_FAILURE: core::sync::atomic::AtomicI64 =
    core::sync::atomic::AtomicI64::new(-1);
#[cfg(feature = "audit-test")]
static LEAVES_BEFORE_FAILURE: core::sync::atomic::AtomicI64 =
    core::sync::atomic::AtomicI64::new(-1);

// SAFETY: hands out unused frames; the mapper zeroes the tables it makes from them.
unsafe impl FrameAllocator<Size4KiB> for TableFrames<'_> {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        #[cfg(feature = "audit-test")]
        if TABLES_BEFORE_FAILURE.load(Ordering::Relaxed) >= 0 {
            if TABLES_BEFORE_FAILURE.fetch_sub(1, Ordering::Relaxed) == 0 {
                return None;
            }
        }
        let mut tables = self.0.tables.lock();
        tables.try_reserve(1).ok()?;
        let charge = self.0.account.reserve(PAGE).ok()?;
        let phys = mem::alloc_phys(1, PAGE, u64::MAX)?;
        tables.push(TableAllocation {
            phys,
            retired: 0,
            _charge: charge,
        });
        Some(PhysFrame::containing_address(PhysAddr::new(phys)))
    }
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
    /// Held while the framebuffer is mapped: the kernel log stays off it.
    _display: Option<crate::fbcon::Claim>,
}

struct Inner {
    mappings: BTreeMap<u64, Mapping>,
    /// Where `map` places mappings the caller doesn't place.
    next: u64,
}

pub struct AddressSpace {
    pml4: u64,
    _root_charge: crate::account::Charge,
    account: Arc<crate::account::Account>,
    tables: Mutex<Vec<TableAllocation>>,
    inner: Mutex<Inner>,
    /// CPUs that have had this space loaded (TLB shootdowns go to them).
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

/// Fault injection runs before user processes exist and is absent from normal kernels.
#[cfg(feature = "audit-test")]
pub fn audit_test() {
    use x86_64::structures::paging::{Translate, mapper::TranslateResult};
    let present =
        |space: &AddressSpace, addr| space.mapper().translate_addr(VirtAddr::new(addr)).is_some();
    // The range crosses a PT boundary: fail each of its four table allocations,
    // including the allocation after the first page has already been installed.
    for fail_after in 0..4 {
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
    crate::println!("recovery: all 4 page-table allocation failures roll back and retry");
    // Replace only the second half of an existing mapping, extending across a
    // PML4 boundary. Fail all three new branches, then each replacement
    // leaf installation to exercise restoration after commit has started.
    for fail_after in 0..5 {
        let account = crate::account::Account::new(64 * PAGE);
        let space = AddressSpace::new_in(account.clone()).unwrap();
        let old = Arc::new(Memory::anonymous_in(2 * PAGE, false, false, account.clone()).unwrap());
        let replacement =
            Arc::new(Memory::anonymous_in(2 * PAGE, false, false, account.clone()).unwrap());
        old.write(PAGE, &[0x31]).unwrap();
        replacement.write(0, &[0x52]).unwrap();
        let boundary = 1u64 << 39;
        space
            .map_restricted(
                old.clone(),
                0,
                2 * PAGE,
                boundary - 2 * PAGE,
                vm::READ,
                vm::READ,
            )
            .unwrap();
        let before = account.stats()[0];
        TABLES_BEFORE_FAILURE.store(
            if fail_after < 3 { fail_after } else { -1 },
            Ordering::Relaxed,
        );
        LEAVES_BEFORE_FAILURE.store(
            if fail_after >= 3 { fail_after - 3 } else { -1 },
            Ordering::Relaxed,
        );
        let result = space.map_replace_restricted(
            replacement.clone(),
            0,
            2 * PAGE,
            boundary - PAGE,
            vm::READ | vm::WRITE,
            vm::READ | vm::WRITE,
        );
        TABLES_BEFORE_FAILURE.store(-1, Ordering::Relaxed);
        LEAVES_BEFORE_FAILURE.store(-1, Ordering::Relaxed);
        assert!(matches!(result, Err(Error::NoMemory)));
        let (original, offset, flags, remaining) =
            space.lookup_mapping(boundary - 2 * PAGE).unwrap();
        assert!(Arc::ptr_eq(&original, &old));
        assert_eq!((offset, flags, remaining), (0, vm::READ, 2 * PAGE));
        assert!(space.lookup(boundary).is_none());
        assert!(!present(&space, boundary));
        assert!(
            matches!(space.mapper().translate(VirtAddr::new(boundary - PAGE)), TranslateResult::Mapped { flags, .. } if !flags.contains(F::WRITABLE))
        );
        let mut byte = [0];
        space
            .copy_remote(boundary - PAGE, &mut byte, false)
            .unwrap();
        assert_eq!(byte, [0x31]);
        assert!(space.fault(boundary - PAGE, 0));
        assert!(!space.fault(boundary - PAGE, 2));
        assert_eq!(account.stats()[0], before);
        space
            .map_replace_restricted(
                replacement.clone(),
                0,
                2 * PAGE,
                boundary - PAGE,
                vm::READ | vm::WRITE,
                vm::READ | vm::WRITE,
            )
            .unwrap();
        space
            .copy_remote(boundary - PAGE, &mut byte, false)
            .unwrap();
        assert_eq!(byte, [0x52]);
        assert!(present(&space, boundary));
        assert!(
            matches!(space.mapper().translate(VirtAddr::new(boundary - 2 * PAGE)), TranslateResult::Mapped { flags, .. } if !flags.contains(F::WRITABLE))
        );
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
    s.reserve(PAGE, 0x400000, false).unwrap();
    TABLES_BEFORE_FAILURE.store(0, Ordering::Relaxed);
    assert!(matches!(
        s.protect(0x3ff000, 2 * PAGE, vm::READ | vm::WRITE),
        Err(Error::NoMemory)
    ));
    TABLES_BEFORE_FAILURE.store(-1, Ordering::Relaxed);
    assert!(present(&s, 0x3ff000) && !present(&s, 0x400000));
    assert_eq!(s.lookup_mapping(0x3ff000).unwrap().2, vm::READ);
    assert!(
        matches!(s.mapper().translate(VirtAddr::new(0x3ff000)), TranslateResult::Mapped { flags, .. } if !flags.contains(F::WRITABLE))
    );
    assert!(s.lookup(0x400000).is_none());
    s.protect(0x3ff000, 2 * PAGE, vm::READ | vm::WRITE).unwrap();
    assert!(present(&s, 0x400000));
    assert!(
        matches!(s.mapper().translate(VirtAddr::new(0x3ff000)), TranslateResult::Mapped { flags, .. } if flags.contains(F::WRITABLE))
    );
    let account = crate::account::Account::new(4 * PAGE);
    let space = AddressSpace::new().unwrap();
    let memory = Memory::anonymous_paged_in(4 * PAGE, account.clone()).unwrap();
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
    assert_eq!(account.stats()[0], 2 * PAGE);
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
        let parent_account = crate::account::Account::new(4 * PAGE);
        let child_account = crate::account::Account::new(4 * PAGE);
        let memory =
            Arc::new(Memory::anonymous_paged_in(4 * PAGE, parent_account.clone()).unwrap());
        a.map(memory.clone(), 0, 4 * PAGE, 0x100000, vm::READ | vm::WRITE)
            .unwrap();
        a.map(memory, 0, PAGE, 0x200000, vm::READ | vm::WRITE)
            .unwrap();
        a.unmap_range(0x102000, 2 * PAGE).unwrap();
        a.fork_into(&child, child_account.clone()).unwrap();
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
    for index in 1..=16 {
        let addr = index * (1u64 << 39);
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
            .map(memory.clone(), 0, PAGE, 0x4000000000, vm::READ)
            .unwrap();
        running.replace_from(&image);
        drop(image);
        assert!(present(&running, 0x4000000000));
        running.unmap(0x4000000000, PAGE).unwrap();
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
        .map_restricted(memory, 0, 3 * PAGE, 0x100000, vm::READ, vm::READ)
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
            .fork_into(&child, crate::account::Account::new(3 * PAGE))
            .unwrap();
        assert!(matches!(
            child.protect(0x100000, PAGE, vm::READ | vm::WRITE),
            Err(Error::AccessDenied)
        ));
        let borrowed = AddressSpace::new().unwrap();
        restricted.vfork_into(&borrowed).unwrap();
        assert!(matches!(
            borrowed.protect(0x101000, PAGE, vm::READ | vm::EXECUTE),
            Err(Error::AccessDenied)
        ));
    }
    crate::println!("paging: delegated mapping permission checks passed");
    audit_reservation_account();
    audit_address_reuse();
    crate::println!("paging: allocation failure rollback tests passed");
}

impl AddressSpace {
    #[cfg(feature = "audit-test")]
    pub fn new() -> Result<AddressSpace, Error> {
        Self::new_in(crate::account::current())
    }
    pub fn new_in(account: Arc<crate::account::Account>) -> Result<AddressSpace, Error> {
        let charge = account.reserve(PAGE)?;
        let pml4 = mem::try_alloc_phys_zeroed(1)?;
        let k = table(kernel_pml4());
        table(pml4)[256..].copy_from_slice(&k[256..]);
        Ok(AddressSpace {
            pml4,
            _root_charge: charge,
            account,
            tables: Mutex::new(Vec::new()),
            inner: Mutex::new(Inner {
                mappings: BTreeMap::new(),
                next: AUTO_BASE,
            }),
            cpus: AtomicU64::new(0),
        })
    }

    /// Every thread has switched away. Only the root/status page remains.
    pub fn clear(&self) {
        let mappings = core::mem::take(&mut self.inner.lock().mappings);
        table(self.pml4)[..256].fill(0);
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
        // A table at `level` covers addresses from `base`, each entry 4 KiB << 9 * (level - 1).
        fn empty(
            phys: u64,
            level: u32,
            base: u64,
            range: (u64, u64),
            allocations: &mut [TableAllocation],
            batch: u64,
            retired: &mut bool,
        ) -> bool {
            let span = PAGE << (9 * (level - 1));
            let mut unused = true;
            for (index, entry) in table(phys).iter_mut().enumerate() {
                if *entry & 1 == 0 {
                    continue;
                }
                let at = base + index as u64 * span;
                if level > 1
                    && *entry & F::HUGE_PAGE.bits() == 0
                    && at < range.1
                    && at + span > range.0
                {
                    let child = *entry & 0x000f_ffff_ffff_f000;
                    if empty(child, level - 1, at, range, allocations, batch, retired) {
                        *entry = 0;
                        allocations
                            .iter_mut()
                            .find(|a| a.phys == child)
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
        for (index, entry) in table(self.pml4)[..256].iter_mut().enumerate() {
            let at = (index as u64) << 39;
            if *entry & 1 == 0 || at >= end || at + (1 << 39) <= start {
                continue;
            }
            let child = *entry & 0x000f_ffff_ffff_f000;
            if empty(
                child,
                3,
                at,
                (start, end),
                &mut allocations,
                batch,
                &mut retired,
            ) {
                *entry = 0;
                allocations
                    .iter_mut()
                    .find(|a| a.phys == child)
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

    /// Eager fork preserves private aliases and publishes only a complete image.
    pub fn fork_into(
        &self,
        child: &Self,
        account: Arc<crate::account::Account>,
    ) -> Result<(), Error> {
        let image = self.prepare_copy(account, child.account.clone(), false)?;
        crate::memory::fork_checkpoint()?;
        child.install_copy(image.aspace())
    }
    /// vfork keeps shared backing but still prepares independent tables privately.
    pub fn vfork_into(&self, child: &Self) -> Result<(), Error> {
        let image = self.prepare_copy(child.account.clone(), child.account.clone(), true)?;
        crate::memory::fork_checkpoint()?;
        child.install_copy(image.aspace())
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
        let mut image = Self::new_in(table_account)?;
        let result = (|| {
            for (addr, original) in &snapshot {
                crate::memory::fork_checkpoint()?;
                let mut mapping = original.clone();
                if let Some(memory) = &original.mem {
                    if !shared && original.flags & FORK_SHARED == 0 {
                        // Only the mapped window: the rest of the object isn't the child's.
                        mapping.mem = Some(Arc::new(memory.copy_for_fork(
                            original.offset,
                            original.len,
                            account.clone(),
                            &mut copies,
                        )?));
                        mapping.offset = 0;
                    }
                }
                // The image is exclusively owned here, never loaded or exposed
                // through a Process handle. No mapping lock spans installation.
                let addr = *addr;
                let mut first = 0;
                while first < mapping.len / PAGE {
                    let count =
                        (mapping.len / PAGE - first).min(crate::memory::FORK_WINDOW_PAGES as u64);
                    image.install_pages(addr, &mapping, first, count)?;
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
        for index in 0..256 {
            core::mem::swap(&mut table(self.pml4)[index], &mut table(image.pml4)[index]);
        }
        core::mem::swap(&mut *old, &mut *new);
        core::mem::swap(&mut *self.tables.lock(), &mut *image.tables.lock());
        drop(new);
        drop(old);
        x86_64::instructions::tlb::flush_all();
        shootdown(self.cached_on());
        Ok(())
    }

    /// Only an unpublished, exclusively owned copy may use this cleanup path.
    fn discard_copy(&mut self) {
        let mut mappings = core::mem::take(&mut self.inner.get_mut().mappings);
        while let Some((_, mut mapping)) = mappings.pop_first() {
            if let Some(memory) = mapping.mem.take() {
                if let Ok(memory) = Arc::try_unwrap(memory) {
                    memory.discard_copy();
                }
            }
            drop(mapping);
            crate::sched::preemption_window();
        }
        table(self.pml4)[..256].fill(0);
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
        for index in 0..256 {
            core::mem::swap(&mut table(self.pml4)[index], &mut table(image.pml4)[index]);
        }
        core::mem::swap(&mut *old, &mut *new);
        // Table ownership must follow the entries. Otherwise dropping the
        // temporary image frees the new live tables after a successful exec.
        core::mem::swap(&mut *self.tables.lock(), &mut *image.tables.lock());
        drop(new);
        drop(old);
        x86_64::instructions::tlb::flush_all();
        shootdown(self.cached_on());
    }

    pub fn pml4(&self) -> u64 {
        self.pml4
    }

    pub fn loaded_on(&self, cpu: u32) {
        self.cpus.fetch_or(1 << cpu, Ordering::SeqCst);
    }
    pub fn unloaded_on(&self, cpu: u32) {
        self.cpus.fetch_and(!(1 << cpu), Ordering::SeqCst);
    }
    /// The CPUs that may have translations of this space cached. A CPU sets its bit before it loads the root, and that
    /// load must see whatever the caller changed: the fence is against the caller's page table writes.
    fn cached_on(&self) -> u64 {
        core::sync::atomic::fence(Ordering::SeqCst);
        self.cpus.load(Ordering::SeqCst)
    }

    fn mapper(&self) -> OffsetPageTable<'static> {
        // SAFETY: `inner` serializes this root, or it is exclusively owned during unpublished fork preparation.
        unsafe {
            OffsetPageTable::new(
                &mut *(virt(self.pml4) as *mut PageTable),
                VirtAddr::new(bootinfo::DIRECT_MAP),
            )
        }
    }

    /// Writes the page table entries of a mapping at `addr` (or none if it maps nothing).
    fn install(&self, addr: u64, m: &Mapping) -> Result<(), Error> {
        self.install_pages(addr, m, 0, m.len / PAGE)
    }

    /// Installs `count` pages of a mapping at `addr`, from page `first`. A page of paged memory with no frame yet stays
    /// out, for a fault to bring, and one already in is left alone.
    fn install_pages(&self, addr: u64, m: &Mapping, first: u64, count: u64) -> Result<(), Error> {
        let Some(mem) = &m.mem else { return Ok(()) };
        if m.flags & (vm::READ | vm::WRITE | vm::EXECUTE) == 0 {
            return Ok(());
        }
        let mut pf = F::PRESENT | F::USER_ACCESSIBLE;
        if m.flags & vm::WRITE != 0 {
            pf |= F::WRITABLE;
        }
        if m.flags & vm::EXECUTE == 0 {
            pf |= F::NO_EXECUTE;
        }
        if mem.uncached() {
            pf |= F::NO_CACHE | F::WRITE_THROUGH;
        }
        let parent = F::PRESENT | F::WRITABLE | F::USER_ACCESSIBLE;
        let mut mapper = self.mapper();
        let paged = mem.is_paged();
        for i in first..first + count {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(addr + i * PAGE));
            let phys = mem.page_phys(((m.offset + i * PAGE) / PAGE) as usize);
            if paged && phys == 0 {
                continue;
            }
            #[cfg(feature = "audit-test")]
            if LEAVES_BEFORE_FAILURE.load(Ordering::Relaxed) >= 0
                && LEAVES_BEFORE_FAILURE.fetch_sub(1, Ordering::Relaxed) == 0
            {
                drop(mapper);
                self.uninstall(addr + first * PAGE, (i - first) * PAGE);
                return Err(Error::NoMemory);
            }
            let frame = PhysFrame::containing_address(PhysAddr::new(phys));
            // SAFETY: a user-half page of a checked range, to a frame the memory object owns or borrows.
            match unsafe {
                mapper.map_to_with_table_flags(page, frame, pf, parent, &mut TableFrames(self))
            } {
                Ok(flush) => flush.ignore(),
                Err(x86_64::structures::paging::mapper::MapToError::PageAlreadyMapped(_))
                    if paged => {}
                Err(_) => {
                    // A partially installed mapping must not outlive its backing object.
                    drop(mapper);
                    self.uninstall(addr + first * PAGE, (i - first) * PAGE);
                    return Err(Error::NoMemory);
                }
            }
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
        let parent_flags = (F::PRESENT | F::WRITABLE | F::USER_ACCESSIBLE).bits();
        let mut allocator = TableFrames(self);
        let mut last_leaf = None;
        for page in 0..mapping.len / PAGE {
            if memory.is_paged() && memory.page_phys(((mapping.offset / PAGE) + page) as usize) == 0
            {
                continue;
            }
            let address = addr + page * PAGE;
            if last_leaf == Some(address >> 21) {
                continue;
            }
            last_leaf = Some(address >> 21);
            let mut table_phys = self.pml4;
            for shift in [39, 30, 21] {
                let entry = &mut table(table_phys)[((address >> shift) & 511) as usize];
                if *entry & F::PRESENT.bits() == 0 {
                    let frame = allocator.allocate_frame().ok_or(Error::NoMemory)?;
                    let phys = frame.start_address().as_u64();
                    mem::zero_phys(phys, 1);
                    *entry = phys | parent_flags;
                } else if *entry & F::HUGE_PAGE.bits() != 0 {
                    return Err(Error::InvalidArgs);
                }
                table_phys = *entry & 0x000f_ffff_ffff_f000;
            }
        }
        Ok(())
    }

    /// A user-mode fault on a page not present. True if it is now there and the program can go on.
    pub fn fault(&self, addr: u64, error: u64) -> bool {
        const WINDOW: u64 = dross_abi::PAGER_CLUSTER;
        if error & 1 != 0 {
            return false;
        }
        let need = if error & 2 != 0 {
            vm::WRITE
        } else if error & 16 != 0 {
            vm::EXECUTE
        } else {
            vm::READ
        };
        let at = addr & !(PAGE - 1);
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
                    return self.mapper().translate_addr(VirtAddr::new(addr)).is_some();
                }
                let offset = m.offset + (at - s);
                if mem.page_phys((offset / PAGE) as usize) != 0 {
                    // With its neighbours, so that a run through the file doesn't fault on every page.
                    let first = at.max(s).saturating_sub(at & (WINDOW - 1)).max(s);
                    let stop = (first + WINDOW).min(s + m.len);
                    return self
                        .install_pages(s, m, (first - s) / PAGE, (stop - first) / PAGE)
                        .is_ok();
                }
                (mem, offset)
            };
            if let Err(_error) = mem.fault_in(offset, PAGE) {
                // Death interrupts pager waits. Complete that cancellation at
                // the trap return, rather than report a spurious access fault.
                // A changed/removed mapping or a live pager failure stays a fault.
                let me = crate::sched::current();
                if me.killed()
                    && self.lookup_mapping(addr).is_some_and(|(mapped, off, flags, _)| {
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
        const HUGE: u64 = F::HUGE_PAGE.bits();
        const ADDRESS: u64 = 0x000f_ffff_ffff_f000;
        let end = addr + len;
        let mut at = addr;
        while at < end {
            let entry = table(self.pml4)[(at >> 39 & 511) as usize];
            if entry & 1 == 0 {
                at = (at | ((1 << 39) - 1)) + 1;
                continue;
            }
            let entry = table(entry & ADDRESS)[(at >> 30 & 511) as usize];
            if entry & 1 == 0 || entry & HUGE != 0 {
                at = (at | ((1 << 30) - 1)) + 1;
                continue;
            }
            let entry = table(entry & ADDRESS)[(at >> 21 & 511) as usize];
            let next = ((at | ((1 << 21) - 1)) + 1).min(end);
            if entry & 1 != 0 && entry & HUGE == 0 {
                table(entry & ADDRESS)[(at >> 12 & 511) as usize..]
                    [..((next - at) / PAGE) as usize]
                    .fill(0);
            }
            at = next;
        }
    }

    fn check_range(addr: u64, len: u64) -> Result<u64, Error> {
        let end = addr.checked_add(len).ok_or(Error::OutOfRange)?;
        if addr % PAGE != 0 || len % PAGE != 0 || len == 0 || end > USER_TOP || addr < PAGE {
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
    ) -> Result<u64, Error> {
        self.map_with_limit(mem, offset, len, addr, flags, max_flags, false)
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
            replace,
        )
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
    ) -> Result<u64, Error> {
        self.map_with_limit(mem, offset, len, addr, flags, max_flags, true)
    }

    fn map_with_limit(
        &self,
        mem: Arc<Memory>,
        offset: u64,
        len: u64,
        addr: u64,
        flags: u64,
        mut max_flags: u64,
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
        if !mem.writable() {
            max_flags &= !vm::WRITE;
        }
        // x86 present user pages are readable even when only WRITE/EXECUTE was requested.
        let requested = flags & (vm::READ | vm::WRITE | vm::EXECUTE);
        let effective = requested | if requested != 0 { vm::READ } else { 0 };
        if effective & !max_flags != 0 {
            return Err(Error::AccessDenied);
        }
        self.insert(Some(mem), offset, len, addr, flags, max_flags, replace)
    }

    fn insert(
        &self,
        mem: Option<Arc<Memory>>,
        offset: u64,
        len: u64,
        addr: u64,
        flags: u64,
        max_flags: u64,
        replace: bool,
    ) -> Result<u64, Error> {
        let mut inner = self.inner.lock();
        let automatic = addr == 0;
        let addr = if automatic {
            Self::place(&mut inner, len)?
        } else {
            addr
        };
        let end = Self::check_range(addr, len)?;
        let _display = mem
            .as_ref()
            .filter(|m| m.is_display())
            .map(|_| crate::fbcon::Claim::new());
        let mapping = Mapping {
            len,
            mem,
            offset,
            flags,
            max_flags,
            _display,
        };
        if !replace {
            if let Some((&start, old)) = inner.mappings.range(..end).next_back() {
                if start + old.len > addr {
                    return Err(Error::Busy);
                }
            }
            let result = self.install(addr, &mapping);
            if result.is_ok() {
                if automatic {
                    inner.next = end.saturating_add(PAGE).min(USER_TOP);
                }
                inner.mappings.insert(addr, mapping);
            }
            drop(inner);
            if result.is_err() {
                self.finish(addr, len, Vec::new());
            }
            return result.map(|_| addr);
        }

        // Prepare both edge survivors before mutating any existing Mapping.
        // Range-owned anonymous backing can allocate metadata while slicing.
        fn survivor(old: &Mapping, skip: u64, len: u64) -> Result<Mapping, Error> {
            let mut mapping = old.clone();
            mapping.offset += skip;
            mapping.len = len;
            if let Some(memory) = &old.mem {
                if let Some(view) = memory.slice(mapping.offset, len)? {
                    mapping.mem = Some(Arc::new(view));
                    mapping.offset = 0;
                }
            }
            Ok(mapping)
        }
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
        if let Err(error) = self.prepare_tables(addr, &mapping) {
            drop(inner);
            self.finish(addr, len, Vec::new());
            return Err(error);
        }
        // All backing and table allocations have succeeded. Keep the original
        // mappings in the tree until the replacement's leaf entries commit.
        self.uninstall(addr, len);
        if let Err(error) = self.install(addr, &mapping) {
            self.uninstall(addr, len);
            for (start, old) in &previous {
                let from = addr.max(*start);
                let stop = end.min(*start + old.len);
                self.install_pages(*start, old, (from - start) / PAGE, (stop - from) / PAGE)
                    .expect("retained tables restore original mapping");
            }
            drop(inner);
            self.finish(addr, len, Vec::new());
            return Err(error);
        }
        for (start, _) in &previous {
            inner.mappings.remove(start);
        }
        for (start, survivor) in survivors {
            inner.mappings.insert(start, survivor);
        }
        inner.mappings.insert(addr, mapping);
        if automatic {
            inner.next = end.saturating_add(PAGE).min(USER_TOP);
        }
        drop(inner);
        // Old backing survives until every CPU has invalidated old translations.
        self.finish(addr, len, Vec::new());
        drop(previous);
        Ok(addr)
    }

    /// Splits the mapping containing `at` (if any) so that a mapping starts at `at`.
    fn split(inner: &mut Inner, at: u64) -> Result<(), Error> {
        let Some((&s, m)) = inner.mappings.range(..at).next_back() else {
            return Ok(());
        };
        if s + m.len <= at {
            return Ok(());
        }
        let mut right = m.clone();
        let left_len = at - s;
        right.len = m.len - left_len;
        right.offset = m.offset + left_len;
        let mut left = m.clone();
        left.len = left_len;
        if let Some(mem) = &m.mem {
            let left_view = mem.slice(m.offset, left.len)?;
            let right_view = mem.slice(right.offset, right.len)?;
            if let (Some(l), Some(r)) = (left_view, right_view) {
                left.mem = Some(Arc::new(l));
                left.offset = 0;
                right.mem = Some(Arc::new(r));
                right.offset = 0;
            }
        }
        inner.mappings.insert(s, left);
        inner.mappings.insert(at, right);
        Ok(())
    }

    fn remove_locked(&self, inner: &mut Inner, addr: u64, len: u64) -> Result<Vec<Mapping>, Error> {
        let end = addr + len;
        Self::split(inner, addr)?;
        Self::split(inner, end)?;
        let keys: Vec<u64> = inner.mappings.range(addr..end).map(|(&k, _)| k).collect();
        let mut out = Vec::new();
        for k in keys {
            let m = inner.mappings.remove(&k).unwrap();
            self.uninstall(k, m.len);
            out.push(m);
        }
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
        Self::split(&mut inner, addr)?;
        Self::split(&mut inner, end)?;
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
            if let Err(e) = self.install(*k, m) {
                // Page tables are retained until this transaction finishes, so restoring the old entries
                // requires no new table frames. Keep new backing alive through the
                // shootdown before returning it to the allocator.
                for (old_k, new) in &prepared[..=index] {
                    self.uninstall(*old_k, new.len);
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

    /// Copy controlled task memory without loading that task's CR3. The mapping
    /// lock covers validation and copying; pagers run only after it is released.
    /// A copy for a stopped caller without its help, with the checks of `with_user`. WrongType if the caller has to do
    /// this itself: device memory the direct map doesn't cover, or a page to fault in, which would otherwise wait for
    /// a pager on a thread of whoever asked.
    pub fn copy_resident(&self, ptr: u64, bytes: &mut [u8], write: bool) -> Result<(), Error> {
        let end = ptr.checked_add(bytes.len() as u64).ok_or(Error::InvalidArgs)?;
        let need = if write { vm::WRITE } else { vm::READ };
        let inner = self.inner.lock();
        let mut at = ptr;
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
            at = start + mapping.len;
            if at >= end {
                break;
            }
        }
        if at < end {
            return Err(Error::InvalidArgs);
        }
        let mut at = ptr;
        // Nothing is copied until every page is known to be here.
        while at < end {
            let (&start, mapping) = inner.mappings.range(..=at).next_back().unwrap();
            let offset = mapping.offset + at - start;
            if mapping.mem.as_ref().unwrap().page_phys((offset / PAGE) as usize) == 0 {
                return Err(Error::WrongType);
            }
            at += (PAGE - offset % PAGE).min(end - at);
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
        Ok(())
    }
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
        drop(inner);
        sync_icache();
        Ok(())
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

    /// The memory object and offset behind a user address (for futexes keyed by memory, and checks).
    pub fn lookup(&self, addr: u64) -> Option<(Arc<Memory>, u64)> {
        self.lookup_mapping(addr).map(|(m, off, _, _)| (m, off))
    }

    /// The memory object behind a user address, the offset there, the mapping's flags and how many bytes of the
    /// mapping follow the address.
    pub fn lookup_mapping(&self, addr: u64) -> Option<(Arc<Memory>, u64, u64, u64)> {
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
        ))
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        self.clear();
        mem::free_phys(self.pml4, 1);
    }
}

/// Flushes the TLBs of the CPUs in `mask` (other than this one) and waits until they have. While waiting,
/// serves requests aimed at this CPU, so two CPUs shooting at each other don't deadlock.
static SHOOTDOWN_LOCK: Mutex<()> = Mutex::new(());
pub fn shootdown(mask: u64) {
    // A space only this CPU has loaded: nothing to wait for, so no waiting behind a shootdown of a busy CPU either.
    if mask & !(1 << cpu::this().index) == 0 {
        x86_64::instructions::tlb::flush_all();
        return;
    }
    let _serial = loop {
        if let Some(guard) = SHOOTDOWN_LOCK.try_lock() {
            break guard;
        }
        serve_shootdown();
        core::hint::spin_loop();
    };
    // Leaf invalidations performed while unlinking mappings precede pruning
    // their empty parent tables. Flush the local paging-structure caches too,
    // before those table frames can be reused for unrelated data or mappings.
    x86_64::instructions::tlb::flush_all();
    let me = cpu::this().index;
    let mut sent = 0u64;
    for i in 0..cpu::MAX_CPUS {
        if mask & 1 << i == 0 || i as u32 == me {
            continue;
        }
        if let Some(pc) = cpu::get(i) {
            pc.sched.flush_pending.store(true, Ordering::Release);
            apic::send_ipi(pc.apic_id, interrupts::SHOOTDOWN as u64);
            sent |= 1 << i;
        }
    }
    for i in 0..cpu::MAX_CPUS {
        if sent & 1 << i == 0 {
            continue;
        }
        let pc = cpu::get(i).unwrap();
        while pc.sched.flush_pending.load(Ordering::Acquire) {
            serve_shootdown();
            core::hint::spin_loop();
        }
    }
}

pub fn serve_shootdown() {
    let pc = cpu::this();
    if pc.sched.flush_pending.load(Ordering::Acquire) {
        x86_64::instructions::tlb::flush_all();
        pc.sched.flush_pending.store(false, Ordering::Release);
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

/// Runs `f` with user pages accessible to the kernel: SMAP faults on any other kernel access to them. Interrupt
/// entry clears AC and IRET restores it, so an exception here returns into `f` still able to.
pub fn with_sum<T>(f: impl FnOnce() -> T) -> T {
    if !cpu::smap() {
        return f();
    }
    // SAFETY: sets RFLAGS.AC; a compiler barrier, so no user access moves out of the window.
    unsafe { core::arch::asm!("stac", options(nostack)) };
    let value = f();
    // SAFETY: as above, clearing it.
    unsafe { core::arch::asm!("clac", options(nostack)) };
    value
}

/// x86 instruction and data caches are coherent; order preceding stores before return.
pub fn sync_icache() {
    core::sync::atomic::fence(Ordering::SeqCst);
}

#[cfg(feature = "audit-test")]
fn audit_reservation_account() {
    let account = crate::account::Account::new(PAGE);
    {
        let space = AddressSpace::new_in(account.clone()).unwrap();
        space.reserve(PAGE, 0x100000, false).unwrap();
        assert!(matches!(
            space.protect(0x100000, PAGE, vm::READ | vm::WRITE),
            Err(Error::NoMemory)
        ));
        assert_eq!(space.sizes(), (PAGE, 0));
        assert!(space.lookup(0x100000).is_none());
        assert_eq!(account.stats()[0], PAGE);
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
        space.reserve(USER_TOP - PAGE, PAGE, false).unwrap();
        let before = space.inner.lock().next;
        assert!(matches!(
            space.map(memory, 0, PAGE, 0, vm::READ),
            Err(Error::OutOfRange)
        ));
        assert_eq!(space.inner.lock().next, before);
    }
    assert_eq!(account.stats()[0], 0);
    crate::println!(
        "paging: automatic mappings reuse holes after wrap, preserve failed cursors and reject full spaces"
    );
}
