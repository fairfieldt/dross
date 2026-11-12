//! Private finite desktop cohort. All publication uses the existing Display adapter.
#[path = "composition_session.rs"]
mod admission;
#[path = "composition.rs"]
mod composition;
use anyhow::{Result, anyhow, ensure};
use composition::{Frame, Renderer};
use oscar_desktop::canvas::Canvas;
use oscar_wgpu::{Backend, Gpu};
use std::time::{Duration, Instant};

pub fn run(gpu: bool, verify: bool) -> Result<()> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    let b = dross_native_honeykrisp::take_bootstrap().ok_or_else(|| anyhow!("bootstrap"))?;
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    let b = {
        let b = dross_rt::bootstrap::Bootstrap::read(dross_rt::Handle(1))
            .map_err(|e| anyhow!("bootstrap: {e:?}"))?;
        let _ = dross_rt::sys::close(dross_rt::Handle(1));
        b
    };
    let expected_mode = if verify {
        admission::Mode::Verify
    } else if gpu {
        admission::Mode::Gpu
    } else {
        admission::Mode::Cpu
    };
    admission::check_child(&b, expected_mode)
        .map_err(|e| anyhow!("compositor image/mode/authority mismatch: {e:?}"))?;
    #[cfg(target_os = "dross")]
    if gpu {
        oscar_wgpu::native::initialize(&b)?;
    }
    let width = b
        .value_u64("width")
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| anyhow!("width"))?;
    let height = b
        .value_u64("height")
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| anyhow!("height"))?;
    ensure!(
        b.value("rotation").is_none() && b.value_u64("scale").unwrap_or(1) == 1,
        "unrotated scale-one cohort required"
    );
    let bus = b.value_u64("gpu-bus").and_then(|v| u32::try_from(v).ok());
    let mut renderer = if gpu {
        Some(Renderer::new(
            Gpu::new(Backend::Vulkan, bus)?,
            width,
            height,
        )?)
    } else {
        None
    };
    let mut frame = Frame::new(width, height)?;
    let mut reference = if verify {
        Some(Canvas::new(width, height).map_err(|_| anyhow!("reference"))?)
    } else {
        None
    };
    let started = Instant::now();

    let mut samples = Vec::with_capacity(8192);
    let mut stage_samples = Vec::with_capacity(8192);
    let mut reference_samples = Vec::with_capacity(8192);
    let code = oscar_desktop_native::windowd::run_with_dimensions_step(
        b,
        oscar_desktop::server::TOTAL_PIXELS,
        (width, height),
        |server, display| {
            if started.elapsed() >= Duration::from_secs(150) || samples.len() == 8192 {
                return Err(dross_rt::Error::TimedOut);
            }
            if !server.is_dirty() {
                return Ok(());
            }
            let reference_started = Instant::now();
            if let Some(c) = &mut reference {
                server.paint_reference(c);
            }
            reference_samples.push(reference_started.elapsed().as_nanos());
            let start = Instant::now();
            let (record_ns, render_ns, present_ns, max_submit_ns) =
                if let Some(renderer) = &mut renderer {
                    frame.reset();
                    server
                        .paint(&mut frame)
                        .map_err(|_| dross_rt::Error::InvalidArgs)?;
                    let recorded = Instant::now();
                    let pixels = renderer.render(&frame).map_err(|e| {
                        eprintln!("composition: {e:#}");
                        dross_rt::Error::InvalidArgs
                    })?;
                    stage_samples.push(renderer.stages);
                    let rendered = Instant::now();
                    if let Some(c) = &reference {
                        if pixels != c.pixels() {
                            eprintln!(
                                "composition mismatch frame={} pixel={:?}",
                                samples.len(),
                                pixels.iter().zip(c.pixels()).position(|(a, b)| a != b)
                            );
                            return Err(dross_rt::Error::InvalidArgs);
                        }
                    }
                    display.present_pixels(&pixels, width);
                    (
                        recorded.duration_since(start).as_nanos(),
                        rendered.duration_since(recorded).as_nanos(),
                        rendered.elapsed().as_nanos(),
                        renderer.max_submission_ns,
                    )
                } else {
                    let (canvas, damage) = server.render_damage();
                    let rendered = Instant::now();
                    display.present_damage(canvas, &damage);
                    (
                        0,
                        rendered.duration_since(start).as_nanos(),
                        rendered.elapsed().as_nanos(),
                        0,
                    )
                };
            samples.push((
                u128::from(dross_rt::sys::clock()),
                record_ns,
                render_ns,
                present_ns,
                start.elapsed().as_nanos(),
                max_submit_ns,
            ));
            Ok(())
        },
    );
    // Every successful frame was waited. An uncertain native completion parks
    // inside the existing wait policy with this complete resource graph alive.
    drop(renderer);
    let mode = if verify {
        "verify"
    } else if gpu {
        "gpu"
    } else {
        "cpu"
    };
    eprintln!(
        "composition-csv: mode,frame,timestamp_ns,record_ns,render_readback_ns,publish_ns,total_ns,max_submission_ns"
    );
    for (i, (elapsed, record, render, publish, total, max_submit)) in samples.iter().enumerate() {
        eprintln!(
            "composition-csv: {mode},{i},{elapsed},{record},{render},{publish},{total},{max_submit}"
        );
    }
    eprintln!(
        "composition-stages: frame,reference_ns,{}",
        composition::Stages::HEADER
    );
    for (i, stage) in stage_samples.iter().enumerate() {
        eprintln!(
            "composition-stages: {i},{},{}",
            reference_samples[i],
            stage.csv()
        );
    }
    ensure!(
        code == 0 && !samples.is_empty(),
        "cohort stopped early: code={code} frames={}",
        samples.len()
    );
    eprintln!(
        "composition cohort: {mode} completed frames={} source={}",
        samples.len(),
        option_env!("DROSS_SOURCE_SHA").unwrap_or("unrecorded")
    );
    Ok(())
}
