//! The handover from the UEFI loader (`boot`) to the kernel: one `BootInfo` in memory the kernel owns, its
//! address in `rdi` at the kernel's entry point.
//!
//! When the kernel starts, the loader's page tables are live: all physical memory below `phys_limit` is mapped
//! write-back at `DIRECT_MAP` and at its identity address (the identity half is only for the AP trampoline and
//! goes away once the APs are up), and the kernel image is at its link address. Every address in `BootInfo` is
//! physical unless the field says otherwise.
#![no_std]

pub mod fu740;
pub mod apple_pmgr;
pub mod direct_map;
pub mod fdt_nop;
pub mod fdt_seed;
pub mod splash;
mod region_map;
pub use region_map::{RegionMap, RegionMapError};

/// Where the direct map of physical memory starts (PML4 slot 256).
pub const DIRECT_MAP: u64 = dross_abi::layout::DIRECT_MAP;

pub const MAGIC: u64 = u64::from_le_bytes(*b"DROSSBI2");

/// Legacy loader type, still recognized when decoding old handovers. New loaders allocate LoaderData and
/// mark their recorded allocation ranges as RegionKind::Kernel after leaving firmware.
pub const EFI_KERNEL_TYPE: u32 = 0x8000_0001;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionKind {
    /// Free for the kernel: conventional memory and what boot services and the loader used.
    Usable = 0,
    /// The kernel image, its boot stack, the page tables, this `BootInfo`, the AP trampoline page.
    Kernel = 1,
    /// ACPI tables (reclaimable once parsed, but kept: drivers read VFCT and the DSDT later).
    AcpiTables = 2,
    AcpiNvs = 3,
    /// UEFI runtime services code and data, MMIO, reserved, unusable: never touched.
    Reserved = 4,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub start: u64,
    pub pages: u64,
    pub kind: RegionKind,
    /// The UEFI memory type, for the log.
    pub efi_type: u32,
}

impl Region {
    pub const fn end(&self) -> u64 {
        self.start + self.pages * 4096
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Rgb = 0,
    Bgr = 1,
    /// Little-endian x2r10g10b10, as supplied by m1n1 on Apple Silicon.
    Bgr10 = 2,
}

impl PixelFormat {
    /// Encode 8-bit RGB components for the physical scanout surface.
    pub const fn pixel(self, red: u8, green: u8, blue: u8) -> u32 {
        let (r, g, b) = (red as u32, green as u32, blue as u32);
        match self {
            Self::Rgb => b << 16 | g << 8 | r,
            Self::Bgr => r << 16 | g << 8 | b,
            Self::Bgr10 => ((r << 2 | r >> 6) << 20) | ((g << 2 | g >> 6) << 10) | (b << 2 | b >> 6),
        }
    }
}

#[cfg(test)]
mod pixel_tests {
    use super::PixelFormat;

    #[test]
    fn eight_bit_channel_order_is_preserved() {
        assert_eq!(PixelFormat::Rgb.pixel(0x12, 0x34, 0x56), 0x0056_3412);
        assert_eq!(PixelFormat::Bgr.pixel(0x12, 0x34, 0x56), 0x0012_3456);
    }

    #[test]
    fn ten_bit_channels_fill_their_fields_without_setting_padding() {
        assert_eq!(PixelFormat::Bgr10.pixel(255, 0, 0), 0x3ff0_0000);
        assert_eq!(PixelFormat::Bgr10.pixel(0, 255, 0), 0x000f_fc00);
        assert_eq!(PixelFormat::Bgr10.pixel(0, 0, 255), 0x0000_03ff);
        assert_eq!(PixelFormat::Bgr10.pixel(255, 255, 255), 0x3fff_ffff);
        assert_eq!(PixelFormat::Bgr10.pixel(0, 0, 0), 0);
        assert_eq!(PixelFormat::Bgr10.pixel(128, 0, 0), 0x2020_0000);
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Framebuffer {
    /// 0 when the firmware gave no linear framebuffer.
    pub base: u64,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    /// Pixels per scan line.
    pub stride: u32,
    pub format: PixelFormat,
}

impl Framebuffer {
    /// Paint a bounded boot checkpoint without firmware, allocation or a console.
    /// Stages 1/2/3/4 are green/blue/magenta/yellow at the panel's lower right.
    ///
    /// # Safety
    /// `base + map_offset` must map this framebuffer, with exclusive write access.
    pub unsafe fn trace_marker(&self, map_offset: u64, stage: u32) {
        if self.base == 0 || self.width < 128 || self.height < 128 || !(1..=4).contains(&stage) {
            return;
        }
        let colors = [(0, 128, 0), (0, 0, 128), (128, 0, 128), (128, 128, 0)];
        let (red, green, blue) = colors[stage as usize - 1];
        let color = self.format.pixel(red, green, blue);
        for y in (self.height - stage * 32)..(self.height - (stage - 1) * 32) {
            for x in self.width - 128..self.width {
                let pixel = (y as u64 * self.stride as u64 + x as u64) * 4;
                if pixel + 4 > self.size { return; }
                // SAFETY: the caller owns the mapped framebuffer and the offset is in bounds.
                unsafe { ((self.base + map_offset + pixel) as *mut u32).write_volatile(color); }
            }
        }
    }
}

pub const MAX_REGIONS: usize = 512;
/// These must fit in init's bootstrap message (`MSG_HANDLES`, 64), along with the kernel's five resources and the
/// display. `init` and `rootfs.tar` aren't sent, so 64 - 6 + 2.
pub const MAX_MODULES: usize = 60;

/// A file from the boot volume's `\modules` directory, loaded for the kernel (user programs).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Module {
    /// UTF-8, NUL-padded.
    pub name: [u8; 32],
    pub phys: u64,
    pub size: u64,
}

impl Module {
    pub fn name(&self) -> &str {
        let n = self.name.iter().position(|&b| b == 0).unwrap_or(32);
        core::str::from_utf8(&self.name[..n]).unwrap_or("?")
    }
}

#[repr(C)]
pub struct BootInfo {
    pub magic: u64,
    /// The ACPI 2.0+ RSDP, 0 if the firmware has none.
    pub rsdp: u64,
    pub framebuffer: Framebuffer,
    /// Physical memory below this is in the direct map.
    pub phys_limit: u64,
    pub kernel_phys: u64,
    pub kernel_pages: u64,
    /// One 4 KiB page below 1 MiB for the AP startup trampoline.
    pub trampoline: u64,
    /// The PML4 the kernel starts on.
    pub pml4: u64,
    /// TSC when the loader jumped to the kernel.
    pub tsc_at_entry: u64,
    pub module_count: u64,
    pub modules: [Module; MAX_MODULES],
    pub region_count: u64,
    pub regions: [Region; MAX_REGIONS],
}

impl BootInfo {
    pub fn regions(&self) -> &[Region] {
        &self.regions[..self.region_count as usize]
    }

    pub fn modules(&self) -> &[Module] {
        &self.modules[..self.module_count as usize]
    }
}

/// Maps a UEFI memory type to what the kernel may do with it.
pub const fn classify(efi_type: u32) -> RegionKind {
    match efi_type {
        // LoaderCode, LoaderData, BootServicesCode, BootServicesData, ConventionalMemory.
        1..=4 | 7 => RegionKind::Usable,
        9 => RegionKind::AcpiTables,
        10 => RegionKind::AcpiNvs,
        EFI_KERNEL_TYPE => RegionKind::Kernel,
        _ => RegionKind::Reserved,
    }
}

/// Architecture-neutral physical-memory handoff, independent of EFI registers,
/// page-table roots, CPU startup and firmware description format.
#[derive(Clone, Copy)]
pub struct MemoryMap<'a> {
    pub entries: &'a [Region],
    pub phys_limit: u64,
}
impl MemoryMap<'_> { pub fn regions(&self)->&[Region] {self.entries} }
impl BootInfo {
    pub fn memory_map(&self)->MemoryMap<'_> {MemoryMap {entries:self.regions(),phys_limit:self.phys_limit}}
}
