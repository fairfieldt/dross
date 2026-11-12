//! A boot-reserved, private Normal-NC pool. Its frames never enter the WB direct map or ordinary allocator.
//! Only SDM845 reserves it. Other platforms return NotSupported without changing their memory policy.
#[path = "dma_noncached_model.rs"]
mod model;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::Error;
pub(crate) use model::BYTES;
use model::{PAGE, Pool};
use spin::Mutex;
pub const KERNEL_VA: u64 = 0xffff_fff1_4000_0000;
static BASE: AtomicU64 = AtomicU64::new(0);
static POOL: Mutex<Pool> = Mutex::new(Pool::new());
pub fn reservation() -> Option<(u64, u64)> {
    let base = BASE.load(Ordering::Acquire);
    (base != 0).then_some((base, BYTES))
}
pub fn allocate(bytes: u64) -> Result<u64, Error> {
    if bytes == 0 || bytes % PAGE != 0 || bytes > BYTES {
        return Err(Error::InvalidArgs);
    }
    let (base, _) = reservation().ok_or(Error::NotSupported)?;
    let first = POOL
        .lock()
        .allocate((bytes / PAGE) as usize)
        .ok_or(Error::NoMemory)?;
    let physical = base + first as u64 * PAGE;
    // SAFETY: newly private frames, reachable only by the Normal-NC alias. No WB alias exists.
    unsafe {
        core::ptr::write_bytes(alias(physical) as *mut u8, 0, bytes as usize);
    }
    barrier();
    Ok(physical)
}
pub fn release(physical: u64, bytes: u64) {
    let (base, len) = reservation().expect("NC pool absent");
    assert!(
        physical >= base
            && physical % PAGE == 0
            && bytes % PAGE == 0
            && physical
                .checked_add(bytes)
                .is_some_and(|end| end <= base + len)
    );
    POOL.lock()
        .release(((physical - base) / PAGE) as usize, (bytes / PAGE) as usize);
}
pub fn alias(physical: u64) -> u64 {
    let (base, len) = reservation().expect("NC pool absent");
    assert!(physical >= base && physical < base + len);
    KERNEL_VA + physical - base
}
pub fn barrier() {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("dsb sy", options(nostack, preserves_flags));
    }
    #[cfg(not(target_arch = "aarch64"))]
    core::sync::atomic::fence(Ordering::SeqCst);
}

/// Before the WB direct map or allocator exists. The caller excludes the returned range from both, maps
/// KERNEL_VA as Normal-NC, invalidates stale firmware lines, then publishes it with `publish`.
#[cfg(target_arch = "aarch64")]
pub fn select(fdt: &fdt::Fdt<'_>, ram: &[(u64, u64)], tree: u64, image: (u64, u64)) -> Option<u64> {
    if !fdt.root().compatible().all().any(|s| s == "qcom,sdm845") {
        return None;
    }
    let mut blocked = [(0, 0); 128];
    let mut n = 0;
    let mut add = |lo: u64, bytes: u64| {
        if bytes == 0 {
            return;
        }
        assert!(n < blocked.len(), "NC reservation inventory full");
        let end = lo.checked_add(bytes).expect("NC reservation overflow");
        blocked[n] = (lo, end);
        n += 1;
    };
    // The early page tables map the first GiB as device memory. It cannot acquire an NC alias either.
    add(0, 1 << 30);
    add(
        image.0,
        image.1.checked_sub(image.0).expect("NC image extent"),
    );
    add(
        tree & !4095,
        (tree & 4095)
            .checked_add(fdt.total_size() as u64)
            .expect("NC DTB extent")
            .next_multiple_of(4096),
    );
    for r in fdt.memory_reservations() {
        add(r.address() as u64, r.size() as u64);
    }
    if let Some(reserved) = fdt.find_node("/reserved-memory") {
        for node in reserved.children() {
            for r in node.reg().into_iter().flatten() {
                add(
                    r.starting_address as u64,
                    r.size.expect("NC reservation has no extent") as u64,
                );
            }
        }
    }
    if let Some(chosen) = fdt.find_node("/chosen") {
        let s = chosen
            .property("linux,initrd-start")
            .and_then(|p| p.as_usize());
        let e = chosen
            .property("linux,initrd-end")
            .and_then(|p| p.as_usize());
        match (s, e) {
            (Some(s), Some(e)) => add(s as u64, e.checked_sub(s).expect("NC initrd extent") as u64),
            (None, None) => {}
            _ => panic!("NC incomplete initrd extent"),
        }
    }
    // Account for scanout even when firmware omitted its reserved-memory node.
    for node in fdt.all_nodes().filter(|n| {
        n.compatible()
            .is_some_and(|c| c.all().any(|s| s == "simple-framebuffer"))
    }) {
        for r in node.reg().into_iter().flatten() {
            add(r.starting_address as u64, r.size.unwrap_or(0) as u64);
        }
    }
    Some(model::choose(ram, &blocked[..n]).expect("no alias-free SDM845 NC pool below 4GiB"))
}
/// Called once, after the pool's only kernel mapping exists and stale firmware cache lines are invalidated.
#[cfg(target_arch = "aarch64")]
pub unsafe fn publish(base: u64) {
    assert!(base != 0 && base % BYTES == 0 && base + BYTES <= 1 << 32);
    assert_eq!(BASE.swap(base, Ordering::Release), 0);
}

/// Architectural proof, run before the general allocator audits on an SDM845-shaped test tree.
#[cfg(all(target_arch = "aarch64", feature = "audit-test"))]
pub fn audit_test(holes: &[(u64, u64)]) {
    use crate::{address_space::AddressSpace, memory::Memory};
    use alloc::sync::Arc;
    use dross_abi::{rights, vm};
    let Some((base, bytes)) = reservation() else {
        return;
    };
    for off in (0..bytes).step_by(PAGE as usize) {
        let par: u64;
        unsafe {
            core::arch::asm!("at s1e1r, {va}", "isb", "mrs {par}, par_el1",
            va=in(reg)crate::mem::virt(base+off),par=out(reg)par);
        }
        assert_ne!(par & 1, 0, "NC frame has a direct-map alias");
        let par: u64;
        unsafe {
            core::arch::asm!("at s1e1r, {va}", "isb", "mrs {par}, par_el1",
            va=in(reg)KERNEL_VA+off,par=out(reg)par);
        }
        assert_eq!(par & 1, 0, "NC alias missing");
        assert_eq!(par >> 56, 0x44, "NC kernel alias has wrong MAIR policy");
    }
    crate::println!(
        "dma-nc: pool={base:#x} bytes={bytes:#x}; all direct aliases absent, kernel MAIR44"
    );
    let account = crate::account::Account::new(bytes);
    for invalid in [0, PAGE - 1, bytes + PAGE] {
        assert!(matches!(
            Memory::dma_noncached_in(invalid, account.clone()),
            Err(Error::InvalidArgs)
        ));
        assert_eq!(account.stats()[0], 0);
    }
    let m = Arc::new(Memory::dma_noncached_in(bytes, account.clone()).unwrap());
    assert!(matches!(
        Memory::dma_noncached_in(PAGE, account.clone()),
        Err(Error::NoMemory)
    ));
    assert!(
        matches!(Memory::dma_noncached(PAGE), Err(Error::NoMemory)),
        "pool exhausted, not ordinary allocator fallback"
    );
    assert!(m.is_dma_noncached() && !m.is_ram() && !m.uncached() && !m.can_cow());
    assert_eq!(m.dma_noncached_physical(), Some(base));
    let mut out = [1u8; 17];
    m.read(PAGE - 3, &mut out).unwrap();
    assert_eq!(out, [0; 17]);
    m.write(PAGE - 3, &[0x5a; 17]).unwrap();
    m.read(PAGE - 3, &mut out).unwrap();
    assert_eq!(out, [0x5a; 17]);
    assert_eq!(m.write(bytes - 1, &[1, 2]), Err(Error::OutOfRange));
    assert_eq!(m.read(bytes, &mut out), Err(Error::OutOfRange));
    assert!(matches!(
        Memory::sliced(m.clone(), 0, PAGE),
        Err(Error::WrongType)
    ));
    assert!(matches!(
        Memory::composed(alloc::vec![m.clone()], None),
        Err(Error::WrongType)
    ));
    assert_eq!(
        m.dma_cache_sync(0, 128, dross_abi::dma::sync::CLEAN),
        Err(Error::AccessDenied)
    );
    assert_eq!(
        crate::object::Entry::new(crate::object::Object::Memory(m.clone())).rights
            & rights::EXECUTE,
        0
    );
    let space = AddressSpace::new().unwrap();
    assert_eq!(
        space.map(m.clone(), 0, PAGE, 0, vm::READ | vm::EXECUTE),
        Err(Error::AccessDenied)
    );
    let va = space
        .map(m.clone(), 0, PAGE, 0, vm::READ | vm::WRITE)
        .unwrap();
    assert_eq!(
        space.protect(va, PAGE, vm::READ | vm::EXECUTE),
        Err(Error::AccessDenied)
    );
    let slot = crate::paging::leaf_slot(space.root(), va, || Err(Error::NoMemory)).unwrap();
    let pte = unsafe { *slot };
    assert_eq!(pte & (7 << 2), crate::paging::ATTR_NONCACHED);
    assert_ne!(pte & crate::paging::UXN, 0);
    drop(m);
    // An address-space mapping retains the whole pool even when its Memory handle is gone.
    assert!(matches!(Memory::dma_noncached(PAGE), Err(Error::NoMemory)));
    drop(space);
    assert_eq!(account.stats()[0], 0);
    let reused = Memory::dma_noncached(bytes).unwrap();
    assert_eq!(reused.dma_noncached_physical(), Some(base));
    reused.read(PAGE - 3, &mut out).unwrap();
    assert_eq!(out, [0; 17]);
    drop(reused);
    if let Some(&(start, end)) = holes
        .iter()
        .find(|&&(start, end)| start >= 1 << 30 && start != base && end - start >= PAGE)
    {
        let start = start.next_multiple_of(PAGE);
        assert!(start + PAGE <= end);
        // SAFETY: boot's explicit no-map inventory excludes this firmware range from WB mappings and allocation.
        let firmware = Arc::new(unsafe { Memory::firmware_noncached(start, PAGE).unwrap() });
        assert!(
            firmware.is_normal_noncached() && !firmware.is_dma_noncached() && !firmware.is_ram()
        );
        assert!(!firmware.writable() && firmware.dma_noncached_physical().is_none());
        assert_eq!(firmware.read(0, &mut out), Err(Error::WrongType));
        assert_eq!(firmware.write(0, &out), Err(Error::WrongType));
        assert!(matches!(
            Memory::sliced(firmware.clone(), 0, PAGE),
            Err(Error::WrongType)
        ));
        assert!(matches!(
            Memory::composed(alloc::vec![firmware.clone()], None),
            Err(Error::WrongType)
        ));
        assert_eq!(
            crate::object::Entry::new(crate::object::Object::Memory(firmware.clone())).rights
                & (rights::WRITE | rights::EXECUTE),
            0
        );
        let space = AddressSpace::new().unwrap();
        assert_eq!(
            space.map(firmware.clone(), 0, PAGE, 0, vm::READ | vm::WRITE),
            Err(Error::AccessDenied)
        );
        let va = space.map(firmware, 0, PAGE, 0, vm::READ).unwrap();
        let pte = unsafe {
            *crate::paging::leaf_slot(space.root(), va, || Err(Error::NoMemory)).unwrap()
        };
        assert_eq!(pte & (7 << 2), crate::paging::ATTR_NONCACHED);
        assert_ne!(pte & crate::paging::AP_READ_ONLY, 0);
        assert_ne!(pte & crate::paging::UXN, 0);
    }
    crate::println!(
        "dma-nc: audit passed; private pool, no WB alias, Normal-NC NX mappings, bounded copy, retained ownership, zeroed reuse"
    );
}
