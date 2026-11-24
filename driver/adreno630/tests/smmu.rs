//! Execute the actual kernel SMMU backend against RAM-backed register windows.
//! These tests validate isolation/state transitions, not physical controller timing.
extern crate alloc;
use std::{
    collections::BTreeMap,
    sync::{
        Mutex, MutexGuard, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};
#[path = "../../../dross/kernel/src/platform/aarch64/smmu.rs"]
mod smmu;
#[path = "../../../dross/kernel/src/platform/aarch64/qcom_custody.rs"]
#[allow(dead_code)]
mod qcom_custody;
use dross_abi::{Error, dma};
static SERIAL: Mutex<()> = Mutex::new(());
static CONSOLE: Mutex<Vec<String>> = Mutex::new(Vec::new());
static SMMU_MAPS: AtomicUsize = AtomicUsize::new(0);
static TICKS: AtomicU64 = AtomicU64::new(0);
#[derive(Clone, Debug, Eq, PartialEq)]
enum Event {
    Read(u64),
    Write(u64, u64),
    Allocate,
    GuardBorrow,
    GuardVerify,
    GuardComplete,
}
#[derive(Default)]
struct Hooks {
    events: Vec<Event>,
    deny_write: Option<u64>,
    force_write: Option<(u64, u32)>,
    fail_alloc: bool,
    guard_calls: usize,
    fail_guard_at: Option<usize>,
    fail_complete: bool,
    deny_owner: bool,
    ufs_owner: Option<std::sync::Weak<process::Process>>,
    hci_exposed: bool,
    drift_on_write: Option<(u64, u64, u32)>,
    deny_usb_owner: bool,
    fault_on_write: Option<u64>,
}
static HOOKS: OnceLock<Mutex<Hooks>> = OnceLock::new();
fn hooks() -> &'static Mutex<Hooks> {
    HOOKS.get_or_init(|| Mutex::new(Hooks::default()))
}
mod process {
    #[derive(Default)]
    pub struct Process {
        pub dying: std::sync::atomic::AtomicBool,
    }
    impl Process {
        pub fn is_dying(&self) -> bool {
            self.dying.load(std::sync::atomic::Ordering::Acquire)
        }
    }
}
mod sched {
    pub fn try_current_process() -> Option<std::sync::Arc<crate::process::Process>> {
        static CURRENT: std::sync::OnceLock<std::sync::Arc<crate::process::Process>> = std::sync::OnceLock::new();
        Some(CURRENT.get_or_init(|| std::sync::Arc::new(crate::process::Process::default())).clone())
    }
}
// Explicit host boundary models: no claim of actual physical WDT/power proof.
mod board {
    pub(crate) use crate::qcom_custody;
    // As qcom_power.rs has it in the kernel: a process holds authority weakly, and is gone once it is dying.
    impl qcom_custody::Holder for std::sync::Weak<crate::process::Process> {
        fn same(&self, other: &Self) -> bool {
            std::sync::Weak::ptr_eq(self, other)
        }
        fn gone(&self) -> bool {
            self.upgrade().is_none_or(|p| p.is_dying())
        }
    }
    pub mod qcom_adsp_start {
        use std::sync::Arc;
        pub struct MutedPlaybackBank<'a> {
            pub owner: &'a Arc<crate::process::Process>,
            pub healthy: bool,
        }
        impl MutedPlaybackBank<'_> {
            pub fn verify(&self) -> Result<(), dross_abi::Error> {
                let current = crate::sched::try_current_process().unwrap();
                if self.healthy && Arc::ptr_eq(self.owner, &current) && !current.is_dying() {
                    Ok(())
                } else {
                    Err(dross_abi::Error::AccessDenied)
                }
            }
        }
    }
    pub mod qcom_power {
        pub struct ParkedUfs(std::sync::Arc<crate::process::Process>);
        pub fn borrow_parked_ufs(p: std::sync::Arc<crate::process::Process>) -> Result<ParkedUfs, dross_abi::Error> {
            if crate::hooks().lock().unwrap().hci_exposed { return Err(dross_abi::Error::Busy); }
            require_ufs_owner(&p)?;
            Ok(ParkedUfs(p))
        }
        impl ParkedUfs {
            pub fn verify(&self) -> Result<(), dross_abi::Error> {
                if self.0.is_dying() { return Err(dross_abi::Error::AccessDenied); }
                require_ufs_owner(&self.0)
            }
        }
        pub fn require_ufs_owner(p: &std::sync::Arc<crate::process::Process>) -> Result<(), dross_abi::Error> {
            let h = crate::hooks().lock().unwrap();
            if h.deny_owner || h.ufs_owner.as_ref().is_some_and(|owner| !std::ptr::eq(owner.as_ptr(), &**p)) {
                Err(dross_abi::Error::AccessDenied)
            } else {
                Ok(())
            }
        }
        pub fn require_usb_owner(_: &std::sync::Arc<crate::process::Process>) -> Result<(), dross_abi::Error> {
            if crate::hooks().lock().unwrap().deny_usb_owner { Err(dross_abi::Error::AccessDenied) } else { Ok(()) }
        }
    }
    // WLAN's rails are on (the Wi-Fi owner's SecureFirmware grant turned them on): smmu_wlan's precondition.
    pub mod qcom_wlan {
        pub fn wlan_ready() -> Result<(), dross_abi::Error> {
            Ok(())
        }
    }
    pub struct UfsHandoffGuard;
    pub fn borrow_ufs_handoff() -> Result<UfsHandoffGuard, dross_abi::Error> {
        crate::hooks().lock().unwrap().events.push(crate::Event::GuardBorrow);
        Ok(UfsHandoffGuard)
    }
    impl UfsHandoffGuard {
        pub fn deadline(&self) -> u64 {
            u64::MAX
        }
        pub fn verify_deadline(&self, _: u64, _: u64) -> Result<(), dross_abi::Error> {
            let mut h = crate::hooks().lock().unwrap();
            h.guard_calls += 1;
            h.events.push(crate::Event::GuardVerify);
            if h.fail_guard_at == Some(h.guard_calls) { Err(dross_abi::Error::TimedOut) } else { Ok(()) }
        }
        pub fn complete_after_healthy_operation(&mut self) -> Result<(), dross_abi::Error> {
            let mut h = crate::hooks().lock().unwrap();
            h.events.push(crate::Event::GuardComplete);
            if h.fail_complete { Err(dross_abi::Error::TimedOut) } else { Ok(()) }
        }
    }
}
mod smmu_test_io {
    fn physical(at: u64) -> u64 {
        for (&base, r) in crate::bus().lock().unwrap().iter() {
            if at >= r.at as u64 && at < r.at as u64 + r.len as u64 {
                return base + at - r.at as u64;
            }
        }
        panic!("unmodeled MMIO pointer {at:x}")
    }
    pub fn read32(at: u64) -> u32 {
        let p = physical(at);
        crate::hooks().lock().unwrap().events.push(crate::Event::Read(p));
        unsafe { (at as *const u32).read_volatile() }
    }
    pub fn read64(at: u64) -> u64 {
        let p = physical(at);
        crate::hooks().lock().unwrap().events.push(crate::Event::Read(p));
        unsafe { (at as *const u64).read_volatile() }
    }
    pub fn write32(at: u64, value: u32) {
        let p = physical(at);
        let mut h = crate::hooks().lock().unwrap();
        h.events.push(crate::Event::Write(p, u64::from(value)));
        if h.deny_write != Some(p) {
            unsafe { (at as *mut u32).write_volatile(h.force_write.filter(|(target, _)| *target == p).map_or(value, |(_, value)| value)) }
        }
        let fault = h.fault_on_write == Some(p);
        if fault {
            h.fault_on_write = None;
        }
        let drift = h.drift_on_write.filter(|(on, _, _)| *on == p);
        if drift.is_some() { h.drift_on_write = None; }
        drop(h);
        if let Some((_, target, value)) = drift { crate::write(target, value); }
        if fault {
            crate::write(0x15043058, 2);
            assert!(crate::smmu::handle_fault(131));
        }
    }
    pub fn write64(at: u64, value: u64) {
        let p = physical(at);
        let mut h = crate::hooks().lock().unwrap();
        h.events.push(crate::Event::Write(p, value));
        if h.deny_write != Some(p) {
            unsafe { (at as *mut u64).write_volatile(value) }
        }
    }
}

struct Region {
    data: Vec<u8>,
    at: usize,
    len: usize,
}
impl Region {
    fn new(len: usize) -> Self {
        let data = vec![0u8; len + 4095];
        let at = (data.as_ptr() as usize + 4095) & !4095;
        Self { data, at, len }
    }
}
static BUS: OnceLock<Mutex<BTreeMap<u64, Region>>> = OnceLock::new();
static RAM: OnceLock<Mutex<BTreeMap<u64, Region>>> = OnceLock::new();
fn bus() -> &'static Mutex<BTreeMap<u64, Region>> {
    BUS.get_or_init(|| Mutex::new(BTreeMap::new()))
}
fn ram() -> &'static Mutex<BTreeMap<u64, Region>> {
    RAM.get_or_init(|| Mutex::new(BTreeMap::new()))
}
mod account {
    pub struct Charge;
    pub struct Account;
    pub fn current() -> Account {
        Account
    }
    impl Account {
        pub fn reserve(&self, _: u64) -> Result<Charge, dross_abi::Error> {
            Ok(Charge)
        }
    }
}
mod cpu {
    pub fn minimum_data_cache_line() -> Option<u64> {
        Some(64)
    }
}
mod time {
    pub fn tick_hz() -> u64 {
        1_000_000
    }
    pub fn now_ns() -> u64 {
        super::TICKS.load(super::Ordering::Relaxed) * 1000
    }
}
mod platform {
    pub fn ticks() -> u64 {
        super::TICKS.fetch_add(1000, super::Ordering::Relaxed)
    }
}
mod irq {
    pub fn enable_iommu_irq(source: u32) -> Result<(), dross_abi::Error> {
        if super::smmu::owns_irq(source) { Ok(()) } else { Err(dross_abi::Error::AccessDenied) }
    }
}
#[macro_export]
macro_rules! println {($($t:tt)*)=>{{let line = format!($($t)*); crate::CONSOLE.lock().unwrap().push(line.clone()); std::println!("{line}")}};}
mod mem {
    pub fn map_mmio(physical: u64, len: u64) -> u64 {
        if physical == 0x15000000 {
            super::SMMU_MAPS.fetch_add(1, super::Ordering::Relaxed);
        }
        let mut regions = super::bus().lock().unwrap();
        for (&base, r) in regions.iter() {
            if physical >= base && physical + len <= base + r.len as u64 {
                return r.at as u64 + physical - base;
            }
        }
        let r = super::Region::new(len as usize);
        let at = r.at as u64;
        regions.insert(physical, r);
        at
    }
    pub fn alloc_phys(pages: usize, _: u64, _: u64) -> Option<u64> {
        {
            let mut h = super::hooks().lock().unwrap();
            h.events.push(super::Event::Allocate);
            if h.fail_alloc {
                return None;
            }
        }
        let r = super::Region::new(pages * 4096);
        let at = r.at as u64;
        super::ram().lock().unwrap().insert(at, r);
        Some(at)
    }
    pub fn zero_phys(at: u64, pages: usize) {
        unsafe {
            std::ptr::write_bytes(at as *mut u8, 0, pages * 4096);
        }
    }
    pub fn free_phys(at: u64, _: usize) {
        assert!(super::ram().lock().unwrap().remove(&at).is_some());
    }
    pub fn virt(physical: u64) -> u64 {
        physical
    }
}
mod memory {
    pub struct Memory {
        pages: Vec<u64>,
        nc: bool,
    }
    impl Memory {
        pub fn new(pages: usize) -> Self {
            Self { pages: (0..pages).map(|_| super::mem::alloc_phys(1, 4096, u64::MAX).unwrap()).collect(), nc: false }
        }
        pub fn size(&self) -> u64 {
            self.pages.len() as u64 * 4096
        }
        pub fn is_ram(&self) -> bool {
            !self.nc
        }
        pub fn is_dma_noncached(&self) -> bool {
            self.nc
        }
        pub fn new_nc(pages: usize) -> Self {
            let mut m = Self::new(pages);
            m.nc = true;
            m
        }
        pub fn dma_cache_sync(&self, offset: u64, len: u64, operation: u64) -> Result<(), dross_abi::Error> {
            assert!(!self.nc, "owned NC memory must never use WB cache operations");
            assert_eq!(operation, dross_abi::dma::sync::CLEAN_INVALIDATE);
            assert_eq!((offset | len) & 4095, 0);
            assert!(offset + len <= self.size());
            Ok(())
        }

        pub fn page_phys(&self, index: usize) -> u64 {
            self.pages[index]
        }
    }
    impl Drop for Memory {
        fn drop(&mut self) {
            for p in &self.pages {
                super::mem::free_phys(*p, 1);
            }
        }
    }
}
fn write(physical: u64, value: u32) {
    let at = mem::map_mmio(physical & !4095, 4096) + (physical & 4095);
    unsafe {
        (at as *mut u32).write_volatile(value);
    }
}
fn read(physical: u64) -> u32 {
    let at = mem::map_mmio(physical & !4095, 4096) + (physical & 4095);
    unsafe { (at as *const u32).read_volatile() }
}
fn setup() -> MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    smmu::test_reset();
    CONSOLE.lock().unwrap().clear();
    *hooks().lock().unwrap() = Hooks::default();
    bus().lock().unwrap().clear();
    assert!(ram().lock().unwrap().is_empty());
    mem::map_mmio(0x15000000, 0x80000);
    // Actual UFS5 critical namespace capture, not a generic fresh-SMMU model.
    for (at, value) in
        [(0x15000020, 0x4c017e4c), (0x15000024, 0x5000002d), (0x15000028, 0x5555), (0x15000000, 0x2b0406)]
    {
        write(at, value);
    }
    for (i, (smr, s2cr)) in
        [(0x80000880, 0), (0x80000c80, 0), (0x800f00a0, 1), (0x800f00c0, 1), (0x800f00e0, 2), (0x800f0100, 2)]
            .into_iter()
            .enumerate()
    {
        write(0x15000800 + i as u64 * 4, smr);
        write(0x15000c00 + i as u64 * 4, s2cr);
    }
    for i in 8..76 {
        write(0x15000c00 + i * 4, 0x200ff);
    }
    for i in 0..4 {
        write(0x15001000 + i * 4, if i == 0 { 0x10003 } else { 0x10000 });
        write(0x15001800 + i * 4, 1);
        write(0x15040000 + i * 4096, 0xe0);
    }
    write(0x177008, 1 << 16);
    write(0x177010, 1);
    write(0x17700c, 1);
    SMMU_MAPS.store(0, Ordering::Relaxed);
    TICKS.store(0, Ordering::Relaxed);
    guard
}
fn scope() -> smmu::UfsScope {
    smmu::UfsScope {
        controller: 0x1d84000,
        gcc: 0x100000,
        smmu: 0x15000000,
        smmu_size: 0x80000,
        stream: 0x100,
        mask: 15,
        irq: 128,
    }
}
fn open() -> Result<smmu::Domain, Error> {
    let id = smmu::register_ufs(scope())?;
    smmu::Domain::new_platform(id & !(1 << 63))
}
#[test]
fn metadata_never_touches_mmio_and_clock_refusal_precedes_smmu_access() {
    let _guard = setup();
    let id = smmu::register_ufs(scope()).unwrap();
    assert_eq!(id, 1 << 63);
    assert_eq!(smmu::platform_power_profile(0), Ok(smmu::PlatformPowerProfile::Ufs));
    assert_eq!(smmu::platform_power_profile(1), Err(Error::NotFound));
    assert_eq!(SMMU_MAPS.load(Ordering::Relaxed), 0);
    write(0x177008, 0);
    assert!(matches!(smmu::Domain::new_platform(0), Err(Error::Busy)));
    assert_eq!(SMMU_MAPS.load(Ordering::Relaxed), 0);
    assert!(ram().lock().unwrap().is_empty());
}
#[test]
fn active_master_and_existing_firmware_stream_are_preserved() {
    let _guard = setup();
    write(0x1d84060, 1);
    assert!(matches!(open(), Err(Error::Busy)));
    write(0x1d84060, 0);
    let firmware = (1 << 31) | (15 << 16) | 0x100;
    write(0x15000800, firmware);
    write(0x15000c00, 3);
    assert!(matches!(open(), Err(Error::Busy)));
    assert_eq!(read(0x15000800), firmware);
    assert_eq!(read(0x15000c00), 3);
    assert!(ram().lock().unwrap().is_empty());
}
#[test]
fn real_page_tables_scope_permissions_overlap_and_quiescent_unmap() {
    let _guard = setup();
    let d = open().unwrap();
    let m = std::sync::Arc::new(memory::Memory::new(2));
    let iova = 0x60010000;
    d.map(m.clone(), 0, 8192, iova, dma::READ).unwrap();
    assert!(matches!(d.map(m.clone(), 0, 4096, iova, dma::READ | dma::WRITE), Err(Error::Busy)));
    assert!(matches!(d.map(m.clone(), 0, 4096, iova + 8192, dma::WRITE), Err(Error::InvalidArgs)));
    // Walk the actual root/level2/level3 pages produced by kernel code.
    let cb = mem::map_mmio(0x15043000, 4096);
    let root = unsafe { ((cb + 0x20) as *const u64).read_volatile() } & 0x0000fffffffff000;
    let l2 = unsafe { ((root + ((iova >> 30) & 511) * 8) as *const u64).read_volatile() } & 0x0000fffffffff000;
    let l3 = unsafe { ((l2 + ((iova >> 21) & 511) * 8) as *const u64).read_volatile() } & 0x0000fffffffff000;
    let leaf = unsafe { ((l3 + ((iova >> 12) & 511) * 8) as *const u64).read_volatile() };
    assert_eq!(leaf & 0x0000fffffffff000, m.page_phys(0));
    assert_ne!(leaf & (1 << 7), 0);
    // All DMA leaves use MAIR0 normal-NC (0x44), matching owned NC CPU
    // control-page mappings; no WB transaction attributes may be invented.
    assert_eq!(read(0x15043038), 0x44);
    assert_eq!((leaf >> 2) & 7, 0);
    assert_eq!((leaf >> 8) & 3, 3);
    assert_eq!(std::sync::Arc::strong_count(&m), 2);
    write(0x1d84058, 1);
    assert_eq!(d.unmap(iova, 8192), Err(Error::Busy));
    assert_eq!(std::sync::Arc::strong_count(&m), 2);
    write(0x1d84058, 0);
    d.unmap(iova, 8192).unwrap();
    assert_eq!(std::sync::Arc::strong_count(&m), 1);
    drop(m);
    drop(d);
    // Empty translation stays enabled: no identity fall-through on retirement.
    assert_ne!(read(0x15000814) & (1 << 31), 0);
    assert_ne!(read(0x15043000) & 1, 0);
}
#[test]
fn tlb_timeout_quarantines_tables_and_cannot_reclaim_group() {
    let _guard = setup();
    write(0x150437f4, 1);
    assert!(matches!(open(), Err(Error::TimedOut)));
    assert!(ram().lock().unwrap().is_empty()); // initialClean precedes allocation
    assert!(matches!(open(), Err(Error::AccessDenied)));
}
#[test]
fn context_fault_pins_dma_and_never_mutates_global_controls() {
    let _guard = setup();
    let d = open().unwrap();
    let m = std::sync::Arc::new(memory::Memory::new(1));
    d.map(m.clone(), 0, 4096, 0x60010000, dma::READ | dma::WRITE).unwrap();
    write(0x15043058, 2);
    assert!(smmu::handle_fault(131));
    assert_eq!(d.unmap(0x60010000, 4096), Err(Error::AccessDenied));
    drop(d);
    assert_eq!(std::sync::Arc::strong_count(&m), 2);
    assert_eq!(read(0x15000000), 0x2b0406);
    assert_eq!(read(0x15000010), 0);
}

#[test]
fn foreign_translation_tags_are_refused_without_touching_context_registers() {
    let _guard = setup();
    // Nonoverlapping SID still cannot safely share unknown ASID/VMID tags.
    let firmware = (1 << 31) | 0x880;
    write(0x15000800, firmware);
    write(0x15000c00, 63);
    assert!(matches!(open(), Err(Error::NotSupported)));
    assert!(ram().lock().unwrap().is_empty());
    assert_eq!(read(0x15000800), firmware);
    assert_eq!(read(0x15000c00), 63);
}

#[test]
fn owned_noncached_control_pages_map_without_wb_cache_operations() {
    let _guard = setup();
    let d = open().unwrap();
    let m = std::sync::Arc::new(memory::Memory::new_nc(4));
    assert!(!m.is_ram());
    assert!(m.is_dma_noncached());
    d.map(m.clone(), 0, 16384, 0x60010000, dma::READ | dma::WRITE).unwrap();
    assert_eq!(std::sync::Arc::strong_count(&m), 2);
    d.unmap(0x60010000, 16384).unwrap();
    assert_eq!(std::sync::Arc::strong_count(&m), 1);
}

#[test]
fn gpu_instruction_privilege_leaves_are_scoped_and_gmu_remains_data_only() {
    let _guard = setup();
    mem::map_mmio(0x5040000, 0x10000);
    mem::map_mmio(0x506a000, 0x30000);
    write(0x5040020, (1 << 30) | (1 << 27) | (4 << 9) | 8);
    write(0x5040024, (2 << 28) | 4);
    write(0x5040028, (1 << 12) | (5 << 4) | 5);
    for address in [0x171004, 0x17100c, 0x5091098, 0x509109c] {
        write(address, 1);
    }
    write(0x5091540, 1 << 31);
    write(0x506a000 + 0x5000 * 4, 1);
    write(0x506a000 + 0x50d0 * 4, 0xc0);
    let gpu_id = smmu::register_adreno(0, 396).unwrap();
    assert_eq!(smmu::platform_power_profile(gpu_id & !(1 << 63)), Ok(smmu::PlatformPowerProfile::Gpu));
    let gpu = smmu::Domain::new_platform(gpu_id & !(1 << 63)).unwrap();
    assert_eq!(read(0x5048000), 0x10e7);
    assert_eq!(read(0x5040c00), 0); // GPU preserves incoming transaction privilege.
    let gmu_id = smmu::register_adreno(5, 397).unwrap();
    let gmu = smmu::Domain::new_platform(gmu_id & !(1 << 63)).unwrap();
    assert_eq!(read(0x5049000), 0x10e7);
    assert_eq!(read(0x5040c04), (2 << 24) | 1); // GMU stays forced-unprivileged.
    let code = std::sync::Arc::new(memory::Memory::new_nc(1));
    let flags = dma::READ | dma::EXECUTE | dma::PRIVILEGED;
    assert_eq!(gmu.map(code.clone(), 0, 4096, 0x1000000, flags), Err(Error::InvalidArgs));
    gpu.map(code.clone(), 0, 4096, 0x1000000, flags).unwrap();
    let cb = mem::map_mmio(0x5048000, 4096);
    let root = unsafe { ((cb + 0x20) as *const u64).read_volatile() } & 0x0000fffffffff000;
    let l2 = unsafe { (root as *const u64).read_volatile() } & 0x0000fffffffff000;
    let l3 = unsafe { ((l2 + 8 * 8) as *const u64).read_volatile() } & 0x0000fffffffff000;
    let leaf = unsafe { (l3 as *const u64).read_volatile() };
    assert_eq!(leaf & 0x0000fffffffff000, code.page_phys(0));
    assert_eq!(leaf & (1 << 6), 0); // privileged-only
    assert_ne!(leaf & (1 << 7), 0); // readonly to device
    assert_eq!(leaf & (3 << 53), 0); // explicitly executable to device
    assert_eq!(leaf & (7 << 2), 0);
    assert_eq!(read(0x5048038), 0x44);
    gpu.unmap(0x1000000, 4096).unwrap();
    drop(code);
    drop(gmu);
    drop(gpu);
}

#[test]
fn ufs_refuses_gpu_instruction_and_privilege_flags() {
    let _guard = setup();
    let domain = open().unwrap();
    let page = std::sync::Arc::new(memory::Memory::new_nc(1));
    for extra in [dma::EXECUTE, dma::PRIVILEGED, dma::EXECUTE | dma::PRIVILEGED] {
        assert_eq!(domain.map(page.clone(), 0, 4096, 0x1000000, dma::READ | extra), Err(Error::InvalidArgs));
    }
    assert_eq!(std::sync::Arc::strong_count(&page), 1);
}

#[test]
fn captured_apps_extra_overlap_keeps_all_smmu_words_and_dma_untouched() {
    let _guard = setup();
    for (at, value) in [
        (0x15000020, 0x4c017e4c),
        (0x15000024, 0x5000002d),
        (0x15000028, 0x5555),
        (0x15000000, 0x002b0406),
        (0x15000800, 0x80000880),
        (0x15000c00, 0),
        (0x15001000, 0x10003),
        (0x15001800, 1),
        (0x15040000, 1),
    ] {
        write(at, value);
    }
    write(0x15000818, 0x800f0100);
    let before = bus().lock().unwrap().get(&0x15000000).unwrap().data.clone();
    assert!(matches!(open(), Err(Error::Busy)));
    assert_eq!(bus().lock().unwrap().get(&0x15000000).unwrap().data, before);
    assert!(ram().lock().unwrap().is_empty());
}

fn trace() -> Vec<Event> {
    hooks().lock().unwrap().events.clone()
}
fn event_at(events: &[Event], wanted: Event) -> usize {
    events.iter().position(|e| *e == wanted).unwrap()
}
#[test]
fn actual_ufs5_handoff_orders_clean_before_allocation_and_rebinds_only_owned_s2cr() {
    let _guard = setup();
    let before = bus().lock().unwrap().get(&0x15000000).unwrap().data.clone();
    let d = open().unwrap();
    let events = trace();
    let clean = event_at(&events, Event::Write(0x15043618, 0));
    let sync = event_at(&events, Event::Write(0x150437f0, 0));
    let alloc = event_at(&events, Event::Allocate);
    let cba2r = event_at(&events, Event::Write(0x1500180c, 1));
    let cbar = event_at(&events, Event::Write(0x1500100c, 0x1f300));
    let retarget = event_at(&events, Event::Write(0x15000c14, 0x02000003));
    assert!(clean < sync && sync < alloc && alloc < cba2r && cba2r < cbar && cbar < retarget);
    assert!(retarget < event_at(&events, Event::GuardComplete));
    let after = bus().lock().unwrap().get(&0x15000000).unwrap().data.clone();
    // Compare all bytes including invisible alignment padding; only the exact
    // owned CB3 page, its GR1 words and S2CR5 may change.
    let region = bus().lock().unwrap();
    let r = region.get(&0x15000000).unwrap();
    let start = r.at - r.data.as_ptr() as usize;
    for i in 0..r.len {
        if (0x43000..0x44000).contains(&i)
            || (0x100c..0x1010).contains(&i)
            || (0x180c..0x1810).contains(&i)
            || (0xc14..0xc18).contains(&i)
        {
            continue;
        }
        assert_eq!(before[start + i], after[start + i], "foreign byte {i:x}");
    }
    drop(region);
    for event in &events {
        if let Event::Write(at, _) = event {
            assert!(!(0x15000800..0x15000a00).contains(at), "SMR must stay valid, never rewritten");
            assert!(![0x15000064, 0x15000068, 0x1500006c, 0x15000070].contains(at));
        }
        if let Event::Read(at) = event {
            if (0x15040000..0x15080000).contains(at) && !(0x15043000..0x15044000).contains(at) {
                assert_eq!(at & 4095, 0, "foreign context payload/TTBR/FSR read");
            }
        }
    }
    assert_eq!(read(0x15000814), 0x800f0100);
    assert_eq!(read(0x15000c14), 0x02000003);
    assert_eq!(read(0x15000c10), 2);
    assert_eq!(read(0x15042000), 0xe0);
    drop(d);
}
#[test]
fn post_tlbiall_sync_timeout_keeps_ticket_namespace_and_performs_no_cleanup_or_allocation() {
    let _guard = setup();
    write(0x150437f4, 1);
    assert!(matches!(open(), Err(Error::TimedOut)));
    let events = trace();
    assert_eq!(
        events
            .iter()
            .filter_map(|e| if let Event::Write(a, v) = e { Some((*a, *v)) } else { None })
            .collect::<Vec<_>>(),
        vec![(0x15043618, 0), (0x150437f0, 0)]
    );
    assert!(!events.contains(&Event::Allocate));
    assert!(!events.contains(&Event::GuardComplete));
    let len = events.len();
    assert!(matches!(open(), Err(Error::AccessDenied)));
    assert_eq!(trace().len(), len);
}
#[test]
fn guard_failures_before_first_write_between_tlbi_sync_and_before_rebind_keep_custody() {
    for fail_at in [2, 3, 4, 5] {
        let _guard = setup();
        hooks().lock().unwrap().fail_guard_at = Some(fail_at);
        assert!(matches!(open(), Err(Error::TimedOut)));
        let events = trace();
        let writes = events
            .iter()
            .filter_map(|e| if let Event::Write(a, v) = e { Some((*a, *v)) } else { None })
            .collect::<Vec<_>>();
        if fail_at == 2 {
            assert!(writes.is_empty());
        }
        if fail_at == 3 {
            assert_eq!(writes, vec![(0x15043618, 0)]);
        }
        if fail_at == 4 {
            assert!(!writes.iter().any(|(a, _)| *a == 0x15000c14));
        }
        let last = events.iter().rposition(|e| *e == Event::GuardVerify).unwrap();
        assert!(events[last + 1..].is_empty(), "failure cleanup performed additional MMIO");
        assert!(!events.contains(&Event::GuardComplete));
        assert!(matches!(open(), Err(Error::AccessDenied)));
    }
}
#[test]
fn private_attribute_or_owned_s2cr_readback_failure_never_flushes_from_failure_drop() {
    for at in [0x1500100c, 0x15000c14] {
        let _guard = setup();
        hooks().lock().unwrap().deny_write = Some(at);
        assert!(matches!(open(), Err(Error::AccessDenied)));
        let events = trace();
        let last = events.iter().rposition(|e| *e == Event::Read(at)).unwrap();
        assert!(events[last + 1..].is_empty(), "Drop accessed controller after failed readback");
        assert!(!events.contains(&Event::GuardComplete));
        assert_eq!(read(0x15000814), 0x800f0100);
        assert_eq!(read(0x15000c10), 2);
        assert!(!ram().lock().unwrap().is_empty()); // tables pinned untilreset
        assert!(matches!(open(), Err(Error::AccessDenied)));
    }
}
#[test]
fn allocation_failure_after_initial_clean_keeps_real_custody_and_never_programs_context() {
    let _guard = setup();
    hooks().lock().unwrap().fail_alloc = true;
    assert!(matches!(open(), Err(Error::NoMemory)));
    let events = trace();
    assert!(event_at(&events, Event::Write(0x15043618, 0)) < event_at(&events, Event::Allocate));
    assert!(!events.iter().any(|e| matches!(e,Event::Write(a,_)if *a!=0x15043618 && *a!=0x150437f0)));
    assert!(!events.contains(&Event::GuardComplete));
    assert!(matches!(open(), Err(Error::AccessDenied)));
}
#[test]
fn failed_healthy_guard_completion_preserves_issued_empty_binding_without_cleanup_mmio() {
    let _guard = setup();
    hooks().lock().unwrap().fail_complete = true;
    assert!(matches!(open(), Err(Error::TimedOut)));
    let events = trace();
    assert_eq!(events.last(), Some(&Event::GuardComplete));
    assert_eq!(read(0x15000c14), 0x02000003);
    assert_ne!(read(0x15043000) & 1, 0);
    assert_eq!(read(0x15000c10), 2);
    assert!(!ram().lock().unwrap().is_empty());
    assert!(matches!(open(), Err(Error::AccessDenied)));
}
#[test]
fn missing_power_owner_extra_overlap_and_enabled_unreferenced_vmid0_refuse_before_writes() {
    for variant in 0..3 {
        let _guard = setup();
        match variant {
            0 => hooks().lock().unwrap().deny_owner = true,
            1 => write(0x15000818, 0x800f0100),
            _ => {
                write(0x150010b0, 0x10000);
                write(0x150018b0, 1);
                write(0x1506c000, 1);
            }
        }
        assert!(open().is_err());
        let events = trace();
        assert!(!events.iter().any(|e| matches!(e, Event::Write(..) | Event::Allocate | Event::GuardBorrow)));
        if variant == 0 {
            assert_eq!(SMMU_MAPS.load(Ordering::Relaxed), 0);
        }
    }
}

#[test]
fn asynchronous_fault_latch_is_never_cleared_to_publish_an_installing_apps_domain() {
    let _guard = setup();
    hooks().lock().unwrap().fault_on_write = Some(0x15000c14);
    assert!(matches!(open(), Err(Error::AccessDenied)));
    let events = trace();
    let retarget = event_at(&events, Event::Write(0x15000c14, 0x02000003));
    assert!(!events[retarget + 1..].iter().any(|e| matches!(e, Event::Write(..) | Event::GuardComplete)));
    assert!(!ram().lock().unwrap().is_empty());
    assert!(matches!(open(), Err(Error::AccessDenied)));
}

#[test]
fn formerly_forbidden_global_mode_change_faults_before_any_map_or_drop_tlbi() {
    for bit in [31, 30, 3, 0] {
        let _guard = setup();
        let d = open().unwrap();
        let memory = std::sync::Arc::new(memory::Memory::new(1));
        write(0x15000000, 0x2b0406 | (1 << bit));
        let start = trace().len();
        assert_eq!(d.map(memory.clone(), 0, 4096, 0x60010000, dma::READ | dma::WRITE), Err(Error::AccessDenied));
        assert!(!trace()[start..].iter().any(|e| matches!(e, Event::Write(..))));
        let after = trace().len();
        drop(d);
        assert_eq!(trace().len(), after);
    }
}

#[test]
fn cached_install_diagnostics_preserve_failed_read_short_circuit_and_report_exact_phase() {
    for (at, phase, mask, raw) in [
        (0x1500100c, "FirstAsidFlush", "03", "CBAR=00010000 CBA2R=00000000"),
        (0x15043000, "SctlrEnable", "4f", "SCTLR=000000e0 S2CR=00000000 SMR=00000000"),
        (0x15000c14, "S2crRebind", "5f", "SCTLR=000000e7 S2CR=00000002 SMR=00000000"),
    ] {
        let _guard = setup();
        hooks().lock().unwrap().deny_write = Some(at);
        assert!(matches!(open(), Err(Error::AccessDenied)));
        let events = trace();
        assert_eq!(events.last(), Some(&Event::Read(at)), "diagnostic added post-failure MMIO");
        let text = CONSOLE.lock().unwrap().join("\n");
        assert!(text.contains(&format!("stage {phase} AccessDenied cached={mask}")), "{text}");
        assert!(text.contains(raw), "{text}");
        assert!(text.contains("expect CBAR=0001f300 CBA2R=00000001"));
        assert!(text.contains("expect SCTLR=000000e7 S2CR=02000003"));
        if at == 0x1500100c {
            assert!(!text.contains("last SYNC="));
        } else {
            assert!(text.contains("last SYNC=00000000"));
        }
    }
}

#[test]
fn apps_explicit_zero_hint_is_exact_and_failed_required_bit_readback_never_rebinds() {
    for invalid in [0xe6, 0xe5, 0xe3, 0xc7, 0xa7, 0x67, 0x10e7] {
        let _guard = setup();
        hooks().lock().unwrap().force_write = Some((0x15043000, invalid));
        assert!(matches!(open(), Err(Error::AccessDenied)));
        let events = trace();
        assert!(events.contains(&Event::Write(0x15043000, 0xe7)));
        assert_eq!(events.last(), Some(&Event::Read(0x15043000)));
        assert!(!events.iter().any(|e| matches!(e, Event::Write(0x15000c14, _))));
    }
    let _guard = setup();
    let d = open().unwrap();
    assert!(trace().contains(&Event::Write(0x15043000, 0xe7)));
    assert!(!trace().contains(&Event::Write(0x15043000, 0x10e7)));
    drop(d);
}
#[test]
fn wlan_bank_gets_a_free_bank_unused_vmid_and_its_smr_last() {
    let _guard = setup();
    // Metadata needs the Apps/UFS group; configuration needs it installed.
    assert_eq!(smmu::register_wlan().err(), Some(Error::NotSupported));
    smmu::register_ufs(scope()).unwrap();
    let wlan_group = smmu::register_wlan().unwrap();
    assert!(matches!(smmu::Domain::new_platform(wlan_group & !(1 << 63)), Err(Error::Busy)));
    let ufs = open().unwrap();
    hooks().lock().unwrap().events.clear();
    let wlan = smmu::Domain::new_platform(wlan_group & !(1 << 63)).unwrap();
    let events = trace();
    let writes: Vec<(u64, u64)> =
        events.iter().filter_map(|e| if let Event::Write(p, v) = e { Some((*p, *v)) } else { None }).collect();
    // Bank 4 (first CBAR-0, unreferenced, disabled), SMR6 (first invalid),
    // VMID1 (the banks name only VMIDs 3 and 0).
    assert_eq!(writes[0], (0x15001810, 1), "CBA2R.VA64 first");
    assert_eq!(writes[1], (0x15001010, 0x1f301), "CBAR stage1 with VMID1");
    let tlbiall = event_at(&events, Event::Write(0x15044618, 0));
    let sctlr = events.iter().position(|e| matches!(e, Event::Write(0x15044000, v) if v & 1 == 1)).unwrap();
    let s2cr = event_at(&events, Event::Write(0x15000c18, (2 << 24) | 4));
    let smr = event_at(&events, Event::Write(0x15000818, (1 << 31) | (1 << 16) | 0x40));
    assert!(tlbiall < sctlr && sctlr < s2cr && s2cr < smr, "{tlbiall} {sctlr} {s2cr} {smr}");
    // Nothing outside bank 4, SMR/S2CR6 and their GR1 attributes is written.
    for (p, _) in &writes {
        let o = p - 0x15000000;
        assert!([0x818, 0xc18, 0x1010, 0x1810].contains(&o) || (0x44000..0x45000).contains(&o), "write {o:#x}");
    }
    assert_eq!(read(0x15000818), 0x80010040);
    // Mapped buffers are never unmapped while the copy engines may own them.
    let m = std::sync::Arc::new(memory::Memory::new(1));
    wlan.map(m.clone(), 0, 4096, 0x10000000, dma::READ | dma::WRITE).unwrap();
    assert_eq!(wlan.unmap(0x10000000, 4096), Err(Error::Busy));
    drop(wlan);
    drop(m);
    drop(ufs);
}
#[test]
fn wlan_bank_uses_the_apps_sctlr_that_reads_back_without_asidpne() {
    // wlan-ce-1 on the phone: "smmu: Wlan install context 4 refused AccessDenied".
    // The Apps SMMU keeps SCTLR bit 12 (ASIDPNE) clear: UFS7 wrote 000010e7 and
    // read 000000e7 (storage/ufs7-asidpne-policy-proposal.json). Model that.
    let _guard = setup();
    smmu::register_ufs(scope()).unwrap();
    let wlan_group = smmu::register_wlan().unwrap();
    let ufs = open().unwrap();
    hooks().lock().unwrap().force_write = Some((0x15044000, 0xe7));
    hooks().lock().unwrap().events.clear();
    let wlan = smmu::Domain::new_platform(wlan_group & !(1 << 63)).unwrap();
    assert!(trace().contains(&Event::Write(0x15044000, 0xe7)), "Apps SCTLR policy, no bit 12");
    assert!(!trace().iter().any(|e| matches!(e, Event::Write(0x15044000, v) if v & (1 << 12) != 0)));
    assert_eq!(read(0x15000818), 0x80010040, "SMR published");
    drop(wlan);
    drop(ufs);
}
#[test]
fn wlan_bank_refuses_overlap_or_no_free_bank_without_writing() {
    let _guard = setup();
    smmu::register_ufs(scope()).unwrap();
    let wlan_group = smmu::register_wlan().unwrap();
    let ufs = open().unwrap();
    // A valid SMR already matching 0x40/1 refuses before any write.
    write(0x15000818, (1 << 31) | 0x41);
    hooks().lock().unwrap().events.clear();
    assert!(smmu::Domain::new_platform(wlan_group & !(1 << 63)).is_err());
    assert!(trace().iter().all(|e| !matches!(e, Event::Write(..))));
    write(0x15000818, 0);
    // No free bank: every bank 4..44 carries a CBAR.
    for b in 4..45u64 {
        write(0x15001000 + b * 4, 0x10000 | b as u32);
    }
    hooks().lock().unwrap().events.clear();
    assert!(smmu::Domain::new_platform(wlan_group & !(1 << 63)).is_err());
    assert!(trace().iter().all(|e| !matches!(e, Event::Write(..))));
    drop(ufs);
}

/// The USB lease holder's bank: GCC shows the USB power domain and branches on,
/// the core reports halted, and the caller holds the lease.
fn usb_powered_and_halted() {
    write(0x10f008, 1 << 16);
    write(0x17d038, 1 << 31);
    for branch in [0x10f00c, 0x10502c, 0x18201c] {
        write(branch, 1);
    }
    write(0x0a60c70c, 1 << 22);
}
fn open_usb() -> Result<smmu::Domain, Error> {
    let id = smmu::register_usb()?;
    smmu::Domain::new_platform(id & !(1 << 63))
}
#[test]
fn muted_playback_uses_its_running_session_and_the_independently_held_ufs_bank() {
    use board::qcom_adsp_start::MutedPlaybackBank;
    use std::sync::Arc;
    let _guard = setup();
    let audio = sched::try_current_process().unwrap();
    let storage = process();
    let session = MutedPlaybackBank { owner: &audio, healthy: true };
    let ufs = open().unwrap();
    smmu::register_adsp_audio().unwrap();
    hooks().lock().unwrap().ufs_owner = Some(Arc::downgrade(&storage));
    let denied = |session: &MutedPlaybackBank<'_>| {
        hooks().lock().unwrap().events.clear();
        assert!(smmu::Domain::new_muted_adsp_audio(session).is_err());
        assert!(!trace().iter().any(|e| matches!(e, Event::Write(..) | Event::Allocate)));
    };

    denied(&session); // No recorded UFS domain holder yet.
    ufs.hold(&audio);
    denied(&session); // Its recorded holder does not hold the live UFS power lease.
    ufs.hold(&storage);
    ufs.test_while_holder_locked(|| {
        assert!(matches!(smmu::Domain::new_muted_adsp_audio(&session), Err(Error::Busy)));
    });
    denied(&MutedPlaybackBank { owner: &storage, healthy: true });
    denied(&MutedPlaybackBank { owner: &audio, healthy: false });
    hooks().lock().unwrap().hci_exposed = true;
    denied(&session);
    hooks().lock().unwrap().hci_exposed = false;
    storage.dying.store(true, Ordering::Release);
    denied(&session);
    storage.dying.store(false, Ordering::Release);
    // Reject active UFS lists, missing clock, changed UFS SMR/S2CR/CBAR/CBA2R/SCTLR or fault.
    for (address, bad) in [
        (0x1d84060, 1), (0x177010, 0), (0x15000814, 0), (0x15000c14, 2),
        (0x1500100c, 0), (0x1500180c, 0), (0x15043000, 0), (0x15043058, 2),
    ] {
        let previous = read(address);
        write(address, bad);
        denied(&session);
        write(address, previous);
    }

    assert!(matches!(smmu::Domain::new_adsp_audio(), Err(Error::AccessDenied)), "legacy tone/capture still require UFS custody");
    let bank = smmu::Domain::new_muted_adsp_audio(&session).unwrap();
    assert_eq!(read(0x15000818), (1 << 31) | 0x1821);
    assert_eq!(read(0x15000c18), (2 << 24) | 4);
    let pcm = Arc::new(memory::Memory::new(1));
    bank.map(pcm, 0, 4096, 0x100000, dma::READ).unwrap();
    drop(bank);
    drop(ufs);
}

#[test]
fn legacy_muted_bundle_still_uses_its_own_ufs_lease() {
    let _guard = setup();
    let ufs = open().unwrap();
    let audio = sched::try_current_process().unwrap();
    ufs.hold(&audio);
    hooks().lock().unwrap().ufs_owner = Some(std::sync::Arc::downgrade(&audio));
    hooks().lock().unwrap().hci_exposed = true;
    smmu::register_adsp_audio().unwrap();
    let session = board::qcom_adsp_start::MutedPlaybackBank { owner: &audio, healthy: true };
    drop(smmu::Domain::new_muted_adsp_audio(&session).unwrap());
    drop(ufs);
}

#[test]
fn muted_playback_never_publishes_a_stream_after_namespace_drift() {
    for drift in [
        (0x15044000, 0x15000808, 0), // Foreign SMR changed while configuring our CB.
        (0x15000c18, 0x15000818, 7), // Chosen invalid SMR changed after its S2CR.
        (0x15000c18, 0x15044000, 1), // Chosen CB stayed enabled, but lost its required attributes.
        (0x15000c18, 0x15044058, 2), // The new ADSP bank faulted before SMR publication.
    ] {
        let _guard = setup();
        let ufs = open().unwrap();
        let storage = process();
        ufs.hold(&storage);
        smmu::register_adsp_audio().unwrap();
        let audio = sched::try_current_process().unwrap();
        let session = board::qcom_adsp_start::MutedPlaybackBank { owner: &audio, healthy: true };
        hooks().lock().unwrap().drift_on_write = Some(drift);
        assert!(smmu::Domain::new_muted_adsp_audio(&session).is_err());
        let events = trace();
        assert!(!events.contains(&Event::Write(0x15000818, (1 << 31) | 0x1821)));
        let injection = events.iter().rposition(|e| matches!(e, Event::Write(p, _) if *p == drift.0)).unwrap();
        assert!(!events[injection + 1..].iter().any(|e| matches!(e, Event::Write(..))), "post-refusal write");
        assert!(matches!(smmu::Domain::new_muted_adsp_audio(&session), Err(Error::Busy)));
        drop(ufs);
    }
}

#[test]
fn usb_bank_is_a_private_bank_for_the_lease_holder_with_its_smr_last() {
    let _guard = setup();
    assert_eq!(smmu::register_usb().err(), Some(Error::NotSupported), "needs the Apps/UFS group");
    smmu::register_ufs(scope()).unwrap();
    let id = smmu::register_usb().unwrap();
    assert_eq!(smmu::platform_power_profile(id & !(1 << 63)), Ok(smmu::PlatformPowerProfile::Usb));
    usb_powered_and_halted();
    assert!(matches!(open_usb(), Err(Error::Busy)), "no Apps/UFS domain installed yet");
    let ufs = open().unwrap();
    hooks().lock().unwrap().events.clear();
    let usb = open_usb().unwrap();
    let events = trace();
    let writes: Vec<(u64, u64)> =
        events.iter().filter_map(|e| if let Event::Write(p, v) = e { Some((*p, *v)) } else { None }).collect();
    // As for WLAN on the same recorded namespace: bank 4, SMR6, VMID1; stream 0x740 mask 0.
    assert_eq!(writes[0], (0x15001810, 1), "CBA2R.VA64 first");
    assert_eq!(writes[1], (0x15001010, 0x1f301), "CBAR stage1 with VMID1");
    let s2cr = event_at(&events, Event::Write(0x15000c18, (2 << 24) | 4));
    let smr = event_at(&events, Event::Write(0x15000818, (1 << 31) | 0x740));
    assert!(s2cr < smr);
    for (p, _) in &writes {
        let o = p - 0x15000000;
        assert!([0x818, 0xc18, 0x1010, 0x1810].contains(&o) || (0x44000..0x45000).contains(&o), "write {o:#x}");
    }
    let m = std::sync::Arc::new(memory::Memory::new(2));
    usb.map(m.clone(), 0, 8192, 0x100000, dma::READ | dma::WRITE).unwrap();
    assert_eq!(usb.unmap(0x100000, 8192), Err(Error::Busy), "the controller may still own it");
    drop(usb);
    drop(m);
    drop(ufs);
}
#[test]
fn usb_bank_refuses_without_writing_unless_powered_halted_and_leased() {
    let _guard = setup();
    smmu::register_ufs(scope()).unwrap();
    smmu::register_usb().unwrap();
    let ufs = open().unwrap();
    let cases: [(&str, fn()); 5] = [
        ("no USB lease", || hooks().lock().unwrap().deny_usb_owner = true),
        ("power domain off", || write(0x10f008, 0)),
        ("TBU off", || write(0x17d038, 0)),
        ("master clock off", || write(0x10f00c, 1 << 31 | 1)),
        ("controller running", || write(0x0a60c70c, 0)),
    ];
    for (name, break_it) in cases {
        usb_powered_and_halted();
        hooks().lock().unwrap().deny_usb_owner = false;
        break_it();
        hooks().lock().unwrap().events.clear();
        assert!(open_usb().is_err(), "{name}");
        assert!(trace().iter().all(|e| !matches!(e, Event::Write(..))), "{name} wrote");
    }
    // And with everything in place it installs.
    usb_powered_and_halted();
    hooks().lock().unwrap().deny_usb_owner = false;
    drop(open_usb().unwrap());
    drop(ufs);
}

// The Apps/UFS domain follows its grant (DRIVER-RESTART.md section 3): the kernel keeps it for the boot, and it passes
// to the next holder of the UFS lease once its holder has stopped and the controller is quiescent.
fn process() -> std::sync::Arc<process::Process> {
    std::sync::Arc::new(process::Process::default())
}
fn leaf(iova: u64) -> u64 {
    let cb = mem::map_mmio(0x15043000, 4096);
    let root = unsafe { ((cb + 0x20) as *const u64).read_volatile() } & 0x0000fffffffff000;
    let l2 = unsafe { ((root + ((iova >> 30) & 511) * 8) as *const u64).read_volatile() } & 0x0000fffffffff000;
    let l3 = unsafe { ((l2 + ((iova >> 21) & 511) * 8) as *const u64).read_volatile() } & 0x0000fffffffff000;
    unsafe { ((l3 + ((iova >> 12) & 511) * 8) as *const u64).read_volatile() }
}
#[test]
fn ufs_domain_stays_with_a_live_holder() {
    let _guard = setup();
    let d = open().unwrap();
    let first = process();
    d.hold(&first);
    let next = process();
    assert!(d.held_by(&first) && !d.held_by(&next));
    assert_eq!(d.take_over(&first), Err(Error::Busy), "the holder asking again");
    assert_eq!(d.take_over(&next), Err(Error::Busy), "another process while the holder lives");
    assert!(d.held_by(&first) && !d.held_by(&next));
    drop(d);
}
#[test]
fn ufs_domain_with_a_running_controller_stays_pinned() {
    let _guard = setup();
    let d = open().unwrap();
    let first = process();
    d.hold(&first);
    let m = std::sync::Arc::new(memory::Memory::new(1));
    d.map(m.clone(), 0, 4096, 0x100000, dma::READ | dma::WRITE).unwrap();
    first.dying.store(true, Ordering::Release);
    let next = process();
    for (name, register) in [("transfer list", 0x1d84060), ("task list", 0x1d84080), ("transfer doorbell", 0x1d84058), ("task doorbell", 0x1d84078)] {
        write(register, 1);
        hooks().lock().unwrap().events.clear();
        assert_eq!(d.take_over(&next), Err(Error::Busy), "{name}");
        assert!(trace().iter().all(|e| !matches!(e, Event::Write(..))), "{name}: nothing written");
        assert_eq!(std::sync::Arc::strong_count(&m), 2, "{name}: the old holder's page stays pinned");
        assert_ne!(leaf(0x100000), 0, "{name}: and mapped");
        assert!(!d.held_by(&next));
        write(register, 0);
    }
    assert!(CONSOLE.lock().unwrap().iter().any(|l| l.contains("kept from a new holder")));
    // Stopped, it passes on.
    assert_eq!(d.take_over(&next), Ok(1));
    assert_eq!(std::sync::Arc::strong_count(&m), 1);
    drop(d);
}
#[test]
fn a_stopped_holders_ufs_domain_passes_on_with_its_mappings_cleared() {
    let _guard = setup();
    smmu::register_ufs(scope()).unwrap();
    smmu::register_usb().unwrap();
    usb_powered_and_halted();
    let d = smmu::Domain::new_platform(0).unwrap();
    assert!(smmu::Domain::is_kept_group(0) && smmu::Domain::is_kept_group(1));
    let usb = open_usb().unwrap();
    let first = process();
    d.hold(&first);
    let a = std::sync::Arc::new(memory::Memory::new(2));
    let b = std::sync::Arc::new(memory::Memory::new(1));
    d.map(a.clone(), 0, 8192, 0x100000, dma::READ | dma::WRITE).unwrap();
    d.map(b.clone(), 0, 4096, 0x40000000, dma::READ).unwrap();
    let console_buffer = std::sync::Arc::new(memory::Memory::new(1));
    usb.map(console_buffer.clone(), 0, 4096, 0x200000, dma::READ | dma::WRITE).unwrap();
    let sctlr = read(0x15043000);
    let (smr, s2cr) = (read(0x15000814), read(0x15000c14));
    // The holder has gone (its last handle may live on, as RMTFS's custody keeps one).
    drop(first);
    let next = process();
    hooks().lock().unwrap().events.clear();
    assert_eq!(d.take_over(&next), Ok(2));
    assert_eq!(std::sync::Arc::strong_count(&a), 1, "pages let go");
    assert_eq!(std::sync::Arc::strong_count(&b), 1);
    assert_eq!(leaf(0x100000), 0);
    assert_eq!(leaf(0x101000), 0);
    assert_eq!(leaf(0x40000000), 0);
    // Only the bank's leaves and its own TLB maintenance: no SMR, S2CR, GR1 or SCTLR write.
    for e in trace() {
        if let Event::Write(p, _) = e {
            assert!(p < 0x15000800 || p >= 0x15002000, "global write {p:#x}");
            assert_ne!(p, 0x15043000, "SCTLR written");
        }
    }
    assert!(trace().contains(&Event::Write(0x15043618, 0)) || trace().iter().any(|e| matches!(e, Event::Write(p, _) if (0x15043600..0x15043700).contains(p))), "own ASID flushed");
    assert_eq!((read(0x15043000), read(0x15000814), read(0x15000c14)), (sctlr, smr, s2cr), "the bank stays as it was");
    assert!(d.held_by(&next));
    // The new holder maps into the same domain; another live process can't take it.
    let c = std::sync::Arc::new(memory::Memory::new(1));
    d.map(c.clone(), 0, 4096, 0x100000, dma::READ | dma::WRITE).unwrap();
    assert_ne!(leaf(0x100000), 0);
    assert_eq!(d.take_over(&process()), Err(Error::Busy));
    // The USB bank beside it is untouched and keeps working.
    let more = std::sync::Arc::new(memory::Memory::new(1));
    usb.map(more.clone(), 0, 4096, 0x300000, dma::READ | dma::WRITE).unwrap();
    assert_eq!(std::sync::Arc::strong_count(&console_buffer), 2);
    drop(usb);
    drop(d);
    drop((a, b, c, more, console_buffer));
}
fn usb_leaf(iova: u64) -> u64 {
    let cb = mem::map_mmio(0x15044000, 4096);
    let root = unsafe { ((cb + 0x20) as *const u64).read_volatile() } & 0x0000fffffffff000;
    let l2 = unsafe { ((root + ((iova >> 30) & 511) * 8) as *const u64).read_volatile() } & 0x0000fffffffff000;
    let l3 = unsafe { ((l2 + ((iova >> 21) & 511) * 8) as *const u64).read_volatile() } & 0x0000fffffffff000;
    unsafe { ((l3 + ((iova >> 12) & 511) * 8) as *const u64).read_volatile() }
}
#[test]
fn the_usb_bank_passes_to_the_next_lease_holder_once_the_core_is_halted() {
    // dwc3d restarted (DRIVER-RESTART.md section 3): the bank is kept, and the next run takes it over.
    let _guard = setup();
    smmu::register_ufs(scope()).unwrap();
    smmu::register_usb().unwrap();
    smmu::register_wlan().unwrap();
    assert!(!smmu::Domain::is_kept_group(2), "the kernel's own WLAN bank is not kept");
    usb_powered_and_halted();
    let ufs = open().unwrap();
    let usb = open_usb().unwrap();
    let first = process();
    usb.hold(&first);
    assert!(usb.held_by(&first) && !usb.held_by(&process()), "only the holder maps");
    let m = std::sync::Arc::new(memory::Memory::new(2));
    usb.map(m.clone(), 0, 8192, 0x100000, dma::READ | dma::WRITE).unwrap();
    let next = process();
    assert_eq!(usb.take_over(&next), Err(Error::Busy), "a live holder keeps it");
    first.dying.store(true, Ordering::Release);
    // A crash with the core running: nothing written, the old holder's pages pinned and mapped.
    write(0x0a60c70c, 0);
    hooks().lock().unwrap().events.clear();
    assert_eq!(usb.take_over(&next), Err(Error::Busy));
    assert!(trace().iter().all(|e| !matches!(e, Event::Write(..))), "nothing written");
    assert_eq!(std::sync::Arc::strong_count(&m), 2);
    assert_ne!(usb_leaf(0x100000), 0);
    assert!(CONSOLE.lock().unwrap().iter().any(|l| l.contains("Usb domain kept from a new holder")));
    // Halted (the next run's dwc3d halts it itself), but asked by a caller without the USB lease: refused.
    write(0x0a60c70c, 1 << 22);
    hooks().lock().unwrap().deny_usb_owner = true;
    assert!(usb.take_over(&next).is_err());
    assert_eq!(std::sync::Arc::strong_count(&m), 2);
    hooks().lock().unwrap().deny_usb_owner = false;
    // The lease holder with the core halted takes it: the old leaves cleared, the bank's own TLB flushed, nothing
    // else written; the bank stays enabled, its SMR and S2CR valid.
    let (sctlr, smr, s2cr, cbar) = (read(0x15044000), read(0x15000818), read(0x15000c18), read(0x15001010));
    hooks().lock().unwrap().events.clear();
    assert_eq!(usb.take_over(&next), Ok(1));
    assert_eq!(std::sync::Arc::strong_count(&m), 1, "pages let go");
    assert_eq!(usb_leaf(0x100000), 0);
    assert_eq!(usb_leaf(0x101000), 0);
    for e in trace() {
        if let Event::Write(p, _) = e {
            assert!((0x15044600..0x15044800).contains(&p) || !(0x15000000..0x15080000).contains(&p), "write {p:#x}");
        }
    }
    assert!(trace().iter().any(|e| matches!(e, Event::Write(p, _) if (0x15044600..0x15044700).contains(p))), "own ASID flushed");
    assert_eq!((read(0x15044000), read(0x15000818), read(0x15000c18), read(0x15001010)), (sctlr, smr, s2cr, cbar));
    assert!(CONSOLE.lock().unwrap().iter().any(|l| l.contains("Usb domain CB4 passes to a new holder; 1 mappings")));
    assert!(usb.held_by(&next) && !usb.held_by(&first));
    // The new holder maps again, twice over as restarts go.
    let again = std::sync::Arc::new(memory::Memory::new(1));
    usb.map(again.clone(), 0, 4096, 0x100000, dma::READ | dma::WRITE).unwrap();
    assert_ne!(usb_leaf(0x100000), 0);
    let third = process();
    next.dying.store(true, Ordering::Release);
    assert_eq!(usb.take_over(&third), Ok(1));
    assert_eq!(std::sync::Arc::strong_count(&again), 1);
    // The Apps/UFS domain beside it is untouched.
    let disk = std::sync::Arc::new(memory::Memory::new(1));
    ufs.map(disk.clone(), 0, 4096, 0x100000, dma::READ).unwrap();
    drop(usb);
    drop(ufs);
    drop((m, again, disk));
}
#[test]
fn a_usb_bank_that_faulted_is_never_passed_on() {
    let _guard = setup();
    smmu::register_ufs(scope()).unwrap();
    smmu::register_usb().unwrap();
    usb_powered_and_halted();
    let ufs = open().unwrap();
    let usb = open_usb().unwrap();
    let first = process();
    usb.hold(&first);
    let m = std::sync::Arc::new(memory::Memory::new(1));
    usb.map(m.clone(), 0, 4096, 0x100000, dma::READ | dma::WRITE).unwrap();
    first.dying.store(true, Ordering::Release);
    write(0x15044058, 2);
    hooks().lock().unwrap().events.clear();
    assert!(usb.take_over(&process()).is_err());
    assert!(trace().iter().all(|e| !matches!(e, Event::Write(..))), "nothing written");
    assert_eq!(std::sync::Arc::strong_count(&m), 2, "pinned until reboot");
    drop(usb);
    drop(ufs);
    drop(m);
    smmu::test_reset();
    ram().lock().unwrap().clear();
}
#[test]
fn a_gone_usb_holders_domain_is_released_once_the_kernel_halts_the_core() {
    // dwc3d crashed: no threads left. The kernel stops the core itself and releases the domain on that last close.
    let _guard = setup();
    smmu::register_ufs(scope()).unwrap();
    smmu::register_usb().unwrap();
    usb_powered_and_halted();
    let ufs = open().unwrap();
    let usb = open_usb().unwrap();
    let first = process();
    usb.hold(&first);
    let m = std::sync::Arc::new(memory::Memory::new(2));
    usb.map(m.clone(), 0, 8192, 0x100000, dma::READ | dma::WRITE).unwrap();
    // Someone else's death changes nothing.
    usb.holder_gone(&process());
    assert_eq!(std::sync::Arc::strong_count(&m), 2);
    // A core that never reports halted: nothing cleared, the pages stay, the next holder retries.
    write(0x0a60c704, 1 << 31 | 1 << 19);
    write(0x0a60c70c, 0);
    first.dying.store(true, Ordering::Release);
    usb.holder_gone(&first);
    assert!(CONSOLE.lock().unwrap().iter().any(|l| l.contains("Usb core did not halt in 100 ms")));
    assert!(CONSOLE.lock().unwrap().iter().any(|l| l.contains("Usb domain kept with its memory")));
    assert_eq!(std::sync::Arc::strong_count(&m), 2);
    assert_ne!(usb_leaf(0x100000), 0);
    assert_eq!(read(0x0a60c704) & (1 << 31), 0, "Run/Stop cleared");
    // Halted: released on the holder's last close, with the core's events off and its event buffer pointed away.
    write(0x0a60c70c, 1 << 22);
    hooks().lock().unwrap().events.clear();
    usb.holder_gone(&first);
    assert!(CONSOLE.lock().unwrap().iter().any(|l| l.contains("Usb domain CB4 released: its holder has gone")));
    assert_eq!(std::sync::Arc::strong_count(&m), 1, "pages let go");
    assert_eq!(usb_leaf(0x100000), 0);
    let writes: Vec<(u64, u64)> = trace().iter().filter_map(|e| if let Event::Write(p, v) = e { Some((*p, *v)) } else { None }).collect();
    for (at, value) in [(0x0a60c708, 0), (0x0a60c400, 0), (0x0a60c404, 0), (0x0a60c408, 1 << 31)] {
        assert!(writes.contains(&(at, value)), "{at:#x}");
    }
    for (p, _) in &writes {
        assert!((0x0a600000..0x0a610000).contains(p) || (0x15044600..0x15044800).contains(p), "write {p:#x}");
    }
    assert!(!usb.held_by(&first));
    // The next lease holder takes it with nothing left to clear.
    let next = process();
    assert_eq!(usb.take_over(&next), Ok(0));
    assert!(usb.held_by(&next));
    drop(usb);
    drop(ufs);
}
#[test]
fn a_gone_ufs_holders_domain_is_released_once_its_lists_stop() {
    let _guard = setup();
    let d = open().unwrap();
    let first = process();
    d.hold(&first);
    let m = std::sync::Arc::new(memory::Memory::new(1));
    d.map(m.clone(), 0, 4096, 0x100000, dma::READ | dma::WRITE).unwrap();
    first.dying.store(true, Ordering::Release);
    write(0x1d84058, 1);
    hooks().lock().unwrap().events.clear();
    d.holder_gone(&first);
    assert!(trace().iter().all(|e| !matches!(e, Event::Write(..))), "nothing written while a doorbell rings");
    assert_eq!(std::sync::Arc::strong_count(&m), 2);
    write(0x1d84058, 0);
    d.holder_gone(&first);
    assert_eq!(std::sync::Arc::strong_count(&m), 1);
    assert_eq!(leaf(0x100000), 0);
    assert!(CONSOLE.lock().unwrap().iter().any(|l| l.contains("Ufs domain CB3 released")));
    assert_eq!(d.take_over(&process()), Ok(0));
    drop(d);
}
