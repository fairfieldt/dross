//! What desktop/core's pixel loops (pixels.rs) and the window server's frames cost at 32 and at 16 bits, scalar and
//! with MMX: for the VAIO, whose panel shows 18 bits and whose video memory sits behind PCI, uncached. oscar-pixel-cost
//! runs both on video memory and on ordinary memory and prints `pixel-cost:` lines (vaio/pixels16/pixel_cost.py).
//!
//! `loops`: each row loop on its own, for a whole 1280x600 screen, a text line (1280x16) and a cell (8x16), beside the
//! loop windowd had before them (a 32-bit pixel at a time, `old32`). `frames`: one window server and display as
//! windowd has them, composing at 32 bits for a 32-bit display, at 32 for a 16-bit one (converting on the copy), and at
//! 16 for a 16-bit one, with each engine, timing a typed cell, a whole window and a whole screen from the client's
//! surface to the display: receive (the client's pixels into the server's copy, converted for a 16-bit one), compose
//! and copy.
use super::*;
use alloc::{format, string::String};
use core::mem::ManuallyDrop;
use oscar_desktop::pixels::Memory;

pub const SCREEN: (u32, u32) = (1280, 600);
/// The Terminal's window on the VAIO: what its copy in the window server held at the census (1.5 MiB at 32 bits).
const WINDOW: (u32, u32) = (768, 512);
const CELL: (u32, u32) = (8, 16);

/// The first round, the least and the median of the rest, in nanoseconds.
fn time(rounds: u32, clock: &impl Fn() -> u64, mut round: impl FnMut(u32)) -> (u64, u64, u64) {
    let mut times = Vec::with_capacity(rounds as usize + 1);
    for i in 0..=rounds {
        let start = clock();
        round(i);
        times.push(clock() - start);
    }
    let cold = times.remove(0);
    times.sort_unstable();
    (cold, times[0], times[times.len() / 2])
}

/// The engines this CPU has: scalar, and MMX where CPUID says so.
pub fn engines() -> Vec<Engine> {
    [Engine::Scalar, Engine::Mmx].into_iter().filter(|e| e.available()).collect()
}

/// A screen's worth of pixels like a desktop's: flat faces, text-like specks, a gradient.
fn picture(width: u32, height: u32) -> Vec<u32> {
    (0..height)
        .flat_map(|y| {
            (0..width).map(move |x| match (x / 64 + y / 32) % 3 {
                0 => 0xd4d0c8,
                1 if (x * 7 + y * 13) % 5 == 0 => 0x101010,
                1 => 0xffffff,
                _ => (x & 0xff) << 16 | (y & 0xff) << 8 | ((x + y) & 0xff),
            })
        })
        .collect()
}

/// Whether every MMX loop gives what the scalar one does, bit for bit, on rows of many lengths and alignments: the
/// machine's own answer (desktop/core's tests ask an x86-64 CPU). The first difference, if any.
pub fn agree() -> Result<(), String> {
    if !Engine::Mmx.available() {
        return Ok(());
    }
    let wide = picture(331, 1);
    let narrow: Vec<u16> = wide.iter().enumerate().map(|(i, &c)| pixels::rgb565(c, i, 0)).collect();
    for offset in 0..4 {
        for n in [1, 3, 7, 8, 9, 15, 16, 17, 31, 64, 100, 327] {
            let mut out = [const { Vec::new() }; 2];
            for (engine, out) in [Engine::Scalar, Engine::Mmx].into_iter().zip(&mut out) {
                let mut row16 = vec![0x5a5au16; 336];
                let mut row32 = vec![0x5a5a_5a5au32; 336];
                // SAFETY: `n` pixels from `offset` are inside both rows and both sources.
                unsafe {
                    pixels::convert::<Device>(engine, wide.as_ptr(), row16[offset..].as_mut_ptr(), n, offset + 3, 5);
                    out.extend(row16.iter().map(|&p| u32::from(p)));
                    pixels::copy16::<Device>(engine, narrow.as_ptr(), row16[offset..].as_mut_ptr(), n);
                    out.extend(row16.iter().map(|&p| u32::from(p)));
                    pixels::copy32::<Device>(engine, wide.as_ptr(), row32[offset..].as_mut_ptr(), n);
                    out.extend_from_slice(&row32);
                }
                pixels::fill16(engine, &mut row16[offset..offset + n], 0x8a7b6c, offset + 1, 2);
                out.extend(row16.iter().map(|&p| u32::from(p)));
                pixels::fill32(engine, &mut row32[offset..offset + n], 0x8a7b6c);
                out.extend_from_slice(&row32);
            }
            if let Some(at) = (0..out[0].len()).find(|&i| out[0][i] != out[1][i]) {
                return Err(format!(
                    "{} of {n} pixels from {offset}: word {at} is {:#x} with MMX, {:#x} scalar",
                    ["convert", "copy16", "copy32", "fill16", "fill32"][at / 336], out[1][at], out[0][at]
                ));
            }
        }
    }
    Ok(())
}

/// Times each row loop into `at` (room for a whole screen of 32-bit pixels, a screen's width apart) as `target` (a
/// device's memory: volatile stores, as windowd's copy into the display; or ordinary memory), for `rounds` cells,
/// a tenth as many text lines and a fiftieth as many screens.
///
/// # Safety
/// `at` holds `SCREEN`'s pixels at 4 bytes each, which nothing else uses meanwhile.
pub unsafe fn loops(target: &str, at: *mut u8, device: bool, rounds: u32, clock: impl Fn() -> u64, mut say: impl FnMut(&str)) {
    let (width, height) = (SCREEN.0 as usize, SCREEN.1 as usize);
    let wide = picture(SCREEN.0, SCREEN.1);
    let narrow: Vec<u16> = wide.iter().enumerate().map(|(i, &c)| pixels::rgb565(c, i % width, i / width)).collect();
    let (at32, at16) = (at as *mut u32, at as *mut u16);
    let shapes = [
        ("full", 0, 0, width, height, (rounds / 50).max(3)),
        ("line", 0, height / 2, width, CELL.1 as usize, (rounds / 10).max(3)),
        ("cell", width / 2, height / 2, CELL.0 as usize, CELL.1 as usize, rounds.max(3)),
    ];
    for (shape, x, y, w, h, rounds) in shapes {
        let mut line = |name: &str, engine: &str, bytes: usize, (cold, min, median): (u64, u64, u64)| {
            let rate = (bytes as u64 * 1000).checked_div(median).unwrap_or(0);
            say(&format!(
                "pixel-cost: kind=loop target={target} loop={name} engine={engine} shape={shape} w={w} h={h} rounds={rounds} \
                 cold_ns={cold} min_ns={min} median_ns={median} mb_per_s={rate}"
            ));
        };
        // windowd's copy before these loops: one volatile 32-bit store a pixel.
        line("old32", "scalar", w * h * 4, time(rounds, &clock, |_| {
            for row in y..y + h {
                for i in 0..w {
                    // SAFETY: inside the screen at `at`, as the caller promises.
                    unsafe { at32.add(row * width + x + i).write_volatile(wide[row * width + x + i]) };
                }
            }
        }));
        for engine in engines() {
            // Each row's first pixel, counted across the screen's rows.
            let rows = |each: &mut dyn FnMut(usize)| (y..y + h).for_each(|row| each(row * width + x));
            // SAFETY: (each) a row inside both the screen at `at` and the source, as the caller promises.
            line("copy32", engine.name(), w * h * 4, time(rounds, &clock, |_| rows(&mut |start| unsafe {
                let (from, to) = (wide.as_ptr().add(start), at32.add(start));
                if device { pixels::copy32::<Device>(engine, from, to, w) } else { pixels::copy32::<Memory>(engine, from, to, w) }
            })));
            line("copy16", engine.name(), w * h * 2, time(rounds, &clock, |_| rows(&mut |start| unsafe {
                let (from, to) = (narrow.as_ptr().add(start), at16.add(start));
                if device { pixels::copy16::<Device>(engine, from, to, w) } else { pixels::copy16::<Memory>(engine, from, to, w) }
            })));
            line("convert", engine.name(), w * h * 2, time(rounds, &clock, |_| rows(&mut |start| unsafe {
                let (from, to, (cx, cy)) = (wide.as_ptr().add(start), at16.add(start), (start % width, start / width));
                if device {
                    pixels::convert::<Device>(engine, from, to, w, cx, cy)
                } else {
                    pixels::convert::<Memory>(engine, from, to, w, cx, cy)
                }
            })));
            if !device {
                line("fill32", engine.name(), w * h * 4, time(rounds, &clock, |i| {
                    // SAFETY: the caller's screen, which nothing else uses meanwhile.
                    let screen = unsafe { core::slice::from_raw_parts_mut(at32, width * height) };
                    (y..y + h).for_each(|row| pixels::fill32(engine, &mut screen[row * width + x..][..w], 0x334455 + i))
                }));
                line("fill16", engine.name(), w * h * 2, time(rounds, &clock, |i| {
                    // SAFETY: as above.
                    let screen = unsafe { core::slice::from_raw_parts_mut(at16, width * height) };
                    (y..y + h).for_each(|row| pixels::fill16(engine, &mut screen[row * width + x..][..w], 0x334455 + i, x, row))
                }));
            }
        }
    }
}

/// Times a window server and display as windowd has them, at each pair of formats and with each engine, its display
/// `at` (room for a whole screen of 32-bit pixels, as `loops`): a cell typed `rounds` times, the whole window and the
/// whole screen a tenth as often. Leaves the best engine chosen.
///
/// # Safety
/// As `loops`.
pub unsafe fn frames(target: &str, at: *mut u8, rounds: u32, clock: impl Fn() -> u64, mut say: impl FnMut(&str)) {
    let best = Engine::best();
    // (what the server composes in, the display's pixels): 32 bits throughout; composed at 32 and converted on the way
    // to a 16-bit display; 16 bits throughout, as windowd does on one.
    for (format, pixel) in [(Format::Xrgb8888, Format::Xrgb8888), (Format::Xrgb8888, Format::Rgb565), (Format::Rgb565, Format::Rgb565)] {
        for engine in engines() {
            engine.choose();
            let mut server = Server::new(SCREEN.0, SCREEN.1).expect("screen");
            server.set_format(format).expect("format");
            let create = |width, height| Message::CreateShared { width, height, title: "Cost".into() };
            server.request(1, Packet::new(1, 0, create(400, 300)));
            let id = server.request(2, Packet::new(1, 0, create(WINDOW.0, WINDOW.1)))[0].packet.window;
            let mut client = picture(WINDOW.0, WINDOW.1);
            // Not dropped: it was never mapped, and has no capability to close.
            let surface = ManuallyDrop::new(Surface {
                window: id,
                generation: 0,
                index: 0,
                width: WINDOW.0,
                height: WINDOW.1,
                memory: Handle(0),
                at: client.as_ptr() as u64,
                size: client.len() as u64 * 4,
            });
            let mut display = Display {
                notify: Handle(0),
                frames: HeldFrames::default(),
                present: None,
                scanout: None,
                offset: 0,
                bytes: SCREEN.0 as u64 * SCREEN.1 as u64 * 4,
                at: at as *mut u32,
                stride: SCREEN.0 as usize,
                format: bootinfo::PixelFormat::Bgr,
                pixel,
                width: SCREEN.0,
                height: SCREEN.1,
                scale: 1,
            };
            server.present_shared(2, id, 1, |pixels| surface.read(0, pixels)).expect("first frame");
            let (canvas, damage) = server.render_damage();
            display.present_damage(canvas, &damage);
            let (bits, shown) = (format.bytes() * 8, pixel.bytes() * 8);
            let held = (SCREEN.0 * SCREEN.1 + WINDOW.0 * WINDOW.1) as usize * format.bytes();
            for (shape, count) in [("cell", rounds.max(3)), ("window", (rounds / 10).max(3)), ("screen", (rounds / 10).max(3))] {
                let mut stages = [const { Vec::new() }; 4];
                for i in 0..=count {
                    let per_row = WINDOW.0 / CELL.0;
                    let (x, y) = ((i % per_row) * CELL.0, (i / per_row * CELL.1) % (WINDOW.1 - CELL.1));
                    for row in y..y + CELL.1 {
                        let start = (row * WINDOW.0 + x) as usize;
                        client[start..start + CELL.0 as usize].iter_mut().enumerate().for_each(|(j, p)| {
                            *p = if (j as u32 + row + i) % 3 == 0 { 0x101010 } else { 0xffffff }
                        });
                    }
                    let start = clock();
                    let damage = match shape {
                        "cell" => vec![Rect::new(x as i32, y as i32, CELL.0, CELL.1)],
                        _ => Vec::new(),
                    };
                    if shape != "screen" {
                        server.present_damage(2, id, i + 2, &damage, |at, pixels| surface.read(at, pixels)).expect("present");
                    } else {
                        server.damage_everything();
                    }
                    let read = clock();
                    let (canvas, damage) = server.render_damage();
                    let composed = clock();
                    display.present_damage(canvas, &damage);
                    let copied = clock();
                    for (stage, took) in stages.iter_mut().zip([read - start, composed - read, copied - composed, copied - start]) {
                        stage.push(took);
                    }
                }
                let [receive, compose, copy, total] = stages.each_mut().map(|stage| {
                    let cold = stage.remove(0);
                    stage.sort_unstable();
                    (cold, stage[stage.len() / 2])
                });
                say(&format!(
                    "pixel-cost: kind=frame target={target} bits={bits} display={shown} engine={} shape={shape} rounds={count} \
                     receive_ns={} compose_ns={} copy_ns={} total_ns={} cold_ns={} held_bytes={held}",
                    engine.name(), receive.1, compose.1, copy.1, total.1, total.0
                ));
            }
        }
    }
    best.choose();
}

/// The `key=` value of a `pixel-cost:` line.
pub fn field<'a>(line: &'a str, key: &str) -> &'a str {
    line.split(' ').find_map(|word| word.strip_prefix(key).and_then(|rest| rest.strip_prefix('='))).unwrap_or("?")
}

/// A summary of `lines` for a camera on the kernel's console, under 80 columns and 18 lines (its large font): medians
/// in ms, scalar/MMX. A loop line per target and damage (old32: windowd's loop before these; c32, c16: copies; cv: the
/// 32-to-16 conversion; f32, f16: fills, in memory), and a frame line per pair of formats (composed>display) and damage.
pub fn summary(lines: &[String]) -> Vec<String> {
    let ms = |ns: &str| {
        ns.parse::<u64>().map_or(String::from("-"), |ns| match ns {
            0..10_000_000 => format!("{}.{:03}", ns / 1_000_000, ns / 1000 % 1000),
            _ => format!("{}.{}", ns / 1_000_000, ns / 100_000 % 10),
        })
    };
    let median = |test: &dyn Fn(&str) -> bool, key: &str| {
        lines.iter().find(|line| test(line)).map_or(String::from("-"), |line| ms(field(line, key)))
    };
    // "scalar/mmx", or the scalar alone where there is no MMX.
    let both = |test: &dyn Fn(&str, &str) -> bool, key: &str| {
        let (scalar, mmx) = (median(&|line| test(line, "scalar"), key), median(&|line| test(line, "mmx"), key));
        if mmx == "-" { scalar } else { format!("{scalar}/{mmx}") }
    };
    let mut out = vec![String::from("pixel-cost, median ms, scalar/mmx")];
    let copies: &[(&str, &str)] = &[("old32", "old32"), ("copy32", "c32"), ("copy16", "c16"), ("convert", "cv")];
    let fills: &[(&str, &str)] = &[("fill32", "f32"), ("fill16", "f16")];
    for (target, shape) in [("vram", "full"), ("vram", "line"), ("vram", "cell"), ("memory", "full"), ("memory", "line")] {
        for names in [copies, fills] {
            let mut text = format!("{:3} {shape}", &target[..3]);
            for &(name, short) in names {
                let of = |line: &str, engine: &str| {
                    field(line, "kind") == "loop" && field(line, "target") == target && field(line, "shape") == shape
                        && field(line, "loop") == name && field(line, "engine") == engine
                };
                let value = both(&of, "median_ns");
                if value != "-" {
                    text += &format!(" {short} {value}");
                }
            }
            if text.len() > 8 {
                out.push(text);
            }
        }
    }
    for (bits, display) in [("32", "32"), ("32", "16"), ("16", "16")] {
        let mut text = format!("frame {bits}>{display}");
        for (shape, short) in [("cell", "cell"), ("window", "win"), ("screen", "scr")] {
            let of = |line: &str, engine: &str| {
                field(line, "kind") == "frame" && field(line, "target") == "vram" && field(line, "bits") == bits
                    && field(line, "display") == display && field(line, "shape") == shape && field(line, "engine") == engine
            };
            text += &format!(" {short} {}", both(&of, "total_ns"));
        }
        out.push(text);
    }
    out
}

#[test]
fn every_loop_and_frame_says_its_cost() {
    extern crate std;
    let start = std::time::Instant::now();
    let clock = || start.elapsed().as_nanos() as u64;
    assert_eq!(agree(), Ok(()));
    let mut screen = vec![0u32; SCREEN.0 as usize * SCREEN.1 as usize];
    let mut lines = Vec::new();
    // SAFETY: a whole screen of this test's own.
    unsafe {
        loops("memory", screen.as_mut_ptr() as *mut u8, false, 3, clock, |line| lines.push(String::from(line)));
        frames("memory", screen.as_mut_ptr() as *mut u8, 3, clock, |line| lines.push(String::from(line)));
    }
    let engines = engines().len();
    // Per shape: old32, then copy32, copy16, convert, fill32 and fill16 for each engine.
    assert_eq!(lines.iter().filter(|line| field(line, "kind") == "loop").count(), 3 * (1 + 5 * engines));
    assert_eq!(lines.iter().filter(|line| field(line, "kind") == "frame").count(), 3 * 3 * engines);
    assert!(lines.iter().all(|line| field(line, "median_ns") != "?" || field(line, "total_ns") != "?"));
    let held = |bits| lines.iter().find(|line| field(line, "bits") == bits).map(|line| field(line, "held_bytes"));
    assert_eq!(held("32"), Some("4644864"));
    assert_eq!(held("16"), Some("2322432"));
    // The summary reads the video memory's frames: these are the memory's, said to be the video memory's.
    let lines: Vec<String> = lines.iter().map(|line| line.replace("target=memory", "target=vram")).collect();
    let summary = summary(&lines);
    assert!(summary.len() <= 16 && summary.iter().all(|line| line.len() < 80), "{summary:#?}");
    assert!(summary.iter().any(|line| line.starts_with("frame 16>16 cell")), "{summary:#?}");
    assert!(!summary.iter().any(|line| line.contains(" -")), "{summary:#?}");
}
