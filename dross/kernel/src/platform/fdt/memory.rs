//! The device tree's RAM, less the kernel image, the tree and firmware's reservations.
use crate::mem;
use bootinfo::{MemoryMap, Region, RegionKind};

/// Starts the frame allocator and heap. `image` is kept from allocation, and RAM must end below `limit`.
pub fn init(fdt: &fdt::Fdt<'_>, dtb: u64, image: (u64, u64), limit: u64) {
    let empty = Region {
        start: 0,
        pages: 0,
        kind: RegionKind::Reserved,
        efi_type: 0,
    };
    let mut regions = [empty; 512];
    let mut region_count = 0;
    let mut phys_limit = 0;
    // Exclude all reserved ranges from the allocator, including overlaps.
    let mut kept = [(0u64, 0u64); 128];
    let mut nk = 0;
    let mut reserve = |start: u64, size: u64| {
        assert!(nk < kept.len());
        kept[nk] = (
            start & !4095,
            start.checked_add(size).unwrap().next_multiple_of(4096),
        );
        nk += 1;
    };
    reserve(image.0, image.1 - image.0);
    reserve(dtb, fdt.total_size() as u64);
    for r in fdt.memory_reservations() {
        reserve(r.address() as u64, r.size() as u64);
    }
    if let Some(r) = fdt.find_node("/reserved-memory") {
        for n in r.children() {
            if let Some(reg) = n.reg() {
                for r in reg {
                    reserve(r.starting_address as u64, r.size.unwrap_or(0) as u64);
                }
            }
        }
    }
    if let (Some(s), Some(e)) = (
        fdt.find_node("/chosen")
            .unwrap()
            .property("linux,initrd-start")
            .and_then(|p| p.as_usize()),
        fdt.find_node("/chosen")
            .unwrap()
            .property("linux,initrd-end")
            .and_then(|p| p.as_usize()),
    ) {
        reserve(s as u64, (e - s) as u64);
    }
    kept[..nk].sort_unstable();
    for r in fdt.memory().regions() {
        let start = r.starting_address as u64;
        let end = start + r.size.unwrap() as u64;
        assert!(end <= limit, "RAM exceeds bootstrap direct map");
        phys_limit = phys_limit.max(end);
        let mut cursor = start;
        for &(lo, hi) in &kept[..nk] {
            if hi <= cursor || lo >= end {
                continue;
            }
            if lo > cursor {
                add_region(
                    &mut regions,
                    &mut region_count,
                    cursor,
                    lo.min(end),
                    RegionKind::Usable,
                );
            }
            let reserved_end = hi.min(end);
            add_region(
                &mut regions,
                &mut region_count,
                cursor.max(lo),
                reserved_end,
                RegionKind::Kernel,
            );
            cursor = cursor.max(hi).min(end);
        }
        if cursor < end {
            add_region(
                &mut regions,
                &mut region_count,
                cursor,
                end,
                RegionKind::Usable,
            );
        }
    }
    let info = MemoryMap {
        entries: &regions[..region_count],
        phys_limit,
    };
    mem::init(&info);
    crate::heap::init();
    mem::record_ram(&info);
}
fn add_region(regions: &mut [Region], count: &mut usize, start: u64, end: u64, kind: RegionKind) {
    if start == end {
        return;
    }
    assert!(*count < regions.len());
    regions[*count] = Region {
        start,
        pages: (end - start) / 4096,
        kind,
        efi_type: if kind == RegionKind::Usable { 7 } else { 0 },
    };
    *count += 1;
}
