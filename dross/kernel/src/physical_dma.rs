//! Trusted coherent DMA with explicit lifetime. This provides no address
//! isolation. A crashed owner cannot release backing still reachable by a device.
//! PrivateDma is a separate, exact allocation-custody scope, not an IOMMU domain.
//! Its trusted owner enforces UAT/client mappings. No existing RAM is exposed.
use crate::memory::Memory;
use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, dma::{physical::MAX_ALLOCATION, private}};
use spin::Mutex;
const MAX_PINNED: u64 = 64 << 20;
const MAX_BUFFERS: usize = 4096;
static BYTES: AtomicU64 = AtomicU64::new(0);
static PINNED: Mutex<Vec<Arc<Memory>>> = Mutex::new(Vec::new());
static PRIVATE_BYTES: AtomicU64 = AtomicU64::new(0);
static PRIVATE_PINNED: Mutex<Vec<PrivatePin>> = Mutex::new(Vec::new());
struct PrivatePin {
    domain: u64,
    memory: Arc<Memory>,
    /// An import holds a reference only; its bytes are not in PRIVATE_BYTES.
    imported: bool,
}

#[derive(Clone, Copy)]
enum Scope { Legacy, Private(u64) }

struct Reservation(&'static AtomicU64, u64);
impl Drop for Reservation {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, Ordering::AcqRel);
    }
}
fn reserve_private(size: u64, limit: u64) -> Result<Reservation, Error> {
    PRIVATE_BYTES.try_update(Ordering::AcqRel, Ordering::Acquire, |old| {
        old.checked_add(size).filter(|&n| n <= limit)
    }).map_err(|_| Error::NoResources)?;
    Ok(Reservation(&PRIVATE_BYTES, size))
}
/// Publication guard: an invalid output pointer or failed handle publication
/// removes the pin as well as the caller's memory charge.
pub struct Allocation {
    memory: Arc<Memory>,
    unpublished: bool,
    scope: Scope,
}
impl Allocation {
    pub fn memory(&self) -> Arc<Memory> {
        self.memory.clone()
    }
    pub fn physical(&self) -> u64 {
        self.memory.page_phys(0)
    }
    pub fn commit(mut self) {
        self.unpublished = false;
    }
}
impl Drop for Allocation {
    fn drop(&mut self) {
        if self.unpublished {
            let _ = match self.scope {
                Scope::Legacy => reclaim(&self.memory),
                Scope::Private(domain) => reclaim_private(domain, &self.memory),
            };
        }
    }
}

/// Whether `DMA_BUFFER` works here: the board says on device-tree machines; x86 isolates DMA with IOMMU domains.
pub fn supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    return false;
    #[cfg(not(target_arch = "x86_64"))]
    return crate::board::physical_dma_supported();
}

pub fn allocate(size: u64) -> Result<Allocation, Error> {
    if size == 0 || size % 4096 != 0 || size > MAX_ALLOCATION {
        return Err(Error::InvalidArgs);
    }
    BYTES
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
            old.checked_add(size).filter(|&n| n <= MAX_PINNED)
        })
        .map_err(|_| Error::NoResources)?;
    let reservation = Reservation(&BYTES, size);
    // Below 4 GiB serves both 32- and 64-bit controllers on the identity bus, where the board has memory there.
    #[cfg(target_arch = "x86_64")]
    let below_4g = true;
    #[cfg(not(target_arch = "x86_64"))]
    let below_4g = crate::board::physical_dma_below_4g();
    let memory = Arc::new(Memory::anonymous(size, true, below_4g)?);
    let mut pinned = PINNED.lock();
    if pinned.len() >= MAX_BUFFERS {
        return Err(Error::NoResources);
    }
    pinned.try_reserve(1).map_err(|_| Error::NoMemory)?;
    pinned.push(memory.clone());
    core::mem::forget(reservation);
    Ok(Allocation {
        memory,
        unpublished: true,
        scope: Scope::Legacy,
    })
}
/// Requires physical-DMA resource authority and caller-verified quiescence.
/// Other mappings/handles continue holding ordinary memory references.
pub fn reclaim(memory: &Arc<Memory>) -> Result<(), Error> {
    let removed = {
        let mut pinned = PINNED.lock();
        let index = pinned
            .iter()
            .position(|m| Arc::ptr_eq(m, memory))
            .ok_or(Error::NotFound)?;
        pinned.swap_remove(index)
    };
    BYTES.fetch_sub(removed.size(), Ordering::AcqRel);
    drop(removed);
    Ok(())
}

/// New backing only, in complete private 16 KiB granules. The physical base is
/// returned only at allocation, as u64; there is no arbitrary Memory query.
/// Authority is checked by the syscall. A nonzero domain denotes custody only.
pub fn allocate_private(domain: u64, size: u64, account: Arc<crate::account::Account>) -> Result<Allocation, Error> {
    if domain == 0 || size == 0 || size % private::GRANULE != 0 || size > private::MAX_ALLOCATION {
        return Err(Error::InvalidArgs);
    }
    // Only a validated platform capsule selects a larger fixed backing budget.
    // The scope still denotes custody, not hardware isolation; no chunk/legacy
    // aperture limit or resource grant is widened by this global reservation.
    let reservation = reserve_private(size, crate::platform::private_dma_budget(domain))?;
    // Contiguous anonymous memory owns and zeroes every byte. Its alignment is
    // at least one complete granule; no neighboring 4 KiB allocation is exposed.
    // No 32-bit aperture or legacy-DMA fallback is involved.
    let memory = Arc::new(Memory::anonymous_in(size, true, false, account)?);
    let mut pinned = PRIVATE_PINNED.lock();
    if pinned.len() >= MAX_BUFFERS { return Err(Error::NoResources); }
    #[cfg(feature = "audit-test")]
    if FAIL_PRIVATE_PIN.swap(false, Ordering::AcqRel) { return Err(Error::NoMemory); }
    pinned.try_reserve(1).map_err(|_| Error::NoMemory)?;
    pinned.push(PrivatePin { domain, memory: memory.clone(), imported: false });
    core::mem::forget(reservation);
    Ok(Allocation { memory, unpublished: true, scope: Scope::Private(domain) })
}

/// Pin `memory` for a scope's trusted owner and return each 16 KiB granule's
/// physical address. Only whole, aligned, physically contiguous granules of
/// committed RAM qualify, so a granule never exposes a neighbouring page. A
/// Memory may be imported more than once, as when a GPU app and the window
/// server both reach a shared surface (desktop/gpu/ZERO-COPY.md): each import
/// is a pin of its own, reclaimed on its own, and the Memory lives while any pin
/// or handle does. A scope's own private allocation is never imported.
pub fn import_private(domain: u64, memory: Arc<Memory>) -> Result<Vec<u64>, Error> {
    let size = memory.size();
    if domain == 0 || size == 0 || size % private::GRANULE != 0 || size > private::MAX_IMPORT || !memory.is_ram() {
        return Err(Error::InvalidArgs);
    }
    let pages = (private::GRANULE / 4096) as usize;
    let mut granules = Vec::new();
    granules.try_reserve_exact((size / private::GRANULE) as usize).map_err(|_| Error::NoMemory)?;
    for first in (0..(size / 4096) as usize).step_by(pages) {
        let physical = memory.page_phys(first);
        if physical == 0 || physical % private::GRANULE != 0 {
            return Err(Error::InvalidArgs);
        }
        for page in 1..pages {
            if memory.page_phys(first + page) != physical + page as u64 * 4096 {
                return Err(Error::InvalidArgs);
            }
        }
        granules.push(physical);
    }
    let mut pinned = PRIVATE_PINNED.lock();
    if pinned.len() >= MAX_BUFFERS { return Err(Error::NoResources); }
    if pinned.iter().any(|pin| !pin.imported && Arc::ptr_eq(&pin.memory, &memory)) { return Err(Error::Busy); }
    pinned.try_reserve(1).map_err(|_| Error::NoMemory)?;
    pinned.push(PrivatePin { domain, memory, imported: true });
    Ok(granules)
}

/// Caller has exact-scope resource authority and proves device quiescence.
/// Removes one pin of `memory` held for `domain`; others, its own or another
/// scope's, stay.
pub fn reclaim_private(domain: u64, memory: &Arc<Memory>) -> Result<(), Error> {
    if domain == 0 { return Err(Error::AccessDenied); }
    let removed = {
        let mut pinned = PRIVATE_PINNED.lock();
        let Some(index) = pinned.iter().position(|pin| pin.domain == domain && Arc::ptr_eq(&pin.memory, memory)) else {
            return Err(if pinned.iter().any(|pin| Arc::ptr_eq(&pin.memory, memory)) { Error::AccessDenied } else { Error::NotFound });
        };
        pinned.swap_remove(index)
    };
    if !removed.imported {
        PRIVATE_BYTES.fetch_sub(removed.memory.size(), Ordering::AcqRel);
    }
    drop(removed);
    Ok(())
}

/// Trusted supervisor has stopped allocations and proved reset/quiescence for
/// this entire custody scope. No other domain's pin can be removed. Closing a
/// handle or crashing is never such proof. Remaining ordinary references live on.
pub fn reclaim_private_domain(domain: u64) -> Result<u64, Error> {
    if domain == 0 { return Err(Error::AccessDenied); }
    let mut pinned = PRIVATE_PINNED.lock();
    let mut bytes = 0;
    // No new allocation is needed on a recovery path. These entries contain
    // only owned contiguous RAM, whose destruction cannot re-enter this lock.
    pinned.retain(|pin| {
        if pin.domain != domain { return true; }
        if !pin.imported { bytes += pin.memory.size(); }
        false
    });
    PRIVATE_BYTES.fetch_sub(bytes, Ordering::AcqRel);
    Ok(bytes)
}

#[cfg(feature = "audit-test")]
static FAIL_PRIVATE_PIN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

#[cfg(feature = "audit-test")]
pub fn audit_test() {
    #[cfg(target_arch="aarch64")]
    crate::cpu::audit_data_cache_lines();
    audit_legacy();
    let before = (crate::heap::stats().2, crate::mem::stack_reclaim_pending(), crate::ipc::collection_due().is_some());
    audit_private();
    audit_import();
    crate::syscall::audit_private_dma_publication();
    crate::syscall::audit_device_maintenance();
    crate::syscall::audit_device_timestamp();
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), 0);
    assert!(PRIVATE_PINNED.lock().is_empty());
    let after = (crate::heap::stats().2, crate::mem::stack_reclaim_pending(), crate::ipc::collection_due().is_some());
    crate::println!("dma: audit handoff pending (heap, stack, IPC) before {:?}, after {:?}; private pins/bytes zero", before, after);
    // Audit-only temporary objects must not carry earlier heap/stack retirement
    // into the userspace churn baseline. No AP or userspace thread exists yet.
    let mut settled = false;
    for _ in 0..16 {
        crate::ipc::collect_cycles_settled();
        crate::mem::reap_stack_tables();
        crate::heap::reap_deferred();
        settled = !crate::heap::stats().2 && !crate::mem::stack_reclaim_pending()
            && crate::ipc::collection_due().is_none();
        if settled { break; }
    }
    assert!(settled, "DMA audit leaves deferred reclamation at startup");
    crate::println!("dma: audit handoff heap, stack and IPC reclamation settled");
}

#[cfg(feature = "audit-test")]
fn audit_import() {
    let memory = Arc::new(Memory::anonymous(3 * private::GRANULE, true, false).unwrap());
    let granules = import_private(1, memory.clone()).unwrap();
    assert_eq!(granules.len(), 3);
    assert!(granules.iter().all(|g| g % private::GRANULE == 0));
    assert_eq!(granules[2], granules[0] + 2 * private::GRANULE);
    // A second import of the same Memory, as a shared surface's: a pin of its own, with the same granules.
    assert_eq!(import_private(1, memory.clone()).unwrap(), granules);
    assert_eq!(PRIVATE_PINNED.lock().len(), 2);
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), 0, "imports are not private allocations");
    assert_eq!(reclaim_private(2, &memory), Err(Error::AccessDenied));
    // Each pin is reclaimed on its own; the Memory lives while a pin or a handle does.
    let weak = Arc::downgrade(&memory);
    reclaim_private(1, &memory).unwrap();
    assert_eq!(PRIVATE_PINNED.lock().len(), 1);
    reclaim_private(1, &memory).unwrap();
    assert_eq!(reclaim_private(1, &memory), Err(Error::NotFound));
    import_private(1, memory.clone()).unwrap();
    drop(memory);
    assert!(weak.upgrade().is_some(), "the pin keeps the Memory");
    assert_eq!(reclaim_private_domain(1), Ok(0));
    assert!(weak.upgrade().is_none(), "freed with its last pin and handle");
    let memory = Arc::new(Memory::anonymous(3 * private::GRANULE, true, false).unwrap());
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), 0);
    let small = Arc::new(Memory::anonymous(4096, true, false).unwrap());
    assert!(matches!(import_private(1, small), Err(Error::InvalidArgs)));
    assert!(matches!(import_private(0, memory), Err(Error::InvalidArgs)));
    assert!(PRIVATE_PINNED.lock().is_empty());
    crate::println!("dma: private import pins whole contiguous granules and reclaims without private bytes");
}

#[cfg(feature = "audit-test")]
fn audit_legacy() {
    let account = crate::account::current();
    let baseline = account.stats()[0];
    for size in [0, 1, MAX_ALLOCATION + 4096] {
        assert!(allocate(size).is_err());
    }
    if !crate::mem::overlaps_ram(0, 1 << 32) {
        // Apple RAM starts above the identity DMA API's 32-bit aperture. Its unavailable allocation must still roll back.
        assert!(matches!(allocate(8192), Err(Error::NoMemory)));
        assert_eq!(BYTES.load(Ordering::Acquire), 0);
        assert_eq!(account.stats()[0], baseline, "unavailable physical DMA rollback");
        crate::println!("dma: no RAM below 4 GiB; unavailable physical DMA rollback passed");
        return;
    }
    {
        let allocation = allocate(8192).unwrap();
        assert_eq!(allocation.physical() % 4096, 0);
        assert!(allocation.physical() + 8192 <= 1 << 32);
    }
    assert_eq!(BYTES.load(Ordering::Acquire), 0);
    assert_eq!(account.stats()[0], baseline, "unpublished DMA rollback");
    let allocation = allocate(8192).unwrap();
    let weak = Arc::downgrade(&allocation.memory());
    allocation.commit();
    // No owner handle/reference survives; only the kernel's quarantine pin.
    assert_eq!(account.stats()[0], baseline + 8192);
    let memory = weak.upgrade().expect("DMA survives owner exit");
    reclaim(&memory).unwrap();
    assert!(matches!(reclaim(&memory), Err(Error::NotFound)));
    drop(memory);
    assert!(weak.upgrade().is_none());
    assert_eq!(BYTES.load(Ordering::Acquire), 0);
    assert_eq!(account.stats()[0], baseline, "explicit DMA reclamation");
    let mut held = Vec::new();
    for _ in 0..MAX_PINNED / MAX_ALLOCATION {
        held.push(allocate(MAX_ALLOCATION).unwrap());
    }
    assert!(matches!(allocate(4096), Err(Error::NoResources)));
    drop(held);
    assert_eq!(BYTES.load(Ordering::Acquire), 0);
    assert_eq!(account.stats()[0], baseline, "DMA pin quota rollback");
    crate::println!("dma: physical DMA pin, rollback and quiescent reclamation passed");
}

#[cfg(feature = "audit-test")]
fn audit_private() {
    use crate::{account::Account, resource::{Kind, Resource}};
    let account = crate::account::current();
    let baseline = account.stats()[0];
    let a = Resource { kind: Kind::PrivateDma, base: 1, size: 1 };
    assert_eq!(a.private_dma_domain(), Ok(1));
    for (base, size) in [(0, 1), (1, 0), (1, 2)] {
        assert_eq!(Resource { kind: Kind::PrivateDma, base, size }.private_dma_domain(), Err(Error::AccessDenied));
    }
    assert_eq!(Resource::root(Kind::PhysicalDma, 1).private_dma_domain(), Err(Error::WrongType));
    for size in [0, 4096, private::GRANULE + 4096, private::MAX_ALLOCATION + private::GRANULE] {
        assert!(matches!(allocate_private(1, size, account.clone()), Err(Error::InvalidArgs)));
    }
    assert!(matches!(allocate_private(0, private::GRANULE, account.clone()), Err(Error::InvalidArgs)));
    let small = Account::new(private::GRANULE - 1);
    assert!(matches!(allocate_private(1, private::GRANULE, small.clone()), Err(Error::NoMemory)));
    assert_eq!(small.stats()[0], 0);
    crate::mem::fail_after(0);
    let failed = allocate_private(1, private::GRANULE, account.clone());
    crate::mem::fail_after(-1);
    assert!(matches!(failed, Err(Error::NoMemory)));
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), 0);
    assert_eq!(account.stats()[0], baseline);
    FAIL_PRIVATE_PIN.store(true, Ordering::Release);
    assert!(matches!(allocate_private(1, private::GRANULE, account.clone()), Err(Error::NoMemory)));
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), 0);
    assert_eq!(account.stats()[0], baseline, "post-frame pin insertion rollback");
    {
        let allocation = allocate_private(1, 3 * private::GRANULE, account.clone()).unwrap();
        assert_eq!(allocation.physical() % private::GRANULE, 0);
        crate::println!("dma: private u64 physical base {:#x}", allocation.physical());
        let memory = allocation.memory();
        assert_eq!(memory.size(), 3 * private::GRANULE);
        let mut bytes = [0xff; 4096];
        for page in 0..3 * private::GRANULE / 4096 {
            memory.read(page * 4096, &mut bytes).unwrap();
            assert!(bytes.iter().all(|&byte| byte == 0));
        }
        assert_eq!(reclaim(&memory), Err(Error::NotFound), "legacy authority cannot release private pins");
        assert_eq!(reclaim_private(2, &memory), Err(Error::AccessDenied));
        assert!(matches!(import_private(1, memory.clone()), Err(Error::Busy)), "a private allocation is never imported");
    }
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), 0);
    assert_eq!(account.stats()[0], baseline, "unpublished private allocation rollback");
    let owner = Account::new(private::GRANULE);
    let weak_owner = Arc::downgrade(&owner);
    let allocation = allocate_private(1, private::GRANULE, owner.clone()).unwrap();
    let weak = Arc::downgrade(&allocation.memory());
    allocation.commit();
    drop(owner);
    assert!(weak.upgrade().is_some(), "pin survives loss of all owner references");
    assert_eq!(weak_owner.upgrade().unwrap().stats()[0], private::GRANULE);
    let other = allocate_private(2, private::GRANULE, account.clone()).unwrap();
    let other_memory = other.memory();
    other.commit();
    assert_eq!(reclaim_private_domain(1), Ok(private::GRANULE));
    assert!(weak.upgrade().is_none());
    assert!(weak_owner.upgrade().is_none());
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), private::GRANULE);
    assert_eq!(reclaim_private_domain(1), Ok(0));
    assert_eq!(reclaim_private_domain(2), Ok(private::GRANULE));
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), 0);
    assert_eq!(account.stats()[0], baseline + private::GRANULE, "ordinary memory survives unpin");
    assert_eq!(reclaim_private(2, &other_memory), Err(Error::NotFound));
    drop(other_memory);
    assert_eq!(account.stats()[0], baseline);
    let mut held = Vec::new();
    for _ in 0..private::MAX_PINNED / private::MAX_ALLOCATION {
        held.push(allocate_private(1, private::MAX_ALLOCATION, account.clone()).unwrap());
    }
    assert!(matches!(allocate_private(1, private::GRANULE, account.clone()), Err(Error::NoResources)));
    // This independent pool neither consumes nor widens the legacy quota/aperture.
    assert_eq!(BYTES.load(Ordering::Acquire), 0);
    drop(held);
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), 0);
    assert_eq!(account.stats()[0], baseline, "private pin quota rollback");
    audit_private_budget();
    audit_private_composition();
    crate::println!("dma: private 16 KiB zeroed granules, failure rollback, crash pins, scope reclaim and quota passed");
}

#[cfg(feature = "audit-test")]
fn audit_private_budget() {
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), 0);
    assert!(PRIVATE_PINNED.lock().is_empty());
    assert_eq!(crate::platform::private_dma_budget(1), private::MAX_PINNED);
    // Exercise the fixed M2 quota arithmetic without allocating 1 GiB of guest
    // RAM. Actual composed BO backing is a separate native owner acceptance.
    let m2_limit = 1 << 30;
    let bulk = reserve_private(m2_limit - private::MAX_ALLOCATION, m2_limit).unwrap();
    let last = reserve_private(private::MAX_ALLOCATION, m2_limit).unwrap();
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), m2_limit);
    assert!(matches!(reserve_private(private::GRANULE, m2_limit), Err(Error::NoResources)));
    assert!(matches!(reserve_private(u64::MAX, m2_limit), Err(Error::NoResources)));
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), m2_limit);
    drop(last);
    let last = reserve_private(private::GRANULE, m2_limit).unwrap();
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), m2_limit - private::MAX_ALLOCATION + private::GRANULE);
    drop(last);
    drop(bulk);
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), 0);
    assert_eq!(BYTES.load(Ordering::Acquire), 0);
    crate::println!("dma: fixed M2 1GiB quota boundary/overflow rollback passed; default/legacy limits unchanged");
}

#[cfg(feature = "audit-test")]
fn audit_private_composition() {
    let account = crate::account::current();
    let baseline = account.stats()[0];
    let left = allocate_private(1, private::GRANULE, account.clone()).unwrap();
    let right = allocate_private(1, 3 * private::GRANULE, account.clone()).unwrap();
    let lm = left.memory();
    let rm = right.memory();
    let wl = Arc::downgrade(&lm);
    let wr = Arc::downgrade(&rm);
    let lp = left.physical();
    let rp = right.physical();
    let view = Arc::new(Memory::composed(alloc::vec![lm.clone(), rm.clone()], None).unwrap());
    assert_eq!(view.size(), 4 * private::GRANULE);
    assert_eq!(view.page_phys(0), lp);
    assert_eq!(view.page_phys((private::GRANULE / 4096) as usize), rp);
    let mut bytes = [0xff; 4096];
    for page in 0..view.size() / 4096 {
        view.read(page * 4096, &mut bytes).unwrap();
        assert!(bytes.iter().all(|&byte| byte == 0));
    }
    view.write_ram(private::GRANULE - 8, &[0xa5; 8]).unwrap();
    view.write_ram(private::GRANULE, &[0x5a; 8]).unwrap();
    let mut boundary = [0; 16];
    view.read(private::GRANULE - 8, &mut boundary).unwrap();
    assert_eq!(&boundary[..8], &[0xa5; 8]);
    assert_eq!(&boundary[8..], &[0x5a; 8]);
    left.commit();
    right.commit();
    assert_eq!(reclaim_private(2, &lm), Err(Error::AccessDenied));
    reclaim_private(1, &lm).unwrap();
    reclaim_private(1, &rm).unwrap();
    drop(lm);
    drop(rm);
    assert_eq!(PRIVATE_BYTES.load(Ordering::Acquire), 0);
    assert!(wl.upgrade().is_some() && wr.upgrade().is_some(), "composed Memory keeps ordinary child references after unpin");
    view.read(private::GRANULE - 8, &mut boundary).unwrap();
    assert_eq!(&boundary[..8], &[0xa5; 8]);
    assert_eq!(&boundary[8..], &[0x5a; 8]);
    drop(view);
    assert!(wl.upgrade().is_none() && wr.upgrade().is_none());
    assert_eq!(account.stats()[0], baseline);
    crate::println!("dma: composed private spans, exact boundaries, scope guard and ordinary-reference lifetime passed");
}
