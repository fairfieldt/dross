//! Experimental comparison executable; not selected by the desktop launcher.
#[path = "../composition.rs"]
mod composition;
use anyhow::{Result, anyhow, ensure};
use composition::{Frame, Renderer};
use oscar_wgpu::{Backend, Gpu};
fn main() -> Result<()> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    let b = dross_native_honeykrisp::take_bootstrap().ok_or_else(|| anyhow!("bootstrap"))?;
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    let b = {
        let b = dross_rt::bootstrap::Bootstrap::read(dross_rt::Handle(1))
            .map_err(|e| anyhow!("bootstrap: {e:?}"))?;
        let _ = dross_rt::sys::close(dross_rt::Handle(1));
        b
    };
    #[cfg(target_os = "dross")]
    oscar_wgpu::native::initialize(&b)?;
    let width = b
        .value_u64("width")
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| anyhow!("width"))?;
    let height = b
        .value_u64("height")
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| anyhow!("height"))?;
    ensure!(b.value("rotation").is_none(), "unrotated comparison only");
    ensure!(
        b.value_u64("scale").unwrap_or(1) == 1,
        "scale-one comparison only"
    );
    let bus = b.value_u64("gpu-bus").and_then(|v| u32::try_from(v).ok());
    let mut renderer = Renderer::new(Gpu::new(Backend::Vulkan, bus)?, width, height)?;
    let mut frame = Frame::new(width, height)?;
    let code = oscar_desktop_native::windowd::run_with(
        b,
        oscar_desktop::server::TOTAL_PIXELS,
        |server, display| {
            if !server.is_dirty() {
                return Ok(());
            }
            frame.reset();
            server
                .paint(&mut frame)
                .map_err(|_| dross_rt::Error::InvalidArgs)?;
            let pixels = renderer.render(&frame).map_err(|e| {
                eprintln!("composition: {e:#}");
                dross_rt::Error::InvalidArgs
            })?;
            display.present_pixels(&pixels, width);
            Ok(())
        },
    );
    // Every submission completed before render returned. Destroy the device
    // before exiting so native retirement runs after proved quiescence.
    drop(renderer);
    drop(frame);
    std::process::exit(code);
}
