//! Finite native shared-window workload. No GPU authority is needed by this client.
use anyhow::{Result, anyhow, ensure};
use oscar_desktop::canvas::{Canvas, Rect};
use oscar_desktop_native::window::{Event, Window};
use std::time::{Duration, Instant};
fn error(e: dross_rt::Error) -> anyhow::Error {
    anyhow!("window: {e:?}")
}
fn ready(window: &mut Window) -> Result<()> {
    let deadline = dross_rt::sys::after_ms(2000);
    while !window.can_present() {
        match window.poll(deadline).map_err(error)? {
            Some(Event::Close) => anyhow::bail!("closed before workload finished"),
            Some(Event::Resized { .. }) => {
                anyhow::bail!("external resize changed deterministic workload")
            }
            _ => {}
        }
    }
    Ok(())
}
/// Workload sizes: cycles, frames per cycle, cell frames, end of whole-window
/// frames, recreate interval.
pub enum Size {
    /// The verification client's short run.
    Short,
    /// Three cycles of 480 frames, bounded by 120 s.
    Full,
    /// One cycle: 20 cell frames, 200 whole-window frames, 20 recreate frames.
    Fixed,
}
pub fn run(size: Size) -> Result<()> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    let b = dross_native_honeykrisp::take_bootstrap().ok_or_else(|| anyhow!("bootstrap"))?;
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    let b = dross_rt::bootstrap::Bootstrap::read(dross_rt::Handle(1)).map_err(error)?;
    let mut window = Window::open(
        b.handle("window")
            .ok_or_else(|| anyhow!("window capability"))?,
        640,
        480,
        "Composition",
    )
    .map_err(error)?;
    let alpha: Vec<_> = (0..2048).map(|i| i as u8).collect();
    window
        .set_title_mask("Composition", 128, 16, &alpha)
        .map_err(error)?;
    let mut other = Window::open(window.connection(true).map_err(error)?, 320, 240, "Overlap")
        .map_err(error)?;
    let mut canvas = Canvas::new(640, 480).map_err(|_| anyhow!("canvas"))?;
    let (cycles, frames, cells, whole_end, recreate) = match size {
        Size::Short => (3, 12, 4, 8, 2),
        Size::Full => (3, 480, 120, 360, 30),
        Size::Fixed => (1, 240, 20, 220, 10),
    };
    let mut samples = Vec::with_capacity(cycles * frames as usize);
    let started = Instant::now();
    for cycle in 0..cycles {
        for frame in 0..frames {
            ensure!(
                started.elapsed() < Duration::from_secs(120),
                "workload exceeded 120 seconds"
            );
            let phase = if frame < cells {
                "cell"
            } else if frame < whole_end {
                "whole"
            } else {
                "recreate"
            };
            let period = if frame < cells {
                Duration::from_millis(100)
            } else {
                Duration::from_nanos(16_666_667)
            };
            let due = Instant::now() + period;
            ready(&mut window)?;
            ready(&mut other)?;
            if frame >= whole_end && frame % recreate == 0 {
                let size = if frame % (recreate * 2) == 0 {
                    (420, 280)
                } else {
                    (320, 240)
                };
                drop(other);
                other = Window::open(
                    window.connection(true).map_err(error)?,
                    size.0,
                    size.1,
                    "Overlap",
                )
                .map_err(error)?;
            }
            let begin = Instant::now();
            if frame >= cells || frame == 0 {
                for (i, v) in canvas.pixels_mut().iter_mut().enumerate() {
                    *v = 0xa5000000
                        | ((i as u32).wrapping_mul(7919).wrapping_add(frame * 257) & 0xffffff);
                }
                window.present(canvas.pixels()).map_err(error)?;
            } else {
                let x = (frame % 80) * 8;
                let y = ((frame / 80) * 16) % 464;
                let rect = Rect::new(x as i32, y as i32, 8, 16);
                canvas.fill(rect, frame * 7919);
                window
                    .present_damage(canvas.pixels(), 640, &[rect])
                    .map_err(error)?;
            }
            if frame >= cells {
                let (w, h) = other.dimensions();
                let pixels = vec![0x235500 + frame; (w * h) as usize];
                other.present(&pixels).map_err(error)?;
            }
            ready(&mut window)?;
            ready(&mut other)?;
            samples.push((
                cycle,
                frame,
                phase,
                u128::from(dross_rt::sys::clock()),
                begin.elapsed().as_nanos(),
            ));
            if let Some(left) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(left);
            }
        }
        // No presents during this interval: windowd should submit no frames
        // except unrelated external input/time damage, which Root must record.
        std::thread::sleep(Duration::from_secs(2));
    }
    ensure!(samples.len() == cycles * frames as usize, "incomplete workload");
    drop(other);
    drop(window);
    eprintln!("composition-client-csv: cycle,frame,phase,timestamp_ns,present_to_framedone_ns");
    for (cycle, frame, phase, elapsed, rtt) in samples {
        eprintln!("composition-client-csv: {cycle},{frame},{phase},{elapsed},{rtt}");
    }
    eprintln!(
        "composition workload: PASS {} acknowledged frames, source={}",
        cycles * frames as usize,
        option_env!("DROSS_SOURCE_SHA").unwrap_or("unrecorded")
    );
    Ok(())
}
