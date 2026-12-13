//! The BIOS's ACPI tables: found by the signature search a BIOS machine needs, kept for the ACPI service, and read
//! here only for what the kernel itself does with them: powering off and resetting.
use acpi::fadt::Fadt;
use acpi::{Header, Rsdp, Sdt};

use crate::mem::virt;

pub struct Acpi {
    pub rsdp: u64,
    /// Every table's backing for the ACPI service: physical address, length, and whether firmware shares writes
    /// to it (the FACS).
    pub regions: alloc::vec::Vec<(u64, u64, bool)>,
    /// Each table with its physical address.
    tables: alloc::vec::Vec<(u64, Sdt<'static>)>,
}

/// Firmware memory, wherever the BIOS keeps it: among RAM, which the direct map reaches, or in a reserved range
/// past the end of it (where a BIOS that hides its tables from the memory map has them), which gets a mapping of
/// its own for good.
/// # Safety
/// `physical` is firmware memory that stays as it is.
unsafe fn bytes(physical: u64, len: usize) -> Option<&'static [u8]> {
    if physical == 0 || len == 0 || physical.checked_add(len as u64)? > 1 << 32 {
        return None;
    }
    let address = if crate::paging::direct_mapped(physical, len as u64) {
        virt(physical)
    } else {
        // A table's header is asked for before the table, so one table can take two mappings: of a few pages.
        if len > 1 << 20 {
            return None;
        }
        crate::mem::map_mmio(physical, len as u64)
    };
    // SAFETY: the caller's; mapped either way.
    Some(unsafe { core::slice::from_raw_parts(address as *const u8, len) })
}

/// # Safety
/// As `bytes`.
unsafe fn table(physical: u64) -> Option<Sdt<'static>> {
    let len = Header::parse(unsafe { bytes(physical, Header::LEN) }?).ok()?.length as usize;
    Sdt::parse(unsafe { bytes(physical, len) }?).ok()
}

/// The root pointer: in the first kilobyte of the extended BIOS data area, or in the BIOS's own read-only area, on
/// a 16-byte boundary.
fn find_rsdp() -> Option<(u64, Rsdp)> {
    // SAFETY: the BIOS data area's word at 0x40e is the extended area's segment.
    let ebda = (unsafe { core::ptr::read_unaligned(virt(0x40e) as *const u16) } as u64) << 4;
    let ranges = [(ebda, if (0x8_0000..0xa_0000).contains(&ebda) { 1024 } else { 0 }), (0xe_0000, 0x2_0000)];
    for (base, len) in ranges {
        for at in (base..base + len).step_by(16) {
            // SAFETY: BIOS memory below 1 MiB, always in the direct map.
            let candidate = unsafe { core::slice::from_raw_parts(virt(at) as *const u8, Rsdp::LEN_V2) };
            if let Ok(rsdp) = Rsdp::parse(candidate) {
                return Some((at, rsdp));
            }
        }
    }
    None
}

impl Acpi {
    pub fn find() -> Option<Acpi> {
        let (at, rsdp) = find_rsdp()?;
        // A 32-bit kernel reads the 32-bit root table even when a 64-bit one exists.
        let root_address = rsdp.rsdt as u64;
        // SAFETY: firmware tables, which nothing here writes.
        let root = unsafe { table(root_address) }?;
        if !root.checksum_ok || root.header.signature != *b"RSDT" || root.body().len() % 4 != 0 { return None }
        let mut regions = alloc::vec![
            (at, if rsdp.revision >= 2 { Rsdp::LEN_V2 } else { Rsdp::LEN_V1 } as u64, false),
            (root_address, root.bytes.len() as u64, false),
        ];
        let mut tables = alloc::vec::Vec::new();
        for physical in acpi::root_entries(&root) {
            // SAFETY: as above.
            let Some(t) = (unsafe { table(physical) }) else { continue };
            if t.checksum_ok {
                regions.push((physical, t.bytes.len() as u64, false));
            }
            tables.push((physical, t));
        }
        let mut acpi = Acpi { rsdp: at, regions, tables };
        if let Some(fadt) = acpi.table(b"FACP") {
            if let Ok(f) = Fadt::parse(&fadt) {
                // SAFETY: as above.
                if let Some(dsdt) = unsafe { table(f.dsdt) } {
                    if dsdt.checksum_ok {
                        acpi.regions.push((f.dsdt, dsdt.bytes.len() as u64, false));
                    }
                    acpi.tables.push((f.dsdt, dsdt));
                }
            }
            // The FACS has no checksum, and its waking vector and global lock are firmware's own memory.
            let facs = fadt.bytes.get(36..40).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as u64).unwrap_or(0);
            // SAFETY: as above.
            if let Some(head) = unsafe { bytes(facs, 8) } {
                let size = u32::from_le_bytes(head[4..8].try_into().unwrap()) as u64;
                if &head[..4] == b"FACS" && (64..=4096).contains(&size) {
                    acpi.regions.push((facs, size, true));
                }
            }
        }
        acpi.regions.sort_unstable();
        acpi.regions.dedup();
        crate::println!(
            "acpi: rev {} oem {} at {at:#x}, tables {}",
            rsdp.revision,
            core::str::from_utf8(&rsdp.oem_id).unwrap_or("?"),
            Names(&acpi.tables)
        );
        acpi.power();
        acpi.sci();
        Some(acpi)
    }

    /// The FADT's event interrupt (SCI_INT), on its line as ACPI has it: shared and level-triggered.
    fn sci(&self) {
        let Some(f) = self.table(b"FACP").and_then(|t| Fadt::parse(&t).ok()) else { return };
        if let Ok(line) = u8::try_from(f.sci_irq) {
            crate::irq::acpi_sci(line);
        }
    }

    /// Every table found, with its physical address.
    pub fn tables(&self) -> impl Iterator<Item = (u64, &Sdt<'static>)> {
        self.tables.iter().map(|(physical, table)| (*physical, table))
    }

    fn table(&self, signature: &[u8; 4]) -> Option<Sdt<'static>> {
        self.tables.iter().map(|(_, table)| table).find(|t| &t.header.signature == signature).copied()
    }

    /// What `power` needs: the sleep type for S5 from the DSDT, the PM1 control ports, and the reset register.
    fn power(&self) {
        let Some(f) = self.table(b"FACP").and_then(|t| Fadt::parse(&t).ok()) else { return };
        if let Some((register, value)) = f.reset.filter(|(register, _)| register.space == acpi::Gas::IO) {
            super::power::set_reset(register.address as u16, value);
        }
        let s5 = self.table(b"DSDT").and_then(|d| acpi::s5_sleep_type(d.bytes));
        if let Some((a, b)) = s5 {
            super::power::set_soft_off(f.pm1a_control as u16, f.pm1b_control as u16, a, b);
            if f.smi_command != 0 && f.acpi_enable != 0 {
                super::power::set_acpi_enable(f.smi_command as u16, f.acpi_enable);
            }
        }
        // The cycle's switch-off (`end=cycle`): S4 where the clock's alarm wakes the machine from it, else S5.
        let dsdt = self.table(b"DSDT");
        let s4 = dsdt.filter(|_| f.flags & Fadt::RTC_S4 != 0).and_then(|d| acpi::sleep_type(d.bytes, b"_S4_"));
        if let Some((state, (a, b))) = s4.map(|t| (4, t)).or(s5.map(|t| (5, t))) {
            super::power::set_cycle(state, f.pm1a_control as u16, f.pm1b_control as u16, a, b, f.pm1a_event as u16,
                f.pm1_event_length, f.day_alarm, f.month_alarm);
        }
        crate::println!("acpi: sci {}, pm1a control {:#x}, s5 {:?}, s4 {:?}", f.sci_irq, f.pm1a_control, s5, s4);
    }
}

struct Names<'a>(&'a [(u64, Sdt<'static>)]);

impl core::fmt::Display for Names<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        for (_, t) in self.0 {
            write!(f, "{}{} ", core::str::from_utf8(&t.header.signature).unwrap_or("?"), if t.checksum_ok { "" } else { "!" })?;
        }
        Ok(())
    }
}
