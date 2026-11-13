//! Actual native TU full-panel allocation requirements, without large BO
//! allocation or full-panel GPU submission. Kernel NC capacity is unchanged.
extern crate alloc;
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
fn main() {
    dross_rt::println!("adreno-panel-requirements: native std startup reached");
    dross_c_runtime::link();
    let boot = dross_host::take_bootstrap().expect("explicit native GPU bootstrap");
    let dimensions = (
        boot.value_u64("panel-width"),
        boot.value_u64("panel-height"),
    );
    if dimensions != (Some(1080), Some(2280)) {
        dross_rt::println!(
            "adreno-panel-requirements: wrong/missing kernel panel dimensions {dimensions:?}"
        );
        dross_rt::sys::exit(1);
    }
    if let Err(error) = dross_native_turnip::initialize(&boot) {
        dross_rt::println!("adreno-panel-requirements: owner admission failed {error}");
        dross_rt::sys::exit(1);
    }
    if let Err(error) = unsafe { requirements() } {
        dross_rt::println!(
            "adreno-panel-requirements: failed {error}; custody held until finite recovery"
        );
        loop {
            dross_rt::sys::yield_now();
        }
    }
    dross_native_turnip::shutdown();
    dross_rt::println!(
        "adreno-panel-requirements: query complete; no large allocation or full-panel submission"
    );
}
#[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
fn main() {
    panic!("requires native AArch64 Dross GPU owner");
}

#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
unsafe fn requirements() -> Result<(), String> {
    use ash::vk;
    let entry = dross_native_turnip::entry()?;
    let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
    let instance = unsafe {
        entry.create_instance(
            &vk::InstanceCreateInfo::default().application_info(&app),
            None,
        )
    }
    .map_err(|e| format!("instance {e:?}"))?;
    let physicals = unsafe { instance.enumerate_physical_devices() }
        .map_err(|e| format!("physical devices {e:?}"))?;
    if physicals.len() != 1 {
        return Err("exactly one actual GPU required".into());
    }
    let physical = physicals[0];
    let props = unsafe { instance.get_physical_device_properties(physical) };
    if props.vendor_id != 0x5143 {
        return Err("Qualcomm provider required".into());
    }
    let family = unsafe { instance.get_physical_device_queue_family_properties(physical) }
        .iter()
        .position(|p| p.queue_flags.contains(vk::QueueFlags::GRAPHICS))
        .ok_or("graphics queue missing")? as u32;
    let priority = [1.0];
    let queues = [vk::DeviceQueueCreateInfo::default()
        .queue_family_index(family)
        .queue_priorities(&priority)];
    let device = unsafe {
        instance.create_device(
            physical,
            &vk::DeviceCreateInfo::default().queue_create_infos(&queues),
            None,
        )
    }
    .map_err(|e| format!("device {e:?}"))?;
    let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
    dross_rt::println!(
        "PANELREQ extent=1080x2280 heap_bytes={} memory_types={}",
        memory.memory_heaps[0].size,
        memory.memory_type_count
    );
    let mut image_sizes = [0; 2];
    for (index, format) in [vk::Format::R8G8B8A8_UNORM, vk::Format::B8G8R8A8_UNORM]
        .into_iter()
        .enumerate()
    {
        let image = unsafe {
            device.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(format)
                    .extent(vk::Extent3D {
                        width: 1080,
                        height: 2280,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(
                        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
                    ),
                None,
            )
        }
        .map_err(|e| format!("image {format:?} {e:?}"))?;
        let req = unsafe { device.get_image_memory_requirements(image) };
        image_sizes[index] = req.size.next_multiple_of(4096);
        dross_rt::println!(
            "PANELREQ image={format:?} bytes={} align={} types={:08x} owned_page_bytes={}",
            req.size,
            req.alignment,
            req.memory_type_bits,
            image_sizes[index]
        );
        unsafe { device.destroy_image(image, None) };
    }
    let linear_bytes = 1080u64 * 2280 * 4;
    let buffer = unsafe {
        device.create_buffer(
            &vk::BufferCreateInfo::default()
                .size(linear_bytes)
                .usage(vk::BufferUsageFlags::TRANSFER_DST),
            None,
        )
    }
    .map_err(|e| format!("linear buffer {e:?}"))?;
    let req = unsafe { device.get_buffer_memory_requirements(buffer) };
    let linear_pages = req.size.next_multiple_of(4096);
    dross_rt::println!(
        "PANELREQ linear_pixels={} bytes={} align={} types={:08x} owned_page_bytes={linear_pages}",
        linear_bytes,
        req.size,
        req.alignment,
        req.memory_type_bits
    );
    dross_rt::println!(
        "PANELREQ image_plus_linear rgba={} bgra={}",
        image_sizes[0] + linear_pages,
        image_sizes[1] + linear_pages
    );
    unsafe { device.destroy_buffer(buffer, None) };
    // Legitimate empty command-buffer recording materializes the driver's
    // actual command storage. It is never submitted or bound to unallocated
    // panel memory. Native BO diagnostics report each real allocation.
    let pool = unsafe {
        device.create_command_pool(
            &vk::CommandPoolCreateInfo::default().queue_family_index(family),
            None,
        )
    }
    .map_err(|e| format!("command pool {e:?}"))?;
    let command = unsafe {
        device.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1),
        )
    }
    .map_err(|e| format!("command buffer {e:?}"))?[0];
    unsafe {
        device.begin_command_buffer(
            command,
            &vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
        )
    }
    .map_err(|e| format!("empty command begin {e:?}"))?;
    unsafe { device.end_command_buffer(command) }
        .map_err(|e| format!("empty command end {e:?}"))?;
    dross_rt::println!("PANELREQ command_storage materialized by valid empty recording; no submit");
    unsafe {
        device.destroy_command_pool(pool, None);
        device.destroy_device(None);
        instance.destroy_instance(None);
    }
    Ok(())
}
