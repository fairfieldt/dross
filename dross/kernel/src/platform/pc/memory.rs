//! The BIOS's RAM, less the first megabyte, the kernel image and everything the loader handed over.
//!
//! The first megabyte is never allocated, though the BIOS's map calls most of it usable. Its first page is the
//! BIOS's own data (the interrupt vectors and the BIOS data area), and system management code goes on using that
//! behind the kernel's back: keyboard emulation for USB writes its state there. BIOSes are known to scribble on the
//! rest too (Linux keeps the first 64 KiB for that reason by default). 636 KiB is not worth finding out.
use super::multiboot::{Info, kind};
use crate::mem;
use crate::paging::DIRECT_BYTES;
use bootinfo::{MemoryMap, Region, RegionKind};

/// Where the memory the BIOS keeps using ends.
const LOW_END: u64 = 1 << 20;

/// Starts the frame allocator and the heap. `image` (the kernel, from 1 MiB) is kept from allocation, as is all of
/// the loader's data. Returns where the memory the kernel reads through the direct map ends: RAM and the firmware's
/// tables, which a BIOS puts at the top of it.
pub fn init(info: &Info, image: (u64, u64)) -> u64 {
    let empty = Region { start: 0, pages: 0, kind: RegionKind::Reserved, efi_type: 0 };
    let mut regions = [empty; 256];
    let mut count = 0;
    let mut kept = [(0u64, 0u64); 96];
    let mut nk = 0;
    let mut reserve = |start: u64, size: u64| {
        if size == 0 {
            return;
        }
        assert!(nk < kept.len(), "too many loader ranges to keep");
        kept[nk] = (start & !4095, start.saturating_add(size).next_multiple_of(4096));
        nk += 1;
    };
    reserve(image.0, image.1 - image.0);
    info.reserved(&mut reserve);
    kept[..nk].sort_unstable();
    let mut limit = 0;
    let mut beyond = 0;
    for (base, length, kind) in info.memory() {
        // Whole pages only: a BIOS's ranges needn't be aligned.
        let (start, end) = match kind {
            kind::AVAILABLE => (base.next_multiple_of(4096), base.saturating_add(length) & !4095),
            kind::ACPI_TABLES | kind::ACPI_NVS => (base & !4095, base.saturating_add(length).next_multiple_of(4096)),
            _ => continue,
        };
        // Usable memory starts at 1 MiB (the module's first lines).
        let start = if kind == kind::AVAILABLE { start.max(LOW_END) } else { start };
        if start >= end {
            continue;
        }
        if end > DIRECT_BYTES {
            // No table format here names memory past 4 GiB, and the kernel's quarter of the address space maps
            // only this much of the rest.
            if kind == kind::AVAILABLE {
                beyond += end - start.max(DIRECT_BYTES);
            }
            if start >= DIRECT_BYTES {
                continue;
            }
        }
        let end = end.min(DIRECT_BYTES);
        limit = limit.max(end);
        if kind != kind::AVAILABLE {
            let firmware = if kind == kind::ACPI_TABLES { RegionKind::AcpiTables } else { RegionKind::AcpiNvs };
            add(&mut regions, &mut count, start, end, firmware);
            continue;
        }
        let mut cursor = start;
        for &(low, high) in &kept[..nk] {
            if high <= cursor || low >= end {
                continue;
            }
            if low > cursor {
                add(&mut regions, &mut count, cursor, low.min(end), RegionKind::Usable);
            }
            add(&mut regions, &mut count, cursor.max(low), high.min(end), RegionKind::Kernel);
            cursor = cursor.max(high).min(end);
        }
        if cursor < end {
            add(&mut regions, &mut count, cursor, end, RegionKind::Usable);
        }
    }
    assert!(limit > image.1, "the loader described no memory holding the kernel");
    if beyond != 0 {
        crate::println!("memory: {} MiB above {} MiB is past the direct map; leaving it out", beyond >> 20, DIRECT_BYTES >> 20);
    }
    let map = MemoryMap { entries: &regions[..count], phys_limit: limit };
    mem::init(&map);
    crate::heap::init();
    mem::record_ram(&map);
    limit
}

fn add(regions: &mut [Region], count: &mut usize, start: u64, end: u64, kind: RegionKind) {
    if start >= end {
        return;
    }
    assert!(*count < regions.len(), "too many memory regions");
    // The frame allocator hands out what firmware calls conventional memory (type 7), as on the other platforms.
    regions[*count] = Region { start, pages: (end - start) / 4096, kind, efi_type: if kind == RegionKind::Usable { 7 } else { 0 } };
    *count += 1;
}
