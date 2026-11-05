//! Optional bounded hardware recovery for test boots, including hangs after ExitBootServices.
//! A `watchdog.seconds` module opts in; absence leaves the hardware untouched.

use acpi::wdat::{
    GET_COUNTDOWN, GET_RUNNING, RESET, SET_COUNTDOWN, SET_REBOOT, SET_RUNNING, SET_STOPPED, Wdat,
};
use acpi::{Gas, Header, Rsdp, Sdt};
use bootinfo::Module;

unsafe fn table(phys: u64) -> Option<Sdt<'static>> {
    if phys == 0 {
        return None;
    }
    // SAFETY: firmware's identity-mapped ACPI tables remain allocated before ExitBootServices.
    let h = Header::parse(unsafe { core::slice::from_raw_parts(phys as *const u8, Header::LEN) })
        .ok()?;
    if h.length < Header::LEN as u32 || h.length > 1024 * 1024 {
        return None;
    }
    Sdt::parse(unsafe { core::slice::from_raw_parts(phys as *const u8, h.length as usize) }).ok()
}

pub struct Watchdog {
    table: Wdat<'static>,
    count: u32,
    efch_mmio: bool,
}

pub fn prepare(rsdp: u64, modules: &[Module]) -> Option<Watchdog> {
    let m = modules.iter().find(|m| m.name() == "watchdog.seconds")?;
    assert!(m.size <= 16, "watchdog.seconds is too long");
    // SAFETY: modules were just placed in loader-owned pages.
    let bytes = unsafe { core::slice::from_raw_parts(m.phys as *const u8, m.size as usize) };
    let seconds: u32 = core::str::from_utf8(bytes)
        .expect("watchdog.seconds must be text")
        .trim()
        .parse()
        .expect("invalid watchdog.seconds");
    assert!(
        seconds > 0 && rsdp != 0,
        "watchdog requires a timeout and ACPI"
    );
    let r = Rsdp::parse(unsafe { core::slice::from_raw_parts(rsdp as *const u8, Rsdp::LEN_V2) })
        .expect("watchdog: bad RSDP");
    let root = unsafe { table(if r.xsdt != 0 { r.xsdt } else { r.rsdt as u64 }) }
        .expect("watchdog: bad ACPI root");
    let t = acpi::root_entries(&root)
        .filter_map(|p| unsafe { table(p) })
        .find(|t| t.header.signature == *b"WDAT")
        .expect("watchdog: no WDAT");
    let w = Wdat::parse(t.bytes).expect("watchdog: bad WDAT");
    let count = w
        .validate_arm(seconds)
        .expect("watchdog: unsupported instructions or timeout");
    for action in [GET_RUNNING, GET_COUNTDOWN] {
        for i in w.instructions(action) {
            i.validate_access()
                .expect("watchdog: unsupported status access");
            assert!(
                i.opcode & 0x7f <= 1,
                "watchdog: status action is not a read"
            );
        }
    }
    log::info!(
        "watchdog: WDAT recovery timeout {} ms",
        count as u64 * w.period_ms as u64
    );
    // Linux sp5100_tco enables decode and one-second resolution separately
    // from the WDAT register actions on AMD Zen embedded FCH (SMBus rev 51+).
    let efch_registers = w.period_ms == 1000
        && w.instructions(SET_COUNTDOWN)
            .any(|i| i.register.space == Gas::MEMORY && i.register.address == 0xfeb0_0004)
        && w.instructions(SET_RUNNING)
            .any(|i| i.register.space == Gas::MEMORY && i.register.address == 0xfeb0_0000);
    let efch_mmio = efch_registers
        && acpi::root_entries(&root)
            .filter_map(|p| unsafe { table(p) })
            .find(|t| t.header.signature == *b"MCFG")
            .and_then(|t| {
                acpi::mcfg::ranges(&t)
                    .ok()?
                    .find(|r| r.segment == 0)?
                    .function(0, 20, 0)
            })
            .is_some_and(|cfg| unsafe {
                (cfg as *const u32).read_volatile() == 0x790b_1022
                    && ((cfg + 8) as *const u8).read_volatile() >= 0x51
            });
    log::info!("watchdog: AMD EFCH MMIO setup {efch_mmio}");
    Some(Watchdog {
        table: w,
        count,
        efch_mmio,
    })
}

impl Watchdog {
    fn register(&self, mut g: Gas) -> Gas {
        if self.efch_mmio
            && g.space == Gas::MEMORY
            && (0xfeb0_0000..0xfeb0_0008).contains(&g.address)
        {
            // SteamOS uses the enabled ACPI MMIO alias for this controller.
            // Its WDAT legacy view can keep stale values even after writes.
            let isa = unsafe { (0xfed8_0304 as *const u8).read_volatile() };
            if isa & 2 != 0 {
                g.address = 0xfed8_0b00 + (g.address - 0xfeb0_0000);
            }
        }
        g
    }

    /// Does not allocate or call firmware: also valid immediately after ExitBootServices while identity mapped.
    pub fn arm(&self, inspect: impl FnOnce(u32, [u32; 5])) {
        if self.efch_mmio {
            // Architectural EFCH ACPI PM window, as in Linux sp5100_tco.c.
            // Bit 7 enables both watchdog decode and the timer's operation.
            unsafe {
                let decode = 0xfed8_0300 as *mut u8;
                let config = decode.add(3);
                decode.write_volatile(decode.read_volatile() | 0x80);
                config.write_volatile(config.read_volatile() & !0x0c | 3);
                core::arch::asm!("mfence", options(nostack));
                assert!(
                    decode.read_volatile() & 0x80 != 0,
                    "EFCH watchdog decode unavailable"
                );
                assert_eq!(
                    config.read_volatile() & 15,
                    3,
                    "EFCH watchdog clock disabled"
                );
            }
        }
        let mut counts = [0; 5];
        // Linux's sp5100_tco start sets START first, then TRIGGER in a distinct
        // write. A reset while stopped cannot replace that post-start trigger.
        for (index, action) in [SET_STOPPED, SET_REBOOT, SET_COUNTDOWN, SET_RUNNING, RESET]
            .into_iter()
            .enumerate()
        {
            for i in self.table.instructions(action) {
                // SAFETY: validated firmware-defined watchdog accesses; no other owner runs in this loader.
                unsafe {
                    let g = self.register(i.register);
                    let old = if i.opcode & 0x80 == 0 { 0 } else { read(g) };
                    write(g, i.write_value(old, self.count));
                }
            }
            if let Some(i) = self.table.instructions(GET_COUNTDOWN).next() {
                counts[index] =
                    (unsafe { read(self.register(i.register)) } >> i.register.bit_offset) & i.mask;
            }
        }
        inspect(self.count, counts);
        // Query firmware-provided read actions instead of assuming that MMIO writes took effect.
        for action in [GET_RUNNING, GET_COUNTDOWN] {
            for i in self.table.instructions(action) {
                let value =
                    (unsafe { read(self.register(i.register)) } >> i.register.bit_offset) & i.mask;
                if action == GET_RUNNING {
                    assert_eq!(value, i.value, "watchdog did not enter running state");
                } else {
                    assert!(
                        value <= self.count && value >= self.count.saturating_sub(1),
                        "watchdog countdown did not latch: {value}"
                    );
                }
            }
        }
    }
}

unsafe fn read(g: Gas) -> u32 {
    if g.space == Gas::MEMORY {
        match g.access_size {
            1 => unsafe { (g.address as *const u8).read_volatile() as u32 },
            2 => unsafe { (g.address as *const u16).read_volatile() as u32 },
            _ => unsafe { (g.address as *const u32).read_volatile() },
        }
    } else {
        let value: u32;
        unsafe {
            match g.access_size {
                1 => {
                    let v: u8;
                    core::arch::asm!("in al, dx", in("dx") g.address as u16, out("al") v, options(nomem, nostack));
                    value = v as u32;
                }
                2 => {
                    let v: u16;
                    core::arch::asm!("in ax, dx", in("dx") g.address as u16, out("ax") v, options(nomem, nostack));
                    value = v as u32;
                }
                _ => {
                    core::arch::asm!("in eax, dx", in("dx") g.address as u16, out("eax") value, options(nomem, nostack))
                }
            }
        }
        value
    }
}

unsafe fn write(g: Gas, value: u32) {
    if g.space == Gas::MEMORY {
        match g.access_size {
            1 => unsafe { (g.address as *mut u8).write_volatile(value as u8) },
            2 => unsafe { (g.address as *mut u16).write_volatile(value as u16) },
            _ => unsafe { (g.address as *mut u32).write_volatile(value) },
        }
    } else {
        unsafe {
            match g.access_size {
                1 => {
                    core::arch::asm!("out dx, al", in("dx") g.address as u16, in("al") value as u8, options(nomem, nostack))
                }
                2 => {
                    core::arch::asm!("out dx, ax", in("dx") g.address as u16, in("ax") value as u16, options(nomem, nostack))
                }
                _ => {
                    core::arch::asm!("out dx, eax", in("dx") g.address as u16, in("eax") value, options(nomem, nostack))
                }
            }
        }
    }
}
