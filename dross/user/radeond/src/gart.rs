//! The RV100's PCI GART: a window in the memory controller's address space whose 4 KiB pages the chip translates to
//! system memory through a table of page addresses in system memory, so that the 2D engine can copy from the CPU's
//! cacheable memory into video memory as a bus master, by registers alone, with no command processor or microcode.
//! Linux sets it up for the R100 on PCI as `r100_pci_gart_enable` does (r100.c): out-of-range accesses discarded
//! (AIC_CNTL's DIS_OUT_OF_PCI_GART_ACCESS), the window's first and last addresses (AIC_LO_ADDR, AIC_HI_ADDR), the
//! table's bus address (AIC_PT_BASE), then translation on (PCIGART_TRANSLATE_EN); each entry is the page's bus
//! address as a little-endian 32-bit word (`r100_pci_gart_set_page`), and bus mastering is on first (BUS_CNTL's
//! BUS_MASTER_DIS clear, `r100_enable_bm`). Where the window goes is `radeon_gtt_location`'s rule: beside video memory,
//! on the side with more room. The chip keeps only the last entry it used, so nothing needs flushing after the table
//! is written (`r100_pci_gart_tlb_flush`).
//!
//! radeond (main.rs) hands the window server the memory behind the window as ENGINE's staging memory
//! (oscar_scanout::engine), for the engine's copies to come from.
use super::Error;

/// Registers (radeon_reg.h).
pub mod reg {
    pub const BUS_CNTL: usize = 0x30;
    pub const BUS_MASTER_DIS: u32 = 1 << 6;
    pub const MC_AGP_LOCATION: usize = 0x14c;
    pub const AIC_CNTL: usize = 0x1d0;
    pub const PCIGART_TRANSLATE_EN: u32 = 1 << 0;
    pub const DIS_OUT_OF_PCI_GART_ACCESS: u32 = 1 << 1;
    pub const AIC_PT_BASE: usize = 0x1d8;
    pub const AIC_LO_ADDR: usize = 0x1dc;
    pub const AIC_HI_ADDR: usize = 0x1e0;
}
use reg::*;

/// The GART's page, the size its table counts in (Linux's RADEON_GPU_PAGE_SIZE).
pub const PAGE: u32 = 4096;

/// The window in the memory controller's space: its first address and its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aperture {
    pub start: u32,
    pub bytes: u32,
}

/// A range of the memory controller's space from a location register (MC_FB_LOCATION, MC_AGP_LOCATION): the start in
/// bits 15:0 and the top in bits 31:16, both in 64 KiB units; none if the top is below the start (an AGP aperture
/// turned off, as Linux's 0x0FFFFFFF is).
pub fn range(location: u32) -> Option<(u32, u32)> {
    let start = (location & 0xffff) << 16;
    let end = (location & 0xffff_0000) | 0xffff;
    (end >= start).then_some((start, end))
}

impl Aperture {
    /// `bytes` (whole pages) beside video memory (`fb_location`, MC_FB_LOCATION), on the side with more room, as
    /// `radeon_gtt_location` places it; refused if the AGP aperture (`agp_location`) is in the way, which only stopping
    /// the memory controller could move.
    pub fn place(fb_location: u32, agp_location: u32, bytes: u32) -> Result<Aperture, Error> {
        if bytes == 0 || !bytes.is_multiple_of(PAGE) {
            return Err("a GART of whole pages");
        }
        let (vram_start, vram_end) = range(fb_location).ok_or("no video memory in MC_FB_LOCATION")?;
        let (before, after) = (vram_start, u32::MAX - vram_end);
        let start = if before > after {
            vram_start.checked_sub(bytes).ok_or("no room for the GART")?
        } else if bytes <= after {
            vram_end + 1
        } else {
            return Err("no room for the GART");
        };
        let aperture = Aperture { start, bytes };
        if let Some((agp_start, agp_end)) = range(agp_location)
            && agp_start <= aperture.end()
            && aperture.start <= agp_end
        {
            return Err("the AGP aperture is where the GART would go");
        }
        Ok(aperture)
    }
    /// Its last address, AIC_HI_ADDR's value.
    pub fn end(&self) -> u32 {
        self.start + (self.bytes - 1)
    }
    /// The table's entries for memory at `physical`, contiguous, filling the window.
    pub fn entries(&self, physical: u32) -> impl Iterator<Item = u32> {
        (0..self.bytes / PAGE).map(move |page| physical + page * PAGE)
    }
    /// The table's size in bytes.
    pub fn table_bytes(&self) -> u32 {
        self.bytes / PAGE * 4
    }
    /// The writes that turn translation on, in `r100_pci_gart_enable`'s order, from AIC_CNTL's value as found and
    /// the table's bus address.
    pub fn enable(&self, aic_cntl: u32, table: u32) -> [(usize, u32); 5] {
        let discard = aic_cntl | DIS_OUT_OF_PCI_GART_ACCESS;
        [
            (AIC_CNTL, discard),
            (AIC_LO_ADDR, self.start),
            (AIC_HI_ADDR, self.end()),
            (AIC_PT_BASE, table),
            (AIC_CNTL, discard | PCIGART_TRANSLATE_EN),
        ]
    }
}

/// The writes that turn translation off and empty the window, as `r100_pci_gart_disable` does: for a new run of
/// radeond before it sets up its own, and at its end.
pub fn disable(aic_cntl: u32) -> [(usize, u32); 3] {
    [(AIC_CNTL, (aic_cntl | DIS_OUT_OF_PCI_GART_ACCESS) & !PCIGART_TRANSLATE_EN), (AIC_LO_ADDR, 0), (AIC_HI_ADDR, 0)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_goes_beside_video_memory_on_the_roomier_side() {
        // Video memory at 0xf0000000 (8 MiB, MC_FB_LOCATION's top 0xf07f): more room below, so the window ends there.
        let below = Aperture::place(0xf07f_f000, 0x0fff_ffff, 2 << 20).unwrap();
        assert_eq!(below, Aperture { start: 0xefe0_0000, bytes: 2 << 20 });
        assert_eq!(below.end(), 0xefff_ffff);
        // Video memory at 0: the window follows it.
        let after = Aperture::place(0x007f_0000, 0x0fff_ffff, 2 << 20).unwrap();
        assert_eq!(after.start, 0x0080_0000);
        // An AGP aperture in the way is refused; Linux's "off" (0x0FFFFFFF) and one elsewhere aren't in the way.
        assert!(Aperture::place(0xf07f_f000, 0xefff_efe0, 2 << 20).is_err());
        assert!(Aperture::place(0xf07f_f000, 0xe0ff_e000, 2 << 20).is_ok());
        assert!(Aperture::place(0xf07f_f000, 0x0fff_ffff, 4095).is_err());
    }

    #[test]
    fn the_table_holds_each_page_and_the_registers_go_in_linuxs_order() {
        let aperture = Aperture { start: 0xefe0_0000, bytes: 3 * PAGE };
        assert_eq!(aperture.entries(0x0123_4000).collect::<std::vec::Vec<_>>(), [0x0123_4000, 0x0123_5000, 0x0123_6000]);
        assert_eq!(aperture.table_bytes(), 12);
        assert_eq!(
            aperture.enable(0x10, 0x0200_0000),
            [(AIC_CNTL, 0x12), (AIC_LO_ADDR, 0xefe0_0000), (AIC_HI_ADDR, 0xefe0_2fff), (AIC_PT_BASE, 0x0200_0000),
             (AIC_CNTL, 0x13)]
        );
        assert_eq!(disable(0x13), [(AIC_CNTL, 0x12), (AIC_LO_ADDR, 0), (AIC_HI_ADDR, 0)]);
    }
}
