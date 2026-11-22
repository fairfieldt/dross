//! The IPA v3.5.1 local memory layout (`ipa_mem_local_data` in
//! `ipa_data-v3.5.1.c` L372-...), its canaries, and the checks that keep a
//! wrong shared-memory offset or size from becoming a guessed write.

use crate::{Error, Result};

/// The overflow canary value (`IPA_MEM_CANARY_VAL`, `ipa_mem.c` L24).
pub const CANARY: u32 = 0xdead_beef;

/// One region of IPA-resident memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Region {
    pub id: Id,
    pub offset: u32,
    pub size: u32,
    /// 32-bit canary words placed immediately before the region (`ipa_mem.c`
    /// L361-376).
    pub canary_count: u32,
}

impl Region {
    /// The offset of the region's first canary word, when it has canaries.
    pub const fn canary_offset(&self) -> u32 {
        self.offset - self.canary_count * 4
    }
}

/// `enum ipa_mem_id` names used by this SoC's layout, in the file's order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Id {
    UcShared,
    UcInfo,
    V4FilterHashed,
    V4Filter,
    V6FilterHashed,
    V6Filter,
    V4RouteHashed,
    V4Route,
    V6RouteHashed,
    V6Route,
    ModemHeader,
    ModemProcCtx,
    ApProcCtx,
    Modem,
    UcEventRing,
}

/// Every region of the v3.5.1 layout, in offset order.
pub const LAYOUT: [Region; 15] = [
    Region { id: Id::UcShared, offset: 0x0000, size: 0x0080, canary_count: 0 },
    Region { id: Id::UcInfo, offset: 0x0080, size: 0x0200, canary_count: 0 },
    Region { id: Id::V4FilterHashed, offset: 0x0288, size: 0x0078, canary_count: 2 },
    Region { id: Id::V4Filter, offset: 0x0308, size: 0x0078, canary_count: 2 },
    Region { id: Id::V6FilterHashed, offset: 0x0388, size: 0x0078, canary_count: 2 },
    Region { id: Id::V6Filter, offset: 0x0408, size: 0x0078, canary_count: 2 },
    Region { id: Id::V4RouteHashed, offset: 0x0488, size: 0x0078, canary_count: 2 },
    Region { id: Id::V4Route, offset: 0x0508, size: 0x0078, canary_count: 2 },
    Region { id: Id::V6RouteHashed, offset: 0x0588, size: 0x0078, canary_count: 2 },
    Region { id: Id::V6Route, offset: 0x0608, size: 0x0078, canary_count: 2 },
    Region { id: Id::ModemHeader, offset: 0x0688, size: 0x0140, canary_count: 2 },
    Region { id: Id::ModemProcCtx, offset: 0x07d0, size: 0x0200, canary_count: 2 },
    Region { id: Id::ApProcCtx, offset: 0x09d0, size: 0x0200, canary_count: 0 },
    Region { id: Id::Modem, offset: 0x0bd8, size: 0x1024, canary_count: 0 },
    Region { id: Id::UcEventRing, offset: 0x1c00, size: 0x0400, canary_count: 1 },
];

/// The layout's last byte (the end of the event ring region), which must fit in
/// the IPA's local memory window.
pub const END: u32 = 0x2000;

/// The number of entries in a filter table: its bytes / 8, less the bitmap slot
/// (`ipa_table_mem_valid`, `ipa_table.c` L633-637).
pub const FILTER_COUNT: u32 = 0x0078 / 8 - 1;
/// The number of entries in a route table: its bytes / 8.
pub const ROUTE_COUNT: u32 = 0x0078 / 8;
/// Modem routing entries reserved by this SoC's data
/// (`modem_route_count` in `ipa_data-v3.5.1.c`).
pub const MODEM_ROUTE_COUNT: u32 = 8;

/// Find a region by id.
pub fn find(id: Id) -> &'static Region {
    LAYOUT.iter().find(|region| region.id == id).expect("region in layout")
}

/// Check the layout against the shared-memory base the hardware reports and the
/// size it reports, as `ipa_mem_size_valid` and `ipa_mem_size` do
/// (`ipa_mem.c` L291-352).
///
/// The base is `8 * MEM_BADDR` and the size `8 * MEM_SIZE` of the
/// SHARED_MEM_SIZE register; both are in 8-byte units, and the reported size is
/// clamped to the mapped window's size. Refuses when the layout's end would no
/// longer fit, which is the case a wrong grant would produce.
pub fn check(mem_offset: u32, mem_size_reported: u32, mapped: u32) -> Result<u32> {
    if mem_offset % 8 != 0 {
        return Err(Error::Range);
    }
    // What is left of both what the hardware advertises and what is mapped,
    // measured from the base the hardware reports. Linux keeps the mapped size
    // when the advertised one is larger, and limits itself to the advertised
    // one when that is smaller; doing both is the only choice that never writes
    // past either.
    let mapped_after_base = mapped.saturating_sub(mem_offset);
    let size = mem_size_reported.min(mapped_after_base);
    if size < END {
        return Err(Error::Layout);
    }
    for region in LAYOUT.iter() {
        if region.offset + region.size > size {
            return Err(Error::Layout);
        }
    }
    Ok(size)
}

/// The values to place in the canary words for a region, and where
/// (`ipa_mem_config`, `ipa_mem.c` L355-380).
pub fn canaries(region: &Region) -> impl Iterator<Item = (u32, u32)> {
    (0..region.canary_count).map(move |i| (region.canary_offset() + i * 4, CANARY))
}

/// The error a canary read reports: `Some(offset)` of the first word that is not
/// the canary, or `None` when every canary is intact (`ipa_mem_canary`).
pub fn check_canaries(region: &Region, read: impl Fn(u32) -> u32) -> Result<()> {
    for (offset, value) in canaries(region) {
        if read(offset) != value {
            return Err(Error::Canary);
        }
    }
    Ok(())
}
