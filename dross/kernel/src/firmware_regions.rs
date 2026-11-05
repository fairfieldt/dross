//! Pack adjacent ACPI backing pages without expanding table access or write
//! permissions. Exact table subranges travel separately from memory handles.
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub base: u64,
    pub size: u64,
    pub writable: bool,
}
impl Mapping {
    pub fn contains(&self, physical: u64, len: u64, writable: bool) -> bool {
        self.writable == writable
            && physical >= self.base
            && physical
                .checked_add(len)
                .is_some_and(|end| end <= self.base + self.size)
    }
}

pub fn plan(regions: &[(u64, u64, bool)]) -> Option<Vec<Mapping>> {
    let mut pages = Vec::with_capacity(regions.len());
    for &(physical, len, writable) in regions {
        if len == 0 {
            return None;
        }
        let end = physical.checked_add(len)?.checked_add(4095)? & !4095;
        let base = physical & !4095;
        pages.push(Mapping {
            base,
            size: end - base,
            writable,
        });
    }
    pages.sort_unstable_by_key(|r| (r.writable, r.base));
    let mut maps: Vec<Mapping> = Vec::with_capacity(pages.len());
    for next in pages {
        if let Some(previous) = maps.last_mut() {
            if previous.writable == next.writable && next.base <= previous.base + previous.size {
                previous.size =
                    (previous.base + previous.size).max(next.base + next.size) - previous.base;
                continue;
            }
        }
        maps.push(next);
    }
    Some(maps)
}
