//! Opt-in boot diagnostics on the test volume, flushed before leaving firmware.
use alloc::string::String;
use core::fmt::{Arguments, Write};
use uefi::{boot, cstr16};

/// A test-only runtime-service checkpoint survives a watchdog reset even when
/// the framebuffer cannot show which side of ExitBootServices was reached.
pub fn stage(value: u8) -> uefi::Result {
    use uefi::runtime::{VariableAttributes as A, VariableVendor};
    uefi::runtime::set_variable(cstr16!("DrossBootTrace"),
        &VariableVendor(uefi::guid!("14be9f1c-227c-4464-bb34-b563545be911")),
        A::NON_VOLATILE | A::BOOTSERVICE_ACCESS | A::RUNTIME_ACCESS,
        &[b'D', b'R', b'O', b'S', value, 0, 0, 0])
}

/// Inspect the firmware's current four-level mapping without assuming that a
/// device BAR is identity mapped merely because GOP reports its physical base.
pub fn mapping(address: u64) -> Option<(u64, u64)> {
    let root: u64;
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) root); }
    let mut table = root & 0x000f_ffff_ffff_f000;
    for shift in [39, 30, 21, 12] {
        let index = (address >> shift) & 511;
        // Firmware's own page-table pages are RAM accessible in its current map.
        let entry = unsafe { ((table + index * 8) as *const u64).read_volatile() };
        if entry & 1 == 0 { return None; }
        if shift == 12 || (shift != 39 && entry & 128 != 0) {
            let mask = (1u64 << shift) - 1;
            return Some(((entry & 0x000f_ffff_ffff_f000 & !mask) | (address & mask), entry));
        }
        table = entry & 0x000f_ffff_ffff_f000;
    }
    None
}

pub struct Trace {
    enabled: bool,
    text: String,
}

impl Trace {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            text: String::new(),
        }
    }
    pub fn note(&mut self, args: Arguments<'_>) {
        if !self.enabled {
            return;
        }
        writeln!(self.text, "{args}").unwrap();
        // Open/flush/close each checkpoint. No firmware handles survive ExitBootServices.
        let volume = boot::get_image_file_system(boot::image_handle()).expect("trace boot volume");
        let mut fs = uefi::fs::FileSystem::new(volume);
        fs.write(cstr16!("\\DROSS-BOOT.LOG"), self.text.as_bytes())
            .expect("flush boot trace");
    }
}
