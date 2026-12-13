//! The arithmetic of radeond (main.rs), apart from the chip: the legacy video BIOS's tables (`bios`), the pixel
//! PLL's dividers (`pll`), display modes and their CRTC register encodings, and where the scanned-out surface sits in
//! video memory. Register names, offsets and fields are those of X.org's xf86-video-ati 6.14.6 (PROVENANCE.md).
#![no_std]
#[cfg(test)]
extern crate std;

use oscar_scanout::Format;

pub mod bios;
pub mod engine;
pub mod pll;
pub mod retained;

/// What makes a table, a mode or a set of dividers unusable, for the log.
pub type Error = &'static str;

/// What XFree86 logged on a PCG-C1 with this chip: `rf=2700 rd=60 min=12000 max=35000` in 10 kHz units
/// (vaio/HARDWARE.md, quirk 3), with xf86-video-ati's input range for a PLL block of revision 9 or less.
#[cfg(test)]
const VAIO: pll::Limits = pll::Limits {
    reference: 27_000, reference_divider: 60, vco_min: 120_000, vco_max: 350_000, input_min: 400, input_max: 5_000,
};

/// Register offsets in the MMIO BAR (BAR 2), their fields, and the PLL's indexes (radeon_reg.h).
pub mod reg {
    /// An index into the registers (or video memory, with bit 31) and the data there: how xf86-video-ati and Linux
    /// switch the cursor on and off in CRTC_GEN_CNTL (radeon_cursor.c).
    pub const MM_INDEX: usize = 0x00;
    pub const MM_DATA: usize = 0x04;
    pub const CLOCK_CNTL_INDEX: usize = 0x08;
    pub const PLL_WR_EN: u8 = 1 << 7;
    /// In CLOCK_CNTL_INDEX's second byte: which PPLL_DIV_n the pixel clock uses.
    pub const PLL_DIV_SEL: u32 = 3 << 8;
    pub const CLOCK_CNTL_DATA: usize = 0x0c;
    pub const GEN_INT_CNTL: usize = 0x40;
    pub const CRTC_GEN_CNTL: usize = 0x50;
    pub const CRTC_DBL_SCAN_EN: u32 = 1 << 0;
    pub const CRTC_INTERLACE_EN: u32 = 1 << 1;
    pub const CRTC_CSYNC_EN: u32 = 1 << 4;
    pub const CRTC_PIX_WIDTH: u32 = 0xf << 8;
    /// CRTC_PIX_WIDTH's value for 32 bits per pixel, xRGB.
    pub const CRTC_PIX_WIDTH_32BPP: u32 = 6 << 8;
    /// CRTC_PIX_WIDTH's value for 16 bits per pixel, RGB565.
    pub const CRTC_PIX_WIDTH_16BPP: u32 = 4 << 8;
    pub const CRTC_CUR_EN: u32 = 1 << 16;
    pub const CRTC_CUR_MODE: u32 = 7 << 20;
    /// CRTC_CUR_MODE's value for a 32-bit ARGB image, the only mode xf86-video-ati (`2 << 20`) and Linux
    /// (RADEON_CRTC_CUR_MODE_24BPP) use on these chips: "The cursor bits are always 32bpp" (radeon_cursor.c).
    pub const CRTC_CUR_MODE_ARGB: u32 = 2 << 20;
    pub const CRTC_EXT_DISP_EN: u32 = 1 << 24;
    pub const CRTC_EN: u32 = 1 << 25;
    pub const CRTC_DISP_REQ_EN_B: u32 = 1 << 26;
    pub const CRTC_EXT_CNTL: usize = 0x54;
    pub const VGA_ATI_LINEAR: u32 = 1 << 3;
    pub const XCRT_CNT_EN: u32 = 1 << 6;
    pub const CRTC_HSYNC_DIS: u32 = 1 << 8;
    pub const CRTC_VSYNC_DIS: u32 = 1 << 9;
    pub const CRTC_DISPLAY_DIS: u32 = 1 << 10;
    pub const CRTC_CRT_ON: u32 = 1 << 15;
    pub const DAC_CNTL: usize = 0x58;
    pub const DAC_8BIT_EN: u32 = 1 << 8;
    pub const DAC_MASK_ALL: u32 = 0xff << 24;
    pub const DAC_CNTL2: usize = 0x7c;
    pub const DAC2_PALETTE_ACC_CTL: u32 = 1 << 5;
    pub const PALETTE_INDEX: usize = 0xb0;
    pub const PALETTE_30_DATA: usize = 0xb8;
    pub const CONFIG_MEMSIZE: usize = 0xf8;
    pub const CRTC_H_TOTAL_DISP: usize = 0x200;
    pub const CRTC_H_SYNC_STRT_WID: usize = 0x204;
    pub const CRTC_V_TOTAL_DISP: usize = 0x208;
    pub const CRTC_V_SYNC_STRT_WID: usize = 0x20c;
    /// The line the CRTC is scanning, in bits 16-26 (CRTC_CRNT_VLINE).
    pub const CRTC_VLINE_CRNT_VLINE: usize = 0x210;
    pub const CRTC_OFFSET: usize = 0x224;
    pub const CRTC_OFFSET_CNTL: usize = 0x228;
    pub const CRTC_PITCH: usize = 0x22c;
    /// The cursor image's offset in video memory; bit 31 holds the cursor's registers until it is written clear.
    pub const CUR_OFFSET: usize = 0x260;
    pub const CUR_LOCK: u32 = 1 << 31;
    /// The image's top left corner on the screen, x << 16 | y.
    pub const CUR_HORZ_VERT_POSN: usize = 0x264;
    /// How far into the image it starts, x << 16 | y, for an image off the screen's left or top edge.
    pub const CUR_HORZ_VERT_OFF: usize = 0x268;
    pub const FP_CRTC_H_TOTAL_DISP: usize = 0x250;
    pub const FP_CRTC_V_TOTAL_DISP: usize = 0x254;
    pub const FP_HORZ_VERT_ACTIVE: usize = 0x278;
    pub const CRTC_MORE_CNTL: usize = 0x27c;
    pub const FP_HORZ_STRETCH: usize = 0x28c;
    pub const HORZ_PANEL_SIZE: u32 = 0x1ff << 16;
    pub const HORZ_STRETCH_ENABLE: u32 = 1 << 25;
    pub const HORZ_FP_LOOP_STRETCH: u32 = 7 << 28;
    pub const HORZ_AUTO_RATIO_INC: u32 = 1 << 31;
    pub const FP_VERT_STRETCH: usize = 0x290;
    pub const VERT_PANEL_SIZE: u32 = 0xfff << 12;
    pub const VERT_STRETCH_ENABLE: u32 = 1 << 25;
    pub const VERT_STRETCH_RESERVED: u32 = 0x7100_0000;
    pub const VERT_AUTO_RATIO_INC: u32 = 1 << 31;
    pub const FP_H_SYNC_STRT_WID: usize = 0x2c4;
    pub const FP_V_SYNC_STRT_WID: usize = 0x2c8;
    pub const LVDS_GEN_CNTL: usize = 0x2d0;
    pub const LVDS_ON: u32 = 1 << 0;
    pub const LVDS_PANEL_FORMAT: u32 = 1 << 3;
    /// Frame modulation: 0 none, 1 two grey levels (LVDS_2_GREY), 2 four (LVDS_4_GREY).
    pub const LVDS_FRAME_MODULATION: u32 = 3 << 4;
    pub const LVDS_SEL_CRTC2: u32 = 1 << 23;
    pub const DISP_MERGE_CNTL: usize = 0xd60;
    pub const DISP_RGB_OFFSET_EN: u32 = 1 << 8;

    /// PLL registers, reached through CLOCK_CNTL_INDEX and CLOCK_CNTL_DATA.
    pub const PPLL_CNTL: u8 = 0x02;
    pub const PPLL_RESET: u32 = 1 << 0;
    pub const PPLL_SLEEP: u32 = 1 << 1;
    pub const PPLL_PVG: u32 = 7 << 11;
    pub const PPLL_ATOMIC_UPDATE_EN: u32 = 1 << 16;
    pub const PPLL_VGA_ATOMIC_UPDATE_EN: u32 = 1 << 17;
    pub const PPLL_REF_DIV: u8 = 0x03;
    pub const PPLL_REF_DIV_MASK: u32 = 0x3ff;
    /// Written to start an update of the dividers; reads as set until the PLL has taken them.
    pub const PPLL_ATOMIC_UPDATE: u32 = 1 << 15;
    pub const PPLL_DIV_0: u8 = 0x04;
    pub const PPLL_DIV_3: u8 = 0x07;
    pub const PPLL_FB_DIV: u32 = 0x7ff;
    pub const PPLL_POST_DIV: u32 = 7 << 16;
    pub const VCLK_ECP_CNTL: u8 = 0x08;
    pub const VCLK_SRC_SEL: u32 = 3;
    pub const VCLK_SRC_SEL_CPUCLK: u32 = 0;
    pub const VCLK_SRC_SEL_PPLLCLK: u32 = 3;
    pub const HTOTAL_CNTL: u8 = 0x09;
}

/// A display mode: pixels, lines and the pixel clock in kHz. Syncs are active high unless marked negative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub clock: u32,
    pub width: u32,
    pub h_sync_start: u32,
    pub h_sync_end: u32,
    pub h_total: u32,
    pub height: u32,
    pub v_sync_start: u32,
    pub v_sync_end: u32,
    pub v_total: u32,
    pub h_sync_negative: bool,
    pub v_sync_negative: bool,
}

impl Mode {
    /// The refresh rate in millihertz.
    pub fn refresh(&self) -> u64 {
        self.clock as u64 * 1_000_000 / (self.h_total as u64 * self.v_total as u64).max(1)
    }

    /// Checks that the mode is one: syncs inside the blanking, every value one the CRTC's fields hold exactly
    /// (horizontal values in characters of 8 pixels), and a refresh rate from 30 to 120 Hz.
    pub fn check(&self) -> Result<(), Error> {
        let horizontal = self.width < self.h_total && self.width <= self.h_sync_start && self.h_sync_end <= self.h_total;
        let vertical = self.height < self.v_total && self.height <= self.v_sync_start && self.v_sync_end <= self.v_total;
        if self.width == 0 || self.height == 0 || !horizontal || !vertical {
            return Err("the syncs are not inside the blanking");
        }
        let h_sync = self.h_sync_end.saturating_sub(self.h_sync_start);
        if self.width % 8 != 0 || self.h_total % 8 != 0 || h_sync % 8 != 0 {
            return Err("the width, horizontal total or horizontal sync is not whole characters of 8 pixels");
        }
        if self.width > 4096 || self.h_total > 8192 || !(8..=0x3f * 8).contains(&h_sync) {
            return Err("a horizontal value is outside the CRTC's fields");
        }
        let v_sync = self.v_sync_end.saturating_sub(self.v_sync_start);
        if self.v_total > 0x800 || self.v_sync_start > 0x800 || !(1..=0x1f).contains(&v_sync) {
            return Err("a vertical value is outside the CRTC's fields");
        }
        if !(30_000..=120_000).contains(&self.refresh()) {
            return Err("the refresh rate is outside 30-120 Hz");
        }
        Ok(())
    }

    /// VESA CVT's reduced blanking (version 1) at 60 Hz, for a monitor with nothing to say about its timing: a
    /// blanking interval of 160 pixels and at least 460 us, the clock a multiple of 250 kHz below the exact one.
    pub fn reduced_blanking(width: u32, height: u32) -> Result<Mode, Error> {
        const FRAME_NS: u64 = 1_000_000_000 / 60;
        const MIN_V_BLANK_NS: u64 = 460_000;
        if width == 0 || height == 0 || width % 8 != 0 || height > 0x800 {
            return Err("the size is not a multiple of 8 pixels wide and at most 2048 lines");
        }
        // The vertical sync's width says the aspect ratio: 4:3, 16:9, 16:10, 5:4 and 15:9, any other is 10.
        let v_sync = match (width, height) {
            (w, h) if w * 3 == h * 4 => 4,
            (w, h) if w * 9 == h * 16 => 5,
            (w, h) if w * 10 == h * 16 => 6,
            (w, h) if w * 4 == h * 5 || w * 9 == h * 15 => 7,
            _ => 10,
        };
        let line_ns = (FRAME_NS - MIN_V_BLANK_NS) / height as u64;
        // Front porch 3 lines, back porch at least 6.
        let v_blank = (MIN_V_BLANK_NS / line_ns + 1).max(3 + v_sync + 6) as u32;
        let (h_total, v_total) = (width + 160, height + v_blank);
        let clock = (60 * h_total as u64 * v_total as u64 / 1000 / 250 * 250) as u32;
        let mode = Mode {
            clock,
            width,
            h_sync_start: width + 48,
            h_sync_end: width + 80,
            h_total,
            height,
            v_sync_start: height + 3,
            v_sync_end: height + 3 + v_sync as u32,
            v_total,
            h_sync_negative: false,
            v_sync_negative: true,
        };
        mode.check().map(|()| mode)
    }
}

/// The four timing registers of the CRTC for a mode (CRTC_H_TOTAL_DISP, CRTC_H_SYNC_STRT_WID, CRTC_V_TOTAL_DISP and
/// CRTC_V_SYNC_STRT_WID), which the panel's FP_ copies take too (legacy_crtc.c, RADEONInitCrtcRegisters).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub h_total_disp: u32,
    pub h_sync_strt_wid: u32,
    pub v_total_disp: u32,
    pub v_sync_strt_wid: u32,
}

const SYNC_POL: u32 = 1 << 23;

impl Timing {
    /// A checked mode's registers.
    pub fn of(mode: &Mode) -> Timing {
        Timing {
            h_total_disp: (mode.h_total / 8 - 1) | (mode.width / 8 - 1) << 16,
            h_sync_strt_wid: (mode.h_sync_start - 8)
                | (mode.h_sync_end - mode.h_sync_start) / 8 << 16
                | if mode.h_sync_negative { SYNC_POL } else { 0 },
            v_total_disp: (mode.v_total - 1) | (mode.height - 1) << 16,
            v_sync_strt_wid: (mode.v_sync_start - 1)
                | (mode.v_sync_end - mode.v_sync_start) << 16
                | if mode.v_sync_negative { SYNC_POL } else { 0 },
        }
    }

    /// The mode these registers describe, at `clock`.
    pub fn mode(&self, clock: u32) -> Mode {
        let h_sync_start = (self.h_sync_strt_wid & 0x1fff) + 8;
        let v_sync_start = (self.v_sync_strt_wid & 0x7ff) + 1;
        Mode {
            clock,
            width: ((self.h_total_disp >> 16 & 0x1ff) + 1) * 8,
            h_sync_start,
            h_sync_end: h_sync_start + (self.h_sync_strt_wid >> 16 & 0x3f) * 8,
            h_total: ((self.h_total_disp & 0x3ff) + 1) * 8,
            height: (self.v_total_disp >> 16 & 0x7ff) + 1,
            v_sync_start,
            v_sync_end: v_sync_start + (self.v_sync_strt_wid >> 16 & 0x1f),
            v_total: (self.v_total_disp & 0x7ff) + 1,
            h_sync_negative: self.h_sync_strt_wid & SYNC_POL != 0,
            v_sync_negative: self.v_sync_strt_wid & SYNC_POL != 0,
        }
    }
}

/// The panel scaler's registers for a mode at the panel's own size: no stretching, the panel's size in the size
/// fields, and of the BIOS's values only the bits xf86-video-ati keeps (legacy_output.c, RADEONInitRMXRegisters).
pub fn unscaled(horizontal: u32, vertical: u32, mode: &Mode) -> (u32, u32) {
    use reg::*;
    (horizontal & (HORZ_FP_LOOP_STRETCH | HORZ_AUTO_RATIO_INC) | (mode.width / 8 - 1) << 16,
     vertical & (VERT_STRETCH_RESERVED | VERT_AUTO_RATIO_INC) | (mode.height - 1) << 12)
}

/// Whether `running`, the BIOS's mode, is a smaller picture shown unscaled in the middle of `panel`'s timing: the same
/// totals and, to within 0.5%, the same pixel clock, with fewer pixels displayed. The VAIO PCG-C1MSX's BIOS runs its
/// 1280x600 panel's 1688 x 640 at 64969 kHz and displays 800x600 of it, centred, with the scaler off; its registers
/// then say nothing of the panel's size, and the timing is what shows the table is the panel's.
pub fn centred(running: &Mode, panel: &Mode) -> bool {
    running.h_total == panel.h_total
        && running.v_total == panel.v_total
        && running.clock.abs_diff(panel.clock) as u64 * 200 <= panel.clock as u64
        && running.width < panel.width
        && running.height <= panel.height
}

/// The panel size the scaler's registers hold while it stretches (xf86-video-ati's RADEONGetPanelInfoFromReg).
pub fn stretched(horizontal: u32, vertical: u32) -> Option<(u32, u32)> {
    use reg::*;
    (horizontal & HORZ_STRETCH_ENABLE != 0 && vertical & VERT_STRETCH_ENABLE != 0).then(||
        (((horizontal & HORZ_PANEL_SIZE) >> 16) * 8 + 8, ((vertical & VERT_PANEL_SIZE) >> 12) + 1))
}

/// The bits a pixel the panel shows: 18, six a channel, where the LVDS block frame-modulates the CRTC's eight bits a
/// channel down to the panel's (LVDS_GEN_CNTL's LVDS_2_GREY or LVDS_4_GREY: frame-rate control, which exists only to
/// show levels a panel lacks), else 24. A BIOS sets those bits from its panel table's setup word (`bios::Panel::setup`,
/// whose bits 8-10 Linux's radeon_combios.c copies into them). The VAIO C1MSX's BIOS leaves LVDS_GEN_CNTL 0x083dffa1:
/// four grey levels, an 18-bit panel (vaio/HARDWARE.md, "The panel's colours").
pub fn panel_depth(lvds: u32) -> u32 {
    if lvds & reg::LVDS_FRAME_MODULATION != 0 { 18 } else { 24 }
}

/// The surface's pixels for a display that shows `depth` bits a pixel: RGB565 for one of 18 or fewer, whose six bits
/// a channel 32-bit pixels would carry two more of, at twice the bytes over the bus and in video memory (the window
/// server dithers what it converts); XRGB8888 otherwise.
pub fn format_for(depth: u32) -> Format {
    if depth <= 18 { Format::Rgb565 } else { Format::Xrgb8888 }
}

/// The CRTC's palette entry `index` for `format`'s pixels, 10 bits a channel (red, green, blue from the top): every
/// pixel goes through it, as a 32-bit pixel's channel indexes it by its 8 bits, and a 16-bit pixel's by its bits
/// shifted to the top of 8 (red and blue at multiples of 8, green at multiples of 4), as xf86-video-ati loads it for
/// depth 16. So each level of 5 or 6 bits shows as its bits repeated into the low ones: 0 and the top level are the
/// panel's black and white.
pub fn palette(format: Format, index: u32) -> u32 {
    let ten = |level: u32, bits: u32| {
        let eight = level << (8 - bits) | level >> (2 * bits - 8);
        eight << 2 | eight >> 6
    };
    let (red, green, blue) = match format {
        Format::Xrgb8888 => (ten(index, 8), ten(index, 8), ten(index, 8)),
        Format::Rgb565 => (ten(index >> 3, 5), ten(index >> 2, 6), ten(index >> 3, 5)),
    };
    red << 20 | green << 10 | blue
}

/// The hardware cursor: a 64x64 image of 32-bit ARGB pixels in video memory, 256 bytes a line, which the CRTC shows
/// over the picture with its top left corner at a place on the screen (radeon_cursor.c: CURSOR_WIDTH, CURSOR_HEIGHT,
/// the stride of 256 in `radeon_crtc_set_cursor_position`, ARGB in `radeon_crtc_show_cursor`).
pub mod cursor {
    use super::reg::CUR_LOCK;

    /// Pixels a side.
    pub const SIDE: usize = 64;
    /// Bytes a line.
    pub const LINE: u32 = SIDE as u32 * 4;
    /// Bytes an image.
    pub const BYTES: u64 = LINE as u64 * SIDE as u64;

    /// The cursor's three registers for the image at `offset` in video memory with its top left corner at (x, y).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Registers {
        pub horz_vert_off: u32,
        pub horz_vert_posn: u32,
        /// Written last and without CUR_LOCK, so that the CRTC takes all three at once.
        pub offset: u32,
    }

    /// Off the screen's left or top edge, the image starts that far in: CUR_HORZ_VERT_OFF says how far, the position
    /// is 0, and CUR_OFFSET starts as many lines further in. Linux's `radeon_cursor_move_locked`, whose origin is the
    /// distance off the edge (xf86-video-ati's `radeon_crtc_set_cursor_position` adds one to it); both write OFF and
    /// POSN with CUR_LOCK and then CUR_OFFSET.
    pub fn registers(offset: u32, x: i32, y: i32) -> Registers {
        let most = SIDE as i32 - 1;
        let (x_origin, y_origin) = ((-x).clamp(0, most) as u32, (-y).clamp(0, most) as u32);
        // The position's fields: 14 bits of x, 12 of y (QEMU's ati-vga keeps those of CUR_HORZ_VERT_POSN).
        let (x, y) = (x.clamp(0, 0x3fff) as u32, y.clamp(0, 0xfff) as u32);
        Registers {
            horz_vert_off: CUR_LOCK | x_origin << 16 | y_origin,
            horz_vert_posn: CUR_LOCK | x << 16 | y,
            offset: offset + y_origin * LINE,
        }
    }
}

/// Where the scanned-out surface sits in video memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surface {
    /// From the start of video memory.
    pub offset: u64,
    /// Pixels a line: a whole number of the CRTC's 8-pixel units and of the 2D engine's 64 bytes (`engine`).
    pub pitch: u32,
    /// Bytes a pixel: 4, or 2 for RGB565.
    pub pixel: u32,
    /// Whole pages.
    pub bytes: u64,
}

impl Surface {
    /// At the end of `vram` bytes, at a page that starts a line, so that the firmware's framebuffer at the start,
    /// where the kernel's console goes on drawing, stays clear of it if no larger than the surface at 32 bits a pixel.
    pub fn place(vram: u64, width: u32, height: u32, format: Format) -> Result<Surface, Error> {
        // A line is a whole number of the engine's 64 bytes, which is also a whole number of the CRTC's 8 pixels.
        let unit = 64 / format.bytes();
        let pitch = width.div_ceil(unit) * unit;
        let line = pitch as u64 * format.bytes() as u64;
        let bytes = (line * height as u64).next_multiple_of(4096);
        let (mut a, mut b) = (line, 4096);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let align = line / a * 4096;
        let offset = vram.checked_sub(bytes).ok_or("the surface is larger than video memory")? / align * align;
        let surface = Surface { offset, pitch, pixel: format.bytes(), bytes };
        if offset < surface.firmware() {
            return Err("video memory has no room for the surface beside a firmware framebuffer of its size");
        }
        Ok(surface)
    }

    /// The room left at the start of video memory for the firmware's framebuffer: the surface's size at 32 bits a
    /// pixel, as a BIOS's or GRUB's is.
    fn firmware(&self) -> u64 {
        (self.bytes / self.pixel as u64 * 4).next_multiple_of(4096)
    }

    /// CRTC_PITCH: the pitch in 8-pixel units whatever the pixels' size, in both of its fields as xf86-video-ati
    /// writes it.
    pub fn pitch_register(&self) -> u32 {
        (self.pitch / 8) | (self.pitch / 8) << 16
    }

    /// Where `shapes` cursor images go: just below the surface, on a page, leaving below them the firmware's
    /// framebuffer's room (`place`).
    pub fn cursors(&self, shapes: u32) -> Result<u64, Error> {
        let offset = self.offset.checked_sub(shapes as u64 * cursor::BYTES).ok_or("no room for the cursor")? / 4096 * 4096;
        if offset < self.firmware() {
            return Err("no room for the cursor beside a firmware framebuffer of the surface's size");
        }
        Ok(offset)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_smaller_mode_in_the_panels_timing_is_centred() {
        // The VAIO's BIOS (desktop run radeond-desktop-1): 800x600 displayed in 1688 x 640 at 64969 kHz.
        let running = Mode { clock: 64_969, width: 800, h_sync_start: 1200, h_sync_end: 1312, h_total: 1688, height: 600,
                             v_sync_start: 604, v_sync_end: 610, v_total: 640, h_sync_negative: false, v_sync_negative: false };
        let panel = Mode { width: 1280, h_sync_start: 1328, h_sync_end: 1440, ..running };
        assert!(centred(&running, &panel));
        assert!(centred(&Mode { clock: 65_200, ..running }, &panel));
        assert!(!centred(&Mode { clock: 66_000, ..running }, &panel));
        assert!(!centred(&Mode { h_total: 1056, ..running }, &panel));
        assert!(!centred(&Mode { v_total: 628, ..running }, &panel));
        assert!(!centred(&panel, &panel));
    }

    use super::*;

    #[test]
    fn reduced_blanking_matches_cvt() {
        // VESA's published CVT-RB timings: 1024x768R at 56.00 MHz, 1184 x 790; 1280x800R at 71.00 MHz, 1440 x 823.
        let mode = Mode::reduced_blanking(1024, 768).unwrap();
        assert_eq!((mode.clock, mode.h_total, mode.v_total, mode.v_sync_end - mode.v_sync_start), (56_000, 1184, 790, 4));
        let mode = Mode::reduced_blanking(1280, 800).unwrap();
        assert_eq!((mode.clock, mode.h_total, mode.v_total, mode.v_sync_end - mode.v_sync_start), (71_000, 1440, 823, 6));
        // The VAIO's size, given as graph values where there is no panel: no standard ratio, so a 10-line sync.
        let mode = Mode::reduced_blanking(1280, 600).unwrap();
        assert_eq!((mode.clock, mode.h_total, mode.v_total, mode.v_sync_start, mode.v_sync_end), (53_250, 1440, 619, 603, 613));
        assert_eq!(mode.refresh() / 1000, 59);
        assert!(Mode::reduced_blanking(1366, 768).is_err());
        assert!(Mode::reduced_blanking(1280, 0).is_err());
    }

    #[test]
    fn timing_registers_hold_the_mode() {
        let mode = Mode::reduced_blanking(1280, 600).unwrap();
        let timing = Timing::of(&mode);
        // (1440 / 8 - 1) | (1280 / 8 - 1) << 16, the sync from pixel 1328 (written less 8) for 4 characters, and so on.
        assert_eq!(timing, Timing { h_total_disp: 0x009f_00b3, h_sync_strt_wid: 0x0004_0528, v_total_disp: 0x0257_026a,
                                    v_sync_strt_wid: 0x008a_025a });
        assert_eq!(timing.mode(mode.clock), mode);
    }

    #[test]
    fn checks_refuse_impossible_modes() {
        let good = Mode::reduced_blanking(1024, 768).unwrap();
        assert!(good.check().is_ok());
        for bad in [Mode { h_sync_start: 1000, ..good }, Mode { v_sync_end: 800, ..good }, Mode { width: 1020, ..good },
                    Mode { clock: 20_000, ..good }, Mode { v_total: 3000, ..good },
                    Mode { h_sync_end: good.h_sync_start, ..good }] {
            assert!(bad.check().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn scaler_registers() {
        use reg::*;
        let mode = Mode::reduced_blanking(1280, 600).unwrap();
        // The BIOS stretching 800x600 onto the panel: size fields 1280 / 8 - 1 and 600 - 1, both enabled.
        let (horizontal, vertical) = (HORZ_AUTO_RATIO_INC | HORZ_STRETCH_ENABLE | 159 << 16 | 0xa00,
                                      VERT_STRETCH_ENABLE | 599 << 12 | 0x3ff);
        assert_eq!(stretched(horizontal, vertical), Some((1280, 600)));
        assert_eq!(stretched(horizontal & !HORZ_STRETCH_ENABLE, vertical), None);
        assert_eq!(unscaled(horizontal, vertical | 0x7100_0000, &mode),
                   (HORZ_AUTO_RATIO_INC | 159 << 16, 0x7100_0000 | 599 << 12));
    }

    #[test]
    fn the_cursor_moves_into_its_image_off_the_left_and_top() {
        use reg::CUR_LOCK;
        let image = 0x4f3000;
        // On the screen: the position as it is, no origin, the image's own offset.
        assert_eq!(cursor::registers(image, 640, 300), cursor::Registers {
            horz_vert_off: CUR_LOCK, horz_vert_posn: CUR_LOCK | 640 << 16 | 300, offset: image });
        // 5 off the left and 7 off the top: position 0, origin (5, 7), and the image from its eighth line.
        assert_eq!(cursor::registers(image, -5, -7), cursor::Registers {
            horz_vert_off: CUR_LOCK | 5 << 16 | 7, horz_vert_posn: CUR_LOCK, offset: image + 7 * 256 });
        // Never more than the image's last line and column in.
        assert_eq!(cursor::registers(image, -100, 10), cursor::Registers {
            horz_vert_off: CUR_LOCK | 63 << 16, horz_vert_posn: CUR_LOCK | 10, offset: image });
        assert_eq!(cursor::registers(image, 0, -64).offset, image + 63 * 256);
    }

    #[test]
    fn cursor_images_sit_just_below_the_surface() {
        // The VAIO at 32 bits: the surface at 0x50f000 of 8 MiB, seven 16 KiB images below it on a page.
        let surface = Surface::place(8 << 20, 1280, 600, Format::Xrgb8888).unwrap();
        assert_eq!(surface.cursors(7), Ok(0x50f000 - 7 * 16384));
        // At 16 bits, the surface at 334 tiles of 20480 bytes.
        let surface = Surface::place(8 << 20, 1280, 600, Format::Rgb565).unwrap();
        assert_eq!(surface.cursors(7), Ok(334 * 20480 - 7 * 16384));
        // A surface with no room under it for a firmware framebuffer of its size at 32 bits and the images is refused.
        let tight = Surface { offset: 3_072_000 + 4096, pitch: 1280, pixel: 4, bytes: 3_072_000 };
        assert!(tight.cursors(1).is_err());
        let tight = Surface { offset: 3_072_000 + 4096, pitch: 1280, pixel: 2, bytes: 1_536_000 };
        assert!(tight.cursors(1).is_err());
        assert!(Surface { offset: 0, pitch: 1280, pixel: 4, bytes: 4096 }.cursors(1).is_err());
    }

    #[test]
    fn surface_sits_at_the_end_of_video_memory() {
        // 1280 pixels of 4 bytes are 5120 a line; lines and pages meet every 20480 bytes.
        let surface = Surface::place(8 << 20, 1280, 600, Format::Xrgb8888).unwrap();
        assert_eq!(surface, Surface { offset: 259 * 20480, pitch: 1280, pixel: 4, bytes: 3_072_000 });
        assert_eq!(surface.pitch_register(), 160 | 160 << 16);
        assert!(surface.offset % 5120 == 0 && surface.offset % 4096 == 0 && surface.offset + surface.bytes <= 8 << 20);
        // QEMU's RV100 has 16 MiB; the VBE offset it derives is a whole number of lines.
        assert_eq!(Surface::place(16 << 20, 1280, 600, Format::Xrgb8888).unwrap().offset, 669 * 20480);
        // A width that isn't a multiple of 8 gets a pitch that is.
        assert_eq!(Surface::place(8 << 20, 1020, 600, Format::Xrgb8888).unwrap().pitch, 1024);
        assert!(Surface::place(4 << 20, 1280, 600, Format::Xrgb8888).is_err());
        assert!(Surface::place(2 << 20, 1280, 600, Format::Xrgb8888).is_err());
        // 16 bits: 2560 bytes a line, which meets a page every 20480 bytes too; half the memory.
        let surface = Surface::place(8 << 20, 1280, 600, Format::Rgb565).unwrap();
        assert_eq!(surface, Surface { offset: 334 * 20480, pitch: 1280, pixel: 2, bytes: 1_536_000 });
        assert_eq!(surface.pitch_register(), 160 | 160 << 16);
        assert_eq!(Surface::place(16 << 20, 1280, 600, Format::Rgb565).unwrap().offset, 744 * 20480);
        assert!(Surface::place(2 << 20, 1280, 600, Format::Rgb565).is_err());
    }

    #[test]
    fn the_vaio_panel_is_18_bits_and_gets_16_bit_pixels() {
        // What the VAIO's BIOS leaves (results/vaio-c1msx-desktop-20261212/radeond-desktop-2-kernel.log): LVDS on,
        // LVDS_EN, four grey levels of frame modulation, the backlight at 255, FPDI.
        assert_eq!(panel_depth(0x083d_ffa1), 18);
        assert_eq!(format_for(panel_depth(0x083d_ffa1)), Format::Rgb565);
        assert_eq!(panel_depth(0x083d_ffa1 & !reg::LVDS_FRAME_MODULATION), 24);
        assert_eq!(panel_depth(0x083d_ff81 | 1 << 4), 18);
        assert_eq!(format_for(24), Format::Xrgb8888);
    }

    #[test]
    fn the_palette_repeats_each_levels_bits() {
        let channels = |entry: u32| (entry >> 20, entry >> 10 & 0x3ff, entry & 0x3ff);
        // 32 bits: the identity ramp, as before.
        for index in 0..256 {
            let ten = index << 2 | index >> 6;
            assert_eq!(channels(palette(Format::Xrgb8888, index)), (ten, ten, ten));
        }
        // 16 bits: red and blue level 31 at index 248, green level 63 at 252, are white; 0 is black; 16 at 128 is
        // 132 in 8 bits (16 << 3 | 16 >> 2).
        assert_eq!(channels(palette(Format::Rgb565, 248)).0, 0x3ff);
        assert_eq!(channels(palette(Format::Rgb565, 252)).1, 0x3ff);
        assert_eq!(channels(palette(Format::Rgb565, 0)), (0, 0, 0));
        assert_eq!(channels(palette(Format::Rgb565, 128)).0, 132 << 2 | 132 >> 6);
        assert_eq!(channels(palette(Format::Rgb565, 128)).1, 130 << 2 | 130 >> 6);
    }
}
