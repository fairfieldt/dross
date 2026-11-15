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
    deny_usb_owner: bool,
    fault_on_write: Option<u64>,
}
static HOOKS: OnceLock<Mutex<Hooks>> = OnceLock::new();
fn hooks() -> &'static Mutex<Hooks> {
    HOOKS.get_or_init(|| Mutex::new(Hooks::default()))
}
mod process {
    pub struct Process;
}
mod sched {
    pub fn try_current_process() -> Option<std::sync::Arc<crate::process::Process>> {
        Some(std::sync::Arc::new(crate::process::Process))
    }
}
// Explicit host boundary models: no claim of actual physical WDT/power proof.
mod board {
    pub mod qcom_power {
        pub fn require_ufs_owner(_: &std::sync::Arc<crate::process::Process>) -> Result<(), dross_abi::Error> {
            if crate::hooks().lock().unwrap().deny_owner { Err(dross_abi::Error::AccessDenied) } else { Ok(()) }
        }
        pub fn require_usb_owner(_: &std::sync::Arc<crate::process::Process>) -> Result<(), dross_abi::Error> {
            if crate::hooks().lock().unwrap().deny_usb_owner { Err(dross_abi::Error::AccessDenied) } else { Ok(()) }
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
        drop(h);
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
fn apps_inventory_is_two_read_only_public_snapshots_with_a_use_summary() {
    let _guard = setup();
    assert_eq!(smmu::apps_inventory_report(|| {}), Err(Error::NotSupported));
    let d = open().unwrap();
    hooks().lock().unwrap().events.clear();
    CONSOLE.lock().unwrap().clear();
    let mut pauses = 0;
    assert_eq!(smmu::apps_inventory_report(|| pauses += 1), Ok(true));
    let events = hooks().lock().unwrap().events.clone();
    let mut reads = 0;
    for e in &events {
        match e {
            Event::Read(p) if *p >= 0x15000000 => {
                reads += 1;
                let offset = p - 0x15000000;
                // Global words, SMR/S2CR, CBAR/CBA2R and SCTLR only: never a
                // context TTBR, CONTEXTIDR or fault register.
                assert!(
                    [0, 0x20, 0x24, 0x28].contains(&offset)
                        || (0x800..0x800 + 76 * 4).contains(&offset)
                        || (0xc00..0xc00 + 76 * 4).contains(&offset)
                        || (0x1000..0x1000 + 45 * 4).contains(&offset)
                        || (0x1800..0x1800 + 45 * 4).contains(&offset)
                        || (offset >= 0x40000 && offset % 4096 == 0 && offset < 0x40000 + 45 * 4096),
                    "read {offset:#x}"
                );
            }
            // The GCC branch power check precedes any SMMU access.
            Event::Read(_) => {}
            other => panic!("not read-only: {other:?}"),
        }
    }
    // Two complete snapshots: 4 + 2x76 + 3x45 words each.
    assert_eq!(reads, 2 * (4 + 2 * 76 + 3 * 45));
    let console = CONSOLE.lock().unwrap().clone();
    assert_eq!(console[0], "ns: inventory stable=true");
    assert!(console.iter().all(|l| l.starts_with("ns: ")), "{console:?}");
    let tail = &console[console.len() - 3..];
    assert_eq!(tail[0], "ns: vmid:banks/enabled 03:1/0 00:44/1");
    assert_eq!(tail[1], "ns: enabled banks 3");
    assert_eq!(tail[2], "ns: referenced banks 0 1 2 3");
    assert_eq!(console[1], "ns: page 1; S=SMR/S2CR B=CBAR/CBA2R/SCTLR");
    assert!(console.contains(&"ns: B03-03 0001f300 00000001 000000e7".to_string()));
    assert_eq!(pauses, 0, "this small namespace fits one 25-row page");
    drop(d);
}
#[test]
fn wlan_bank_gets_a_free_bank_unused_vmid_and_its_smr_last() {
    let _guard = setup();
    // Metadata needs the Apps/UFS group; configuration needs it installed.
    assert_eq!(smmu::register_wlan().err(), Some(Error::NotSupported));
    smmu::register_ufs(scope()).unwrap();
    smmu::register_wlan().unwrap();
    assert!(matches!(smmu::Domain::new_wlan(), Err(Error::Busy)));
    let ufs = open().unwrap();
    hooks().lock().unwrap().events.clear();
    let wlan = smmu::Domain::new_wlan().unwrap();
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
    smmu::register_wlan().unwrap();
    let ufs = open().unwrap();
    hooks().lock().unwrap().force_write = Some((0x15044000, 0xe7));
    hooks().lock().unwrap().events.clear();
    let wlan = smmu::Domain::new_wlan().unwrap();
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
    smmu::register_wlan().unwrap();
    let ufs = open().unwrap();
    // A valid SMR already matching 0x40/1 refuses before any write.
    write(0x15000818, (1 << 31) | 0x41);
    hooks().lock().unwrap().events.clear();
    assert!(smmu::Domain::new_wlan().is_err());
    assert!(trace().iter().all(|e| !matches!(e, Event::Write(..))));
    write(0x15000818, 0);
    // No free bank: every bank 4..44 carries a CBAR.
    for b in 4..45u64 {
        write(0x15001000 + b * 4, 0x10000 | b as u32);
    }
    hooks().lock().unwrap().events.clear();
    assert!(smmu::Domain::new_wlan().is_err());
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

fn writes_of(events: &[Event]) -> Vec<(u64, u64)> {
    events.iter().filter_map(|e| if let Event::Write(p, v) = e { Some((*p, *v)) } else { None }).collect()
}
fn console_has(text: &str) -> bool {
    CONSOLE.lock().unwrap().iter().any(|l| l.contains(text))
}
#[test]
fn usb_bank_of_a_stopped_owner_is_released_and_taken_over_by_the_next() {
    let _guard = setup();
    smmu::register_ufs(scope()).unwrap();
    smmu::register_usb().unwrap();
    usb_powered_and_halted();
    let ufs = open().unwrap();
    let pages_with_ufs = ram().lock().unwrap().len();
    let usb = open_usb().unwrap();
    let m = std::sync::Arc::new(memory::Memory::new(2));
    usb.map(m.clone(), 0, 8192, 0x100000, dma::READ | dma::WRITE).unwrap();
    drop(m);
    write(0x0a60c704, 1 << 31 | 0x5 << 5 | 1 << 19);
    hooks().lock().unwrap().events.clear();
    // The owner leaves (its last handle closes): the controller reads halted, as dwc3d's stop leaves it.
    drop(usb);
    assert!(console_has("smmu: Usb CB4 released"), "{:?}", CONSOLE.lock().unwrap());
    let events = trace();
    let writes = writes_of(&events);
    // The core stopped as the driver's own stop does, Run/Stop and the link request cleared, keep-connect kept.
    assert!(writes.contains(&(0x0a60c704, 1 << 19)));
    for (at, value) in [(0x0a60c708, 0), (0x0a60c400, 0), (0x0a60c404, 0), (0x0a60c408, 1 << 31)] {
        assert!(writes.contains(&(at, value)), "{at:#x}");
    }
    // The bank's own TLBIASID and SYNC; nothing global, no SMR/S2CR/CBAR, never SCTLR off.
    let tlbi = event_at(&events, Event::Write(0x15044610, 5));
    assert!(tlbi < event_at(&events, Event::Write(0x150447f0, 0)));
    for (p, _) in &writes {
        let o = p.wrapping_sub(0x15000000);
        assert!(*p >= 0x0a600000 && *p < 0x0a610000 || o == 0x44610 || o == 0x447f0, "write {p:#x}");
    }
    assert_eq!(read(0x15000818), 0x80000740, "SMR stays valid");
    assert_eq!(read(0x15044000) & 1, 1, "bank still translates");
    // The old owner's pages are unpinned, its tables freed but the zeroed root TTBR0 still names.
    assert_eq!(ram().lock().unwrap().len(), pages_with_ufs + 1);
    // A new lease holder takes the same bank: only TTBR0 and the bank's TLB are written.
    hooks().lock().unwrap().events.clear();
    let next = open_usb().unwrap();
    let writes = writes_of(&trace());
    assert_eq!(writes.len(), 3, "{writes:x?}");
    assert_eq!(writes[0].0, 0x15044020, "TTBR0");
    assert_eq!(writes[0].1 >> 48, 5, "ASID kept");
    assert_eq!(&writes[1..], &[(0x15044610, 5), (0x150447f0, 0)]);
    assert!(console_has("smmu: Usb CB4 SMR6 VMID1 taken over"));
    assert_eq!(ram().lock().unwrap().len(), pages_with_ufs + 1, "old root freed, new root in its place");
    let m = std::sync::Arc::new(memory::Memory::new(1));
    next.map(m.clone(), 0, 4096, 0x100000, dma::READ | dma::WRITE).unwrap();
    // Twice more, as restarts go.
    drop(next);
    drop(m);
    let again = open_usb().unwrap();
    drop(again);
    assert!(open_usb().is_ok());
    drop(ufs);
}
#[test]
fn usb_bank_of_a_crashed_owner_keeps_its_memory_until_the_core_halts() {
    let _guard = setup();
    smmu::register_ufs(scope()).unwrap();
    smmu::register_usb().unwrap();
    usb_powered_and_halted();
    let ufs = open().unwrap();
    let pages_with_ufs = ram().lock().unwrap().len();
    let usb = open_usb().unwrap();
    let m = std::sync::Arc::new(memory::Memory::new(2));
    usb.map(m.clone(), 0, 8192, 0x100000, dma::READ | dma::WRITE).unwrap();
    drop(m);
    // A crash with the core running: the kernel clears Run/Stop, but this core never reports halted.
    write(0x0a60c70c, 0);
    drop(usb);
    assert!(console_has("smmu: Usb core did not halt in 100 ms"));
    assert!(console_has("smmu: Usb CB4 kept with its memory"));
    // Nothing was unmapped or freed: the old owner's two pages and every table stay.
    assert!(ram().lock().unwrap().len() >= pages_with_ufs + 2 + 3);
    let leaf = ram().lock().unwrap().len();
    // The next owner is refused while the core still runs, and nothing of the bank is written.
    hooks().lock().unwrap().events.clear();
    assert_eq!(open_usb().err(), Some(Error::Busy));
    assert!(writes_of(&trace()).iter().all(|(p, _)| (0x0a600000..0x0a610000).contains(p)));
    assert_eq!(ram().lock().unwrap().len(), leaf);
    // Once it halts, the next owner's request releases the bank and takes it over.
    write(0x0a60c70c, 1 << 22);
    let next = open_usb().unwrap();
    assert!(console_has("taken over"));
    assert_eq!(ram().lock().unwrap().len(), pages_with_ufs + 1);
    drop(next);
    drop(ufs);
}
#[test]
fn usb_bank_that_faulted_or_changed_is_never_given_again() {
    for (name, break_it) in [
        ("fault", (|| write(0x15044058, 2)) as fn()),
        ("SMR rewritten", || write(0x15000818, 0x80000741)),
        ("CBAR changed", || write(0x15001010, 0x1f302)),
    ] {
        let _guard = setup();
        smmu::register_ufs(scope()).unwrap();
        smmu::register_usb().unwrap();
        usb_powered_and_halted();
        let ufs = open().unwrap();
        let usb = open_usb().unwrap();
        let m = std::sync::Arc::new(memory::Memory::new(1));
        usb.map(m.clone(), 0, 4096, 0x100000, dma::READ | dma::WRITE).unwrap();
        drop(m);
        break_it();
        let pages = ram().lock().unwrap().len();
        drop(usb);
        assert!(!console_has("released"), "{name}");
        assert_eq!(ram().lock().unwrap().len(), pages, "{name}: memory stays pinned");
        hooks().lock().unwrap().events.clear();
        assert!(open_usb().is_err(), "{name}");
        assert!(!writes_of(&trace()).iter().any(|(p, _)| (0x15000000..0x15080000).contains(p)), "{name}");
        drop(ufs);
        // Tables and pages stay with the group until reboot; the next test's setup models the reboot.
        smmu::test_reset();
        ram().lock().unwrap().clear();
    }
}
#[test]
fn usb_bank_is_not_taken_while_its_owner_lives_or_by_a_caller_without_the_lease() {
    let _guard = setup();
    smmu::register_ufs(scope()).unwrap();
    smmu::register_usb().unwrap();
    usb_powered_and_halted();
    let ufs = open().unwrap();
    let usb = open_usb().unwrap();
    assert_eq!(open_usb().err(), Some(Error::Busy), "the owner still holds it");
    drop(usb);
    hooks().lock().unwrap().deny_usb_owner = true;
    assert!(open_usb().is_err());
    hooks().lock().unwrap().deny_usb_owner = false;
    assert!(open_usb().is_ok(), "a refusal leaves the bank for the lease holder");
    drop(ufs);
}

// The Apps/UFS bank is released and adopted in place as USB's is (DRIVER-RESTART.md §3): its stop proof is read
// only (transfer and task lists stopped, both doorbells zero), and the kernel writes nothing to the UFS controller.
fn ufs_controller_written(events: &[Event]) -> bool {
    writes_of(events).iter().any(|(p, _)| (0x1d84000..0x1d87000).contains(p))
}
#[test]
fn ufs_bank_of_a_stopped_owner_is_released_and_taken_over_by_the_next() {
    let _guard = setup();
    smmu::register_ufs(scope()).unwrap();
    smmu::register_usb().unwrap();
    usb_powered_and_halted();
    let ufs = open().unwrap();
    let usb = open_usb().unwrap();
    let console_page = std::sync::Arc::new(memory::Memory::new(1));
    usb.map(console_page.clone(), 0, 4096, 0x100000, dma::READ | dma::WRITE).unwrap();
    let pages_before_ufs_maps = ram().lock().unwrap().len();
    let m = std::sync::Arc::new(memory::Memory::new(2));
    ufs.map(m.clone(), 0, 8192, 0x100000, dma::READ | dma::WRITE).unwrap();
    let (smr, s2cr, cbar) = (read(0x15000814), read(0x15000c14), read(0x1500100c));
    hooks().lock().unwrap().events.clear();
    // ufsd's stop leaves the lists stopped; its last handle closes.
    drop(ufs);
    assert!(console_has("smmu: Ufs CB3 released"), "{:?}", CONSOLE.lock().unwrap());
    let events = trace();
    assert!(!ufs_controller_written(&events), "the kernel writes nothing to the UFS controller");
    // Only the bank's own TLBIASID and SYNC: no SMR, S2CR, CBAR, SCTLR or global write.
    for (p, _) in writes_of(&events) {
        assert!(p == 0x15043610 || p == 0x150437f0, "write {p:#x}");
    }
    assert_eq!((read(0x15000814), read(0x15000c14), read(0x1500100c)), (smr, s2cr, cbar));
    assert_eq!(read(0x15043000) & 1, 1, "bank still translates");
    assert_eq!(std::sync::Arc::strong_count(&m), 1, "the old owner's pages unpinned");
    drop(m);
    // While it waits, the USB bank beside it keeps working.
    let more = std::sync::Arc::new(memory::Memory::new(1));
    usb.map(more.clone(), 0, 4096, 0x200000, dma::READ | dma::WRITE).unwrap();
    // The next UFS lease holder takes the same bank: no second namespace handoff, only TTBR0 and the bank's TLB.
    hooks().lock().unwrap().events.clear();
    let next = open().unwrap();
    let events = trace();
    assert!(!events.contains(&Event::GuardBorrow), "no second handoff");
    let writes = writes_of(&events);
    assert_eq!(writes.len(), 3, "{writes:x?}");
    assert_eq!(writes[0].0, 0x15043020, "TTBR0");
    assert_eq!(&writes[1..], &[(0x15043610, writes[0].1 >> 48), (0x150437f0, 0)]);
    assert!(console_has("smmu: Ufs CB3 SMR5 VMID0 taken over"));
    let m = std::sync::Arc::new(memory::Memory::new(1));
    next.map(m.clone(), 0, 4096, 0x100000, dma::READ | dma::WRITE).unwrap();
    assert_eq!(read(0x15000814), smr);
    // Twice more, as restarts go; the USB bank keeps working throughout.
    drop(next);
    drop(m);
    let again = open().unwrap();
    drop(again);
    let last = open().unwrap();
    let third = std::sync::Arc::new(memory::Memory::new(1));
    usb.map(third.clone(), 0, 4096, 0x300000, dma::READ | dma::WRITE).unwrap();
    assert!(ram().lock().unwrap().len() >= pages_before_ufs_maps);
    drop(last);
    drop(usb);
    drop((console_page, more, third));
}
#[test]
fn ufs_bank_of_an_owner_with_running_lists_keeps_its_memory_until_they_stop() {
    for (name, register) in [("transfer list", 0x1d84060), ("task list", 0x1d84080), ("transfer doorbell", 0x1d84058), ("task doorbell", 0x1d84078)] {
        let _guard = setup();
        smmu::register_ufs(scope()).unwrap();
        smmu::register_usb().unwrap();
        usb_powered_and_halted();
        let ufs = open().unwrap();
        let usb = open_usb().unwrap();
        let m = std::sync::Arc::new(memory::Memory::new(2));
        ufs.map(m.clone(), 0, 8192, 0x100000, dma::READ | dma::WRITE).unwrap();
        // A crash with a command in flight.
        write(register, 1);
        hooks().lock().unwrap().events.clear();
        drop(ufs);
        assert!(console_has("smmu: Ufs lists or doorbells still running"), "{name}");
        assert!(console_has("smmu: Ufs CB3 kept with its memory"), "{name}");
        assert!(writes_of(&trace()).is_empty(), "{name}: nothing written anywhere");
        assert_eq!(std::sync::Arc::strong_count(&m), 2, "{name}: the old owner's pages stay pinned");
        // The next owner is refused, writing nothing; the USB bank beside it is unaffected.
        hooks().lock().unwrap().events.clear();
        assert_eq!(open().err(), Some(Error::Busy), "{name}");
        assert!(writes_of(&trace()).is_empty(), "{name}");
        let page = std::sync::Arc::new(memory::Memory::new(1));
        usb.map(page.clone(), 0, 4096, 0x100000, dma::READ | dma::WRITE).unwrap();
        // Once the controller stops, the next owner's request releases the bank and takes it over.
        write(register, 0);
        let next = open().unwrap();
        assert!(console_has("taken over"), "{name}");
        assert_eq!(std::sync::Arc::strong_count(&m), 1, "{name}");
        drop(next);
        drop(usb);
        drop((m, page));
    }
}
#[test]
fn ufs_bank_is_not_taken_while_its_owner_lives_or_without_the_lease() {
    let _guard = setup();
    let ufs = open().unwrap();
    assert_eq!(smmu::Domain::new_platform(0).err(), Some(Error::Busy), "the owner still holds it");
    drop(ufs);
    hooks().lock().unwrap().deny_owner = true;
    hooks().lock().unwrap().events.clear();
    assert!(smmu::Domain::new_platform(0).is_err());
    assert!(writes_of(&trace()).is_empty());
    hooks().lock().unwrap().deny_owner = false;
    drop(smmu::Domain::new_platform(0).unwrap());
}
#[test]
fn ufs_bank_that_faulted_or_changed_is_never_given_again() {
    for (name, break_it) in [
        ("fault", (|| write(0x15043058, 2)) as fn()),
        ("SMR rewritten", || write(0x15000814, 0x800f0101)),
        ("CBAR changed", || write(0x1500100c, 0x1f301)),
    ] {
        let _guard = setup();
        let ufs = open().unwrap();
        let m = std::sync::Arc::new(memory::Memory::new(1));
        ufs.map(m.clone(), 0, 4096, 0x100000, dma::READ | dma::WRITE).unwrap();
        break_it();
        drop(ufs);
        assert!(!console_has("released"), "{name}");
        assert_eq!(std::sync::Arc::strong_count(&m), 2, "{name}: memory stays pinned");
        hooks().lock().unwrap().events.clear();
        assert!(smmu::Domain::new_platform(0).is_err(), "{name}");
        assert!(!writes_of(&trace()).iter().any(|(p, _)| (0x15000000..0x15080000).contains(p)), "{name}");
        drop(m);
        smmu::test_reset();
        ram().lock().unwrap().clear();
    }
}
