//! What one present costs the window server, from its packet to staging: the same code as a running server, on memory
//! of its own, with no display, channel or client. On the host: `cargo test --release -p oscar-desktop-native
//! present_cost -- --ignored --nocapture`. On a board, call `run` from its supervisor's `main`.
use super::*;
use crate::present::damage_ranges;
use alloc::format;
use core::mem::ManuallyDrop;

const SCREEN: (u32, u32) = (1280, 800);
/// A letter in a terminal's or a text field's font.
const CELL: (u32, u32) = (8, 16);
const PRESENTS: u32 = 1000;

fn median(values: &mut [u64]) -> u64 {
    values.sort_unstable();
    values[values.len() / 2]
}
/// Says what `PRESENTS` presents cost on a window of each size, over another window, with the whole window said to have
/// changed and then one cell, at the next place each time as typing does. `clock` is in nanoseconds.
pub fn run(sizes: &[(u32, u32)], clock: impl Fn() -> u64, mut say: impl FnMut(&str)) {
    for &(width, height) in sizes {
        for (name, whole) in [("whole window", true), ("one cell", false)] {
            let mut server = Server::new(SCREEN.0, SCREEN.1).expect("screen");
            let create = |width, height| Message::CreateShared { width, height, title: "Cost".into() };
            server.request(1, Packet::new(1, 0, create(400, 300)));
            let id = server.request(2, Packet::new(1, 0, create(width, height)))[0].packet.window;
            let mut client = vec![0u32; width as usize * height as usize];
            // Not dropped: it was never mapped, and has no capability to close.
            let surface = ManuallyDrop::new(Surface {
                window: id,
                generation: 0,
                index: 0,
                width,
                height,
                memory: Handle(0),
                at: client.as_ptr() as u64,
                size: client.len() as u64 * 4,
            });
            let mut framebuffer = vec![0u32; SCREEN.0 as usize * SCREEN.1 as usize];
            let bytes = (framebuffer.len() as u64 * 4).next_multiple_of(4096);
            let mut display = Display {
                notify: Handle(0),
                frames: HeldFrames::default(),
                present: None,
                scanout: None,
                offset: 0,
                bytes,
                at: framebuffer.as_mut_ptr(),
                stride: SCREEN.0 as usize,
                format: bootinfo::PixelFormat::Bgr,
                width: SCREEN.0,
                height: SCREEN.1,
                scale: 1,
            };
            let done = server.present_shared(2, id, 1, |pixels| surface.read(0, pixels)).expect("first frame");
            assert_eq!(done.packet.message, Message::FrameDone);
            let (canvas, damage) = server.render_damage();
            display.present_damage(canvas, &damage);
            let mut stages = [const { Vec::new() }; 4];
            let mut pages = 0;
            let per_row = width / CELL.0;
            for i in 0..PRESENTS {
                let (x, y) = ((i % per_row) * CELL.0, (i / per_row * CELL.1) % (height - CELL.1));
                for row in y..y + CELL.1 {
                    let start = (row * width + x) as usize;
                    client[start..start + CELL.0 as usize].fill(i);
                }
                let cell = Rect::new(x as i32, y as i32, CELL.0, CELL.1);
                let damage = if whole { Vec::new() } else { vec![cell] };
                let wire = Packet::new(i, id, Message::PresentShared { damage }).encode().expect("encode");
                let start = clock();
                let Message::PresentShared { damage } = Packet::decode(&wire).expect("decode").message else {
                    unreachable!()
                };
                server
                    .present_damage(2, id, i, &damage, |at, pixels| surface.read(at, pixels))
                    .expect("present");
                let read = clock();
                let (canvas, damage) = server.render_damage();
                let composed = clock();
                display.present_damage(canvas, &damage);
                let ranges = damage_ranges(&damage, SCREEN.0, SCREEN.1, SCREEN.0 as u64, 0, bytes).expect("ranges");
                let staged = clock();
                pages = ranges.iter().map(|r| r.pages).sum();
                for (stage, took) in stages.iter_mut().zip([read - start, composed - read, staged - composed, staged - start]) {
                    stage.push(took);
                }
            }
            let [read, composed, staged, total] = stages.each_mut().map(|stage| median(stage) as f64 / 1000.0);
            say(&format!(
                "present cost {width}x{height} {name}: receive {read:.2} us, compose {composed:.2} us, staging {staged:.2} us, total {total:.2} us, {pages} pages, median of {PRESENTS}"
            ));
        }
    }
    say("present cost done");
}

#[test]
#[ignore = "a measurement, which means little unless built for release"]
fn present_cost() {
    extern crate std;
    let start = std::time::Instant::now();
    run(
        &[(500, 350), (800, 500), (1200, 750)],
        || start.elapsed().as_nanos() as u64,
        |line| std::println!("{line}"),
    );
}

/// One damage shape for `copy`: its name and its rectangle on a `width` x `height` screen.
fn shapes(width: u32, height: u32) -> [(&'static str, Rect); 4] {
    let middle = (height / 2) as i32;
    [
        ("full", Rect::new(0, 0, width, height)),
        // A text line of the Terminal's font, the whole width: what typing at the end of a long line changes.
        ("line", Rect::new(0, middle, width, CELL.1.min(height))),
        ("row", Rect::new(0, middle, width, 1)),
        ("cell", Rect::new(width as i32 / 2, middle, CELL.0.min(width), CELL.1.min(height))),
    ]
}

fn spread(values: &mut [u64]) -> (u64, u64, u64) {
    values.sort_unstable();
    (values[0], values[values.len() / 2], values[values.len() - 1])
}

/// What windowd's copy into the display costs: `Display::present_damage`, the loop every frame of the CPU compositor
/// ends with, from a composed canvas into `at` (the display's memory as windowd maps it: a scanout surface in video
/// memory, or the firmware's framebuffer), for a whole screen, one text line, one row of pixels and one cell. The
/// same into ordinary memory, and the rows copied with `copy_nonoverlapping` in place of the pixel loop, tell the
/// memory's cost apart from the loop's. `clock` is in nanoseconds. Each line says, for one target and shape, the
/// first round's time (cold: the TM5800 translates code the first times it runs) and the min, median and max of the
/// rest, as `copy-cost:` key=value pairs (vaio/perf/README.md).
pub fn copy(at: *mut u32, width: u32, height: u32, stride: u32, rounds: u32, clock: impl Fn() -> u64, mut say: impl FnMut(&str)) {
    let mut canvas = Canvas::new(width, height).expect("canvas");
    // Not one value: a frame of a desktop.
    for (i, pixel) in canvas.pixels_mut().iter_mut().enumerate() {
        *pixel = (i as u32).wrapping_mul(2_654_435_761) >> 8;
    }
    let mut memory = vec![0u32; stride as usize * height as usize];
    let bytes = (stride as u64 * height as u64 * 4).next_multiple_of(4096);
    let display = |at: *mut u32| Display {
        notify: Handle(0),
        frames: HeldFrames::default(),
        present: None,
        scanout: None,
        offset: 0,
        bytes,
        at,
        stride: stride as usize,
        format: bootinfo::PixelFormat::Bgr,
        width,
        height,
        scale: 1,
    };
    let targets: [(&str, *mut u32); 2] = [("display", at), ("memory", memory.as_mut_ptr())];
    for (target, at) in targets {
        for (shape, rect) in shapes(width, height) {
            for method in ["windowd", "rows"] {
                let mut display = display(at);
                let pixels = rect.w as u64 * rect.h as u64;
                // A whole screen takes long on a slow bus: fewer rounds of it.
                let rounds = if shape == "full" { rounds.div_ceil(10).max(5) } else { rounds };
                let mut times = Vec::with_capacity(rounds as usize);
                for _ in 0..=rounds {
                    let start = clock();
                    if method == "windowd" {
                        display.present_damage(&canvas, &[rect]);
                    } else {
                        dross_rt::io::device_fence();
                        let source = canvas.pixels();
                        for y in rect.y as usize..rect.y as usize + rect.h as usize {
                            let from = &source[y * width as usize + rect.x as usize..][..rect.w as usize];
                            // SAFETY: the row is inside the mapping, as present_damage's own writes are.
                            unsafe {
                                core::ptr::copy_nonoverlapping(from.as_ptr(), at.add(y * stride as usize + rect.x as usize),
                                                               rect.w as usize);
                            }
                        }
                        dross_rt::io::device_fence();
                    }
                    times.push(clock() - start);
                }
                let cold = times.remove(0);
                let (min, median, max) = spread(&mut times);
                let per_pixel = median * 1000 / pixels.max(1);
                let rate = pixels * 4 * 1000 / median.max(1);
                say(&format!(
                    "copy-cost: target={target} method={method} shape={shape} w={} h={} pixels={pixels} rounds={rounds} \
                     cold_ns={cold} min_ns={min} median_ns={median} max_ns={max} ps_per_pixel={per_pixel} mb_per_s={rate}",
                    rect.w, rect.h
                ));
            }
        }
    }
    say("copy-cost: done");
}

#[test]
fn copy_cost_lines_cover_every_target_shape_and_method() {
    extern crate std;
    let (width, height, stride) = (64, 48, 72);
    let mut screen = vec![0u32; stride as usize * height as usize];
    let start = std::time::Instant::now();
    let mut lines = Vec::new();
    copy(screen.as_mut_ptr(), width, height, stride, 3, || start.elapsed().as_nanos() as u64, |line| {
        lines.push(alloc::string::String::from(line))
    });
    assert_eq!(lines.len(), 2 * 4 * 2 + 1);
    assert!(lines.iter().any(|l| l.contains("target=display method=windowd shape=full w=64 h=48 pixels=3072")));
    assert_eq!(lines.last().unwrap(), "copy-cost: done");
    // The copy reached the screen, row by row within its stride.
    assert_ne!(screen[47 * 72 + 63], 0);
    assert_eq!(screen[47 * 72 + 64], 0);
}
