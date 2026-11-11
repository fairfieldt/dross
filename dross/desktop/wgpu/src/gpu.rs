//! Shared device creation for native applications and the feasibility scene.
use anyhow::{Context, Result, ensure};
use ash::vk;
use std::{ffi::CStr, time::Duration};
use wgpu::hal::api::Vulkan;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    Vulkan,
    Gles,
}
impl Backend {
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "vulkan" => Ok(Self::Vulkan),
            "gles" => Ok(Self::Gles),
            _ => anyhow::bail!("unknown backend {name:?}; use vulkan or gles"),
        }
    }
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub info: wgpu::AdapterInfo,
}
impl Gpu {
    pub fn new(backend: Backend, bus: Option<u32>) -> Result<Self> {
        Self::request(
            backend,
            bus,
            &wgpu::DeviceDescriptor {
                label: Some("Oscar graphics"),
                required_limits: wgpu::Limits::downlevel_defaults(),
                ..Default::default()
            },
        )
    }
    pub fn request(
        backend: Backend,
        bus: Option<u32>,
        desc: &wgpu::DeviceDescriptor<'_>,
    ) -> Result<Self> {
        #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
        {
            dross_native_honeykrisp::require_initialized().map_err(anyhow::Error::msg)?;
            ensure!(backend == Backend::Vulkan, "select Vulkan for this GPU");
            ensure!(
                bus.is_none(),
                "PCI bus selection is unavailable for this GPU"
            );
        }
        let backends = match backend {
            Backend::Vulkan => wgpu::Backends::VULKAN,
            Backend::Gles => wgpu::Backends::GL,
        };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            flags: wgpu::InstanceFlags::VALIDATION,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        ensure!(
            backend == Backend::Vulkan || bus.is_none(),
            "PCI bus selection requires Vulkan; select an EGL device using Mesa's DRI_PRIME environment"
        );
        let mut chosen = None;
        for adapter in pollster::block_on(instance.enumerate_adapters(backends)) {
            let info = adapter.get_info();
            let renderer = info.name.to_ascii_lowercase();
            if info.device_type == wgpu::DeviceType::Cpu
                || ["softpipe", "llvmpipe", "swiftshader", "software rasterizer"]
                    .iter()
                    .any(|name| renderer.contains(name))
            {
                continue;
            }
            if let Some(bus) = bus {
                // SAFETY: read-only properties of this live Vulkan adapter.
                let hal = unsafe { adapter.as_hal::<Vulkan>() }.context("Vulkan adapter")?;
                let mut pci = vk::PhysicalDevicePCIBusInfoPropertiesEXT::default();
                unsafe {
                    hal.shared_instance()
                        .raw_instance()
                        .get_physical_device_properties2(
                            hal.raw_physical_device(),
                            &mut vk::PhysicalDeviceProperties2::default().push_next(&mut pci),
                        );
                }
                if pci.pci_bus != bus {
                    continue;
                }
                println!(
                    "adapter PCI: {:04x}:{:02x}:{:02x}.{} (requested bus {bus})",
                    pci.pci_domain, pci.pci_bus, pci.pci_device, pci.pci_function
                );
            }
            chosen = Some(adapter);
            break;
        }
        let adapter = chosen.context("no matching hardware graphics adapter")?;
        println!("adapter: {:?}", adapter.get_info());
        println!("downlevel: {:?}", adapter.get_downlevel_capabilities());
        ensure!(
            adapter.features().contains(desc.required_features),
            "adapter lacks requested graphics features"
        );
        ensure!(
            desc.required_limits.check_limits(&adapter.limits()),
            "adapter limits are below requested graphics limits"
        );
        let (device, queue) = if backend == Backend::Vulkan {
            // Host import is optional. Devices such as AGX present through completed
            // staging readback until native Memory sharing is implemented.
            // SAFETY: the callback only adds an advertised extension.
            let opened = unsafe {
                let hal = adapter.as_hal::<Vulkan>().context("Vulkan adapter")?;
                let extensions = hal
                    .shared_instance()
                    .raw_instance()
                    .enumerate_device_extension_properties(hal.raw_physical_device())?;
                let host_import = extensions.iter().any(|e| {
                    CStr::from_ptr(e.extension_name.as_ptr())
                        == ash::ext::external_memory_host::NAME
                });
                hal.open_with_callback(
                    desc.required_features,
                    &desc.required_limits,
                    &desc.memory_hints,
                    Some(Box::new(move |args| {
                        if host_import
                            && !args
                                .extensions
                                .contains(&ash::ext::external_memory_host::NAME)
                        {
                            args.extensions.push(ash::ext::external_memory_host::NAME);
                        }
                    })),
                )?
            };
            // SAFETY: opened came from this adapter with exactly desc's features/limits.
            unsafe { adapter.create_device_from_hal::<Vulkan>(opened, desc)? }
        } else {
            pollster::block_on(adapter.request_device(desc))?
        };
        Ok(Self {
            device,
            queue,
            info: adapter.get_info(),
        })
    }
    /// True only when this device enabled Oscar's native host-memory import path.
    pub fn supports_native_import(&self) -> bool {
        crate::native::supports_native_import(&self.device)
    }
    /// One bounded completion wait. A failure cannot establish that imported
    /// backing is no longer reachable, so stop before running its destructors.
    pub fn wait(&self, submission: wgpu::SubmissionIndex) {
        wait(&self.device, submission)
    }
}
pub(crate) fn wait(device: &wgpu::Device, submission: wgpu::SubmissionIndex) {
    if let Err(error) = device.poll(wgpu::PollType::Wait {
        submission_index: Some(submission),
        timeout: Some(Duration::from_millis(500)),
    }) {
        #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
        {
            eprintln!("GPU completion failed: {error}; retaining resources");
            // A failed wait cannot retire a running/unknown owner job. Keep
            // the renderer and its resource graph alive for the supervisor.
            loop {
                std::thread::park();
            }
        }
        #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
        {
            eprintln!(
                "GPU completion failed: {error}; aborting before imported resources are freed"
            );
            std::process::abort();
        }
    }
}
