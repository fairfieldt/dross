//! Trusted coherent DMA with explicit lifetime. This provides no address
//! isolation. A crashed owner cannot release backing still reachable by a device.
use crate::memory::Memory;
use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, dma::physical::MAX_ALLOCATION};
use spin::Mutex;
const MAX_PINNED: u64 = 64 << 20;
const MAX_BUFFERS: usize = 4096;
static BYTES: AtomicU64 = AtomicU64::new(0);
static PINNED: Mutex<Vec<Arc<Memory>>> = Mutex::new(Vec::new());

struct Reservation(u64);
impl Drop for Reservation {
    fn drop(&mut self) {
        BYTES.fetch_sub(self.0, Ordering::AcqRel);
    }
}
/// Publication guard: an invalid output pointer or failed handle publication
/// removes the pin as well as the caller's memory charge.
pub struct Allocation {
    memory: Arc<Memory>,
    unpublished: bool,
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
            let _ = reclaim(&self.memory);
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
    let reservation = Reservation(size);
    // Below 4 GiB serves both 32- and 64-bit controllers on the identity bus.
    let memory = Arc::new(Memory::anonymous(size, true, true)?);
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

#[cfg(feature = "audit-test")]
pub fn audit_test() {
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
