//! First Cedar/DCE4 scanout: CRTC0 and its ROM-selected physical TMDS/DIG link.
//! Register and command layouts follow Linux radeon atombios_crtc/encoders.
use super::*;
use atom::display::{Connector, Timing, integer_pixel_pll};

/// Clears the screen and says the system stopped. The display goes on showing this after halt, when a desktop left on
/// screen would look alive. Only the letters of its one message, 5x7, one row to a byte, drawn at four times that size.
pub fn show_halted(surface: &Mapping, width: u32, height: u32, pitch: u32) {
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
    surface.fill(0);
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
                    surface.write(line * pitch + x * 4, 0xffff_ffff);
                }
            }
        }
    }
}

/// Whether this path can drive the mode: within its link and surface limits,
/// with an exact pixel PLL solution.
pub fn supports(image: &atom::Image<'_>, mode: Timing) -> bool {
    mode.clock_10khz <= 16500
        && mode.width >= 64
        && mode.width <= 1920
        && mode.height >= 64
        && mode.height <= 1200
        && integer_pixel_pll(image, mode.clock_10khz).is_ok()
}

pub fn start(
    image: &atom::Image<'_>,
    card: &mut AtomCard<'_>,
    connector: &Connector,
    mode: Timing,
    surface: &Mapping,
    gpu_address: u64,
    pitch: u32,
) {
    // Cedar direct UNIPHY links only. DVI-compatible video over HDMI avoids
    // claiming HDMI/audio support before extension blocks/infoframes exist.
    let transmitter = match connector.encoder & 255 {
        0x1e => 0,
        0x20 => 1,
        0x21 => 2,
        _ => panic!("unsupported TMDS encoder"),
    };
    let link = match (connector.encoder >> 8) & 7 {
        1 => 0,
        2 => 1,
        _ => panic!("unsupported TMDS link"),
    };
    // DCE4 binds DIG frontends to physical UNIPHY links. CRTC selection is
    // separate; the Unmatched card's UNIPHY1 link B requires DIG3.
    let dig = transmitter * 2 + link;
    let source = [3, 9, 10, 11, 12, 13][dig as usize];
    assert!(connector.hdmi() && supports(image, mode));
    let pll = integer_pixel_pll(image, mode.clock_10khz).expect("pixel PLL within ROM limits");
    let expected = [
        (4, 1, 2),
        (6, 2, 1),
        (12, 1, 5),
        (33, 1, 1),
        (34, 1, 1),
        (35, 1, 1),
        (40, 1, 1),
        (42, 1, 2),
        (49, 2, 3),
        (76, 1, 3),
    ];
    let mut plans = Vec::new();
    for (index, format, revision) in expected {
        let command = image.command(index).unwrap().expect("display command");
        assert_eq!(
            (command.table.format, command.table.revision),
            (format, revision),
            "display command ABI"
        );
        let plan = atom::execute::Plan::compile(image, index).expect("display command preflight");
        plan.validate_parameters(16).expect("display command frame");
        plans.push((index, plan));
    }
    let mmio = card.mmio;
    let mut attempt = |index: usize, mut params: [u32; 16]| {
        println!("rv-gpu: display command {index}");
        let result = plans
            .iter()
            .find(|p| p.0 == index)
            .unwrap()
            .1
            .execute(card, &mut params);
        if let Err(e) = &result {
            println!(
                "rv-gpu: display failed in table {} at {:#x}: {e}, register 0x420 {:#x}",
                card.table, card.offset, card.mmio.read(0x420)
            );
        }
        result.map(|_| ())
    };
    macro_rules! call {
        ($index:expr, $params:expr) => {
            attempt($index, $params).expect("ATOM display command")
        };
    }
    println!(
        "rv-gpu: scanout {}x{} at {} kHz, PLL ref {}, feedback {}, post {}, UNIPHY{} link {}",
        mode.width,
        mode.height,
        mode.clock_10khz as u32 * 10,
        pll.reference,
        pll.feedback,
        pll.post,
        transmitter,
        link
    );
    // Establish a complete image in local VRAM before enabling its scanout.
    let colors = [
        0xffffff, 0xffff00, 0x00ffff, 0x00ff00, 0xff00ff, 0xff0000, 0x0000ff, 0x101010,
    ];
    assert!(surface.len >= pitch as u64 * mode.height as u64 * 4);
    designware::fence();
    for y in 0..mode.height as u32 {
        for x in 0..pitch {
            let color = if x >= mode.width as u32 {
                0
            } else if y > mode.height as u32 * 3 / 4 {
                let v = x * 255 / (mode.width as u32 - 1);
                v * 0x010101
            } else {
                colors[(x * 8 / mode.width as u32) as usize]
            };
            unsafe {
                ((surface.base + (y as u64 * pitch as u64 + x as u64) * 4) as *mut u32)
                    .write_volatile(color);
            }
        }
    }
    designware::fence();
    assert_eq!(surface.read(0), colors[0], "scanout VRAM readback");
    println!("rv-gpu: scanout pixels written in local VRAM");
    let mut p = [0; 16];
    p[0] = 0x100;
    call!(34, p); // blank
    call!(35, [0; 16]); // CRTC off
    let config = (transmitter << 6) | (link << 2) | ((dig & 1) << 3) | 2;
    p = [0; 16];
    p[0] = config << 16;
    call!(76, p); // transmitter off
    p[0] = (connector.object as u32 & 255) | (config << 16) | (7 << 24);
    call!(76, p); // init
    let firmware = image.data(4).unwrap().unwrap();
    let dispclk = u32::from_le_bytes(firmware.bytes[0x28..0x2c].try_into().unwrap());
    assert!(
        (60000..=65535).contains(&dispclk),
        "default display engine clock"
    );
    p = [0; 16];
    p[0] = 255 | (dispclk << 16);
    p[2] = 2;
    // This table's lock poll timed out on 1 of 52 boots of the same image
    // (results/rv64-usb-hotplug-20261106/session-1b.log). The cause is unknown.
    if attempt(12, p).is_err() {
        println!("rv-gpu: DCPLL did not lock; programming it once more");
        call!(12, p);
        println!("rv-gpu: DCPLL locked on the second attempt");
    }
    p = [0; 16];
    p[0] = (mode.clock_10khz as u32) << 16;
    p[1] = pll.feedback as u32 | ((pll.post as u32) << 16) | ((pll.reference as u32) << 24);
    p[2] = ((connector.encoder as u32 & 255) << 8) | (2 << 16);
    call!(12, p); // PPLL1, DVI
    call!(49, mode.dtd_parameters());
    // Cedar byte offsets; local GPU address, never the CPU/PCI BAR address.
    for (reg, value) in [
        (0x330, 0),
        (0x6848, 0),
        (0x681c, (gpu_address >> 32) as u32),
        (0x6820, (gpu_address >> 32) as u32),
        (0x6810, gpu_address as u32),
        (0x6814, gpu_address as u32),
        (0x6804, 2),
        (0x680c, 0),
        (0x6808, 0),
        (0x6824, 0),
        (0x6828, 0),
        (0x682c, 0),
        (0x6830, 0),
        (0x6834, mode.width as u32),
        (0x6838, mode.height as u32),
        (0x6818, pitch),
        (0x6800, 1),
        (0x6b00, 0),
        (0x6b04, mode.height as u32),
        (0x6d70, 0),
        (0x6d74, ((mode.width as u32) << 16) | mode.height as u32),
        (0x6ef8, 0),
    ] {
        mmio.write(reg, value);
    }
    call!(40, [0; 16]); // no overscan
    call!(33, [0; 16]); // scaler disabled
    p = [0; 16];
    p[0] = (source << 8) | (2 << 16);
    call!(42, p); // CRTC0 -> physical DIG, DVI
    p = [0; 16];
    p[0] = mode.clock_10khz as u32 | (dig << 20) | (15 << 24);
    p[1] = 2 | (4 << 8) | (2 << 16);
    call!(4, p);
    p = [0; 16];
    p[0] = mode.clock_10khz as u32 | (config << 16) | (1 << 24);
    p[1] = 4;
    call!(76, p);
    // Identity LUT, explicitly installed instead of relying on firmware state.
    for (reg, value) in [
        (0x6a00, 0),
        (0x6a04, 0),
        (0x6a08, 0),
        (0x6a0c, 0),
        (0x6a10, 0xffff),
        (0x6a14, 0xffff),
        (0x6a18, 0xffff),
        (0x69e0, 0),
        (0x69f8, 7),
        (0x69e4, 0),
    ] {
        mmio.write(reg, value);
    }
    for i in 0..256u32 {
        let c = i * 1023 / 255;
        mmio.write(0x69f0, (c << 20) | (c << 10) | c);
    }
    program_bandwidth(mmio, mode.width as u32, mode.width as u32 + mode.hblank as u32, mode.clock_10khz as u32 * 10);
    p = [0; 16];
    p[0] = 0x100;
    call!(35, p);
    call!(6, p); // CRTC and memory requests
    call!(34, [0; 16]); // unblank
    let initial = mmio.read(0x6ea0);
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(50_000_000));
    let position = mmio.read(0x6ea0);
    println!(
        "rv-gpu: CRTC0 control {:#010x}, blank {:#010x}, counter {initial:#010x} -> {position:#010x}, surface {gpu_address:#x}",
        mmio.read(0x6e70),
        mmio.read(0x6e74)
    );
    assert_ne!(mmio.read(0x6e70) & 1, 0, "CRTC master enable");
    assert_ne!(initial, position, "CRTC running counter");
    println!("rv-gpu: Cedar native scanout programmed PASS");
}

/// Linux's `evergreen_bandwidth_update` for CRTC0 alone, whole line buffer, at the clocks this board runs at. A candidate, not for main yet.
fn program_bandwidth(mmio: &Mapping, width: u32, h_total: u32, clock_khz: u32) {
    const ENGINE_KHZ: u64 = 649_890;
    const MEMORY_KHZ: u64 = 499_500;
    let channels = match (mmio.read(0x2004) >> 12) & 3 {
        1 => 2,
        2 => 4,
        3 => 8,
        _ => 1,
    };
    let (width, h_total, clock) = (width as u64, h_total as u64, clock_khz as u64);
    let active = width * 1_000_000 / clock;
    let line = (h_total * 1_000_000 / clock).min(65535);
    // In MB/s.
    let dram = channels * 4 * MEMORY_KHZ * 7 / 10_000;
    let available = dram.min(32 * ENGINE_KHZ * 8 / 10_000).min(32 * clock * 8 / 10_000);
    let worst_chunk = 512 * 8 * 1000 / available;
    let cursor_pair = 128 * 4 * 1000 / available;
    let latency = 2000 + 2 * worst_chunk + cursor_pair + 40_000_000 / clock;
    let fill = available.min(clock * 4 / 1000);
    let line_fill = 2 * width * 4 * 1000 / fill;
    let watermark = (latency + line_fill.saturating_sub(active)).min(65535);
    let mark = (watermark * clock / 1000 / 1000 / 16) as u32 & 0x7fff;
    println!("rv-gpu: display bandwidth: {channels} channels, {available} MB/s, watermark {watermark} ns, line {line} ns, mark {mark}");
    mmio.write(0x6b0c, 2); // DC_LB_MEMORY_SPLIT: the whole line buffer; CRTC1 is off.
    let selected = mmio.read(0xbf0);
    for set in [1, 2] {
        mmio.write(0xbf0, (selected & !(3 << 16)) | (set << 16));
        mmio.write(0xbf4, watermark as u32 | (line as u32) << 16);
    }
    mmio.write(0xbf0, selected);
    mmio.write(0x6b18, mark);
    mmio.write(0x6b1c, mark);
}
