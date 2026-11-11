//! Page tables built before the frame allocator exists, from a pool in the image's BSS. The same code runs with the MMU off,
//! where a table's address is physical, and with it on, where it's the image's; `offset` is the difference. It may only use
//! PC-relative addresses and must not panic, since neither works with the MMU off.
use crate::paging::{TABLE, VALID};

const TABLES: usize = 128;
const ADDRESS: u64 = 0x0000_ffff_ffff_f000;
const GIB: u64 = 1 << 30;
const TWO_MIB: u64 = 1 << 21;
const PAGE: u64 = 4096;

#[repr(C, align(4096))]
struct Pool([[u64; 512]; TABLES]);
static mut POOL: Pool = Pool([[0; 512]; TABLES]);
static mut USED: usize = 0;

#[derive(Clone, Copy)]
pub struct Mapper {
    pub offset: u64,
}

impl Mapper {
    /// The table under `entry`, adding one if there's none. None if the pool has run out.
    unsafe fn next(self, entry: *mut u64) -> Option<*mut u64> {
        unsafe {
            let value = entry.read();
            if value & VALID != 0 {
                return Some(((value & ADDRESS) + self.offset) as *mut u64);
            }
            let used = core::ptr::addr_of_mut!(USED);
            if used.read() == TABLES {
                return None;
            }
            let table = (core::ptr::addr_of_mut!(POOL) as *mut u64).add(used.read() * 512);
            used.write(used.read() + 1);
            entry.write((table as u64 - self.offset) | VALID | TABLE);
            Some(table)
        }
    }

    /// Maps `length` bytes at `va` to `pa`, with blocks where both line up. `attributes` excludes the entry's type bits.
    /// What's already mapped stays as it is. False if the pool ran out.
    ///
    /// # Safety
    /// `root` is a table this mapper can reach, and nothing else is changing it.
    #[must_use]
    pub unsafe fn map(self, root: *mut u64, mut va: u64, mut pa: u64, length: u64, attributes: u64) -> bool {
        let mut left = length;
        while left > 0 {
            let fits = |size: u64, left: u64| (va | pa) & (size - 1) == 0 && left >= size;
            // How far this step goes: the rest of a block that's already there, or what it just mapped.
            let step = unsafe {
                let Some(upper) = self.next(root.add((va >> 39 & 511) as usize)) else { return false };
                let high = upper.add((va >> 30 & 511) as usize);
                if high.read() & (VALID | TABLE) == VALID {
                    GIB - (va & (GIB - 1))
                } else if high.read() == 0 && fits(GIB, left) {
                    high.write(pa | VALID | attributes);
                    GIB
                } else {
                    let Some(middle) = self.next(high) else { return false };
                    let mid = middle.add((va >> 21 & 511) as usize);
                    if mid.read() & (VALID | TABLE) == VALID {
                        TWO_MIB - (va & (TWO_MIB - 1))
                    } else if mid.read() == 0 && fits(TWO_MIB, left) {
                        mid.write(pa | VALID | attributes);
                        TWO_MIB
                    } else {
                        let Some(low) = self.next(mid) else { return false };
                        let entry = low.add((va >> 12 & 511) as usize);
                        if entry.read() == 0 {
                            entry.write(pa | VALID | TABLE | attributes);
                        }
                        PAGE
                    }
                }
            };
            let step = step.min(left);
            va = va.wrapping_add(step);
            pa += step;
            left -= step;
        }
        true
    }
}

pub fn tables_used() -> usize {
    unsafe { core::ptr::addr_of!(USED).read() }
}

/// Checks the kernel's tables against what the tree keeps out of them. No emulator faults on cached access to firmware's
/// memory, and on a phone it can be a reset at a random time, so this looks at the tables themselves.
#[cfg(feature = "audit-test")]
pub fn audit(root: u64, ram: &[(u64, u64)], holes: &[(u64, u64)]) {
    fn translates(va: u64) -> bool {
        let par: u64;
        unsafe {
            core::arch::asm!("at s1e1r, {va}", "isb", "mrs {par}, par_el1", va = in(reg) va, par = out(reg) par);
        }
        par & 1 == 0
    }
    fn walk(table: u64, level: u32, holes: &[(u64, u64)]) -> u64 {
        let span = PAGE << (9 * (3 - level));
        let mut normal = 0;
        for &entry in crate::paging::table(table).iter() {
            if entry & VALID == 0 {
                continue;
            }
            if level < 3 && entry & TABLE != 0 {
                normal += walk(entry & ADDRESS, level + 1, holes);
            } else if entry >> 2 & 7 == 0 {
                let start = entry & ADDRESS & !(span - 1);
                for &(low, high) in holes {
                    assert!(start + span <= low || start >= high, "cached mapping at {start:#x} over firmware memory {low:#x}");
                }
                normal += span;
            }
        }
        normal
    }
    let inside = |holes: &[(u64, u64)], at: u64| holes.iter().any(|&(low, high)| at >= low & !(PAGE - 1) && at < high.next_multiple_of(PAGE));
    let mut pages = 0;
    for (index, &(low, high)) in holes.iter().enumerate() {
        let mut at = low & !(PAGE - 1);
        while at < high {
            assert!(!translates(crate::mem::virt(at)), "firmware memory at {at:#x} is in the direct map");
            // Regions can overlap.
            pages += !inside(&holes[..index], at) as u64;
            at += PAGE;
        }
    }
    let kept_out = |at: u64| inside(holes, at);
    let mut sampled = 0;
    for &(start, end) in ram {
        let mut at = start.next_multiple_of(PAGE);
        while at < end & !(PAGE - 1) {
            if !kept_out(at) {
                assert!(translates(crate::mem::virt(at)), "RAM at {at:#x} isn't in the direct map");
                sampled += 1;
            }
            at += 64 * PAGE;
        }
    }
    assert!(sampled != 0, "no RAM in the direct map");
    let mapped = walk(root, 0, holes);
    crate::println!(
        "aarch64: direct map audit passed: {} no-map regions, {pages} pages unmapped, {} MiB cached",
        holes.len(),
        mapped >> 20
    );
}
