//! Retain one Vulkan device, its BOs and VM across an externally requested GPU
//! cycle. The coordinator must observe cycle success during the idle pause;
//! this fixture alone proves only retained-renderer readback, not a transition.
use anyhow::{Result, anyhow, ensure};
use oscar_desktop::canvas::{Canvas, Painter, Rect};
use oscar_desktop_gpu::{Frame, Renderer};
use std::{io::Write, time::Duration};

fn compare(pixels: &[u32], expected: &Canvas) -> Result<()> {
    ensure!(
        pixels.len() == expected.pixels().len(),
        "readback dimensions differ"
    );
    for (i, (&actual, &wanted)) in pixels.iter().zip(expected.pixels()).enumerate() {
        ensure!(
            actual & 0xffffff == wanted & 0xffffff,
            "pixel {i}: {actual:08x} != {wanted:08x}"
        );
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
        _ => return Err(anyhow!("usage: oscar-gpucyclecheck [--bus NUMBER]")),
    };
    ensure!(
        args.next().is_none(),
        "usage: oscar-gpucyclecheck [--bus NUMBER]"
    );
    let (width, height) = (1280, 800);
    let mut gpu = Renderer::new(width, height, bus, None)?;
    println!("gpucyclecheck device: {}", gpu.device_name);
    let mut texture = Canvas::new(97, 53).unwrap();
    for (i, pixel) in texture.pixels_mut().iter_mut().enumerate() {
        *pixel = (i as u32 * 193) & 0xffffff;
    }
    let mut frame = Frame::new(width, height)?;
    let mut expected = Canvas::new(width, height).unwrap();
    for target in [
        &mut frame as &mut dyn Painter,
        &mut expected as &mut dyn Painter,
    ] {
        target.desktop(0x5b6469);
        target.fill(Rect::new(-8, 7, 420, 290), 0x123456);
        target.fill(Rect::new(1200, 760, 300, 300), 0xff0055);
        target.blit(&texture, 520, 333);
        target.blit(&texture, -11, 700);
    }
    compare(gpu.render(&frame)?, &expected)?;
    println!("gpucyclecheck: exact pixels before pause; retaining live Vulkan client for 60s");
    std::io::stdout().flush()?;
    // There is no queued GPU work during this pause. External control may
    // quiesce the engines while this process retains every Vulkan object.
    std::thread::sleep(Duration::from_secs(60));
    compare(gpu.render(&frame)?, &expected)?;
    frame.fill(Rect::new(400, 400, 300, 200), 0x2468ac);
    expected.fill(Rect::new(400, 400, 300, 200), 0x2468ac);
    for _ in 0..8 {
        compare(gpu.render(&frame)?, &expected)?;
    }
    println!("ok: retained Vulkan device produced exact pixels before and after pause");
    Ok(())
}
