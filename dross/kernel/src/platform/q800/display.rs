//! QEMU q800's built-in NuBus slot-9 macfb (DAFB).
//!
//! QEMU creates the board's framebuffer as `nubus-macfb` at slot 9. Its registers are at
//! `0xf980_0000` and its 4 MiB VRAM at `0xf900_0000`. Without a Mac ROM, QEMU initializes the card
//! in its default 800x600 8-bit indexed mode (DAFB mode CTRL1 0xd0, CTRL2 0x700), which no Dross
//! display path consumes. Writing the DAFB mode-control registers selects the card's 800x600
//! depth-24 mode: 32-bit pixels at VRAM offset 0xe00, stride 0xd00 bytes (832 pixels), 600 rows.
//!
//! QEMU's macfb reads each 24-bit pixel as byte 0 ignored, bytes 1..3 = red, green, blue. On the
//! big-endian 68040 a 32-bit store of `0x00RRGGBB` (`bootinfo::PixelFormat::Bgr::pixel`) lands in
//! memory as `[0, R, G, B]`, exactly that layout, so the shared Oscar window server can draw its
//! native-endian XRGB8888 pixels straight into VRAM with no conversion. QEMU's bootinfo video
//! records (BI_MAC_VADDR/VDEPTH/VROW/VDIM) describe the pre-switch indexed mode; the geometry
//! here is the mode written below and is checked by QEMU screendump.
//!
//! This is the direct-display path the port uses: the kernel grants the VRAM as a display memory
//! object and bootstrap geometry to init, and the session hands both to windowd.

/// Physical base of the macfb VRAM (4 MiB; only the visible part is exposed).
pub const VRAM_BASE: u64 = 0xf900_0000;
/// Physical base of the macfb control registers.
pub const CTRL_BASE: u64 = 0xf980_0000;

const DAFB_MODE_CTRL1: u64 = 0x8;
const DAFB_MODE_CTRL2: u64 = 0xc;
/// DAFB mode-control values for the VGA 800x600 depth-24 mode in QEMU's macfb table.
const VGA_800X600_DEPTH24_CTRL1: u32 = 0x340;
const VGA_800X600_DEPTH24_CTRL2: u32 = 0x100;

pub const WIDTH: u32 = 800;
pub const HEIGHT: u32 = 600;
/// Pixels per scan line: the mode's 0xd00-byte stride divided by four bytes per pixel.
pub const STRIDE: u32 = 832;
/// Byte offset of the first visible pixel in VRAM (`mode->offset` in QEMU's macfb).
pub const OFFSET: u64 = 0xe00;
/// Visible bytes, without the blanking gap after the last row.
pub const VISIBLE_BYTES: u64 = STRIDE as u64 * HEIGHT as u64 * 4;
/// Page-rounded length of the display grant, covering `OFFSET` plus the visible pixels.
pub const SIZE: u64 = (OFFSET + VISIBLE_BYTES).next_multiple_of(4096);

/// Selects the 800x600 depth-24 mode on the built-in macfb.
///
/// Must run while the 68040 still has translation off (or with `CTRL_BASE` mapped in the
/// supervisor root); `q800_boot` calls it before `q800_enable_mmu`. CTRL2 is written first so
/// the nonzero write to CTRL1 is the one that matches the depth-24 table entry.
pub fn configure() {
    // SAFETY: QEMU's q800 machine always instantiates the slot-9 nubus-macfb, and q800_boot
    // runs this before any process or MMU exists, so these are its physical registers.
    unsafe {
        core::ptr::write_volatile((CTRL_BASE + DAFB_MODE_CTRL2) as *mut u32, VGA_800X600_DEPTH24_CTRL2);
        core::ptr::write_volatile((CTRL_BASE + DAFB_MODE_CTRL1) as *mut u32, VGA_800X600_DEPTH24_CTRL1);
    }
}

/// The boot console's view of the active mode. `base` is the first visible pixel, not the start
/// of the display grant (which is page-aligned at `VRAM_BASE`).
pub fn framebuffer() -> bootinfo::Framebuffer {
    bootinfo::Framebuffer {
        base: VRAM_BASE + OFFSET,
        size: VISIBLE_BYTES,
        width: WIDTH,
        height: HEIGHT,
        stride: STRIDE,
        format: bootinfo::PixelFormat::Bgr,
    }
}

/// Maps VRAM in the supervisor root and installs it as the kernel log's framebuffer console.
/// Windowd's mapping of the `display` grant later pauses the console through `fbcon::Claim`.
pub fn init_console() {
    let mapped = crate::paging::map_mmio(VRAM_BASE, SIZE);
    let fb = framebuffer();
    if let Some(console) = crate::fbcon::Console::at(&fb, mapped + OFFSET) {
        crate::log::init_framebuffer(console);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_covers_the_visible_framebuffer_in_whole_pages() {
        assert_eq!(OFFSET, 0xe00);
        assert_eq!(STRIDE, 0xd00 / 4);
        assert_eq!(VISIBLE_BYTES, 1_996_800);
        assert_eq!(OFFSET + VISIBLE_BYTES, 2_000_384);
        assert_eq!(SIZE, 2_002_944);
        assert_eq!(SIZE % 4096, 0);
    }
}
