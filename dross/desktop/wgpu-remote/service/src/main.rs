//! Platform wgpu/Mesa backend for one native application connection.
use anyhow::{Result, anyhow, ensure};
use dross_rt::{deadline::Deadline, owned::OwnedHandle};
#[cfg(not(target_os = "dross"))]
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_wgpu_wire::{Request, Response, transport};
fn main() -> Result<()> {
    #[cfg(target_os = "dross")]
    let boot = dross_native_mesa::take_bootstrap().ok_or_else(|| anyhow!("graphics bootstrap missing"))?;
    #[cfg(not(target_os = "dross"))]
    let boot = {
        let b = Bootstrap::read(Handle(1)).map_err(|e| anyhow!("graphics bootstrap: {e:?}"))?;
        let _ = sys::close(Handle(1));
        b
    };
    let endpoint = boot
        .handle("graphics")
        .ok_or_else(|| anyhow!("missing graphics connection"))?;
    let endpoint = unsafe { OwnedHandle::from_raw(endpoint) };
    let (bytes, attachment) = transport::receive(
        endpoint.as_handle(),
        transport::REQUEST,
        1,
        transport::deadline(),
    )?;
    ensure!(attachment.is_none(), "unexpected graphics open attachment");
    let first = oscar_wgpu_wire::codec::decode_request(&bytes)?;
    let Request::Open {
        features,
        ref limits,
    } = first
    else {
        anyhow::bail!("graphics open request required");
    };
    #[cfg(target_os = "dross")]
    dross_native_mesa::initialize(&boot).map_err(|e| anyhow!(e))?;
    let backend = oscar_wgpu_service::Backend::parse(boot.value("gpu-backend").unwrap_or("vulkan"))?;
    let bus = boot.value_u64("gpu-bus").map(|n| n as u32);
    let desc = wgpu::DeviceDescriptor {
        label: Some("Native graphics service"),
        required_features: features,
        required_limits: limits.clone(),
        ..Default::default()
    };
    let software = boot.value("software") == Some("1");
    #[cfg(target_os = "dross")]
    ensure!(!software && backend == oscar_wgpu_service::Backend::Vulkan, "native graphics requires hardware RADV");
    let (device, queue, info, native_import) = if software {
        // No threads have been created by this process. Mesa is loaded below.
        unsafe {
            std::env::set_var("VK_DRIVER_FILES", "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json");
            std::env::set_var("LP_NUM_THREADS", "2");
        }
        // VM/CI mode uses Mesa's actual CPU Vulkan adapter, never a no-op GPU.
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: true,
            ..Default::default()
        }))?;
        ensure!(
            adapter.get_info().device_type == wgpu::DeviceType::Cpu,
            "software graphics mode requires a CPU adapter"
        );
        let (device, queue) = pollster::block_on(adapter.request_device(&desc))?;
        (device, queue, adapter.get_info(), false)
    } else {
        let gpu = oscar_wgpu_service::Gpu::request(backend, bus, &desc)?;
        (
            gpu.device,
            gpu.queue,
            gpu.info,
            backend == oscar_wgpu_service::Backend::Vulkan,
        )
    };
    println!("graphics-service: adapter={info:?} native-import={native_import}");
    let mut service = oscar_wgpu_service::Service::new(device, queue, info, native_import);
    let reply = service.handle(first, None)?;
    transport::send(
        endpoint.as_handle(),
        transport::RESPONSE,
        1,
        &oscar_wgpu_wire::codec::encode_response(&reply)?,
        None,
        transport::deadline(),
    )?;
    let mut id = 2u64;
    loop {
        let (bytes, attachment) = match transport::receive(
            endpoint.as_handle(),
            transport::REQUEST,
            id,
            Deadline::FOREVER,
        ) {
            Ok(message) => message,
            Err(error) => {
                eprintln!("graphics connection ended: {error}");
                break;
            }
        };
        let result = oscar_wgpu_wire::codec::decode_request(&bytes)
            .and_then(|request| service.handle(request, attachment));
        let failed = result.is_err();
        let reply = result.unwrap_or_else(|error| Response::Error(format!("{error:#}")));
        transport::send(
            endpoint.as_handle(),
            transport::RESPONSE,
            id,
            &oscar_wgpu_wire::codec::encode_response(&reply)?,
            None,
            transport::deadline(),
        )?;
        if failed {
            break;
        }
        id = id
            .checked_add(1)
            .ok_or_else(|| anyhow!("graphics request IDs exhausted"))?;
    }
    // Service Drop waits for GPU completion before releasing native Memory aliases.
    Ok(())
}
