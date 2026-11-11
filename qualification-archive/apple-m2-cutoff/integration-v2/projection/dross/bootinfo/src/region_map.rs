use core::ops::Range;
use crate::{Region, RegionKind};

#[derive(Debug, PartialEq, Eq)]
pub enum RegionMapError {
    Full,
    InvalidRange,
    AllocationNotLoaderData,
}

/// Builds the handover map without allocating, including after ExitBootServices.
pub struct RegionMap<'a> {
    regions: &'a mut [Region],
    len: usize,
    kernel_pages: u64,
}

impl<'a> RegionMap<'a> {
    pub fn new(regions: &'a mut [Region]) -> Self {
        Self { regions, len: 0, kernel_pages: 0 }
    }

    pub fn len(&self) -> usize { self.len }
    pub fn kernel_pages(&self) -> u64 { self.kernel_pages }

    /// Preserve page-aligned, sorted, disjoint allocation ranges within each EFI descriptor.
    /// The caller must verify kernel_pages against the allocation total after pushing the whole map.
    pub fn push(&mut self, region: Region, kept: &[Range<u64>]) -> Result<(), RegionMapError> {
        let end = region.pages.checked_mul(4096).and_then(|n| region.start.checked_add(n))
            .ok_or(RegionMapError::InvalidRange)?;
        if region.start % 4096 != 0 || kept.iter().any(|r| r.start >= r.end || r.start % 4096 != 0 || r.end % 4096 != 0)
            || kept.windows(2).any(|r| r[0].end > r[1].start) {
            return Err(RegionMapError::InvalidRange);
        }
        let mut start = region.start;
        for allocation in kept {
            let lo = start.max(allocation.start);
            let hi = end.min(allocation.end);
            if lo >= hi { continue; }
            if region.efi_type != 2 || region.kind != RegionKind::Usable {
                return Err(RegionMapError::AllocationNotLoaderData);
            }
            self.fragment(region, start, lo, region.kind)?;
            self.fragment(region, lo, hi, RegionKind::Kernel)?;
            start = hi;
        }
        self.fragment(region, start, end, region.kind)
    }

    fn fragment(&mut self, original: Region, start: u64, end: u64, kind: RegionKind) -> Result<(), RegionMapError> {
        if start == end { return Ok(()); }
        let r = Region { start, pages: (end - start) / 4096, kind, ..original };
        if self.len > 0 {
            let previous = &mut self.regions[self.len - 1];
            if previous.end() == start && previous.kind == kind && previous.efi_type == r.efi_type {
                previous.pages += r.pages;
                if kind == RegionKind::Kernel { self.kernel_pages += r.pages; }
                return Ok(());
            }
        }
        let slot = self.regions.get_mut(self.len).ok_or(RegionMapError::Full)?;
        *slot = r;
        self.len += 1;
        if kind == RegionKind::Kernel { self.kernel_pages += r.pages; }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const EMPTY: Region = Region { start: 0, pages: 0, kind: RegionKind::Reserved, efi_type: 0 };
    fn loader(start: u64, pages: u64) -> Region {
        Region { start, pages, kind: RegionKind::Usable, efi_type: 2 }
    }

    #[test]
    fn handover_pages_survive_loader_reclaim() {
        let mut storage = [EMPTY; 16];
        let kept = [0x2000..0x5000, 0x7000..0x8000];
        let mut map = RegionMap::new(&mut storage);
        // One allocation spans two firmware descriptors; only its exact pages survive reclaim.
        map.push(loader(0x1000, 2), &kept).unwrap();
        map.push(loader(0x3000, 6), &kept).unwrap();
        assert_eq!(map.kernel_pages(), 4);
        let n = map.len();
        assert_eq!(&storage[..n], &[
            loader(0x1000, 1),
            Region { kind: RegionKind::Kernel, ..loader(0x2000, 3) },
            loader(0x5000, 2),
            Region { kind: RegionKind::Kernel, ..loader(0x7000, 1) },
            loader(0x8000, 1),
        ]);
        for address in (0x1000..0x9000).step_by(4096) {
            let reclaimable = storage[..n].iter().any(|r| r.kind == RegionKind::Usable && (r.start..r.end()).contains(&address));
            assert_eq!(reclaimable, !kept.iter().any(|r| r.contains(&address)));
        }
    }

    #[test]
    fn capacity_and_invalid_ownership_fail_instead_of_truncating() {
        let mut storage = [EMPTY; 2];
        let mut map = RegionMap::new(&mut storage);
        assert_eq!(map.push(loader(0, 3), &[4096..8192]), Err(RegionMapError::Full));
        let mut map = RegionMap::new(&mut storage);
        assert_eq!(map.push(Region { efi_type: 7, ..loader(0, 3) }, &[4096..8192]),
            Err(RegionMapError::AllocationNotLoaderData));
        assert_eq!(map.push(loader(0, 3), &[0..8192, 4096..12288]), Err(RegionMapError::InvalidRange));
        assert_eq!(map.push(loader(0, 3), &[1..4096]), Err(RegionMapError::InvalidRange));
    }

    #[test]
    fn reserved_memory_is_preserved_and_missing_allocations_are_detectable() {
        let mut storage = [EMPTY; 8];
        let mut map = RegionMap::new(&mut storage);
        map.push(loader(0, 1), &[0x3000..0x4000]).unwrap();
        let reserved = Region { start: 0x1000, pages: 2, kind: RegionKind::Reserved, efi_type: 6 };
        map.push(reserved, &[0x3000..0x4000]).unwrap();
        assert_eq!(map.kernel_pages(), 0); // Caller must reject the missing allocation.
        assert_eq!(map.len(), 2);
        assert_eq!(storage[1], reserved);
    }
}
