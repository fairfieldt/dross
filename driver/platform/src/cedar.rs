//! Cedar/Evergreen read-only display state. Offsets are bytes, unlike SI's
//! dword offsets. Definitions: Linux radeon/{evergreend.h,evergreen_reg.h}.
//! Does not initialize memory, clocks, outputs, or GPU engines.
pub const ID: u32 = 0x68f9_1002;
pub const REGISTER_BYTES: u64 = 128 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Display {
    pub control: u32,
    pub graphics_enable: u32,
    pub format: u32,
    pub surface: u64,
    pub pitch: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub vram_mib: u32,
    pub framebuffer_location: u32,
    pub displays: [Display; 2],
}
/// Caller must have checked PCI identity and mapped Cedar's register BAR.
pub fn snapshot(mut read: impl FnMut(u32) -> u32) -> Snapshot {
    Snapshot {
        vram_mib: read(0x5428),
        framebuffer_location: read(0x2024),
        displays: core::array::from_fn(|i| {
            let offset = i as u32 * 0xc00;
            Display {
                control: read(0x6e70 + offset),
                graphics_enable: read(0x6800 + offset),
                format: read(0x6804 + offset),
                surface: ((read(0x681c + offset) as u64) << 32) | (read(0x6810 + offset) as u64 & !0xff),
                pitch: read(0x6818 + offset),
            }
        }),
    }
}
