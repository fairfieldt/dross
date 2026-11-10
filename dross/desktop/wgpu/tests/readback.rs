//! A Vulkan device opened without Oscar's optional host-import extension still renders/presents by readback.
#![cfg(not(target_os = "dross"))]
use anyhow::{Result, ensure};
use oscar_wgpu::{Gpu, Renderer};

#[test]
#[ignore = "requires a hardware Vulkan adapter and its host loader"]
fn vulkan_device_without_host_import_renders_checked_readback() -> Result<()> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
    let info = adapter.get_info();
    ensure!(
        info.device_type != wgpu::DeviceType::Cpu,
        "hardware adapter required"
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits::downlevel_defaults(),
        ..Default::default()
    }))?;
    let gpu = Gpu {
        device,
        queue,
        info,
    };
    // The physical device may advertise the extension. This device did not enable it.
    assert!(!gpu.supports_native_import());
    let mut renderer = Renderer::with_gpu(gpu)?;
    assert!(!renderer.supports_native_import());
    for (width, height) in [(480, 320), (513, 337), (320, 480)] {
        renderer.resize(width, height)?;
        renderer.render(0., None)?;
        renderer.check(&renderer.readback()?)?;
    }
    Ok(())
}
