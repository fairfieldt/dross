//! Native window demo: import Memory when supported, otherwise present completed readback.
use anyhow::{Result, anyhow};
use dross_rt::Error;
#[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_desktop_native::window::{Event, Window};
use oscar_wgpu::{Backend, Renderer, native};
fn output(gpu: &Renderer, window: &Window) -> Result<Option<wgpu::Buffer>> {
    if !gpu.supports_native_import() {
        return Ok(None);
    }
    let (pointer, bytes) = window.shared_memory();
    let (width, height) = window.dimensions();
    // SAFETY: the Window owns a writable native mapping; import retains its own
    // alias. Frames complete before presentation, resize or output replacement.
    // A surface the device can't import is presented by readback instead.
    match unsafe { native::import(&gpu.device, pointer, bytes, width, height) } {
        Ok(buffer) => Ok(Some(buffer)),
        Err(error) => {
            println!("wgpudraw: window Memory import failed ({error:#}); presenting by readback");
            Ok(None)
        }
    }
}
fn main() -> Result<()> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    let b = {
        let boot = dross_native_vulkan::take_bootstrap()
            .ok_or_else(|| anyhow!("missing native bootstrap"))?;
        native::initialize(&boot)?;
        boot
    };
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    let b = Bootstrap::read(Handle(1)).map_err(|e| anyhow!("bootstrap: {e:?}"))?;
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    let _ = sys::close(Handle(1));
    let mut window = Window::open(
        b.handle("window")
            .ok_or_else(|| anyhow!("window capability missing"))?,
        480,
        320,
        "3D",
    )
    .map_err(|e| anyhow!("window: {e:?}"))?;
    window
        .set_resizable(240, 160)
        .map_err(|e| anyhow!("resize: {e:?}"))?;
    let backend = b
        .value("gpu-backend")
        .map(Backend::parse)
        .transpose()?
        .unwrap_or(Backend::Vulkan);
    let bus = if backend == Backend::Vulkan {
        b.value_u64("gpu-bus").map(|n| n as u32)
    } else {
        None
    };
    let mut gpu = Renderer::new_backend(backend, bus)?;
    let mut destination = output(&gpu, &window)?;
    let start = std::time::Instant::now();
    loop {
        for _ in 0..32 {
            match window.poll(0) {
                Ok(Some(Event::Close)) => return Ok(()),
                Ok(Some(Event::Resized { width, height })) => {
                    gpu.resize(width, height)?;
                    destination = output(&gpu, &window)?;
                    println!("resized: {width}x{height}");
                }
                Ok(_) => {}
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(e) => return Err(anyhow!("window: {e:?}")),
            }
        }
        if window.can_present() {
            gpu.render(start.elapsed().as_secs_f32() * 0.7, destination.as_ref())?;
            if destination.is_some() {
                window
                    .present_ready()
                    .map_err(|e| anyhow!("present: {e:?}"))?;
            } else {
                window
                    .present(&gpu.readback()?)
                    .map_err(|e| anyhow!("present: {e:?}"))?;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
}
