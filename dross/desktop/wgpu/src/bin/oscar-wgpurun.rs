//! Boot-fixture launcher: musl must receive loader variables at process creation.
use anyhow::{Result, anyhow, ensure};
use dross_rt::{
    Error, Handle,
    bootstrap::{Bootstrap, Builder},
    sys,
};
fn n<T>(r: Result<T, Error>) -> Result<T> {
    r.map_err(|e| anyhow!("native: {e:?}"))
}
fn main() -> Result<()> {
    let b = n(Bootstrap::read(Handle(1)))?;
    let _ = sys::close(Handle(1));
    let required = |name| b.handle(name).ok_or_else(|| anyhow!("missing {name}"));
    let environment = oscar_wgpu::native::graphics_environment(&b);
    let env: Vec<_> = environment.iter().map(String::as_str).collect();
    for name in ["oscar-wgpucheck", "oscar-wgpuaccept"] {
        let mut boot = Builder::default();
        for (key, value) in &b.values {
            boot = boot.value(key, value);
        }
        if name == "oscar-wgpuaccept" {
            for key in ["display", "scanout", "windowd"] {
                boot = boot.handle(key, required(key)?);
            }
        }
        let child = n(n(dross_rt::protocol::gpu::connections(&b, boot))?.send())?;
        let process = n(sys::spawn_linux(
            required(name)?,
            &[name],
            &env,
            Some(child),
        ))?;
        let status = n(sys::process_wait(process, sys::after_ms(60000)))?;
        let _ = sys::close(process);
        ensure!(status == 0, "{name} exited {status}");
    }
    println!("ok: WGPU FEASIBILITY COMPLETE");
    Ok(())
}
