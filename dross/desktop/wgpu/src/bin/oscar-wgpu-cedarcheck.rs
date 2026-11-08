//! Finite Cedar/GLES native-window acceptance. Rendering is on r600; readback
//! and Window::present are an explicit CPU transfer until a GL import path exists.
use anyhow::{Result, anyhow, ensure};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
use oscar_desktop_native::window::{Event, Window};
use oscar_wgpu::{Backend, Renderer};
use std::time::{Duration, Instant};

fn native<T>(result: Result<T, Error>) -> Result<T> {
    result.map_err(|e| anyhow!("native window: {e:?}"))
}
fn wait_done(window: &mut Window) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !window.can_present() {
        ensure!(Instant::now() < deadline, "FrameDone timeout");
        match window.poll(sys::after_ms(100)) {
            Ok(Some(Event::Close)) => return Err(anyhow!("unexpected close")),
            Ok(_) | Err(Error::TimedOut | Error::ShouldWait) => {}
            Err(e) => return Err(anyhow!("window: {e:?}")),
        }
    }
    Ok(())
}
fn main() -> Result<()> {
    let boot = native(Bootstrap::read(Handle(1)))?;
    let _ = sys::close(Handle(1));
    let mut window = native(Window::open(
        boot.handle("window")
            .ok_or_else(|| anyhow!("window capability missing"))?,
        480,
        320,
        "3D",
    ))?;
    let mut gpu = Renderer::new_backend(Backend::Gles, None)?;
    let start = Instant::now();
    // Offscreen odd-pitch and portrait targets exercise the GLES readback path
    // without asking the native server to resize a window during its checks.
    for (width, height) in [(480, 320), (513, 337), (320, 480), (480, 320)] {
        gpu.resize(width, height)?;
        for _ in 0..8 {
            gpu.render(0., None)?;
            let pixels = gpu.readback()?;
            gpu.check(&pixels)?;
        }
        println!("oscar-wgpu-cedarcheck: exact textured/depth/BGRA pixels {width}x{height} PASS");
    }
    let mut first = None;
    let mut changed = false;
    for frame in 0..32 {
        wait_done(&mut window)?;
        let angle = if frame < 8 {
            0.
        } else {
            (frame - 8) as f32 * 0.045
        };
        gpu.render(angle, None)?;
        let pixels = gpu.readback()?;
        if frame < 8 {
            gpu.check(&pixels)?;
        }
        if let Some(first) = &first {
            changed |= pixels != *first;
        } else {
            first = Some(pixels.clone());
        }
        native(window.present(&pixels))?;
    }
    wait_done(&mut window)?;
    ensure!(changed, "animated transform produced no pixel changes");
    println!(
        "oscar-wgpu-cedarcheck: 32 native frames and FrameDone acknowledgements; animated transform changed pixels PASS"
    );
    // The native supervisor independently checks these colors in physical scanout.
    // Return to the exact test image so that a partial animated view can't hide one.
    gpu.render(0., None)?;
    let pixels = gpu.readback()?;
    gpu.check(&pixels)?;
    native(window.present(&pixels))?;
    wait_done(&mut window)?;
    std::thread::sleep(Duration::from_secs(3));
    drop(gpu);
    drop(window);
    println!(
        "oscar-wgpu-cedarcheck: CEDAR WGPU GLES NATIVE WINDOW PASS {:?}",
        start.elapsed()
    );
    Ok(())
}
