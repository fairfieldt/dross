//! CPU-only native admission gate; no owner, GPU grants or rendering fixture.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
fn main() -> anyhow::Result<()> {
    use anyhow::ensure;
    use oscar_wgpu::{Backend, Gpu, native};
    ensure!(
        dross_native_honeykrisp::device().is_none(),
        "unexpected initialized device"
    );
    let empty = dross_rt::bootstrap::Bootstrap {
        handles: vec![],
        values: vec![],
    };
    ensure!(
        native::initialize(&empty).is_err(),
        "missing connection was accepted"
    );
    ensure!(
        Gpu::new(Backend::Vulkan, None).is_err(),
        "GPU creation bypassed admission"
    );
    // Bypass oscar-wgpu's own guard: the actual HAL must also reject Vulkan
    // initialization before static HK entrypoints or enumeration are invoked.
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    ensure!(
        pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN)).is_empty(),
        "HAL enumerated without owner admission"
    );
    println!("AGX missing-capability and direct HAL admission gates PASS");
    Ok(())
}

#[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("this gate requires native AArch64 dross")
}
