//! Bounded offscreen correctness, repeated resizing, and resource retirement.
use anyhow::Result;
use oscar_wgpu::Renderer;
fn main() -> Result<()> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    let bootstrap = {
        let boot = dross_native_honeykrisp::take_bootstrap()
            .ok_or_else(|| anyhow::anyhow!("missing native bootstrap"))?;
        oscar_wgpu::native::initialize(&boot)?;
        Some(boot)
    };
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    let bootstrap = if std::env::var("DROSS_BOOTSTRAP").as_deref() == Ok("1") {
        let b = dross_rt::bootstrap::Bootstrap::read(dross_rt::Handle(1))
            .map_err(|e| anyhow::anyhow!("bootstrap: {e:?}"))?;
        let _ = dross_rt::sys::close(dross_rt::Handle(1));
        Some(b)
    } else {
        None
    };
    let args: Vec<_> = std::env::args().collect();
    let bus = args
        .iter()
        .position(|a| a == "--bus")
        .map(|i| -> Result<u32> {
            Ok(args
                .get(i + 1)
                .ok_or_else(|| anyhow::anyhow!("--bus needs a number"))?
                .parse()?)
        })
        .transpose()?
        .or_else(|| {
            bootstrap
                .as_ref()
                .and_then(|b| b.value_u64("gpu-bus"))
                .map(|n| n as u32)
        });
    let backend = args
        .iter()
        .position(|a| a == "--backend")
        .map(|i| {
            args.get(i + 1)
                .ok_or_else(|| anyhow::anyhow!("--backend needs vulkan or gles"))
                .and_then(|name| oscar_wgpu::Backend::parse(name))
        })
        .transpose()?
        .unwrap_or(oscar_wgpu::Backend::Vulkan);
    let start = std::time::Instant::now();
    for cycle in 0..3 {
        let mut gpu = Renderer::new_backend(backend, bus)?;
        println!("native Memory import: {}", gpu.supports_native_import());
        for (width, height) in [(480, 320), (513, 337), (320, 480), (480, 320)] {
            gpu.resize(width, height)?;
            for _ in 0..8 {
                gpu.render(0., None)?;
                gpu.check(&gpu.readback()?)?;
            }
            println!("ok: cycle {cycle}, {width}x{height}, texture/depth/BGRA/row pitch, 8 frames");
        }
        drop(gpu);
        println!("ok: cycle {cycle} device/resources closed");
    }
    println!(
        "ok: 96 frames, 12 target sizes, 3 device lifetimes; elapsed {:?}",
        start.elapsed()
    );
    Ok(())
}
