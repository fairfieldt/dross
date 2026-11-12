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
static SMMU_MAPS: AtomicUsize = AtomicUsize::new(0);
static TICKS: AtomicU64 = AtomicU64::new(0);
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
macro_rules! println {($($t:tt)*)=>{std::println!($($t)*)};}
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
    bus().lock().unwrap().clear();
    assert!(ram().lock().unwrap().is_empty());
    mem::map_mmio(0x15000000, 0x80000);
    // Canonical 4KiB SMMUv2 page geometry, stage1+SMRs, 48-bit output.
    write(0x15000020, (1 << 30) | (1 << 27) | (15 << 9) | 128);
    write(0x15000024, (5 << 28) | 64);
    write(0x15000028, (1 << 12) | (5 << 4) | 5);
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
    let cb = mem::map_mmio(0x15040000, 4096);
    let root = unsafe { ((cb + 0x20) as *const u64).read_volatile() } & 0x0000fffffffff000;
    let l2 = unsafe { ((root + ((iova >> 30) & 511) * 8) as *const u64).read_volatile() } & 0x0000fffffffff000;
    let l3 = unsafe { ((l2 + ((iova >> 21) & 511) * 8) as *const u64).read_volatile() } & 0x0000fffffffff000;
    let leaf = unsafe { ((l3 + ((iova >> 12) & 511) * 8) as *const u64).read_volatile() };
    assert_eq!(leaf & 0x0000fffffffff000, m.page_phys(0));
    assert_ne!(leaf & (1 << 7), 0);
    // All DMA leaves use MAIR0 normal-NC (0x44), matching owned NC CPU
    // control-page mappings; no WB transaction attributes may be invented.
    assert_eq!(read(0x15040038), 0x44);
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
    assert_ne!(read(0x15000800) & (1 << 31), 0);
    assert_ne!(read(0x15040000) & 1, 0);
}
#[test]
fn tlb_timeout_quarantines_tables_and_cannot_reclaim_group() {
    let _guard = setup();
    write(0x150407f4, 1);
    assert!(matches!(open(), Err(Error::TimedOut)));
    assert!(!ram().lock().unwrap().is_empty());
    assert!(matches!(open(), Err(Error::Busy)));
}
#[test]
fn context_fault_pins_dma_and_never_mutates_global_controls() {
    let _guard = setup();
    let d = open().unwrap();
    let m = std::sync::Arc::new(memory::Memory::new(1));
    d.map(m.clone(), 0, 4096, 0x60010000, dma::READ | dma::WRITE).unwrap();
    write(0x15040058, 2);
    assert!(smmu::handle_fault(128));
    assert_eq!(d.unmap(0x60010000, 4096), Err(Error::AccessDenied));
    drop(d);
    assert_eq!(std::sync::Arc::strong_count(&m), 2);
    assert_eq!(read(0x15000000), 0);
    assert_eq!(read(0x15000010), 0);
}

#[test]
fn foreign_translation_tags_are_refused_without_touching_context_registers() {
    let _guard = setup();
    // Nonoverlapping SID still cannot safely share unknown ASID/VMID tags.
    let firmware = (1 << 31) | 0x880;
    write(0x15000800, firmware);
    write(0x15000c00, 63);
    assert!(matches!(open(), Err(Error::Busy)));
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
    assert_eq!(read(0x5040c00), 0); // GPU preserves incoming transaction privilege.
    let gmu_id = smmu::register_adreno(5, 397).unwrap();
    let gmu = smmu::Domain::new_platform(gmu_id & !(1 << 63)).unwrap();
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
fn captured_apps_foreign_display_inventory_keeps_all_smmu_words_and_dma_untouched() {
    let _guard = setup();
    for (at,value) in [(0x15000020,0x4c017e4c),(0x15000024,0x5000002d),
        (0x15000028,0x5555),(0x15000000,0x002b0406),(0x15000800,0x80000880),
        (0x15000c00,0),(0x15001000,0x10003),(0x15001800,1),(0x15040000,1)] {
        write(at,value);
    }
    let before = bus().lock().unwrap().get(&0x15000000).unwrap().data.clone();
    assert!(matches!(open(),Err(Error::Busy)));
    assert_eq!(bus().lock().unwrap().get(&0x15000000).unwrap().data,before);
    assert!(ram().lock().unwrap().is_empty());
}
