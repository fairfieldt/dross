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
//! sets the shape and the position. The cursor shows from the window server's first frame until it releases the display
//! or closes the channel.
//!
//! The 2D engine (`engine`, oscar-scanout's ENGINE): with the channel, the window server has the engine fill and copy
//! rectangles on its surface and in a heap of video memory lent to it for surfaces of its own (the windows' pixels),
//! between the firmware's framebuffer and the cursor's images. Ops are written to the engine's registers by MMIO, with
//! no command processor and so no microcode; each RUN is answered once the engine is idle and its caches flushed. Given
//! `resource/dma-physical` (and not on QEMU, whose ati-vga has none), radeond also sets up the PCI GART (gart.rs) over
//! `%staging` bytes of system memory (2 MiB by default) that it lends as ENGINE's staging memory, which the engine copies
//! from as a bus master.
//!
//! One thread serves the scanout, the cursor and the engine: an engine RUN takes milliseconds at most, and a thread of
//! its own for each would cost its stack on a machine where every MiB counts.
//! `%console-stride` and `%console-height` (the kernel's display, `$display-stride` and `$display-height`) give the
//! firmware framebuffer's size, which the heap keeps clear of; without them it is taken to be the surface's.
//!
//! The console's memory. Given the kernel's display (`@display=display`), radeond takes the firmware framebuffer back
//! for the heap once the window server owns the screen: at the engine's first HELLO it maps a page of the display,
//! which stops the kernel's console drawing there (an emergency still draws), and the heap starts at video memory's
//! first byte (3000 KiB more on the VAIO's 1280x600 at 32 bits). The page stays mapped for radeond's run, so a
//! restarted radeond starts its heap at the start again. A driver's run serves RUN only after a HELLO of its own: the
//! window server says HELLO again after a RUN fails, and draws everything again into an empty heap.
//!
//! init.conf, the window server's line taking the other ends of `scanout`, `cursor` and `engine`:
//!
//! ```text
//! physical vbios 0xc0000 0x10000
//! channel scanout
//! channel cursor
//! channel engine
//! service radeond @scanout=scanout @cursor=cursor @engine=engine @display=display @boot-log=boot-log @vbios=vbios %console-stride=$display-stride %console-height=$display-height
//! ```
//!
//! and on a card with no panel, `%width=W %height=H` and maybe `%depth=18` on the service line
//! (user/radeond/tests/qemu.conf, qemu-16.conf). `%vram=BYTES` uses no more video memory than that (vaio-vm gives
//! QEMU's 16 MiB card the VAIO's 8).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{boxed::Box, format, string::String, vec, vec::Vec};
use bootinfo::{PixelFormat, splash::{Layout, Rotation}};
use dross_abi::{rights, vm};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, deadline::Duration, pci::{Mmio, Pci}, println, service::Service,
               sys, thread};
use oscar_desktop::server::{CURSOR_SHAPES, cursor_image};
use oscar_scanout::{self as scanout, Format, Info, Session, Step};
use radeond::{Mode, Surface, Timing, bios, centred, cursor, engine, format_for, gart, palette, panel_depth,
              pll::{self, Dividers, Limits}, reg::*, stretched, unscaled};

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

/// The hardware cursor, which the main loop moves as the window server's messages say, and shows and hides with its
/// lease.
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

/// Takes the cursor's messages waiting on `channel`: only the newest counts. False once the channel has ended, when the
/// cursor is off.
fn cursor_messages(channel: Handle, cursor: &mut Cursor) -> bool {
    // Room for a longer message than any, which then decodes as none.
    let mut bytes = [0u8; 64];
    let (mut newest, mut read) = (None, 0);
    loop {
        match sys::channel_read(channel, &mut bytes, &mut [], 0) {
            Ok((n, _)) => {
                newest = scanout::cursor::decode(&bytes[..n]).or(newest);
                read += 1;
            }
            Err(Error::ShouldWait | Error::TimedOut) => break,
            Err(error) => {
                cursor.hide();
                println!("radeond: the cursor's channel ended ({error:?}); the cursor is off");
                return false;
            }
        }
    }
    if let Some((shape, x, y)) = newest {
        cursor.moved(shape, x, y, read);
    }
    true
}

/// The 2D engine (oscar-scanout's ENGINE): fills and copies within video memory for the window server, on its scanout
/// surface and in the heap of video memory it lends it (`engine::Heap`), in the main loop. Each RUN's ops are
/// checked, written to the engine's registers as its FIFO takes them, then the engine's caches flushed and its idle
/// awaited before the answer, so that the window server's next CPU access to video memory follows them.
struct Engine {
    chip: &'static Chip,
    layout: engine::Layout,
    /// What the window server is told, and what bounds its ops.
    heap: scanout::engine::Heap,
    memory: Handle,
    /// The staging memory behind the PCI GART's window, if there is one.
    staging: Option<Handle>,
    /// The scanout surface, to touch what the engine wrote there on QEMU.
    scanout: *mut u8,
    qemu: bool,
    /// HOST_PATH_CNTL as found (Linux's `hdp_cntl`), for invalidating the host path's read buffer after each run.
    host_path: u32,
    /// The kernel's console's memory at the start of video memory, which the heap takes from the first HELLO.
    reclaim: Option<Reclaim>,
    /// This run has had a HELLO: RUN before one is refused (scanout::engine::ESTALE).
    greeted: bool,
    runs: u64,
    ops: u64,
    ns: u64,
    most_ns: u64,
}

/// What radeond needs to give the window server the memory the kernel's console draws in, at the start of video
/// memory: the firmware's framebuffer, which mapped anywhere keeps the kernel's log off it (the kernel's
/// `fbcon::Claim`), and video memory's grant, to lend the heap again from the start.
struct Reclaim {
    display: Handle,
    grant: Handle,
    physical: u64,
}
impl Reclaim {
    /// Takes the console's memory: the kernel's log stays off it from now until this run ends (radeond never unmaps
    /// it), and the heap grows down to the start of video memory. The new heap's memory and place.
    fn claim(&self, heap: &engine::Heap) -> Result<(Handle, engine::Heap), String> {
        let whole = engine::Heap { offset: 0, bytes: heap.offset + heap.bytes };
        sys::vm_map(self.display, 0, 4096, 0, vm::READ).map_err(|error| format!("mapping the console: {error:?}"))?;
        let memory = sys::mem_physical(self.grant, self.physical, whole.bytes)
            .map_err(|error| format!("heap memory: {error:?}"))?;
        Ok((memory, whole))
    }
}

/// How long the engine may take to take an op or to finish a run before radeond resets it.
const ENGINE_LIMIT_NS: u64 = 250_000_000;

impl Engine {
    fn start(chip: &'static Chip, layout: engine::Layout, memory: Handle, staging: Option<&Staging>, display: &Display,
             qemu: bool, reclaim: Option<Reclaim>) -> Engine {
        let heap = scanout::engine::Heap {
            bytes: layout.heap.bytes as u32,
            width: display.width,
            height: display.height,
            pixel_bytes: layout.pixel_bytes,
            offset_align: engine::OFFSET_ALIGN,
            pitch_align: engine::PITCH_ALIGN,
            staging: staging.map_or(0, |staging| staging.aperture.bytes),
        };
        let layout = engine::Layout { staging: staging.map(|staging| staging.aperture.start), ..layout };
        let engine = Engine { chip, layout, heap, memory, staging: staging.map(|staging| staging.memory), scanout: display.pixels, qemu,
                              host_path: chip.read(engine::reg::HOST_PATH_CNTL), reclaim: reclaim.filter(|_| layout.heap.offset != 0),
                              greeted: false, runs: 0, ops: 0, ns: 0, most_ns: 0 };
        // A run that ended mid-op leaves the engine to finish it; one that doesn't is reset.
        if !engine.idle() {
            println!("radeond: engine: busy at the start (RBBM_STATUS {:#x}); resetting it",
                     chip.read(engine::reg::RBBM_STATUS));
            engine.reset();
        }
        engine.defaults();
        engine
    }
    /// A HELLO: RUN is served from now on, and the first takes the console's memory into the heap if it can (the window
    /// server has the display by now, so the kernel's console isn't seen; nothing has the heap yet).
    fn greet(&mut self) {
        self.greeted = true;
        let Some(reclaim) = self.reclaim.take() else { return };
        match reclaim.claim(&self.layout.heap) {
            Ok((memory, whole)) => {
                println!("radeond: engine: the kernel's console off the first {} KiB of video memory, which the heap \
                          takes: {} KiB from the window server's first HELLO", self.layout.heap.offset / 1024,
                         whole.bytes / 1024);
                let _ = sys::close(core::mem::replace(&mut self.memory, memory));
                self.layout.heap = whole;
                self.heap.bytes = whole.bytes as u32;
            }
            Err(why) => println!("radeond: engine: the console's memory stays the kernel's: {why}"),
        }
    }
    /// RADEONEngineRestore's registers, and RB3D_CNTL cleared as RADEONEngineInit does on a chip before the R300.
    fn defaults(&self) {
        use engine::reg::*;
        self.chip.write(RB3D_CNTL, 0);
        self.chip.modify(DP_DATATYPE, HOST_BIG_ENDIAN_EN, 0);
        for &(register, value) in &engine::DEFAULTS {
            self.chip.write(register, value);
        }
    }
    /// RADEONEngineReset on a chip before the R300: RBBM_SOFT_RESET pulsed with the host interface's bit and then
    /// without, the 3D destination cache flushed between.
    fn reset(&self) {
        use engine::reg::*;
        let saved = self.chip.read(RBBM_SOFT_RESET);
        for bits in [engine::RESET_FIRST, engine::RESET_SECOND] {
            self.chip.write(RBBM_SOFT_RESET, saved | bits);
            self.chip.read(RBBM_SOFT_RESET);
            self.chip.write(RBBM_SOFT_RESET, saved & !bits);
            self.chip.read(RBBM_SOFT_RESET);
            if bits == engine::RESET_FIRST {
                self.chip.write(RBBM_SOFT_RESET, saved);
                self.chip.read(RBBM_SOFT_RESET);
                self.flush_3d();
            }
        }
        self.chip.write(RBBM_SOFT_RESET, saved);
        self.chip.read(RBBM_SOFT_RESET);
        self.defaults();
    }
    /// Polls `register` until `done` says so, for at most ENGINE_LIMIT_NS.
    fn until(&self, register: usize, done: impl Fn(u32) -> bool) -> bool {
        let start = sys::clock();
        loop {
            if done(self.chip.read(register)) {
                return true;
            }
            if sys::clock().saturating_sub(start) > ENGINE_LIMIT_NS {
                return false;
            }
        }
    }
    /// RADEONWaitForIdleMMIO: all 64 FIFO entries free and the engine inactive.
    fn idle(&self) -> bool {
        use engine::reg::*;
        self.until(RBBM_STATUS, |status| status & RBBM_FIFOCNT_MASK >= 64 && status & RBBM_ACTIVE == 0)
    }
    /// RADEONEngineFlush on a chip up to the RV280.
    fn flush_3d(&self) -> bool {
        use engine::reg::*;
        self.chip.modify(RB3D_DSTCACHE_CTLSTAT, 0, RB3D_DC_FLUSH_ALL);
        self.until(RB3D_DSTCACHE_CTLSTAT, |status| status & RB3D_DC_BUSY == 0)
    }
    fn run(&mut self, bytes: &[u8]) -> scanout::engine::Done {
        use engine::reg::*;
        use scanout::engine::{Done, Op, OP, EINVAL};
        let ops: Vec<Op> = bytes.chunks_exact(OP).map_while(Op::decode).collect();
        if let Some(refused) = (0..bytes.len() / OP).find(|&i| ops.get(i).is_none_or(|op| !self.heap.allows(op))) {
            return Done { status: EINVAL, done: refused as u32, ns: 0 };
        }
        let start = sys::clock();
        for (i, op) in ops.iter().enumerate() {
            let writes = self.layout.writes(op);
            let writes = writes.as_slice();
            if !self.until(RBBM_STATUS, |status| (status & RBBM_FIFOCNT_MASK) as usize >= writes.len()) {
                return self.hung(i, "taking an op");
            }
            for &(register, value) in writes {
                self.chip.write(register, value);
            }
        }
        // RADEONFlush2D's flush, then the idle wait and RADEONEngineFlush that RADEONWaitForIdleMMIO makes.
        self.chip.write(DSTCACHE_CTLSTAT, RB2D_DC_FLUSH_ALL);
        if !self.idle() || !self.flush_3d() {
            return self.hung(ops.len(), "finishing");
        }
        // The CPU may read what the engine wrote next: Linux's `r100_ring_hdp_flush` invalidates the host path's read
        // buffer for that.
        self.chip.write(HOST_PATH_CNTL, self.host_path | HDP_READ_BUFFER_INVALIDATE);
        self.chip.write(HOST_PATH_CNTL, self.host_path);
        let ns = sys::clock().saturating_sub(start);
        if self.qemu {
            for op in &ops {
                self.touch(op);
            }
        }
        self.count(ops.len(), ns);
        Done { status: 0, done: ops.len() as u32, ns: ns.min(u32::MAX as u64) as u32 }
    }
    fn hung(&mut self, done: usize, doing: &str) -> scanout::engine::Done {
        println!("radeond: engine: no progress {doing} after op {done} (RBBM_STATUS {:#x}); resetting it",
                 self.chip.read(engine::reg::RBBM_STATUS));
        self.reset();
        scanout::engine::Done { status: scanout::engine::EIO, done: done as u32, ns: 0 }
    }
    /// QEMU's ati-vga (10.0) writes the engine's results into video memory but marks the wrong place changed when the
    /// scanned-out surface isn't at the start of video memory (ati_2d.c adds the display's start to the destination's
    /// offset, in different units), so its display misses them. Rewriting a byte of each page the engine wrote on
    /// the surface marks it as the CPU's writes are.
    fn touch(&self, op: &scanout::engine::Op) {
        use scanout::engine::Op;
        let (Op::Fill { to, area, .. } | Op::Copy { to, area, .. }) = *op;
        if !to.is_scanout() {
            return;
        }
        let (pixel, line) = (self.layout.pixel_bytes as usize, (self.layout.surface.pitch * self.layout.pixel_bytes) as usize);
        for y in area.y as usize..area.y as usize + area.h as usize {
            let (start, end) = (y * line + area.x as usize * pixel, y * line + (area.x as usize + area.w as usize) * pixel);
            let mut at = start;
            while at < end {
                // SAFETY: within the surface's mapping (the op was checked against the scanout's size).
                unsafe {
                    let byte = self.scanout.add(at);
                    byte.write_volatile(byte.read_volatile());
                }
                at = (at / 4096 + 1) * 4096;
            }
        }
    }
    fn count(&mut self, ops: usize, ns: u64) {
        self.runs += 1;
        self.ops += ops as u64;
        self.ns += ns;
        self.most_ns = self.most_ns.max(ns);
        if self.runs == STATS {
            println!("radeond: engine: the first {STATS} runs, {} ops, each run {} us on average, {} us at most",
                     self.ops, self.ns / STATS / 1000, self.most_ns / 1000);
        }
    }
}

/// Staging memory radeond lends by default (`%staging`).
const STAGING_BYTES: u64 = 2 << 20;

/// System memory the engine reads through the PCI GART's window (gart.rs): contiguous, from `resource/dma-physical`,
/// with a table of its pages in more of the same.
struct Staging {
    memory: Handle,
    physical: u64,
    table: u64,
    aperture: gart::Aperture,
}
impl Staging {
    fn start(chip: &Chip, device: &dross_rt::pci::Device, resource: Handle, bytes: u64) -> Result<Staging, String> {
        let bytes = u32::try_from(bytes).ok().filter(|&n| n.is_multiple_of(gart::PAGE) && n != 0)
            .ok_or("staging memory of whole pages")?;
        let aperture = gart::Aperture::place(chip.read(engine::reg::MC_FB_LOCATION),
                                             chip.read(gart::reg::MC_AGP_LOCATION), bytes)?;
        // Translation off first: a run before this one may have left it on, over memory that is no longer its own. No
        // bus mastering has been on since (pcid turns it off between runs).
        for (register, value) in gart::disable(chip.read(gart::reg::AIC_CNTL)) {
            chip.write(register, value);
        }
        let (memory, physical) = sys::dma_buffer_create(resource, bytes as u64)
            .map_err(|error| format!("staging memory: {error:?}"))?;
        let table_bytes = (aperture.table_bytes() as u64).next_multiple_of(gart::PAGE as u64);
        let (table, table_physical) = sys::dma_buffer_create(resource, table_bytes)
            .map_err(|error| format!("the table's memory: {error:?}"))?;
        // The chip addresses system memory in 32 bits.
        if physical + bytes as u64 > 1 << 32 || table_physical + table_bytes > 1 << 32 {
            return Err(format!("memory above 4 GiB: {physical:#x}, {table_physical:#x}"));
        }
        let at = sys::vm_map(table, 0, table_bytes, 0, vm::READ | vm::WRITE)
            .map_err(|error| format!("mapping the table: {error:?}"))? as *mut u32;
        for (i, entry) in aperture.entries(physical as u32).enumerate() {
            // SAFETY: the mapping holds `table_bytes`, a whole page for each 1024 entries.
            unsafe { at.add(i).write_volatile(entry.to_le()) };
        }
        let _ = sys::vm_unmap(at as u64, table_bytes);
        // Bus mastering: the PCI command register's, then the chip's own (r100_enable_bm), then translation.
        let command = device.config_read(4, 2).map_err(|error| format!("command: {error:?}"))?;
        device.config_write(4, 2, command | 4).map_err(|error| format!("bus mastering: {error:?}"))?;
        chip.write(gart::reg::BUS_CNTL, chip.read(gart::reg::BUS_CNTL) & !gart::reg::BUS_MASTER_DIS);
        for (register, value) in aperture.enable(chip.read(gart::reg::AIC_CNTL), table_physical as u32) {
            chip.write(register, value);
        }
        Ok(Staging { memory, physical, table: table_physical, aperture })
    }
}

/// Answers the engine's requests waiting on `channel`, reading each into `bytes` (4 KiB, or 64 KiB for a long RUN, which
/// it then gives back). False once the channel has ended.
fn engine_requests(channel: Handle, engine: &mut Engine, bytes: &mut Vec<u8>) -> bool {
    loop {
        let n = match sys::channel_read_sized(channel, bytes, &mut [], 0) {
            Ok((n, _)) => n,
            Err(Error::ShouldWait | Error::TimedOut) => return true,
            Err(error) => {
                println!("radeond: the engine's channel ended ({error:?})");
                return false;
            }
        };
        let written = match scanout::engine::decode(&bytes[..n]) {
            Some(scanout::engine::Request::Hello) => {
                engine.greet();
                let lend = |memory| sys::dup(memory, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER);
                let staging = engine.staging.map(lend).transpose();
                match (lend(engine.memory), staging) {
                    (Ok(memory), Ok(None)) => sys::channel_write(channel, &engine.heap.encode(), &[memory]),
                    (Ok(memory), Ok(Some(staging))) => sys::channel_write(channel, &engine.heap.encode(), &[memory, staging]),
                    (memory, staging) => {
                        for handle in [memory.ok(), staging.ok().flatten()].into_iter().flatten() {
                            let _ = sys::close(handle);
                        }
                        sys::channel_write(channel, &scanout::engine::EIO.to_le_bytes(), &[])
                    }
                }
            }
            Some(scanout::engine::Request::Run(_)) if !engine.greeted => {
                let done = scanout::engine::Done { status: scanout::engine::ESTALE, done: 0, ns: 0 };
                sys::channel_write(channel, &done.encode(), &[])
            }
            Some(scanout::engine::Request::Run(ops)) => {
                let done = engine.run(ops);
                sys::channel_write(channel, &done.encode(), &[])
            }
            None => sys::channel_write(channel, &scanout::engine::EINVAL.to_le_bytes(), &[]),
        };
        if let Err(error) = written {
            println!("radeond: engine: answering: {error:?}");
        }
        if bytes.len() > sys::FIRST_READ_BYTES {
            bytes.truncate(sys::FIRST_READ_BYTES);
            bytes.shrink_to_fit();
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
}
impl Display {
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
    let display = Display { memory, pixels, width, height, surface, format: plan.format };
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
    }.min(bar.size).min(b.value_u64("vram").unwrap_or(u64::MAX));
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
    let mut cursor = match (b.handle("cursor"), &display, framebuffer.clone()) {
        (Some(channel), Some(display), Ok(grant)) => {
            let started = display.surface.cursors(CURSOR_SHAPES).map_err(String::from)
                .and_then(|images| Ok((images, Cursor::start(chip, (grant, bar.phys), images, run)?)));
            match started {
                Ok((images, cursor)) => {
                    println!("radeond: cursor: {CURSOR_SHAPES} shapes at {images:#x}, {}", if cursor.shown {
                        "as the last run left it" } else { "shown from the window server's first frame" });
                    Some((channel, cursor))
                }
                Err(why) => {
                    println!("radeond: no cursor: {why}");
                    None
                }
            }
        }
        _ => None,
    };
    // The 2D engine, if the window server is given its channel: the heap lies below the cursor's images whether or not
    // there is a cursor, so that it is the same on every run.
    let mut engine = if let (Some(channel), Some(display), Ok(grant)) = (b.handle("engine"), &display, framebuffer) {
        let console = b.value_u64("console-stride").zip(b.value_u64("console-height")).map(|(stride, h)| stride * 4 * h);
        let placed = display.surface.cursors(CURSOR_SHAPES)
            .and_then(|cursors| engine::Heap::place(console, &display.surface, cursors)).map_err(String::from)
            .and_then(|heap| sys::mem_physical(grant, bar.phys + heap.offset, heap.bytes).map(|memory| (heap, memory))
                .map_err(|error| format!("heap memory: {error:?}")));
        match placed {
            Ok((heap, memory)) => {
                let location = chip.read(engine::reg::MC_FB_LOCATION);
                let base = engine::Layout::base_of(location);
                let layout = engine::Layout { base, heap, surface: display.surface, pixel_bytes: display.format.bytes(),
                                              staging: None };
                // QEMU's devices have its subsystem vendor, 1af4, unless they say otherwise; ati-vga doesn't.
                let qemu = device.config_read(0x2c, 2).is_ok_and(|vendor| vendor == 0x1af4);
                // Staging memory for the engine to copy from, through the PCI GART, where radeond may be a bus master.
                // QEMU's ati-vga has no GART.
                let staging = match (b.handle("resource/dma-physical"), qemu) {
                    (None, _) => None,
                    (Some(_), true) => {
                        println!("radeond: gart: none on QEMU");
                        None
                    }
                    (Some(resource), false) => {
                        let bytes = b.value_u64("staging").unwrap_or(STAGING_BYTES);
                        match Staging::start(chip, &device, resource, bytes) {
                            Ok(staging) => {
                                println!("radeond: gart: {} KiB of staging memory at {:#x}, the window at {:#x}..={:#x} \
                                          (MC_AGP_LOCATION {:#x}), its table at {:#x}", bytes / 1024, staging.physical,
                                         staging.aperture.start, staging.aperture.end(),
                                         chip.read(gart::reg::MC_AGP_LOCATION), staging.table);
                                Some(staging)
                            }
                            Err(why) => {
                                println!("radeond: gart: none: {why}");
                                None
                            }
                        }
                    }
                };
                // The kernel's console's memory, which the heap takes once the window server has the display.
                let reclaim = b.handle("display").map(|display| Reclaim { display, grant, physical: bar.phys });
                let engine = Engine::start(chip, layout, memory, staging.as_ref(), display, qemu, reclaim);
                println!("radeond: engine: a heap of {} KiB at {:#x}, below the cursor; video memory at {base:#x} for the \
                          engine (MC_FB_LOCATION {location:#x}){}", heap.bytes / 1024, heap.offset,
                         if qemu { "; on QEMU, rewriting a byte a page of what it writes on the surface" } else { "" });
                Some((channel, engine, Vec::new()))
            }
            Err(why) => {
                println!("radeond: no engine: {why}");
                None
            }
        }
    } else {
        None
    };
    println!("radeond: {:04x}:{:04x} at {}, run {run}", VENDOR, device.info.device, dross_rt::pci::bdf_string(device.bdf()));
    let channel = b.handle("scanout").expect("scanout channel");
    let notify = sys::notify_create().unwrap();
    sys::channel_bind(channel, notify, 1).unwrap();
    if let Some(stop) = service.stop_channel() {
        sys::channel_bind(stop, notify, 2).unwrap();
    }
    // The cursor's and the engine's channels, served in this loop too.
    for (channel, bit) in [(cursor.as_ref().map(|c| c.0), 4), (engine.as_ref().map(|e| e.0), 8)] {
        if let Some(channel) = channel {
            sys::channel_bind(channel, notify, bit).unwrap();
        }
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
            // No DMA after the stop: the engine reads through the GART only within a RUN, and translation goes off.
            if chip.read(gart::reg::AIC_CNTL) & gart::reg::PCIGART_TRANSLATE_EN != 0 {
                for (register, value) in gart::disable(chip.read(gart::reg::AIC_CNTL)) {
                    chip.write(register, value);
                }
            }
            let mut state = [session.held() as u8, 0, 0, 0, 0];
            state[1..].copy_from_slice(&session.frame().to_le_bytes());
            println!("radeond: stopping, handing over the lease: {:?}", service.stopped(&state, &[]));
            return 0;
        }
        loop {
            let n = match sys::channel_read(channel, &mut request, &mut [], 0) {
                Ok((n, _)) => n,
                Err(Error::PeerClosed) => {
                    if let Some((_, cursor)) = &mut cursor {
                        cursor.hide();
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
                        if let Some((_, cursor)) = &mut cursor {
                            cursor.show();
                        }
                        sys::channel_write(channel, &scanout::present_reply(0, frame), &[])
                    }
                    Err(status) => sys::channel_write(channel, &scanout::present_reply(status, session.frame()), &[]),
                },
                (Step::Release, _) => {
                    if let Some((_, cursor)) = &mut cursor {
                        cursor.hide();
                    }
                    sys::channel_write(channel, &scanout::status_reply(session.released(true)), &[])
                }
                (Step::Released, _) => sys::channel_write(channel, &scanout::status_reply(0), &[]),
            };
        }
        if let Some((channel, shown)) = &mut cursor
            && !cursor_messages(*channel, shown)
        {
            cursor = None;
        }
        if let Some((channel, running, bytes)) = &mut engine
            && !engine_requests(*channel, running, bytes)
        {
            engine = None;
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
