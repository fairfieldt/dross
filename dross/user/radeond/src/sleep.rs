//! Retained-controller S3 (no VGA BIOS invocation). Read-only CHECK, then PARK after the
//! window owner has gated *both* display writers. No handoff or lease release in this path.
use super::*;
use dross_rt::{
    pci::Device,
    protocol::vaio_sleep::{Op, Request, Status},
};
use radeond::retained;

// State outside our mode setter. In particular MC_FB_LOCATION alone is not proof of live
// SDRAM: compare geometry, timings, power-up completion and memory clocks before any VRAM IO.
const MC_STATUS: usize = 0x0150;
const BASE: [usize; 15] = [
    CONFIG_MEMSIZE,
    engine::reg::MC_FB_LOCATION,
    0x0140,
    0x0144,
    0x0158, // MEM_CNTL, TIMING, SDRAM_MODE
    0x0100,
    0x0108,
    0x00e0,
    0x0b00, // aperture base/size, CONFIG_CNTL, SURFACE_CNTL
    0x0178,
    engine::reg::HOST_PATH_CNTL, // MEM_REFRESH_CNTL, HOST_PATH_CNTL
    0x023c,
    0x0284,
    0x02d4,
    LVDS_GEN_CNTL, // DISPLAY_BASE_ADDR, FP_GEN_CNTL, LVDS_PLL_CNTL
];
const CLOCKS: [u8; 7] = [
    0x0a, 0x0c, 0x0e, 0x12, // M_SPLL_REF_FB_DIV, SPLL_CNTL, MPLL_CNTL, MCLK_CNTL
    0x0f, 0x10, 0x11, // MDLL_CKO, MDLL_RDCKA, MDLL_RDCKB
];

/// Mapping of exactly the owned pages; dropped on cancellation or verified wake.
struct Pages {
    at: *mut u32,
    bytes: usize,
}
impl Pages {
    fn map(grant: Handle, phys: u64, bytes: usize) -> Option<Self> {
        let h = sys::mem_physical(grant, phys, bytes as u64).ok()?;
        let at = sys::vm_map(h, 0, bytes as u64, 0, vm::READ | vm::WRITE);
        let _ = sys::close(h);
        Some(Self { at: at.ok()? as *mut u32, bytes })
    }
    fn read(&self, i: usize) -> u32 {
        debug_assert!(i < self.bytes / 4);
        // SAFETY: the shadow and aperture span the same whole pages.
        unsafe { self.at.add(i).read_volatile() }
    }
    fn write(&self, i: usize, v: u32) {
        debug_assert!(i < self.bytes / 4);
        // SAFETY: as for read; the window and engine owners are parked.
        unsafe { self.at.add(i).write_volatile(v) }
    }
}
impl Drop for Pages {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.at as u64, self.bytes as u64);
    }
}

pub(super) struct Saved {
    control: u32,
    ext: u32,
    base: [u32; BASE.len()],
    clocks: [u32; CLOCKS.len()],
    power: u32,
    // CUR_* read from the chip: a live-restarted driver might not have seen a move yet.
    cursor: [u32; 4],
    pages: Pages,
    words: Vec<u32>,
}
fn decoded(dev: &Device) -> Option<u32> {
    let id = dev.config_read(0, 4).ok()?;
    let cmd = dev.config_read(4, 2).ok()?;
    (id == (u32::from(dev.info.device) << 16 | u32::from(VENDOR))
        && cmd != 0xffff
        && cmd & 2 != 0
        && [0, 2].into_iter().all(|n| {
            dev.config_read(0x10 + 4 * n as u16, 4)
                .ok()
                .is_some_and(|bar| bar & 1 == 0 && u64::from(bar & !15) == dev.info.bars[n].phys)
        }))
    .then_some(cmd)
}
fn mode_ok(chip: &Chip, d: &Display) -> bool {
    d.state.iter().all(|&(reg, v, mask)| chip.read(reg) & mask == v & mask)
}
fn ppll_running(chip: &Chip) -> bool {
    chip.pll(PPLL_CNTL) & (PPLL_RESET | PPLL_SLEEP) == 0
        && chip.pll(VCLK_ECP_CNTL) & VCLK_SRC_SEL == VCLK_SRC_SEL_PPLLCLK
}
fn scanning(chip: &Chip, d: &Display, deadline: u64) -> bool {
    let line = || chip.read(CRTC_VLINE_CRNT_VLINE) >> 16 & 0x7ff;
    let first = line();
    let until = deadline.min(sys::after_ms(50));
    while sys::clock() < until {
        let next = line();
        if next != first && next < d.plan.mode.v_total {
            return true;
        }
    }
    false
}
fn cursor_state(chip: &Chip) -> [u32; 4] {
    [
        chip.read(CUR_HORZ_VERT_OFF) & !CUR_LOCK,
        chip.read(CUR_HORZ_VERT_POSN) & !CUR_LOCK,
        chip.read(CUR_OFFSET),
        chip.read(CRTC_GEN_CNTL) & (CRTC_CUR_EN | CRTC_CUR_MODE),
    ]
}
fn engine_ok(chip: &Chip) -> bool {
    let status = chip.read(engine::reg::RBBM_STATUS);
    status & engine::reg::RBBM_ACTIVE == 0 && status & engine::reg::RBBM_FIFOCNT_MASK >= 64
}
fn flush(e: &Engine) -> bool {
    use engine::reg::*;
    if !e.idle() {
        return false;
    }
    e.chip.write(DSTCACHE_CTLSTAT, RB2D_DC_FLUSH_ALL);
    if !e.idle() || !e.flush_3d() {
        return false;
    }
    e.chip.write(HOST_PATH_CNTL, e.host_path | HDP_READ_BUFFER_INVALIDATE);
    e.chip.write(HOST_PATH_CNTL, e.host_path);
    true
}

pub(super) fn step(
    r: Request,
    dev: &Device,
    chip: &Chip,
    display: Option<&Display>,
    cursor: Option<&mut (Handle, Cursor)>,
    engine: Option<&mut (Handle, Engine, Vec<u8>)>,
    grant: Option<Handle>,
    emulated: bool,
    held: bool,
    saved: &mut Option<Saved>,
) -> Status {
    let fail = |why| {
        println!("radeond: sleep {:?}: {why}", r.op);
        if matches!(r.op, Op::Check | Op::Park) { Status::Refused } else { Status::Uncertain }
    };
    let (Some(d), Some(grant), true) = (display, grant, held) else { return fail("no live display lease") };
    if !emulated && (dev.info.device != 0x4c59 || !d.plan.panel || cursor.is_none() || engine.is_none()) {
        return fail("not the driven M6 panel, cursor and engine");
    }
    let Some(cmd) = decoded(dev) else { return fail("PCI identity, decode or BAR changed") };
    let power = chip.read(MC_STATUS);
    if !emulated && (power == u32::MAX || power & 3 == 0) {
        return fail("SDRAM has not completed power-up; cold POST is not implemented");
    }
    if !engine_ok(chip) {
        return fail("2D engine not idle");
    }
    if let Some((_, e, _)) = &engine
        && (engine::Layout::base_of(chip.read(engine::reg::MC_FB_LOCATION)) != e.layout.base
            || chip.read(engine::reg::HOST_PATH_CNTL) != e.host_path)
    {
        return fail("engine's aperture or host path changed");
    }
    let base = BASE.map(|reg| chip.read(reg));
    if matches!(r.op, Op::Check | Op::Park) {
        if chip.read(GEN_INT_CNTL) != 0
            || !mode_ok(chip, d)
            || !emulated && (!scanning(chip, d, r.deadline) || chip.read(LVDS_GEN_CNTL) & LVDS_ON == 0)
        {
            return fail("interrupt mask, mode or scan line not ready");
        }
        if r.op == Op::Check {
            return Status::Done;
        }
        // Cursor motion is asynchronous; consume the final moves queued before windowd's PARK.
        if let Some((channel, c)) = cursor
            && !cursor_messages(*channel, c)
        {
            return fail("cursor disconnected");
        }
        if let Some((_, e, _)) = &engine
            && !flush(e)
        {
            println!("radeond: engine flush timed out");
            return Status::Uncertain;
        }
        let heap = engine.as_ref().map(|(_, e, _)| e.layout.heap.offset);
        let images = cursor.as_ref().map(|(_, c)| u64::from(c.images));
        let Some((start, bytes)) = retained::span(d.surface, heap, images) else { return fail("unsafe shadow extent") };
        let Some(pages) = Pages::map(grant, dev.info.bars[0].phys + start, bytes) else {
            return fail("shadow mapping");
        };
        let mut words = Vec::new();
        if words.try_reserve_exact(bytes / 4).is_err() {
            return fail("no RAM for video memory shadow");
        }
        dross_rt::io::device_fence();
        for i in 0..bytes / 4 {
            if i % 1024 == 0 && sys::clock() >= r.deadline {
                return fail("shadow timed out");
            }
            words.push(pages.read(i));
        }
        let clocks = CLOCKS.map(|index| chip.pll(index));
        // Like normal scanout, PARK uses no bus mastering. Never re-enable it, even on CANCEL.
        if cmd & 4 != 0 && dev.config_write(4, 2, cmd & !4).is_err()
            || dev.config_read(4, 2).ok().is_none_or(|v| v & 6 != 2)
        {
            return Status::Uncertain;
        }
        let (control, ext) = (chip.read(CRTC_GEN_CNTL), chip.read(CRTC_EXT_CNTL));
        *saved = Some(Saved { control, ext, base, clocks, power: power & 3, cursor: cursor_state(chip), pages, words });
        // Stop the cursor fetches and CRTC memory requests but leave LVDS panel power alone.
        chip.write(CRTC_EXT_CNTL, ext | BLANK);
        chip.write(CRTC_GEN_CNTL, retained::stopped(control));
        return if retained::parked(chip.read(CRTC_GEN_CNTL), chip.read(CRTC_EXT_CNTL), BLANK) {
            Status::Done
        } else {
            println!("radeond: CRTC did not stop");
            Status::Uncertain
        };
    }
    let Some(s) = saved.as_ref() else { return fail("no parked shadow") };
    if cmd & 4 != 0 || power & 3 != s.power {
        return fail("BME or SDRAM power changed; refusing VRAM access");
    }
    for (i, &v) in base.iter().enumerate() {
        if v != s.base[i] {
            println!("radeond: register {:#x} read {v:#010x}, expected {:#010x}", BASE[i], s.base[i]);
            return fail("memory controller, panel or aperture not retained; refusing VRAM access");
        }
    }
    for (i, index) in CLOCKS.into_iter().enumerate() {
        let v = chip.pll(index);
        if v != s.clocks[i] {
            println!("radeond: PLL {index:#x} read {v:#010x}, expected {:#010x}", s.clocks[i]);
            return fail("memory clocks not retained; refusing VRAM access");
        }
    }
    if r.op == Op::Wake {
        chip.write(GEN_INT_CNTL, 0);
        // Blanked while a lost scanout and pixmap cache are reconstructed. set() programs the
        // saved, already validated panel mode. It never guesses timings from reset registers.
        chip.modify(CRTC_EXT_CNTL, 0, BLANK);
        chip.modify(CRTC_GEN_CNTL, CRTC_EN | CRTC_CUR_EN, CRTC_DISP_REQ_EN_B);
        if let Some((_, e, _)) = engine {
            e.defaults();
            if !flush(e) {
                return fail("engine restore did not idle");
            }
            // Prove a real 2D write at the leased surface's first pixel. The shadow replaces it below.
            use scanout::engine::{Area, Op, Target};
            let mask = if d.surface.pixel == 2 { 0xffff } else { u32::MAX };
            // SAFETY: the leased surface spans at least one mapped word and is parked.
            let read = || unsafe { (d.pixels as *const u32).read_volatile() & mask };
            let color = read() ^ mask;
            let op = Op::Fill { to: Target::SCANOUT, area: Area { x: 0, y: 0, w: 1, h: 1 }, color };
            if e.run(&op.encode()).status != 0 || read() != color {
                return fail("2D fill readback");
            }
        }
        if !retained::replay(
            &s.words,
            |i, v| s.pages.write(i, v),
            dross_rt::io::device_fence,
            |i| s.pages.read(i),
            || sys::clock() >= r.deadline,
        ) {
            return fail("video memory restore or readback");
        }
        // Even matching dividers are not enough if the PLL slept or another clock was selected.
        if !set(chip, &d.plan, &d.state, !emulated && !ppll_running(chip)) && !emulated {
            return fail("pixel PLL update did not complete");
        }
        let [off, pos, offset, enable] = s.cursor;
        if let Some((_, c)) = cursor {
            chip.write(CUR_HORZ_VERT_OFF, off | CUR_LOCK);
            chip.write(CUR_HORZ_VERT_POSN, pos | CUR_LOCK);
            chip.write(CUR_OFFSET, offset);
            c.set_enabled(enable & CRTC_CUR_EN != 0);
            // set_enabled(false) clears only CUR_EN, not the old mode field (not significant when off).
            let actual = cursor_state(chip);
            if actual[..3] != s.cursor[..3]
                || (actual[3] ^ enable) & CRTC_CUR_EN != 0
                || enable & CRTC_CUR_EN != 0 && actual[3] != enable
            {
                return fail("cursor readback");
            }
        }
    } else {
        // No actual sleep. Only two registers changed; the PLL, cursor and desktop never
        // need to be rebuilt. Restore the exact values, including the saved cursor enables.
        chip.write(CRTC_GEN_CNTL, s.control);
        chip.write(CRTC_EXT_CNTL, s.ext);
        if cursor_state(chip) != s.cursor {
            return fail("cursor changed while parked");
        }
    }
    if chip.read(GEN_INT_CNTL) != 0
        || !engine_ok(chip)
        || !mode_ok(chip, d)
        || !emulated
            && (chip.dividers() != d.plan.dividers
                || r.op == Op::Wake && !ppll_running(chip)
                || !scanning(chip, d, r.deadline))
    {
        return fail("mode, pixel clock or moving scan line did not verify");
    }
    *saved = None;
    Status::Done
}
