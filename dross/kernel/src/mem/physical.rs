use bootinfo::{DIRECT_MAP, MemoryMap, RegionKind};
#[cfg(feature = "audit-test")]
use core::sync::atomic::Ordering;
use dross_abi::Error;
use pmm::{FRAME, Frames};
use spin::Mutex;
const EFI_CONVENTIONAL: u32 = 7;

static FRAMES: Mutex<Option<Frames<'static>>> = Mutex::new(None);
/// Free bytes as of the last change, for checks that mustn't take the lock (`free_bytes_relaxed`).
static FREE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn note_free(frames: &Frames<'_>) {
    FREE.store(frames.free_frames() * FRAME, core::sync::atomic::Ordering::Relaxed);
}

/// Free bytes as of the last allocation or free, without the allocator's lock: for a quick look at memory pressure.
pub fn free_bytes_relaxed() -> u64 {
    FREE.load(core::sync::atomic::Ordering::Relaxed)
}

pub const fn virt(phys: u64) -> u64 {
    DIRECT_MAP + phys
}

pub fn init(info: &MemoryMap<'_>) {
    let mut usable = 0;
    let mut kernel = 0;
    let mut top = 0;
    for r in info.regions() {
        match r.kind {
            RegionKind::Usable => usable += r.pages,
            RegionKind::Kernel => kernel += r.pages,
            _ => {}
        }
        if matches!(r.kind, RegionKind::Usable | RegionKind::Kernel) {
            top = top.max(r.end());
        }
    }
    crate::println!(
        "memory: {} regions, {} MiB usable, {} KiB handed over by the loader, RAM up to {:#x}, direct map {} GiB",
        info.entries.len(),
        usable * FRAME >> 20,
        kernel * 4,
        top,
        info.phys_limit >> 30
    );

    // Until the BSP has its own GDT and IDT, the firmware's are live in boot services memory: only
    // conventional memory is handed out before `reclaim_boot_services`.
    let words = Frames::words_for(top);
    let bytes = (words * 8) as u64;
    let at = info
        .regions()
        .iter()
        .find(|r| {
            r.efi_type == EFI_CONVENTIONAL && r.start >= 0x10_0000 && r.pages * FRAME >= bytes
        })
        .expect("no room for the frame bitmap")
        .start;
    // SAFETY: usable memory nothing else owns yet, in the direct map.
    let bits = unsafe { core::slice::from_raw_parts_mut(virt(at) as *mut u64, words) };
    let mut f = Frames::new(bits);
    for r in info
        .regions()
        .iter()
        .filter(|r| r.efi_type == EFI_CONVENTIONAL)
    {
        f.release(r.start, r.end());
    }
    // The first MiB stays out (real-mode leftovers; the AP trampoline page is the loader's).
    f.reserve(0, 0x10_0000);
    f.reserve(at, at + bytes);
    crate::println!(
        "memory: frame bitmap {} KiB at {:#x}, {} MiB free",
        bytes >> 10,
        at,
        f.free_frames() * FRAME >> 20
    );
    note_free(&f);
    *FRAMES.lock() = Some(f);
}

/// The loader's and boot services' memory, once nothing the firmware set up is in use.
pub fn reclaim_boot_services(info: &MemoryMap<'_>) {
    let mut f = FRAMES.lock();
    let f = f.as_mut().expect("memory not initialized");
    let before = f.free_frames();
    for r in info
        .regions()
        .iter()
        .filter(|r| r.kind == RegionKind::Usable && r.efi_type != EFI_CONVENTIONAL)
    {
        f.release(r.start, r.end());
    }
    f.reserve(0, 0x10_0000);
    note_free(f);
    crate::println!(
        "memory: {} KiB of loader and boot services memory reclaimed",
        (f.free_frames() - before) * 4
    );
}

/// RAM ranges (usable or the kernel's) from the memory map, to keep `MEM_PHYSICAL` off them.
static RAM: Mutex<alloc::vec::Vec<(u64, u64)>> = Mutex::new(alloc::vec::Vec::new());
/// ACPI RAM is retained and uses the same WB attributes as the direct map.
/// It is not device MMIO even when delegated through a physical resource.
static FIRMWARE_RAM: Mutex<alloc::vec::Vec<(u64, u64)>> = Mutex::new(alloc::vec::Vec::new());
/// Metadata proof for fixed kernel-only reserved mappings. This grants no
/// physical Memory policy: reservations still need their own exact FDT/AT proof.
static ALLOCATOR_LAYOUT: Mutex<alloc::vec::Vec<(u64, u64, bool, bool)>> =
    Mutex::new(alloc::vec::Vec::new());

pub fn record_ram(info: &MemoryMap<'_>) {
    let mut r = RAM.lock();
    for reg in info
        .regions()
        .iter()
        .filter(|r| matches!(r.kind, RegionKind::Usable | RegionKind::Kernel))
    {
        r.push((reg.start, reg.end()));
    }
    let mut firmware = FIRMWARE_RAM.lock();
    firmware.extend(
        info.regions()
            .iter()
            .filter(|r| matches!(r.kind, RegionKind::AcpiTables | RegionKind::AcpiNvs))
            .map(|r| (r.start, r.end())),
    );
    firmware.sort_unstable();
    let mut layout = ALLOCATOR_LAYOUT.lock();
    layout.extend(info.regions().iter().map(|r| {
        (
            r.start,
            r.end(),
            r.kind == RegionKind::Kernel && r.efi_type != EFI_CONVENTIONAL,
            r.kind == RegionKind::Usable || r.efi_type == EFI_CONVENTIONAL,
        )
    }));
    layout.sort_unstable();
}

/// Original managed/releasable geometry, independent of current allocation.
/// This readonly metadata query never changes mapping, cache or free policy.
pub(crate) fn allocator_overlaps_releasable(phys:u64,size:u64)->Result<bool,Error> {
    let end=phys.checked_add(size).filter(|_|size!=0).ok_or(Error::OutOfRange)?;
    let layout=ALLOCATOR_LAYOUT.lock();
    if layout.is_empty(){return Err(Error::NotSupported)}
    Ok(layout.iter().any(|&(start,finish,_,released)|released && phys<finish && end>start))
}

/// Full actual Kernel reservation coverage, with no overlapping range that the
/// allocator initially releases or may reclaim later. Never dereferences RAM.
pub(crate) fn allocator_reserved(phys: u64, size: u64) -> Result<bool, Error> {
    let end = phys
        .checked_add(size)
        .filter(|_| size != 0)
        .ok_or(Error::OutOfRange)?;
    let layout = ALLOCATOR_LAYOUT.lock();
    if layout
        .iter()
        .any(|&(s, e, _, released)| released && phys < e && end > s)
    {
        return Ok(false);
    }
    let mut covered = phys;
    for &(s, e, reserved, _) in layout.iter().filter(|v| v.2) {
        if s > covered {
            break;
        }
        if reserved && e > covered {
            covered = e;
        }
        if covered >= end {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Reject a mapping that combines firmware RAM and device memory: one Memory
/// object cannot give its pages incompatible caching with existing aliases.
pub fn firmware_ram(phys: u64, size: u64) -> Result<bool, Error> {
    let end = phys.checked_add(size).ok_or(Error::OutOfRange)?;
    let ranges = FIRMWARE_RAM.lock();
    if !ranges.iter().any(|&(s, e)| phys < e && end > s) {
        return Ok(false);
    }
    let mut covered = phys;
    for &(s, e) in ranges.iter() {
        if s > covered {
            break;
        }
        if e > covered {
            covered = e;
        }
        if covered >= end {
            return Ok(true);
        }
    }
    Err(Error::InvalidArgs)
}

/// The end of the highest RAM range (the memory census's bitmaps cover up to it).
pub fn ram_end() -> u64 {
    RAM.lock().iter().map(|&(_, e)| e).max().unwrap_or(0)
}

/// All the RAM there is.
pub fn total_bytes() -> u64 {
    RAM.lock().iter().map(|&(s, e)| e - s).sum()
}

pub fn overlaps_ram(phys: u64, size: u64) -> bool {
    RAM.lock().iter().any(|&(s, e)| phys < e && phys + size > s)
}

pub fn alloc_phys_zeroed(pages: usize) -> u64 {
    try_alloc_phys_zeroed(pages).expect("boot physical allocation")
}

pub fn try_alloc_phys_zeroed(pages: usize) -> Result<u64, Error> {
    let p = alloc_phys(pages, FRAME, u64::MAX).ok_or(Error::NoMemory)?;
    zero_phys(p, pages);
    Ok(p)
}

pub fn zero_phys(phys: u64, pages: usize) {
    // SAFETY: frames the caller owns, in the direct map.
    unsafe { core::ptr::write_bytes(virt(phys) as *mut u8, 0, pages * FRAME as usize) };
}

pub fn free_phys(phys: u64, pages: usize) {
    let mut guard = FRAMES.lock();
    let frames = guard.as_mut().expect("memory not initialized");
    frames.free(phys, pages as u64);
    note_free(frames);
}

/// Frees pages given by their direct-map address (from `alloc_zeroed`).
pub fn free_virt(v: u64, pages: usize) {
    free_phys(v - DIRECT_MAP, pages);
}

pub fn free_bytes() -> u64 {
    FRAMES
        .lock()
        .as_ref()
        .map_or(0, |f| f.free_frames() * FRAME)
}

/// `free_bytes`, unless another CPU holds the frames (`watch`'s vitals never wait).
pub fn try_free_bytes() -> Option<u64> {
    Some(FRAMES.try_lock()?.as_ref().map_or(0, |f| f.free_frames() * FRAME))
}

/// Physical frames: `pages` contiguous, aligned to `align` bytes, below `ceiling`.
pub fn alloc_phys(pages: usize, align: u64, ceiling: u64) -> Option<u64> {
    #[cfg(feature = "audit-test")]
    if ALLOCATIONS_BEFORE_FAILURE.load(Ordering::Relaxed) >= 0 {
        if ALLOCATIONS_BEFORE_FAILURE.fetch_sub(1, Ordering::Relaxed) == 0 {
            return None;
        }
    }
    let mut guard = FRAMES.lock();
    let frames = guard.as_mut().expect("memory not initialized");
    // Physical DMA on these platforms is limited to addresses below 4 GiB.
    // Use unrestricted RAM first for ordinary allocations, preserving low RAM
    // for device buffers. Fall back when a machine has no suitable high run.
    // results/rv64-five-tools-deploy-20261108/ records GPU allocation failure
    // with no low frames despite 13 GiB free and ample pin/GART budget.
    #[cfg(not(target_arch = "x86_64"))]
    if ceiling > 1 << 32 {
        if let Some(address) = frames.alloc_from(pages as u64, align, 1 << 32, ceiling) {
            note_free(frames);
            return Some(address);
        }
    }
    let address = frames.alloc(pages as u64, align, ceiling);
    note_free(frames);
    address
}

#[cfg(feature = "audit-test")]
static ALLOCATIONS_BEFORE_FAILURE: core::sync::atomic::AtomicI64 =
    core::sync::atomic::AtomicI64::new(-1);

/// Boot-only failure injection: never enabled while user threads can allocate.
#[cfg(feature = "audit-test")]
/// Returns the count it replaces: how many more allocations would have succeeded.
pub fn fail_after(allocations: i64) -> i64 {
    ALLOCATIONS_BEFORE_FAILURE.swap(allocations, Ordering::Relaxed)
}

/// Zeroed pages, returned as their direct-map address. Panics when memory runs out.
pub fn alloc_zeroed(pages: usize, align: u64) -> u64 {
    try_alloc_zeroed(pages, align).expect("boot physical allocation")
}

pub fn try_alloc_zeroed(pages: usize, align: u64) -> Result<u64, Error> {
    let p = alloc_phys(pages, align, u64::MAX).ok_or(Error::NoMemory)?;
    let v = virt(p);
    // SAFETY: just allocated, in the direct map.
    unsafe { core::ptr::write_bytes(v as *mut u8, 0, pages * FRAME as usize) };
    Ok(v)
}
