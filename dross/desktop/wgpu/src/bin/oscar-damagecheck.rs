//! Root-only bounded native GPU damage correctness probe. No display/factory authority.
#[path = "../composition_cases.rs"]
mod cases;
#[path = "../composition.rs"]
mod composition;
#[path = "../composition_damage.rs"]
mod damage;
use anyhow::{Result, ensure};
use oscar_desktop::server::{RetainedPaint, Server};
fn main() -> Result<()> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    let boot =
        dross_native_honeykrisp::take_bootstrap().ok_or_else(|| anyhow::anyhow!("bootstrap"))?;
    #[cfg(all(target_os = "dross", not(target_arch = "aarch64")))]
    let boot = dross_rt::bootstrap::Bootstrap::read(dross_rt::Handle(1))
        .map_err(|e| anyhow::anyhow!("bootstrap {e:?}"))?;
    #[cfg(target_os = "dross")]
    oscar_wgpu::native::initialize(&boot)?;
    for (w, h) in [(513, 337), (641, 359)] {
        let mut renderer = damage::DamageRenderer::new(
            oscar_wgpu::Gpu::new(oscar_wgpu::Backend::Vulkan, None)?,
            w,
            h,
        )?;
        let mut server = Server::new(w, h).map_err(|e| anyhow::anyhow!("server {e:?}"))?;
        let mut cases = cases::Cases::new(&mut server)?;
        let mut token = RetainedPaint::default();
        let mut frame = composition::Frame::new(w, h)?;
        for step in 0..24 {
            cases.advance(&mut server, step)?;
            if step == 13 {
                token.invalidate();
            }
            if step == 15 {
                server.render_damage();
            }
            let reference = cases::reference(&server);
            frame.reset();
            let regions = server
                .record_damage(&mut frame, &mut token, composition::Frame::set_clip)
                .map_err(|e| anyhow::anyhow!("record {e:?}"))?;
            renderer.render(&frame, &regions)?;
            ensure!(
                renderer.canvas.pixels() == reference.pixels(),
                "damage patch mismatch {w}x{h} step {step}"
            );
            ensure!(
                renderer.audit()? == reference.pixels(),
                "damage full GPU audit mismatch {w}x{h} step {step}"
            );
        }
        // All uploads/copies/draws/audits completed before device/target retirement.
        drop(renderer);
    }
    println!(
        "damage exact pixels: PASS 48 frames 2 target lifetimes source={}",
        option_env!("DROSS_SOURCE_SHA").unwrap_or("unrecorded")
    );
    Ok(())
}
