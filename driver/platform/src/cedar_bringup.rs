//! Cedar (Radeon HD 5450, TeraScale 2) from power-on to a lit display, with no firmware POST: on the Unmatched
//! nothing runs the card's video BIOS, so this copies its ROM, runs the ATOM ASIC_Init table, reads the monitor's EDID
//! over the card's own DDC, and programs CRTC0 and the HDMI encoder through the ROM's display tables. gpud's Cedar
//! service runs it on the function pcid gives it; rv-gpu's standalone acceptance images run it on the host they own.
//! Register and command layouts follow Linux radeon (atombios_crtc.c, atombios_encoders.c, radeon_bios.c).
//! Evidence for the choices below is cited where they are made.
use crate::atom::{self, display::{Connector, Timing, integer_pixel_pll}};
use crate::cedar;
use crate::prelude::*;
use crate::{Error, Result};

/// What bring-up reaches the card through: its configuration (command register and ROM enable only), registers,
/// expansion ROM, CPU-visible VRAM, time and a log.
pub trait Card {
    fn config_read(&mut self, offset: u16) -> Result<u32>;
    fn config_write(&mut self, offset: u16, value: u32) -> Result<()>;
    fn register_read(&mut self, offset: u32) -> u32;
    fn register_write(&mut self, offset: u32, value: u32);
    fn rom_byte(&mut self, offset: usize) -> u8;
    /// VRAM through the BAR 0 aperture, at a byte offset into VRAM.
    fn vram_read(&mut self, offset: u64) -> u32;
    fn vram_write(&mut self, offset: u64, value: u32);
    /// Prepare the two desktop surfaces before CRTC0 sees the first one.
    /// The standalone diagnostics keep the color bars.
    fn initial_frame(&mut self, _mode: Timing, _pitch: u32, _surface_bytes: u64) -> Option<u32> {
        None
    }
    fn now_ns(&mut self) -> u64;
    fn sleep_us(&mut self, us: u64);
    fn log(&mut self, line: &str);
}

/// Only this much of VRAM is in the CPU's aperture (BAR 0).
pub const VRAM_APERTURE: u64 = 256 << 20;
/// Where the first scanout surface starts in VRAM; the second follows it.
pub const SCANOUT_OFFSET: u64 = 32 << 20;

/// The card after bring-up: what the engine and the display need.
pub struct Lit {
    pub rom: Vec<u8>,
    pub mode: Timing,
    pub pitch: u32,
    /// The scanout surface's bytes (pitch x height x 4, page-rounded).
    pub surface_bytes: u64,
    /// The memory controller's VRAM base as the GPU addresses it.
    pub vram_gpu: u64,
    pub vram_bytes: u64,
    pub audio: Option<atom::audio::HdmiAudio>,
}

struct Atom<'a, C: Card> {
    card: &'a mut C,
    table: usize,
    offset: usize,
}
impl<C: Card> atom::execute::Hardware for Atom<'_, C> {
    fn read(&mut self, register: u32) -> Result<u32> {
        if register as u64 >= cedar::REGISTER_BYTES / 4 {
            return Err(Error::Invalid(format!("ATOM register {register:#x}")));
        }
        Ok(self.card.register_read(register * 4))
    }
    fn write(&mut self, register: u32, value: u32) -> Result<()> {
        if register as u64 >= cedar::REGISTER_BYTES / 4 {
            return Err(Error::Invalid(format!("ATOM register {register:#x}")));
        }
        self.card.register_write(register * 4, value);
        Ok(())
    }
    fn now_ns(&mut self) -> u64 {
        self.card.now_ns()
    }
    fn delay_us(&mut self, us: u32) -> Result<()> {
        if us >= 1000 {
            self.card.sleep_us(us as u64);
        } else {
            let end = self.card.now_ns() + us as u64 * 1000;
            while self.card.now_ns() < end {
                core::hint::spin_loop();
            }
        }
        Ok(())
    }
    fn location(&mut self, table: usize, offset: usize) {
        self.table = table;
        self.offset = offset;
    }
}
struct Rom<'a, C: Card>(&'a mut C);
impl<C: Card> cedar::RomAccess for Rom<'_, C> {
    fn config_read(&mut self, offset: u16) -> Result<u32> { self.0.config_read(offset) }
    fn config_write(&mut self, offset: u16, value: u32) -> Result<()> { self.0.config_write(offset, value) }
    fn register_read(&mut self, offset: u32) -> u32 { self.0.register_read(offset) }
    fn register_write(&mut self, offset: u32, value: u32) { self.0.register_write(offset, value) }
    fn rom_byte(&mut self, offset: usize) -> u8 { self.0.rom_byte(offset) }
}

fn check(ok: bool, what: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(Error::Invalid(String::from(what))) }
}

/// The card from its reset state to CRTC0 scanning out SCANOUT_OFFSET over HDMI, at the monitor's preferred mode (or
/// a fallback without one). Bus mastering is off throughout.
pub fn bring_up(card: &mut impl Card) -> Result<Lit> {
    check(card.config_read(0)? == cedar::ID, "not a Cedar 1002:68f9")?;
    check(card.config_read(4)? & 2 != 0, "PCI memory decoding disabled")?;
    let state = cedar::snapshot(|offset| card.register_read(offset));
    check(state.vram_mib != u32::MAX, "registers not reachable")?;
    card.log(&format!("Cedar VRAM {} MiB, MC framebuffer {:#010x}", state.vram_mib, state.framebuffer_location));
    let rom_bar = card.config_read(0x30)?;
    check(rom_bar & !0x7ff != 0, "ROM BAR not assigned")?;
    let rom = cedar::read_rom(&mut Rom(card))?;
    check(card.config_read(0x30)? == rom_bar, "ROM decoding restoration")?;
    check(cedar::snapshot(|offset| card.register_read(offset)) == state, "ROM read left registers changed")?;
    card.log(&format!("ROM {} bytes, CRC32 {:08x}", rom.len(), atom::crc32(&rom)));
    let image = atom::Image::parse(&rom, 0x1002, 0x68f9)?;
    let clocks = image.default_clocks()?;
    card.log(&format!("ATOM default engine {} kHz, memory {} kHz", clocks.engine_10khz as u64 * 10, clocks.memory_10khz as u64 * 10));
    let plan = atom::execute::Plan::compile(&image, 0)?;
    plan.validate_parameters(16)?;
    let command = card.config_read(4)? as u16;
    card.config_write(4, (command & !4) as u32)?;
    let mut params = [0u32; 16];
    params[0] = clocks.engine_10khz;
    params[1] = clocks.memory_10khz;
    let mut atom = Atom { card: &mut *card, table: 0, offset: 0 };
    let result = plan.execute(&mut atom, &mut params);
    let (table, offset) = (atom.table, atom.offset);
    let stats = result.map_err(|e| Error::Invalid(format!("ASIC_Init failed in table {table} at {offset:#x}: {e}")))?;
    card.log(&format!("ASIC_Init: {} instructions, {} register writes, {} ms", stats.instructions, stats.writes, stats.elapsed_ns / 1_000_000));
    let after = cedar::snapshot(|offset| card.register_read(offset));
    check((32..=8192).contains(&after.vram_mib), "Cedar memory size after initialization")?;
    // VRAM through the aperture, at 16 MiB: written, read back, restored.
    let saved: Vec<u32> = (0..1024u64).map(|i| card.vram_read((16 << 20) + i * 4)).collect();
    for i in 0..1024u32 {
        card.vram_write((16 << 20) + i as u64 * 4, 0xa5c3_0000 ^ i);
    }
    let passed = (0..1024u32).all(|i| card.vram_read((16 << 20) + i as u64 * 4) == 0xa5c3_0000 ^ i);
    for (i, &value) in saved.iter().enumerate() {
        card.vram_write((16 << 20) + i as u64 * 4, value);
    }
    check(passed, "Cedar VRAM CPU write/readback")?;
    card.log(&format!("ASIC initialized: VRAM {} MiB, MC framebuffer {:#010x}", after.vram_mib, after.framebuffer_location));
    let connectors = atom::display::connectors(&image)?;
    let hdmi = connectors.iter().find(|c| c.hdmi()).ok_or_else(|| Error::Invalid("no HDMI connector in ROM".into()))?;
    let line = hdmi.i2c.filter(|v| v & 0x80 != 0).ok_or_else(|| Error::Invalid("no hardware HDMI DDC".into()))?;
    let i2c = atom::execute::Plan::compile(&image, 54)?;
    let mut atom = Atom { card: &mut *card, table: 0, offset: 0 };
    let edid = read_edid(&i2c, &mut atom, line);
    let cta = match edid {
        Some(edid) if edid[126] > 0 => atom::ddc::read_cta_extension(&i2c, &mut atom, line).ok(),
        _ => None,
    };
    let mode = edid
        .and_then(|edid| Timing::preferred(&edid).ok())
        .filter(|&mode| supports(&image, mode))
        .unwrap_or_else(Timing::fallback);
    if edid.is_none() {
        card.log("no usable EDID; the default display mode");
    }
    let audio = cta.and_then(|cta| atom::audio::HdmiAudio::new(&rom, 0x1002, 0x68f9, hdmi, mode, &cta).ok());
    let pitch = (mode.width as u32 + 63) & !63;
    let surface_bytes = (pitch as u64 * mode.height as u64 * 4).next_multiple_of(4096);
    check(surface_bytes <= 16 << 20, "bounded scanout allocation")?;
    check(SCANOUT_OFFSET + 2 * surface_bytes <= after.vram_mib as u64 * 1024 * 1024, "scanout within VRAM")?;
    let vram_gpu = (after.framebuffer_location as u64 & 0xffff) << 24;
    start_scanout(&image, card, hdmi, mode, vram_gpu + SCANOUT_OFFSET, pitch, surface_bytes)?;
    Ok(Lit { rom, mode, pitch, surface_bytes, vram_gpu, vram_bytes: after.vram_mib as u64 * 1024 * 1024, audio })
}

/// The sink's EDID base block, or None when nothing answers on DDC or the block is invalid: a missing monitor is a
/// normal state for the board.
fn read_edid<C: Card>(i2c: &atom::execute::Plan<'_>, hardware: &mut Atom<'_, C>, line: u8) -> Option<[u8; 128]> {
    let mut args = [0; 16];
    // A one-byte write sets the display's EDID address pointer to zero.
    args[0] = 50;
    args[1] = 1 | (0xa0 << 16) | ((line as u32) << 24);
    if i2c.execute(hardware, &mut args).is_err() || (args[0] >> 8) & 255 != 1 {
        return None;
    }
    args.fill(0);
    args[0] = 50;
    args[1] = (128 << 8) | (0xa0 << 16) | ((line as u32) << 24);
    let mut edid = [0; 128];
    if i2c.execute_scratch(hardware, &mut args, &mut edid).is_err() || (args[0] >> 8) & 255 != 1 {
        return None;
    }
    if edid[..8] != [0, 255, 255, 255, 255, 255, 255, 0] || edid.iter().fold(0u8, |s, &v| s.wrapping_add(v)) != 0 {
        return None;
    }
    hardware.card.log("native HDMI EDID read PASS");
    Some(edid)
}

/// Whether this path can drive the mode: within its link and surface limits, with an exact pixel PLL solution.
pub fn supports(image: &atom::Image<'_>, mode: Timing) -> bool {
    mode.clock_10khz <= 16500
        && mode.width >= 64
        && mode.width <= 1920
        && mode.height >= 64
        && mode.height <= 1200
        && integer_pixel_pll(image, mode.clock_10khz).is_ok()
}

fn color_bars(card: &mut impl Card, mode: Timing, pitch: u32) -> u32 {
    let colors = [0xffffff, 0xffff00, 0x00ffff, 0x00ff00, 0xff00ff, 0xff0000, 0x0000ff, 0x101010];
    for y in 0..mode.height as u32 {
        for x in 0..pitch {
            let color = if x >= mode.width as u32 {
                0
            } else if y > mode.height as u32 * 3 / 4 {
                x * 255 / (mode.width as u32 - 1) * 0x010101
            } else {
                colors[(x * 8 / mode.width as u32) as usize]
            };
            card.vram_write(SCANOUT_OFFSET + (y as u64 * pitch as u64 + x as u64) * 4, color);
        }
    }
    colors[0]
}

/// CRTC0 on the ROM-selected physical TMDS/DIG link. Its first frame is
/// complete before the CRTC is enabled.
fn start_scanout(image: &atom::Image<'_>, card: &mut impl Card, connector: &Connector, mode: Timing, gpu_address: u64,
                 pitch: u32, surface_bytes: u64) -> Result<()> {
    // Cedar direct UNIPHY links only. DVI-compatible video over HDMI.
    let transmitter = match connector.encoder & 255 {
        0x1e => 0,
        0x20 => 1,
        0x21 => 2,
        _ => return Err(Error::Invalid("unsupported TMDS encoder".into())),
    };
    let link = match (connector.encoder >> 8) & 7 {
        1 => 0,
        2 => 1,
        _ => return Err(Error::Invalid("unsupported TMDS link".into())),
    };
    // DCE4 binds DIG frontends to physical UNIPHY links. CRTC selection is separate; the Unmatched card's UNIPHY1
    // link B requires DIG3.
    let dig = transmitter * 2 + link;
    let source = [3, 9, 10, 11, 12, 13][dig as usize];
    check(connector.hdmi() && supports(image, mode), "unsupported mode")?;
    let pll = integer_pixel_pll(image, mode.clock_10khz)?;
    let expected = [(4, 1, 2), (6, 2, 1), (12, 1, 5), (33, 1, 1), (34, 1, 1), (35, 1, 1), (40, 1, 1), (42, 1, 2), (49, 2, 3), (76, 1, 3)];
    let mut plans = Vec::new();
    for (index, format, revision) in expected {
        let command = image.command(index)?.ok_or_else(|| Error::Invalid(format!("display command {index}")))?;
        check((command.table.format, command.table.revision) == (format, revision), "display command ABI")?;
        let plan = atom::execute::Plan::compile(image, index)?;
        plan.validate_parameters(16)?;
        plans.push((index, plan));
    }
    card.log(&format!("scanout {}x{} at {} kHz, PLL ref {}, feedback {}, post {}, UNIPHY{} link {}", mode.width, mode.height,
                      mode.clock_10khz as u32 * 10, pll.reference, pll.feedback, pll.post, transmitter, link));
    // A complete image in local VRAM before its scanout is enabled.
    let first_pixel = card.initial_frame(mode, pitch, surface_bytes)
        .unwrap_or_else(|| color_bars(card, mode, pitch));
    check(card.vram_read(SCANOUT_OFFSET) == first_pixel, "scanout VRAM readback")?;
    let mut atom = Atom { card: &mut *card, table: 0, offset: 0 };
    let call = |atom: &mut Atom<'_, _>, index: usize, mut params: [u32; 16]| -> Result<()> {
        let plan = &plans.iter().find(|p| p.0 == index).unwrap().1;
        plan.execute(atom, &mut params).map(|_| ()).map_err(|e| {
            Error::Invalid(format!("display command {index} failed in table {} at {:#x}: {e}", atom.table, atom.offset))
        })
    };
    let mut p = [0; 16];
    p[0] = 0x100;
    call(&mut atom, 34, p)?; // blank
    call(&mut atom, 35, [0; 16])?; // CRTC off
    let config = (transmitter << 6) | (link << 2) | ((dig & 1) << 3) | 2;
    p = [0; 16];
    p[0] = config << 16;
    call(&mut atom, 76, p)?; // transmitter off
    p[0] = (connector.object as u32 & 255) | (config << 16) | (7 << 24);
    call(&mut atom, 76, p)?; // init
    let firmware = image.data(4)?.ok_or_else(|| Error::Invalid("firmware info table".into()))?;
    let dispclk = u32::from_le_bytes(firmware.bytes[0x28..0x2c].try_into().unwrap());
    check((60000..=65535).contains(&dispclk), "default display engine clock")?;
    p = [0; 16];
    p[0] = 255 | (dispclk << 16);
    p[2] = 2;
    // This table's lock poll timed out on 1 of 52 boots of the same image
    // (results/rv64-usb-hotplug-20261106/session-1b.log). The cause is unknown.
    if call(&mut atom, 12, p).is_err() {
        atom.card.log("DCPLL did not lock; programming it once more");
        call(&mut atom, 12, p)?;
    }
    p = [0; 16];
    p[0] = (mode.clock_10khz as u32) << 16;
    p[1] = pll.feedback as u32 | ((pll.post as u32) << 16) | ((pll.reference as u32) << 24);
    p[2] = ((connector.encoder as u32 & 255) << 8) | (2 << 16);
    call(&mut atom, 12, p)?; // PPLL1, DVI
    call(&mut atom, 49, mode.dtd_parameters())?;
    let card = &mut *atom.card;
    // Cedar byte offsets; local GPU address, never the CPU/PCI BAR address.
    for (reg, value) in [
        (0x330, 0), (0x6848, 0), (0x681c, (gpu_address >> 32) as u32), (0x6820, (gpu_address >> 32) as u32),
        (0x6810, gpu_address as u32), (0x6814, gpu_address as u32), (0x6804, 2), (0x680c, 0), (0x6808, 0),
        (0x6824, 0), (0x6828, 0), (0x682c, 0), (0x6830, 0), (0x6834, mode.width as u32), (0x6838, mode.height as u32),
        (0x6818, pitch), (0x6800, 1), (0x6b00, 0), (0x6b04, mode.height as u32), (0x6d70, 0),
        (0x6d74, ((mode.width as u32) << 16) | mode.height as u32), (0x6ef8, 0),
    ] {
        card.register_write(reg, value);
    }
    let mut atom = Atom { card, table: 0, offset: 0 };
    call(&mut atom, 40, [0; 16])?; // no overscan
    call(&mut atom, 33, [0; 16])?; // scaler disabled
    p = [0; 16];
    p[0] = (source << 8) | (2 << 16);
    call(&mut atom, 42, p)?; // CRTC0 -> physical DIG, DVI
    p = [0; 16];
    p[0] = mode.clock_10khz as u32 | (dig << 20) | (15 << 24);
    p[1] = 2 | (4 << 8) | (2 << 16);
    call(&mut atom, 4, p)?;
    p = [0; 16];
    p[0] = mode.clock_10khz as u32 | (config << 16) | (1 << 24);
    p[1] = 4;
    call(&mut atom, 76, p)?;
    // Identity LUT, explicitly installed instead of relying on firmware state.
    let card = &mut *atom.card;
    for (reg, value) in [(0x6a00, 0), (0x6a04, 0), (0x6a08, 0), (0x6a0c, 0), (0x6a10, 0xffff), (0x6a14, 0xffff),
                         (0x6a18, 0xffff), (0x69e0, 0), (0x69f8, 7), (0x69e4, 0)] {
        card.register_write(reg, value);
    }
    for i in 0..256u32 {
        let c = i * 1023 / 255;
        card.register_write(0x69f0, (c << 20) | (c << 10) | c);
    }
    let mut atom = Atom { card, table: 0, offset: 0 };
    p = [0; 16];
    p[0] = 0x100;
    call(&mut atom, 35, p)?;
    call(&mut atom, 6, p)?; // CRTC and memory requests
    let card = &mut *atom.card;
    // Five captures show corrupted rows with zero display priority despite completed GPU fences and flips. Give
    // both watermark states priority: results/five-tearing-d560cf19-20261109/priority-comparison.json.
    const PRIORITY_ALWAYS_ON: u32 = 1 << 20;
    for register in [0x6b18, 0x6b1c] {
        let priority = card.register_read(register);
        card.register_write(register, priority | PRIORITY_ALWAYS_ON);
    }
    let mut atom = Atom { card, table: 0, offset: 0 };
    call(&mut atom, 34, [0; 16])?; // unblank
    let card = &mut *atom.card;
    let initial = card.register_read(0x6ea0);
    card.sleep_us(50_000);
    let position = card.register_read(0x6ea0);
    let control = card.register_read(0x6e70);
    card.log(&format!("CRTC0 control {control:#010x}, counter {initial:#010x} -> {position:#010x}, surface {gpu_address:#x}"));
    check(card.register_read(0x6e70) & 1 != 0, "CRTC master enable")?;
    check(initial != position, "CRTC running counter")?;
    card.log("Cedar native scanout programmed PASS");
    Ok(())
}

/// Clears a surface and says the system stopped: the display goes on showing this after halt, when a desktop left on
/// screen would look alive. Only the letters of its one message, 5x7, drawn at four times that size.
pub fn show_halted(card: &mut impl Card, offset: u64, width: u32, height: u32, pitch: u32) {
    const MESSAGE: &[u8] = b"SYSTEM HALTED";
    const SCALE: u32 = 4;
    let glyph = |letter: u8| -> [u8; 7] {
        match letter {
            b'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
            b'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
            b'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
            b'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
            b'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
            b'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
            b'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
            b'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
            b'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
            _ => [0; 7],
        }
    };
    for word in 0..(pitch as u64 * height as u64) {
        card.vram_write(offset + word * 4, 0);
    }
    let left = (width - MESSAGE.len() as u32 * 6 * SCALE) / 2;
    let top = (height - 7 * SCALE) / 2;
    for (index, letter) in MESSAGE.iter().enumerate() {
        for (row, bits) in glyph(*letter).into_iter().enumerate() {
            for column in 0..5u32 {
                if bits >> (4 - column) & 1 == 0 {
                    continue;
                }
                for y in 0..SCALE * SCALE {
                    let x = left + (index as u32 * 6 + column) * SCALE + y % SCALE;
                    let line = top + row as u32 * SCALE + y / SCALE;
                    card.vram_write(offset + (line as u64 * pitch as u64 + x as u64) * 4, 0xffff_ffff);
                }
            }
        }
    }
}
