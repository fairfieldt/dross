//! Finite public-WGPU textured/depth render through the selected real TU owner.
extern crate alloc;
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
fn main() {
    use dross_native_vulkan as provider;
    use oscar_wgpu::{Backend, Gpu, Renderer};
    dross_rt::println!("wgpu-adrenocheck: native std startup reached");
    assert_eq!(provider::dross_native_vulkan_initialized(), 0);
    let cold = unsafe {
        provider::dross_native_vkGetInstanceProcAddr(
            ash::vk::Instance::null(),
            c"vkCreateInstance".as_ptr(),
        )
    };
    assert!(cold.is_none(), "cold provider exposed an entrypoint");
    let boot = provider::take_bootstrap().expect("explicit native bootstrap");
    if let Err(error) = provider::initialize(&boot) {
        dross_rt::println!("wgpu-adrenocheck: owner admission failed {error}");
        dross_rt::sys::exit(1);
    }
    std::panic::set_hook(Box::new(|info| {
        dross_rt::println!("wgpu-adrenocheck: panic {info}; custody held until finite recovery");
        loop {
            dross_rt::sys::yield_now();
        }
    }));
    let result = (|| -> anyhow::Result<()> {
        anyhow::ensure!(
            provider::dross_native_vulkan_initialized() == 1,
            "actual owner not admitted"
        );
        let gpu = Gpu::request(
            Backend::Vulkan,
            None,
            &wgpu::DeviceDescriptor {
                label: Some("finite A630 WGPU qualification"),
                required_limits: wgpu::Limits::downlevel_defaults(),
                // WGPU's Performance default starts with128MiB device/64MiB host
                // blocks. MemoryUsage uses its existing8MiB/4MiB policy, fitting
                // this tiny scene within the measured24MiB client aperture.
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            },
        )?;
        gpu.device.on_uncaptured_error(std::sync::Arc::new(|error| {
            dross_rt::println!(
                "wgpu-adrenocheck: primary WGPU error {error:?}; graph held until finite recovery"
            );
            loop {
                dross_rt::sys::yield_now();
            }
        }));
        let healthy_retirement = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let permit_destroyed = healthy_retirement.clone();
        gpu.device.set_device_lost_callback(move |reason, message| {
            if reason == wgpu::DeviceLostReason::Destroyed && permit_destroyed.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            dross_rt::println!("wgpu-adrenocheck: device lost {reason:?}: {message}; graph held until finite recovery");
            loop { dross_rt::sys::yield_now(); }
        });
        anyhow::ensure!(!gpu.supports_native_import(), "unexpected host import");
        let mut renderer = core::mem::ManuallyDrop::new(Renderer::with_gpu(gpu)?);
        renderer.render(0.0, None)?;
        dross_rt::println!("wgpu-adrenocheck: draw submission completed; starting readback copy");
        let pixels = renderer.readback()?;
        renderer.check(&pixels)?;
        dross_rt::println!(
            "wgpu-adrenocheck: real WGSL vertex/fragment texture+depth+BGRA references match"
        );
        // Only the successful real readback/fence permits destruction. Any
        // error or panic keeps this entire object graph for finite recovery.
        healthy_retirement.store(true, std::sync::atomic::Ordering::Release);
        unsafe {
            core::mem::ManuallyDrop::drop(&mut renderer);
        }
        Ok(())
    })();
    if let Err(error) = result {
        dross_rt::println!(
            "wgpu-adrenocheck: failed {error:#}; custody held until finite recovery"
        );
        loop {
            dross_rt::sys::yield_now();
        }
    }
    provider::shutdown_finite();
    assert_eq!(provider::dross_native_vulkan_initialized(), 0);
    dross_rt::println!("wgpu-adrenocheck: actual render and clean CP/GMU stop passed");
}
#[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
fn main() {
    panic!("requires native AArch64 Dross");
}
