//! The 2D engine's arithmetic (main.rs serves it as ENGINE, oscar_scanout::engine): where the heap of video memory it
//! lends the window server sits, and the register writes for a fill or a copy. Programmed by MMIO, with no command
//! processor, as xf86-video-ati 6.14.6 does without DRI: `RADEONPrepareSolid`/`RADEONSolid` and
//! `RADEONDoPrepareCopy`/`RADEONCopy` (radeon_exa_funcs.c) for the ops, `RADEONEngineRestore` and `RADEONEngineReset`
//! (radeon_accel.c) for the engine's defaults and its reset, `RADEONWaitForIdleMMIO` (radeon_commonfuncs.c) and
//! `RADEONFlush2D` for the wait. The engine addresses memory as the memory controller does: video memory starts at
//! MC_FB_LOCATION's start (`radeonGetPixmapOffset` adds `fbLocation`).
use super::{Error, Surface};
use oscar_scanout::engine::{Area, Op, Target};

/// Registers (radeon_reg.h).
pub mod reg {
    pub const BUS_CNTL: usize = 0x30;
    pub const HOST_PATH_CNTL: usize = 0x130;
    pub const HDP_READ_BUFFER_INVALIDATE: u32 = 1 << 27;
    pub const MC_FB_LOCATION: usize = 0x148;
    pub const RBBM_SOFT_RESET: usize = 0xf0;
    pub const SOFT_RESET_CP: u32 = 1 << 0;
    pub const SOFT_RESET_HI: u32 = 1 << 1;
    pub const SOFT_RESET_SE: u32 = 1 << 2;
    pub const SOFT_RESET_RE: u32 = 1 << 3;
    pub const SOFT_RESET_PP: u32 = 1 << 4;
    pub const SOFT_RESET_E2: u32 = 1 << 5;
    pub const SOFT_RESET_RB: u32 = 1 << 6;
    pub const RBBM_STATUS: usize = 0xe40;
    pub const RBBM_FIFOCNT_MASK: u32 = 0x7f;
    pub const RBBM_ACTIVE: u32 = 1 << 31;
    pub const SRC_PITCH_OFFSET: usize = 0x1428;
    pub const DST_PITCH_OFFSET: usize = 0x142c;
    pub const SRC_Y_X: usize = 0x1434;
    pub const DST_Y_X: usize = 0x1438;
    pub const DST_HEIGHT_WIDTH: usize = 0x143c;
    pub const DP_GUI_MASTER_CNTL: usize = 0x146c;
    pub const GMC_SRC_PITCH_OFFSET_CNTL: u32 = 1 << 0;
    pub const GMC_DST_PITCH_OFFSET_CNTL: u32 = 1 << 1;
    pub const GMC_BRUSH_SOLID_COLOR: u32 = 13 << 4;
    pub const GMC_BRUSH_NONE: u32 = 15 << 4;
    pub const GMC_DST_32BPP: u32 = 6 << 8;
    pub const GMC_DST_16BPP: u32 = 4 << 8;
    pub const GMC_SRC_DATATYPE_COLOR: u32 = 3 << 12;
    pub const ROP3_S: u32 = 0xcc << 16;
    pub const ROP3_P: u32 = 0xf0 << 16;
    pub const DP_SRC_SOURCE_MEMORY: u32 = 2 << 24;
    pub const GMC_CLR_CMP_CNTL_DIS: u32 = 1 << 28;
    pub const DP_BRUSH_BKGD_CLR: usize = 0x1478;
    pub const DP_BRUSH_FRGD_CLR: usize = 0x147c;
    pub const DP_SRC_FRGD_CLR: usize = 0x15d8;
    pub const DP_SRC_BKGD_CLR: usize = 0x15dc;
    pub const DP_CNTL: usize = 0x16c0;
    pub const DST_X_LEFT_TO_RIGHT: u32 = 1 << 0;
    pub const DST_Y_TOP_TO_BOTTOM: u32 = 1 << 1;
    pub const DP_DATATYPE: usize = 0x16c4;
    pub const HOST_BIG_ENDIAN_EN: u32 = 1 << 29;
    pub const DP_WRITE_MASK: usize = 0x16cc;
    pub const DEFAULT_SC_BOTTOM_RIGHT: usize = 0x16e8;
    pub const DEFAULT_SC_RIGHT_MAX: u32 = 0x1fff;
    pub const DEFAULT_SC_BOTTOM_MAX: u32 = 0x1fff << 16;
    pub const DSTCACHE_CTLSTAT: usize = 0x1714;
    pub const RB2D_DC_FLUSH_ALL: u32 = 0xf;
    pub const RB2D_DC_BUSY: u32 = 1 << 31;
    pub const RB3D_CNTL: usize = 0x1c3c;
    pub const RB3D_DSTCACHE_CTLSTAT: usize = 0x325c;
    pub const RB3D_DC_FLUSH_ALL: u32 = 0xf;
    pub const RB3D_DC_BUSY: u32 = 1 << 31;
}
use reg::*;

/// What a surface's offset and pitch must be multiples of: DST_PITCH_OFFSET holds the offset in 1 KiB units and the
/// pitch in 64-byte units (Linux's `r100_copy_blit`: `(pitch << 22) | (offset >> 10)`, the pitch in 64 bytes).
pub const OFFSET_ALIGN: u32 = 1024;
pub const PITCH_ALIGN: u32 = 64;

/// The video memory the window server may use for surfaces of its own: between the firmware's framebuffer at the
/// start, where the kernel's console goes on drawing, and the cursor images below the scanned-out surface.
/// `console` is that framebuffer's size if the graph says it (`%console-stride` and `%console-height`, the kernel's
/// display), else it is taken to be the surface's at 32 bits a pixel, as `Surface::place` does (the firmware's mode is
/// 32-bit whatever the surface's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heap {
    /// From the start of video memory.
    pub offset: u64,
    pub bytes: u64,
}
impl Heap {
    pub fn place(console: Option<u64>, surface: &Surface, cursors: u64) -> Result<Heap, Error> {
        let start = console.unwrap_or(surface.bytes * 4 / surface.pixel as u64).next_multiple_of(4096);
        let bytes = cursors.checked_sub(start).filter(|&n| n >= 4096).ok_or("no room for a heap below the cursor")?;
        Ok(Heap { offset: start, bytes: bytes.min(u32::MAX as u64 / 2) })
    }
}

/// Where the engine finds a target: its address as the memory controller sees it, and its pitch in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub address: u32,
    pub pitch: u32,
}
impl Place {
    /// DST_PITCH_OFFSET's and SRC_PITCH_OFFSET's value.
    pub fn pitch_offset(self) -> u32 {
        (self.pitch / PITCH_ALIGN) << 22 | self.address >> 10
    }
}

/// How the engine reaches video memory: the memory controller's address of its start (MC_FB_LOCATION's start field,
/// in 64 KiB units), the heap and the scanned-out surface in it, and the pixels' size; and where the staging memory is
/// in the memory controller's space, the PCI GART's window (gart.rs), if radeond has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub base: u32,
    pub heap: Heap,
    pub surface: Surface,
    pub pixel_bytes: u32,
    pub staging: Option<u32>,
}
impl Layout {
    /// MC_FB_LOCATION's start: bits 15:0, in 64 KiB units (Linux's `S_000148_MC_FB_START`, xf86-video-ati's
    /// `fbLocation`).
    pub fn base_of(mc_fb_location: u32) -> u32 {
        (mc_fb_location & 0xffff) << 16
    }
    pub fn place(&self, target: Target) -> Place {
        if target.is_scanout() {
            Place { address: self.base + self.surface.offset as u32, pitch: self.surface.pitch * self.pixel_bytes }
        } else if target.is_staging() {
            // Heap::allows refuses staging targets where there is no staging memory.
            let window = self.staging.unwrap_or(0);
            Place { address: window + (target.offset & !oscar_scanout::engine::STAGING), pitch: target.pitch }
        } else {
            Place { address: self.base + (self.heap.offset as u32 + target.offset), pitch: target.pitch }
        }
    }
    fn master(&self) -> u32 {
        let datatype = if self.pixel_bytes == 2 { GMC_DST_16BPP } else { GMC_DST_32BPP };
        datatype | GMC_SRC_DATATYPE_COLOR | GMC_CLR_CMP_CNTL_DIS
    }
    /// The register writes for an op the heap allows (oscar_scanout::engine::Heap::allows), in order: the last
    /// starts the engine.
    pub fn writes(&self, op: &Op) -> Writes {
        let yx = |x: u32, y: u32| y << 16 | x;
        let size = |area: Area| (area.h as u32) << 16 | area.w as u32;
        match *op {
            Op::Fill { to, area, color } => Writes::new(&[
                (DP_GUI_MASTER_CNTL, self.master() | GMC_DST_PITCH_OFFSET_CNTL | GMC_BRUSH_SOLID_COLOR | ROP3_P),
                (DP_BRUSH_FRGD_CLR, color),
                (DP_CNTL, DST_X_LEFT_TO_RIGHT | DST_Y_TOP_TO_BOTTOM),
                (DST_PITCH_OFFSET, self.place(to).pitch_offset()),
                (DST_Y_X, yx(area.x as u32, area.y as u32)),
                (DST_HEIGHT_WIDTH, size(area)),
            ]),
            Op::Copy { from, at, to, area } => {
                let (source, destination) = (self.place(from), self.place(to));
                // Within one surface, a copy down or to the right goes from the far end, so that it reads each pixel
                // before writing over it (RADEONCopy starts at the last line or column then).
                let same = source == destination;
                let down = same && area.y > at.1;
                let right = same && area.y == at.1 && area.x > at.0;
                let (w, h) = (area.w as u32 - 1, area.h as u32 - 1);
                let (sx, dx) = if right { (at.0 as u32 + w, area.x as u32 + w) } else { (at.0 as u32, area.x as u32) };
                let (sy, dy) = if down { (at.1 as u32 + h, area.y as u32 + h) } else { (at.1 as u32, area.y as u32) };
                let direction = if right { 0 } else { DST_X_LEFT_TO_RIGHT } | if down { 0 } else { DST_Y_TOP_TO_BOTTOM };
                Writes::new(&[
                    (DP_GUI_MASTER_CNTL, self.master() | GMC_SRC_PITCH_OFFSET_CNTL | GMC_DST_PITCH_OFFSET_CNTL
                        | GMC_BRUSH_NONE | ROP3_S | DP_SRC_SOURCE_MEMORY),
                    (DP_CNTL, direction),
                    (SRC_PITCH_OFFSET, source.pitch_offset()),
                    (DST_PITCH_OFFSET, destination.pitch_offset()),
                    (SRC_Y_X, yx(sx, sy)),
                    (DST_Y_X, yx(dx, dy)),
                    (DST_HEIGHT_WIDTH, size(area)),
                ])
            }
        }
    }
}

/// The registers `RADEONEngineRestore` sets once: no scissor, a full write mask, the brush's and source's other
/// colours, and host data in the CPU's byte order (DP_DATATYPE's HOST_BIG_ENDIAN_EN clear, read and written back).
pub const DEFAULTS: [(usize, u32); 5] = [
    (DEFAULT_SC_BOTTOM_RIGHT, DEFAULT_SC_RIGHT_MAX | DEFAULT_SC_BOTTOM_MAX),
    (DP_BRUSH_BKGD_CLR, 0),
    (DP_SRC_FRGD_CLR, 0xffff_ffff),
    (DP_SRC_BKGD_CLR, 0),
    (DP_WRITE_MASK, 0xffff_ffff),
];

/// RBBM_SOFT_RESET's bits that `RADEONEngineReset` pulses on a chip before the R300: first with the host interface,
/// then without it.
pub const RESET_FIRST: u32 = SOFT_RESET_CP | SOFT_RESET_HI | SOFT_RESET_SE | SOFT_RESET_RE | SOFT_RESET_PP
    | SOFT_RESET_E2 | SOFT_RESET_RB;
pub const RESET_SECOND: u32 = SOFT_RESET_CP | SOFT_RESET_SE | SOFT_RESET_RE | SOFT_RESET_PP | SOFT_RESET_E2
    | SOFT_RESET_RB;

/// Up to seven register writes, the most an op takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Writes {
    writes: [(usize, u32); 7],
    len: usize,
}
impl Writes {
    fn new(writes: &[(usize, u32)]) -> Self {
        let mut out = Writes { writes: [(0, 0); 7], len: writes.len() };
        out.writes[..writes.len()].copy_from_slice(writes);
        out
    }
    pub fn as_slice(&self) -> &[(usize, u32)] {
        &self.writes[..self.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oscar_scanout::Format;

    fn vaio_in(format: Format) -> Layout {
        let surface = Surface::place(8 << 20, 1280, 600, format).unwrap();
        let cursors = surface.cursors(7).unwrap();
        // The kernel's console: 800x600, 800 pixels a line (the VAIO's desktop log, `display: 800x600 (stride 800)`).
        let heap = Heap::place(Some(800 * 4 * 600), &surface, cursors).unwrap();
        Layout { base: Layout::base_of(0xf7ff_f000), heap, surface, pixel_bytes: format.bytes(), staging: Some(0xefe0_0000) }
    }

    fn vaio() -> Layout {
        vaio_in(Format::Xrgb8888)
    }

    #[test]
    fn the_heap_lies_between_the_console_and_the_cursor() {
        let layout = vaio();
        assert_eq!(layout.heap, Heap { offset: 0x1d5000, bytes: 0x4f3000 - 0x1d5000 });
        // Without the console's size, the surface's is kept for it.
        let surface = layout.surface;
        assert_eq!(Heap::place(None, &surface, 0x4f3000).unwrap().offset, surface.bytes);
        let narrow = vaio_in(Format::Rgb565).surface;
        assert_eq!(Heap::place(None, &narrow, 0x4f3000).unwrap().offset, narrow.bytes * 2);
        assert!(Heap::place(Some(0x4f3000), &surface, 0x4f3000).is_err());
    }

    #[test]
    fn targets_are_memory_controller_addresses() {
        let layout = vaio();
        assert_eq!(layout.base, 0xf000_0000);
        let scanout = layout.place(Target::SCANOUT);
        assert_eq!(scanout, Place { address: 0xf050_f000, pitch: 5120 });
        assert_eq!(scanout.pitch_offset(), 80 << 22 | 0xf050_f000 >> 10);
        let heap = layout.place(Target { offset: 0x400, pitch: 256 });
        assert_eq!(heap, Place { address: 0xf01d_5400, pitch: 256 });
        // Staging memory is the GART's window (gart.rs), below video memory.
        let staged = layout.place(Target::staging(0x800, 2560));
        assert_eq!(staged, Place { address: 0xefe0_0800, pitch: 2560 });
        assert_eq!(staged.pitch_offset(), 40 << 22 | 0xefe0_0800 >> 10);
    }

    #[test]
    fn a_fill_is_a_solid_brush_and_a_copy_runs_against_its_overlap() {
        let layout = vaio();
        let area = Area { x: 10, y: 20, w: 30, h: 40 };
        let fill = layout.writes(&Op::Fill { to: Target::SCANOUT, area, color: 0x123456 });
        assert_eq!(fill.as_slice()[0], (DP_GUI_MASTER_CNTL, 0x10f0_36d2));
        assert_eq!(fill.as_slice()[4..], [(DST_Y_X, 20 << 16 | 10), (DST_HEIGHT_WIDTH, 40 << 16 | 30)]);
        let copy = |at: (u16, u16)| layout.writes(&Op::Copy { from: Target::SCANOUT, at, to: Target::SCANOUT, area });
        let direction = |w: Writes| (w.as_slice()[1].1, (w.as_slice()[4].1, w.as_slice()[5].1));
        // Up and left: from the start.
        assert_eq!(direction(copy((15, 25))), (3, (25 << 16 | 15, 20 << 16 | 10)));
        // Down: from the last line.
        assert_eq!(direction(copy((10, 5))), (1, (44 << 16 | 10, 59 << 16 | 10)));
        // Right along the same lines: from the last column.
        assert_eq!(direction(copy((0, 20))), (2, (20 << 16 | 29, 20 << 16 | 39)));
        // From another surface it always starts at the top left.
        let other = layout.writes(&Op::Copy { from: Target { offset: 0, pitch: 256 }, at: (0, 0), to: Target::SCANOUT, area });
        assert_eq!(other.as_slice()[0], (DP_GUI_MASTER_CNTL, 0x12cc_36f3));
        assert_eq!(other.as_slice()[1], (DP_CNTL, 3));
    }

    #[test]
    fn at_16_bits_the_engine_draws_rgb565_on_lines_of_half_the_bytes() {
        let layout = vaio_in(Format::Rgb565);
        let scanout = layout.place(Target::SCANOUT);
        assert_eq!(scanout.pitch, 2560);
        assert_eq!(scanout.pitch_offset() >> 22, 40);
        let area = Area { x: 10, y: 20, w: 30, h: 40 };
        let fill = layout.writes(&Op::Fill { to: Target::SCANOUT, area, color: 0xf800 });
        // GMC_DST_DATATYPE 4, RGB565, where 32 bits are 6; the brush's colour is the pixel as given.
        assert_eq!(fill.as_slice()[0].1 & 0xf00, GMC_DST_16BPP);
        assert_eq!(fill.as_slice()[0].1 & !0xf00, 0x10f0_36d2 & !0xf00);
        assert_eq!(fill.as_slice()[1], (DP_BRUSH_FRGD_CLR, 0xf800));
        let copy = layout.writes(&Op::Copy { from: Target { offset: 0, pitch: 128 }, at: (0, 0), to: Target::SCANOUT, area });
        assert_eq!(copy.as_slice()[0].1 & 0xf00, GMC_DST_16BPP);
    }
}
