//! radeond: the display driver for ATI's RV100, the Radeon 7000/VE (PCI 1002:5159 and 515a) and Mobility M6 (4c59
//! and 4c5a, the Sony VAIO PCG-C1MSX's), serving the scanout protocol (SCANOUT, user/scanout) as vm-display does: the
//! window server acquires a surface in video memory and draws into it, so PRESENT only counts frames.
//!
//! The surface's pixels. 16-bit RGB565 for a display that shows 18 bits or fewer, 32-bit XRGB8888 otherwise
//! (`radeond::format_for`), and ACQUIRE's reply says which. A panel's depth is what the BIOS left in LVDS_GEN_CNTL:
//! frame modulation on means a panel of six bits a channel (`radeond::panel_depth`; the VAIO's, vaio/HARDWARE.md).
//! With no panel, `%depth=BITS` gives it (the graph's, as for the size), and 24 without; given with a panel, it wins
//! (to compare the two on the machine).
//!
//! The mode. With a flat panel lit (LVDS_GEN_CNTL's LVDS_ON), the panel's own timing from the video BIOS's flat-panel
//! table, which must agree with the panel size the BIOS's registers drive, or with the panel's timing when the BIOS
//! shows a smaller mode unscaled in its middle (the VAIO C1MSX's 800x600 on its 1280x600); with no usable table, the
//! BIOS's own mode if it is the panel's, unscaled. With no panel, VESA CVT reduced blanking at the graph's `%width` x
//! `%height` (QEMU's ati-vga, which has neither). The pixel clock keeps the PLL's dividers if they give it to within
//! 0.5%, else takes the panel table's, else searches within the BIOS's PLL limits (lib.rs, bios.rs, pll.rs). The
//! panel's LVDS power and backlight stay as the BIOS left them. A mode that can't be justified isn't set: radeond says
//! why, leaves the BIOS's mode and the kernel's console on the screen, and refuses ACQUIRE with ENODEV.
//!
//! The surface sits at the end of video memory (8 MiB where CONFIG_MEMSIZE reads 0, as the M6's does), clear of the
//! firmware's framebuffer at its start, where the kernel's console goes on drawing unseen. A run that finds the
//! registers already holding its mode writes none of them, so a restart keeps the picture; a run init stopped hands
//! the window server's lease to the next, and the run after a crash tells the window server its lease has ended.
//! No interrupt is used, and the chip's are masked.
//!
//! The pointer (`cursor`, oscar-scanout's CURSOR): with the channel, the CRTC's hardware cursor shows the window
//! server's pointer, which then neither draws it nor copies anything to move it. Every shape's 64x64 ARGB image is
//! written once into video memory just below the surface; each message the window server sends as the pointer moves
//! sets the shape and the position, in a thread of its own so that nothing else radeond does delays it. The cursor
//! shows from the window server's first frame until it releases the display or closes the channel.
//!
//! init.conf, the window server's line taking the other ends of `scanout` and `cursor`:
//!
//! ```text
//! physical vbios 0xc0000 0x10000
//! channel scanout
//! channel cursor
//! service radeond @scanout=scanout @cursor=cursor @boot-log=boot-log @vbios=vbios
//! ```
//!
//! and on a card with no panel, `%width=W %height=H` and maybe `%depth=18` on the service line
//! (user/radeond/tests/qemu.conf, qemu-16.conf).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{boxed::Box, format, string::String, sync::Arc, vec, vec::Vec};
use bootinfo::{PixelFormat, splash::{Layout, Rotation}};
use dross_abi::{rights, vm};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, deadline::Duration, pci::{Mmio, Pci}, println, service::Service, sync::Mutex,
               sys, thread};
use oscar_desktop::server::{CURSOR_SHAPES, cursor_image};
use oscar_scanout::{self as scanout, Format, Info, Session, Step};
use radeond::{Mode, Surface, Timing, bios, centred, cursor, format_for, palette, panel_depth, pll::{self, Dividers, Limits},
              reg::*, stretched, unscaled};

// Its main thread reached at most 7.4 KiB of stack on the VAIO (the memory census, 2026-12-12): 64 KiB on
// 32-bit, where the 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 64 << 10);

const VENDOR: u16 = 0x1002;
const DEVICES: [u16; 4] = [0x4c59, 0x4c5a, 0x5159, 0x515a];
/// The video BIOS's window, which init.conf's `physical vbios` line grants.
const VBIOS: u64 = 0xc0000;
const VBIOS_BYTES: u64 = 0x10000;
/// The M6's video memory, which its CONFIG_MEMSIZE reports as 0 (vaio/HARDWARE.md, quirk 3).
const ASSUMED_VRAM: u64 = 8 << 20;
/// Bits of CRTC_GEN_CNTL and CRTC_EXT_CNTL that radeond sets for a mode, and the timing registers' fields. The cursor's
/// enable and mode aren't the mode's: a later run finds them as the cursor left them (`Cursor`).
const GEN_BITS: u32 = CRTC_DBL_SCAN_EN | CRTC_INTERLACE_EN | CRTC_CSYNC_EN | CRTC_PIX_WIDTH | CRTC_EXT_DISP_EN | CRTC_EN
    | CRTC_DISP_REQ_EN_B;
const BLANK: u32 = CRTC_DISPLAY_DIS | CRTC_HSYNC_DIS | CRTC_VSYNC_DIS;
const EXT_BITS: u32 = VGA_ATI_LINEAR | XCRT_CNT_EN | BLANK;
const H_TOTAL_DISP: u32 = 0x01ff_03ff;
const H_SYNC: u32 = 0x00bf_1fff;
const V_TOTAL_DISP: u32 = 0x07ff_07ff;
const V_SYNC: u32 = 0x009f_07ff;

/// The chip's registers, and its PLL's through CLOCK_CNTL_INDEX and CLOCK_CNTL_DATA. MM_INDEX and MM_DATA are the
/// cursor's alone (`Cursor`).
struct Chip(Mmio);

impl Chip {
    fn read(&self, register: usize) -> u32 {
        self.0.read32(register)
    }
    fn write(&self, register: usize, value: u32) {
        self.0.write32(register, value)
    }
    fn modify(&self, register: usize, clear: u32, set: u32) {
        self.write(register, self.read(register) & !clear | set)
    }
    /// An RV100 needs 5 ms after each PLL data access, or a later access can hang it (radeon_driver.c,
    /// CHIP_ERRATA_PLL_DELAY).
    fn pll(&self, index: u8) -> u32 {
        self.0.write8(CLOCK_CNTL_INDEX, index & 0x3f);
        let value = self.read(CLOCK_CNTL_DATA);
        thread::sleep(Duration::from_millis(5));
        value
    }
    fn set_pll(&self, index: u8, value: u32) {
        self.0.write8(CLOCK_CNTL_INDEX, index & 0x3f | PLL_WR_EN);
        self.write(CLOCK_CNTL_DATA, value);
        thread::sleep(Duration::from_millis(5));
    }
    fn modify_pll(&self, index: u8, clear: u32, set: u32) {
        let value = self.pll(index);
        self.set_pll(index, value & !clear | set)
    }
    /// The pixel clock's dividers as they are: PPLL_REF_DIV and the PPLL_DIV_n that CLOCK_CNTL_INDEX selects.
    fn dividers(&self) -> Dividers {
        let selected = self.0.read8(CLOCK_CNTL_INDEX + 1) & 3;
        Dividers::read(self.pll(PPLL_REF_DIV), self.pll(PPLL_DIV_0 + selected))
    }
    fn timing(&self) -> Timing {
        Timing {
            h_total_disp: self.read(CRTC_H_TOTAL_DISP),
            h_sync_strt_wid: self.read(CRTC_H_SYNC_STRT_WID),
            v_total_disp: self.read(CRTC_V_TOTAL_DISP),
            v_sync_strt_wid: self.read(CRTC_V_SYNC_STRT_WID),
        }
    }
}

/// What a run sets: the mode, its dividers, whether it drives the panel, and the surface's pixels.
struct Plan {
    mode: Mode,
    dividers: Dividers,
    reference: u32,
    panel: bool,
    format: Format,
}

fn describe(mode: &Mode) -> String {
    format!("{}x{} at {} kHz, {} x {}, syncs {}-{} and {}-{}, {}.{:03} Hz", mode.width, mode.height, mode.clock,
            mode.h_total, mode.v_total, mode.h_sync_start, mode.h_sync_end, mode.v_sync_start, mode.v_sync_end,
            mode.refresh() / 1000, mode.refresh() % 1000)
}

/// Decides the mode from the BIOS's tables, the BIOS's registers and the graph's size, logging what each says, and the
/// pixels from the panel's depth or the graph's.
fn plan(chip: &Chip, rom: Option<&[u8]>, graph: Option<(u32, u32)>, graph_depth: Option<u32>) -> Result<Plan, String> {
    let bios = match rom.map(bios::parse) {
        Some(Ok(bios)) => {
            println!("radeond: video BIOS for {VENDOR:04x}:{:04x}, {} KiB", bios.device, bios.bytes / 1024);
            Some(bios)
        }
        Some(Err(error)) => {
            println!("radeond: video BIOS: {error}");
            None
        }
        None => None,
    };
    let limits = match bios.as_ref().map(|bios| bios.limits) {
        Some(Ok(limits)) => {
            println!("radeond: BIOS PLL: reference {} kHz, divider {}, VCO {}-{} kHz, input {}-{} kHz", limits.reference,
                     limits.reference_divider, limits.vco_min, limits.vco_max, limits.input_min, limits.input_max);
            limits
        }
        other => {
            println!("radeond: BIOS PLL: {}; using xf86-video-ati's defaults", other.map_or("no video BIOS", |r| r.unwrap_err()));
            Limits::DEFAULT
        }
    };
    let (lvds, control) = (chip.read(LVDS_GEN_CNTL), chip.read(CRTC_GEN_CNTL));
    let current = chip.dividers();
    // The extended CRTC's registers describe the BIOS's mode only while it scans out from them.
    let running = (control & (CRTC_EXT_DISP_EN | CRTC_EN) == CRTC_EXT_DISP_EN | CRTC_EN)
        .then(|| chip.timing().mode(current.clock(limits.reference)));
    println!("radeond: BIOS left LVDS_GEN_CNTL {lvds:#010x}, CRTC_GEN_CNTL {control:#010x}, PLL dividers {}/{}/{} ({} kHz), {}",
             current.reference, current.feedback, current.post, current.clock(limits.reference),
             running.as_ref().map_or(String::from("no extended mode"), describe));
    let mut table_dividers = None;
    let mut table_setup = None;
    let mode = if lvds & LVDS_ON != 0 {
        if lvds & LVDS_SEL_CRTC2 != 0 {
            return Err("the panel is on the second CRTC, which radeond does not drive".into());
        }
        let (horizontal, vertical) = (chip.read(FP_HORZ_STRETCH), chip.read(FP_VERT_STRETCH));
        let scaler = stretched(horizontal, vertical);
        println!("radeond: BIOS left FP_HORZ_STRETCH {horizontal:#010x}, FP_VERT_STRETCH {vertical:#010x}: {}",
                 scaler.map_or(String::from("not stretching"), |(w, h)| format!("stretching to {w}x{h}")));
        let driven = scaler.or(running.map(|mode| (mode.width, mode.height)));
        let panel = bios.map(|bios| bios.panel).unwrap_or(Err("no video BIOS"));
        let table = panel.as_ref().map_err(|error| *error).and_then(|panel| {
            let id = core::str::from_utf8(&panel.id).unwrap_or("?").trim_end();
            println!("radeond: panel table: \"{id}\", {}x{}, dividers {:?}", panel.width, panel.height, panel.dividers);
            table_dividers = panel.dividers;
            table_setup = panel.setup;
            let mode = panel.mode?;
            if driven.is_some_and(|size| size != (panel.width, panel.height)) {
                // Unscaled and smaller, in the table's own timing: the BIOS shows its mode in the middle of the panel.
                match running.filter(|running| scaler.is_none() && centred(running, &mode)) {
                    Some(running) => println!("radeond: the BIOS shows {}x{} unscaled in the middle of the table's timing",
                                              running.width, running.height),
                    None => {
                        println!("radeond: panel table's timing: {}", describe(&mode));
                        return Err("its size is not the one the BIOS drives");
                    }
                }
            }
            Ok(mode)
        });
        match (table, running) {
            (Ok(mode), _) => {
                println!("radeond: panel mode from the table: {}", describe(&mode));
                if running.is_some_and(|running| Timing::of(&running) != Timing::of(&mode)) {
                    println!("radeond: the BIOS's mode differs from the table's");
                }
                mode
            }
            (Err(error), Some(running)) if driven == Some((running.width, running.height)) && running.check().is_ok() => {
                println!("radeond: panel table: {error}; keeping the BIOS's own mode, which is the panel's size");
                running
            }
            (Err(error), _) => return Err(format!("panel table: {error}, and the BIOS's mode is not the panel's own")),
        }
    } else {
        let (width, height) = graph.ok_or("no panel is lit and the graph gives no %width and %height")?;
        let mode = Mode::reduced_blanking(width, height).map_err(|error| format!("{width}x{height}: {error}"))?;
        println!("radeond: no panel; CVT reduced blanking for the graph's size: {}", describe(&mode));
        mode
    };
    let depth = if lvds & LVDS_ON != 0 {
        let modulation = |bits: u32| ["none", "2 grey levels", "4 grey levels", "?"][(bits & 3) as usize];
        println!("radeond: the panel shows {} bits: LVDS_GEN_CNTL's frame modulation {}, panel format {}{}", panel_depth(lvds),
                 modulation(lvds >> 4), lvds >> 3 & 1, table_setup.map_or(String::new(), |setup| format!(
                     "; the panel table's setup word {setup:#010x}: frame modulation {}, panel format {}",
                     modulation(setup >> 8), setup & 1)));
        // The graph's %depth over the panel's, to compare one with the other on the machine.
        if let Some(depth) = graph_depth.filter(|&depth| depth != panel_depth(lvds)) {
            println!("radeond: the graph's %depth={depth} over the panel's");
        }
        graph_depth.unwrap_or(panel_depth(lvds))
    } else {
        graph_depth.unwrap_or(24)
    };
    let dividers = if current.check(&limits, mode.clock).is_ok() {
        current
    } else if let Some(dividers) = table_dividers.filter(|dividers| dividers.check(&limits, mode.clock).is_ok()) {
        dividers
    } else {
        pll::search(&limits, mode.clock).map_err(|error| format!("PLL for {} kHz: {error}", mode.clock))?
    };
    Ok(Plan { mode, dividers, reference: limits.reference, panel: lvds & LVDS_ON != 0, format: format_for(depth) })
}

/// The registers that hold a plan, as (register, value, the fields compared), in the order they are written.
fn registers(chip: &Chip, plan: &Plan, surface: &Surface) -> Vec<(usize, u32, u32)> {
    let timing = Timing::of(&plan.mode);
    let ext = chip.read(CRTC_EXT_CNTL) & CRTC_CRT_ON | VGA_ATI_LINEAR | XCRT_CNT_EN;
    let mut state = alloc::vec![
        (CRTC_H_TOTAL_DISP, timing.h_total_disp, H_TOTAL_DISP),
        (CRTC_H_SYNC_STRT_WID, timing.h_sync_strt_wid, H_SYNC),
        (CRTC_V_TOTAL_DISP, timing.v_total_disp, V_TOTAL_DISP),
        (CRTC_V_SYNC_STRT_WID, timing.v_sync_strt_wid, V_SYNC),
        (CRTC_OFFSET, surface.offset as u32, 0x07ff_ffff),
        (CRTC_PITCH, surface.pitch_register(), 0x7ff),
    ];
    if plan.panel {
        let (horizontal, vertical) = unscaled(chip.read(FP_HORZ_STRETCH), chip.read(FP_VERT_STRETCH), &plan.mode);
        state.extend([
            (FP_HORZ_STRETCH, horizontal, !0),
            (FP_VERT_STRETCH, vertical, !0),
            (CRTC_MORE_CNTL, 0, !0),
            (FP_HORZ_VERT_ACTIVE, 0, !0),
            (FP_CRTC_H_TOTAL_DISP, timing.h_total_disp, H_TOTAL_DISP),
            (FP_H_SYNC_STRT_WID, timing.h_sync_strt_wid, H_SYNC),
            (FP_CRTC_V_TOTAL_DISP, timing.v_total_disp, V_TOTAL_DISP),
            (FP_V_SYNC_STRT_WID, timing.v_sync_strt_wid, V_SYNC),
        ]);
    }
    state.extend([
        (CRTC_GEN_CNTL, CRTC_EXT_DISP_EN | CRTC_EN | match plan.format {
            Format::Xrgb8888 => CRTC_PIX_WIDTH_32BPP,
            Format::Rgb565 => CRTC_PIX_WIDTH_16BPP,
        }, GEN_BITS),
        (CRTC_EXT_CNTL, ext, EXT_BITS),
    ]);
    state
}

/// Sets the plan in xf86-video-ati's order (legacy_crtc.c: RADEONRestoreCrtcRegisters, RADEONRestoreRMXRegisters,
/// RADEONRestorePLLRegisters, then the CRTC's DPMS on): the CRTC stopped and blanked while its registers change.
fn set(chip: &Chip, plan: &Plan, state: &[(usize, u32, u32)]) {
    let [rest @ .., (_, control, _), (_, ext, _)] = state else { unreachable!() };
    let off = control & !CRTC_EN;
    chip.write(CRTC_GEN_CNTL, off | CRTC_DISP_REQ_EN_B);
    chip.write(CRTC_EXT_CNTL, ext | BLANK);
    chip.write(CRTC_OFFSET_CNTL, 0);
    for &(register, value, _) in rest {
        chip.write(register, value);
    }
    chip.modify(DISP_MERGE_CNTL, DISP_RGB_OFFSET_EN, 0);
    chip.write(CRTC_GEN_CNTL, off);
    if chip.dividers() != plan.dividers {
        set_pll(chip, plan);
    }
    // Every pixel goes through the first CRTC's palette: for 32 bits an identity ramp of 10-bit levels, for 16 each
    // 5- or 6-bit level at the index it shifts to (radeond::palette).
    chip.modify(DAC_CNTL2, DAC2_PALETTE_ACC_CTL, 0);
    chip.modify(DAC_CNTL, 0, DAC_8BIT_EN | DAC_MASK_ALL);
    for index in 0..256u32 {
        chip.0.write8(PALETTE_INDEX, index as u8);
        chip.write(PALETTE_30_DATA, palette(plan.format, index));
    }
    chip.write(CRTC_GEN_CNTL, *control);
    chip.write(CRTC_EXT_CNTL, *ext);
}

/// Programs PPLL_DIV_3 and selects it (legacy_crtc.c, RADEONRestorePLLRegisters): the pixel clock runs from the
/// CPU clock while the PLL is held in reset and takes the dividers in an atomic update.
fn set_pll(chip: &Chip, plan: &Plan) {
    let dividers = plan.dividers;
    let updating = PPLL_RESET | PPLL_ATOMIC_UPDATE_EN | PPLL_VGA_ATOMIC_UPDATE_EN;
    chip.modify_pll(VCLK_ECP_CNTL, VCLK_SRC_SEL, VCLK_SRC_SEL_CPUCLK);
    chip.modify_pll(PPLL_CNTL, updating | PPLL_PVG, updating | dividers.gain(plan.reference) << 11);
    chip.modify(CLOCK_CNTL_INDEX, 0, PLL_DIV_SEL);
    chip.modify_pll(PPLL_REF_DIV, PPLL_REF_DIV_MASK, dividers.reference);
    chip.modify_pll(PPLL_DIV_3, PPLL_FB_DIV | PPLL_POST_DIV, dividers.register());
    // The update bit reads as set until the PLL has taken the dividers.
    let settled = || (0..100).any(|_| chip.pll(PPLL_REF_DIV) & PPLL_ATOMIC_UPDATE == 0);
    let before = settled();
    chip.modify_pll(PPLL_REF_DIV, 0, PPLL_ATOMIC_UPDATE);
    if !(before && settled()) {
        println!("radeond: the PLL's divider update never finished");
    }
    chip.set_pll(HTOTAL_CNTL, 0);
    chip.modify_pll(PPLL_CNTL, updating | PPLL_SLEEP, 0);
    thread::sleep(Duration::from_millis(50));
    chip.modify_pll(VCLK_ECP_CNTL, VCLK_SRC_SEL, VCLK_SRC_SEL_PPLLCLK);
    let read = chip.dividers();
    println!("radeond: PLL set to {}/{}/{} ({} kHz); it reads back {}/{}/{}", dividers.reference, dividers.feedback,
             dividers.post, dividers.clock(plan.reference), read.reference, read.feedback, read.post);
}

/// The hardware cursor, which the cursor thread moves and the main loop shows and hides with the window server's
/// lease. Its registers are written only with its lock held.
struct Cursor {
    chip: &'static Chip,
    /// Where shape 0's image is in video memory; the others follow it.
    images: u32,
    hot_spots: Vec<(i32, i32)>,
    /// Whether the window server's frames are on the screen: from its first PRESENT until it releases the display.
    shown: bool,
    enabled: bool,
    /// The newest shape and hot-spot position the window server sent.
    latest: Option<(u32, i32, i32)>,
    /// For the one line that says how the first `STATS` moves went: messages read, moves set, and the time setting
    /// them took in total and at most, in ns on the kernel's clock.
    read: u64,
    set: u64,
    set_ns: u64,
    set_most_ns: u64,
}

/// How many moves the cursor's one line of figures covers.
const STATS: u64 = 1000;

impl Cursor {
    /// Writes every shape's image to video memory at `images` (`framebuffer` as for `start`). A first run starts it
    /// hidden; a later run leaves the cursor as the last one did, until the window server says where it is.
    fn start(chip: &'static Chip, framebuffer: (Handle, u64), images: u64, run: u64) -> Result<Cursor, String> {
        let bytes = CURSOR_SHAPES as u64 * cursor::BYTES;
        let memory = sys::mem_physical(framebuffer.0, framebuffer.1 + images, bytes)
            .map_err(|error| format!("cursor memory: {error:?}"))?;
        let mapped = sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE);
        let _ = sys::close(memory);
        let mapped = mapped.map_err(|error| format!("cursor mapping: {error:?}"))? as *mut u32;
        let mut image = vec![0u32; cursor::SIDE * cursor::SIDE];
        let hot_spots = (0..CURSOR_SHAPES).map(|shape| {
            let hot_spot = cursor_image(shape, cursor::SIDE, &mut image);
            for (i, &pixel) in image.iter().enumerate() {
                // SAFETY: the mapping holds CURSOR_SHAPES images, and nothing else writes it.
                unsafe { mapped.add(shape as usize * image.len() + i).write_volatile(pixel) };
            }
            hot_spot
        }).collect();
        dross_rt::io::device_fence();
        let _ = sys::vm_unmap(mapped as u64, bytes);
        let enabled = chip.read(CRTC_GEN_CNTL) & CRTC_CUR_EN != 0;
        let mut cursor = Cursor { chip, images: images as u32, hot_spots, shown: run > 1, enabled, latest: None, read: 0,
                                  set: 0, set_ns: 0, set_most_ns: 0 };
        if run == 1 {
            cursor.hide();
        }
        Ok(cursor)
    }

    /// The window server's newest shape and hot-spot position, the newest of `read` messages.
    fn moved(&mut self, shape: u32, x: i32, y: i32, read: u64) {
        self.read += read;
        if shape < CURSOR_SHAPES {
            self.latest = Some((shape, x, y));
            let start = sys::clock();
            self.apply();
            let took = sys::clock() - start;
            if self.shown {
                // Where the pointer reaches the display (vaio/perf).
                sys::trace_mark(dross_abi::trace::CURSOR, (x as u32) << 16 | (y as u32 & 0xffff), shape, read as u32);
            }
            self.set += 1;
            self.set_ns += took;
            self.set_most_ns = self.set_most_ns.max(took);
            if self.set == STATS {
                println!("radeond: cursor: the first {STATS} moves from {} messages, each set in {}.{:02} us on average, \
                          {}.{:02} us at most", self.read, self.set_ns / STATS / 1000, self.set_ns / STATS / 10 % 100,
                         self.set_most_ns / 1000, self.set_most_ns / 10 % 100);
            }
        }
    }

    /// Shows the newest shape at its position, in xf86-video-ati's order (radeon_cursor.c): the position
    /// (`radeon_crtc_set_cursor_position`), then the cursor on in ARGB (`radeon_crtc_show_cursor`).
    fn apply(&mut self) {
        let Some((shape, x, y)) = self.latest.filter(|_| self.shown) else { return };
        let (hot_x, hot_y) = self.hot_spots[shape as usize];
        let registers = cursor::registers(self.images + shape * cursor::BYTES as u32, x - hot_x, y - hot_y);
        let chip = self.chip;
        chip.write(CUR_HORZ_VERT_OFF, registers.horz_vert_off);
        chip.write(CUR_HORZ_VERT_POSN, registers.horz_vert_posn);
        chip.write(CUR_OFFSET, registers.offset);
        if !self.enabled {
            self.set_enabled(true);
        }
    }

    /// The window server's frames are on the screen: the cursor too, where it last said.
    fn show(&mut self) {
        if !self.shown {
            self.shown = true;
            self.apply();
        }
    }

    fn hide(&mut self) {
        self.shown = false;
        if self.enabled {
            self.set_enabled(false);
        }
    }

    /// CRTC_GEN_CNTL's cursor bits through MM_INDEX and MM_DATA, as xf86-video-ati and Linux write them
    /// (`radeon_crtc_show_cursor`, `radeon_crtc_hide_cursor`; Linux's `radeon_show_cursor`, `radeon_hide_cursor`).
    fn set_enabled(&mut self, on: bool) {
        let chip = self.chip;
        chip.write(MM_INDEX, CRTC_GEN_CNTL as u32);
        let control = chip.read(MM_DATA);
        chip.write(MM_DATA, if on {
            control & !(CRTC_CUR_EN | CRTC_CUR_MODE) | CRTC_CUR_EN | CRTC_CUR_MODE_ARGB
        } else {
            control & !CRTC_CUR_EN
        });
        self.enabled = on;
    }
}

/// The cursor thread: the window server's newest message, whenever one comes. Its own thread, so that the pointer moves
/// whatever the main loop is doing. The channel closing, or failing, hides the cursor and ends the thread.
fn serve_cursor(channel: Handle, cursor: Arc<Mutex<Cursor>>) {
    // Room for a longer message than any, which then decodes as none.
    let mut bytes = [0u8; 64];
    loop {
        // Wait for a message, then take any others waiting: only the newest counts.
        let mut deadline = dross_rt::FOREVER;
        let (mut newest, mut read) = (None, 0);
        loop {
            match sys::channel_read(channel, &mut bytes, &mut [], deadline) {
                Ok((n, _)) => {
                    newest = scanout::cursor::decode(&bytes[..n]).or(newest);
                    read += 1;
                    deadline = 0;
                }
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(error) => {
                    cursor.lock().hide();
                    println!("radeond: the cursor's channel ended ({error:?}); the cursor is off");
                    return;
                }
            }
        }
        if let Some((shape, x, y)) = newest {
            cursor.lock().moved(shape, x, y, read);
        }
    }
}

/// The surface the window server draws into.
struct Display {
    memory: Handle,
    pixels: *mut u8,
    width: u32,
    height: u32,
    surface: Surface,
    format: Format,
    /// The mode's trace mark (dross_abi::trace::MODE): pixel clock in kHz, width << 16 | height, totals.
    mode: [u32; 3],
}
impl Display {
    fn mark_mode(&self) {
        sys::trace_mark(dross_abi::trace::MODE, self.mode[0], self.mode[1], self.mode[2]);
    }
    /// Writes the pixel numbered `i` (pitch included), `color` as XRGB8888, in the surface's format.
    /// # Safety
    /// `i` is inside the surface, and no client holds it.
    unsafe fn put(&self, i: usize, color: u32) {
        let pixel = self.format.encode(color);
        // SAFETY: as the caller promises; the mapping is the surface's whole size.
        unsafe {
            match self.format {
                Format::Xrgb8888 => (self.pixels as *mut u32).add(i).write_volatile(pixel),
                Format::Rgb565 => (self.pixels as *mut u16).add(i).write_volatile(pixel as u16),
            }
        }
    }
    /// The splash's layout over this surface. It counts 4 bytes a pixel, so a 16-bit surface's size is doubled.
    fn layout(&self) -> Option<Layout> {
        let bytes = self.surface.bytes * 4 / self.format.bytes() as u64;
        Layout::new(self.width as usize, self.height as usize, self.surface.pitch as usize, bytes, PixelFormat::Bgr,
                    Rotation::Normal)
    }
}

type Splash = (Layout, scanout::boot::BootLog);

/// The first run's picture, drawn before the mode shows it: the boot log's splash, or black.
fn first_picture(b: &Bootstrap, display: &Display) -> Option<Splash> {
    let surface = display.surface;
    let splash = scanout::boot::BootLog::source(b).and_then(|source| {
        let layout = display.layout()?;
        // SAFETY: the surface is mapped for its whole size, and nothing scans it out or holds it yet.
        layout.draw(|i, color| unsafe { display.put(i, color) });
        Some((layout, scanout::boot::BootLog::new(source)))
    });
    if splash.is_none() {
        // SAFETY: as above.
        (0..(surface.bytes / 4) as usize).for_each(|i| unsafe { (display.pixels as *mut u32).add(i).write_volatile(0) });
    }
    dross_rt::io::device_fence();
    splash
}

/// Plans, places the surface, draws the first run's picture and sets the mode: the display and the splash, or why
/// there is no display. `framebuffer` is the video memory BAR's grant and its physical address.
fn start(b: &Bootstrap, chip: &Chip, framebuffer: (Handle, u64), vram: u64, run: u64)
    -> Result<(Display, Option<Splash>), String> {
    let rom = b.handle("vbios").and_then(|grant| {
        let mapped = sys::mem_physical(grant, VBIOS, VBIOS_BYTES)
            .and_then(|memory| sys::vm_map(memory, 0, VBIOS_BYTES, 0, vm::READ));
        mapped.map_err(|error| println!("radeond: video BIOS window: {error:?}")).ok()
    });
    // SAFETY: the mapping is VBIOS_BYTES long and stays for the process's life; nothing writes the BIOS's image.
    let rom = rom.map(|address| unsafe { core::slice::from_raw_parts(address as *const u8, VBIOS_BYTES as usize) });
    let graph = b.value_u64("width").zip(b.value_u64("height")).map(|(w, h)| (w as u32, h as u32));
    let plan = plan(chip, rom, graph, b.value_u64("depth").map(|depth| depth as u32))?;
    let (width, height) = (plan.mode.width, plan.mode.height);
    let surface = Surface::place(vram, width, height, plan.format)
        .map_err(|error| format!("{width}x{height} in {vram} bytes: {error}"))?;
    let memory = sys::mem_physical(framebuffer.0, framebuffer.1 + surface.offset, surface.bytes)
        .map_err(|error| format!("surface memory: {error:?}"))?;
    let pixels = sys::vm_map(memory, 0, surface.bytes, 0, vm::READ | vm::WRITE)
        .map_err(|error| format!("surface mapping: {error:?}"))? as *mut u8;
    let mode = &plan.mode;
    let display = Display { memory, pixels, width, height, surface, format: plan.format,
                            mode: [mode.clock, width << 16 | height, mode.h_total << 16 | mode.v_total] };
    display.mark_mode();
    let state = registers(chip, &plan, &surface);
    if state.iter().all(|&(register, value, fields)| chip.read(register) & fields == value & fields) {
        println!("radeond: the registers already hold {width}x{height} at {:#x}; run {run} keeps the picture", surface.offset);
        if chip.dividers() != plan.dividers {
            set_pll(chip, &plan);
        }
        return Ok((display, None));
    }
    // A later run's surface holds what the window server drew, which the new mode shows as it was.
    let splash = if run == 1 { first_picture(b, &display) } else { None };
    set(chip, &plan, &state);
    println!("radeond: set {width}x{height}, {} bits, pitch {}, at {:#x} of {} bytes of video memory",
             plan.format.bytes() * 8, surface.pitch, surface.offset, vram);
    Ok((display, splash))
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("radeond bootstrap");
    let mut service = Service::from(&b);
    let run = service.start();
    let pci = Pci::with_timeout(b.handle("pci").expect("pcid connection"), 2000);
    let found = DEVICES.iter().find_map(|&id| pci.find(VENDOR, id, 0).ok()).ok_or(Error::NotFound);
    let device = match found.and_then(|bdf| pci.open(bdf)) {
        Ok(device) => device,
        Err(error) => {
            println!("radeond: no RV100: {error:?}");
            return 1;
        }
    };
    let chip: &'static Chip = Box::leak(Box::new(Chip(device.map_bar(2).expect("register BAR"))));
    // No interrupt is used; the line (IRQ 9 on the VAIO) may be another device's too.
    chip.write(GEN_INT_CNTL, 0);
    let command = device.config_read(4, 2).expect("command");
    if command & 2 == 0 {
        device.config_write(4, 2, command | 2).expect("memory decoding");
    }
    let bar = device.info.bars[0];
    let vram = match chip.read(CONFIG_MEMSIZE) {
        0 => ASSUMED_VRAM,
        bytes => bytes as u64,
    }.min(bar.size);
    let framebuffer = device.bar_grant(0).map_err(|error| format!("framebuffer BAR: {error:?}"));
    let display = framebuffer.clone().and_then(|grant| start(&b, chip, (grant, bar.phys), vram, run));
    let (display, mut splash) = match display {
        Ok((display, splash)) => (Some(display), splash),
        Err(why) => {
            println!("radeond: leaving the BIOS's mode: {why}");
            (None, None)
        }
    };
    // The hardware cursor, if the window server is given its channel and there is a mode to show it over.
    let cursor = match (b.handle("cursor"), &display, framebuffer) {
        (Some(channel), Some(display), Ok(grant)) => {
            let started = display.surface.cursors(CURSOR_SHAPES).map_err(String::from)
                .and_then(|images| Ok((images, Cursor::start(chip, (grant, bar.phys), images, run)?)));
            match started {
                Ok((images, cursor)) => {
                    println!("radeond: cursor: {CURSOR_SHAPES} shapes at {images:#x}, {}", if cursor.shown {
                        "as the last run left it" } else { "shown from the window server's first frame" });
                    let cursor = Arc::new(Mutex::new(cursor));
                    let serving = cursor.clone();
                    let options = thread::Options { stack_bytes: 16 << 10, ..thread::Options::default() };
                    match thread::spawn_with(options, move || serve_cursor(channel, serving)) {
                        Ok(thread) => {
                            let _ = sys::close(thread.detach());
                            Some(cursor)
                        }
                        Err(error) => {
                            println!("radeond: no cursor thread: {error:?}");
                            None
                        }
                    }
                }
                Err(why) => {
                    println!("radeond: no cursor: {why}");
                    None
                }
            }
        }
        _ => None,
    };
    println!("radeond: {:04x}:{:04x} at {}, run {run}", VENDOR, device.info.device, dross_rt::pci::bdf_string(device.bdf()));
    let channel = b.handle("scanout").expect("scanout channel");
    let notify = sys::notify_create().unwrap();
    sys::channel_bind(channel, notify, 1).unwrap();
    if let Some(stop) = service.stop_channel() {
        sys::channel_bind(stop, notify, 2).unwrap();
    }
    // A run init stopped hands the window server's lease to the next, which carries on with it; after a crash, any
    // lease an earlier run gave is over.
    let mut session = match service.handoff() {
        Some(handoff) if handoff.bytes.len() == 5 => {
            let frame = u32::from_le_bytes(handoff.bytes[1..5].try_into().unwrap());
            println!("radeond: resumed the scanout lease, held {}, frame {frame}", handoff.bytes[0]);
            Session::resumed(handoff.bytes[0] != 0, frame)
        }
        _ => {
            if run > 1 {
                let _ = sys::channel_write(channel, &scanout::LEASE_ENDED, &[]);
            }
            Session::default()
        }
    };
    let mut request = [0u8; 8];
    loop {
        let deadline = splash.as_ref().map_or(dross_rt::FOREVER, |(_, log)| log.deadline());
        let bits = sys::notify_wait(notify, deadline).unwrap_or(0);
        if bits & 2 != 0 && service.stop_requested() {
            let mut state = [session.held() as u8, 0, 0, 0, 0];
            state[1..].copy_from_slice(&session.frame().to_le_bytes());
            println!("radeond: stopping, handing over the lease: {:?}", service.stopped(&state, &[]));
            return 0;
        }
        loop {
            let n = match sys::channel_read(channel, &mut request, &mut [], 0) {
                Ok((n, _)) => n,
                Err(Error::PeerClosed) => {
                    if let Some(cursor) = &cursor {
                        cursor.lock().hide();
                    }
                    return 0;
                }
                Err(_) => break,
            };
            let Some(decoded) = scanout::decode(&request[..n]) else {
                let _ = sys::channel_write(channel, &scanout::status_reply(scanout::EINVAL), &[]);
                continue;
            };
            let _ = match (session.step(decoded), &display) {
                (Step::Refuse(status), _) if matches!(decoded, scanout::Request::Present) =>
                    sys::channel_write(channel, &scanout::present_reply(status, session.frame()), &[]),
                (Step::Refuse(status), _) => sys::channel_write(channel, &scanout::status_reply(status), &[]),
                (Step::Acquire, None) => sys::channel_write(channel, &scanout::status_reply(scanout::ENODEV), &[]),
                (Step::Acquire, Some(display)) => {
                    match sys::dup(display.memory, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER) {
                        Ok(surface) => {
                            // ACQUIRE hands over the shown surface, so stop drawing before replying.
                            splash = None;
                            session.acquired();
                            let info = Info { width: display.width, height: display.height, pitch: display.surface.pitch,
                                              frame: session.frame(), bytes: display.surface.bytes };
                            sys::channel_write(channel, &scanout::acquire_reply_in(display.format, &info), &[surface])
                        }
                        Err(_) => sys::channel_write(channel, &scanout::status_reply(scanout::EIO), &[]),
                    }
                }
                // The window server draws into the scanned-out memory itself: nothing to copy or flip.
                (Step::Present, _) => match session.presented(true) {
                    Ok(frame) => {
                        // Where the scan is as the window server's frame is done (vaio/perf): the glass shows it as
                        // the scan next passes its rows. The mode again now and then, for a ring that has wrapped.
                        if let Some(display) = &display {
                            let line = chip.read(CRTC_VLINE_CRNT_VLINE) >> 16 & 0x7ff;
                            sys::trace_mark(dross_abi::trace::SCANOUT, frame, line, display.mode[2] & 0xffff);
                            if frame % 1024 == 0 {
                                display.mark_mode();
                            }
                        }
                        if let Some(cursor) = &cursor {
                            cursor.lock().show();
                        }
                        sys::channel_write(channel, &scanout::present_reply(0, frame), &[])
                    }
                    Err(status) => sys::channel_write(channel, &scanout::present_reply(status, session.frame()), &[]),
                },
                (Step::Release, _) => {
                    if let Some(cursor) = &cursor {
                        cursor.lock().hide();
                    }
                    sys::channel_write(channel, &scanout::status_reply(session.released(true)), &[])
                }
                (Step::Released, _) => sys::channel_write(channel, &scanout::status_reply(0), &[]),
            };
        }
        if let (Some((layout, log)), Some(display)) = (&mut splash, &display)
            && let Some(log) = log.update(sys::clock())
        {
            // SAFETY: no client holds the surface while the splash is up.
            layout.draw_log(log, |i, color| unsafe { display.put(i, color) });
            dross_rt::io::device_fence();
        }
    }
}
