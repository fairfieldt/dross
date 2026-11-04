//! Bounded offscreen graphics load for idle/load/idle SMU acceptance sampling.
//! This owns no display surface and reports no throughput result.
use anyhow::{Result, anyhow, ensure};
use oscar_desktop::canvas::{Painter, Rect};
use oscar_desktop_gpu::{Frame, Renderer};
use std::time::{Duration, Instant};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 800;
const OVERDRAW: u32 = 32;
const LOAD: Duration = Duration::from_secs(15);
const IDLE: Duration = Duration::from_secs(3);

fn check(pixels: &[u32], color: u32, complete: bool) -> Result<()> {
    ensure!(
        pixels.len() == (WIDTH * HEIGHT) as usize,
        "readback dimensions differ"
    );
    if complete {
        ensure!(
            pixels.iter().all(|p| p & 0xffffff == color),
            "solid readback differs"
        );
    } else {
        for y in [0, HEIGHT / 2, HEIGHT - 1] {
            for x in [0, WIDTH / 2, WIDTH - 1] {
                ensure!(
                    pixels[(y * WIDTH + x) as usize] & 0xffffff == color,
                    "readback differs at ({x},{y})"
                );
            }
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let bus = match args.next().as_deref() {
        None => None,
        Some("--bus") => Some(
            args.next()
                .ok_or_else(|| anyhow!("--bus requires a number"))?
                .parse()?,
        ),
        _ => return Err(anyhow!("usage: oscar-dpmcheck [--bus NUMBER]")),
    };
    ensure!(
        args.next().is_none(),
        "usage: oscar-dpmcheck [--bus NUMBER]"
    );
    let mut gpu = Renderer::new(WIDTH, HEIGHT, bus, None)?;
    println!("dpmcheck device: {}", gpu.device_name);
    let mut frame = Frame::new(WIDTH, HEIGHT)?;
    let bounds = Rect::new(0, 0, WIDTH, HEIGHT);
    // Warm a single draw before sampling idle. Renderer fences every render
    // with its existing 500 ms bound; no queue waits on an unbounded host event.
    frame.fill(bounds, 0x123456);
    check(gpu.render(&frame)?, 0x123456, true)?;
    println!("dpmcheck phase: idle_before 3s");
    std::thread::sleep(IDLE);
    println!("dpmcheck phase: load 15s, 1280x800, 32 draws per submission");
    let start = Instant::now();
    let mut frames = 0u64;
    let mut max_frame = Duration::ZERO;
    let mut last_color = 0;
    while start.elapsed() < LOAD {
        frame.reset();
        for layer in 0..OVERDRAW {
            last_color = (0x123400u32.wrapping_add(frames as u32 * 17 + layer * 193)) & 0xffffff;
            frame.fill(bounds, last_color);
        }
        let before = Instant::now();
        let pixels = gpu.render(&frame)?;
        let elapsed = before.elapsed();
        max_frame = max_frame.max(elapsed);
        // Stop adding work if a completed frame consumed the whole fence
        // budget. The bound includes host recording and driver scheduling.
        ensure!(
            elapsed < Duration::from_millis(500),
            "frame exceeded 500 ms acceptance bound"
        );
        check(pixels, last_color, frames == 0)?;
        frames += 1;
    }
    check(gpu.render(&frame)?, last_color, true)?;
    println!("dpmcheck phase: idle_after 3s");
    std::thread::sleep(IDLE);
    println!(
        "ok: dpmcheck completed {frames} fenced frames; maximum frame {} us; exact readback",
        max_frame.as_micros()
    );
    Ok(())
}
