//! Finite full-panel GPU render, verified private NC readback and CPU copy
//! through the display capability. Firmware DPU scanout remains unchanged.
extern crate alloc;
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
fn main() {
    dross_rt::println!("adreno-panel-present: native std startup reached");
    dross_c_runtime::link();
    let boot = dross_host::take_bootstrap().expect("explicit native GPU bootstrap");
    if let Err(error) = dross_native_turnip::initialize(&boot) {
        dross_rt::println!("adreno-panel-present: owner admission failed {error}");
        dross_rt::sys::exit(1);
    }
    match unsafe { render(&boot) } {
        Ok(()) => {
            dross_native_turnip::shutdown();
            dross_rt::println!(
                "adreno-panel-present: actual vertex/fragment execution; all2462400 BGRA pixels match"
            );
        }
        Err(error) => {
            dross_rt::println!(
                "adreno-panel-present: render/readback failed {error}; custody retained until finite reset"
            );
            loop {
                dross_rt::sys::yield_now();
            }
        }
    }
}
#[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
fn main() {
    panic!("requires native AArch64 Dross GMU/CP owner");
}

#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
unsafe fn render(boot: &dross_rt::bootstrap::Bootstrap) -> Result<(), String> {
    use ash::vk;
    const WIDTH: u32 = 1080;
    const HEIGHT: u32 = 2280;
    const PIXELS: usize = WIDTH as usize * HEIGHT as usize;
    const BYTES: u64 = PIXELS as u64 * 4;
    let started = dross_rt::sys::clock();
    if boot.value_u64("width") != Some(WIDTH as u64)
        || boot.value_u64("height") != Some(HEIGHT as u64)
    {
        return Err("exact kernel panel geometry required".into());
    }
    let entry = dross_native_turnip::entry()?;
    let application = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
    let instance = unsafe {
        entry.create_instance(
            &vk::InstanceCreateInfo::default().application_info(&application),
            None,
        )
    }
    .map_err(|e| format!("instance {e:?}"))?;
    let devices = unsafe { instance.enumerate_physical_devices() }
        .map_err(|e| format!("physical devices {e:?}"))?;
    if devices.len() != 1 {
        return Err("one actual native GPU required".into());
    }
    let physical = devices[0];
    let properties = unsafe { instance.get_physical_device_properties(physical) };
    if properties.vendor_id != 0x5143 {
        return Err("actual Qualcomm provider required".into());
    }
    let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
    let family = families
        .iter()
        .position(|p| p.queue_flags.contains(vk::QueueFlags::GRAPHICS))
        .ok_or("graphics queue absent")? as u32;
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
    let queue = unsafe { device.get_device_queue(family, 0) };
    let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
    let memory_type = |bits: u32| {
        memory.memory_types[..memory.memory_type_count as usize]
            .iter()
            .enumerate()
            .find(|(i, m)| {
                bits & (1 << i) != 0
                    && m.property_flags.contains(
                        vk::MemoryPropertyFlags::HOST_VISIBLE
                            | vk::MemoryPropertyFlags::HOST_COHERENT,
                    )
            })
            .map(|(i, _)| i as u32)
            .ok_or_else(|| "actual owned NC coherent type absent".to_owned())
    };
    let extent = vk::Extent3D {
        width: WIDTH,
        height: HEIGHT,
        depth: 1,
    };
    let image = unsafe {
        device.create_image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(vk::Format::B8G8R8A8_UNORM)
                .extent(extent)
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC),
            None,
        )
    }
    .map_err(|e| format!("image {e:?}"))?;
    let req = unsafe { device.get_image_memory_requirements(image) };
    let image_memory = unsafe {
        device.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(memory_type(req.memory_type_bits)?),
            None,
        )
    }
    .map_err(|e| format!("image memory {e:?}"))?;
    unsafe { device.bind_image_memory(image, image_memory, 0) }
        .map_err(|e| format!("image bind {e:?}"))?;
    let range = vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .layer_count(1);
    let view = unsafe {
        device.create_image_view(
            &vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(vk::Format::B8G8R8A8_UNORM)
                .subresource_range(range),
            None,
        )
    }
    .map_err(|e| format!("view {e:?}"))?;
    let buffer = unsafe {
        device.create_buffer(
            &vk::BufferCreateInfo::default()
                .size(BYTES)
                .usage(vk::BufferUsageFlags::TRANSFER_DST),
            None,
        )
    }
    .map_err(|e| format!("readback buffer {e:?}"))?;
    let req = unsafe { device.get_buffer_memory_requirements(buffer) };
    let buffer_memory = unsafe {
        device.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(memory_type(req.memory_type_bits)?),
            None,
        )
    }
    .map_err(|e| format!("readback memory {e:?}"))?;
    unsafe { device.bind_buffer_memory(buffer, buffer_memory, 0) }
        .map_err(|e| format!("readback bind {e:?}"))?;
    let mapped = unsafe { device.map_memory(buffer_memory, 0, BYTES, vk::MemoryMapFlags::empty()) }
        .map_err(|e| format!("NC poison mapping {e:?}"))?;
    // Every expected channel is0 or255. Neither this poison, initial zero
    // backing, the clear/background nor a constant color can pass all pixels.
    for pixel in 0..PIXELS {
        unsafe {
            (mapped as *mut u32).add(pixel).write_volatile(0x5a5a5a5a);
        }
    }
    dross_abi::io::device_fence();
    let attachments = [vk::AttachmentDescription::default()
        .format(vk::Format::B8G8R8A8_UNORM)
        .samples(vk::SampleCountFlags::TYPE_1)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .initial_layout(vk::ImageLayout::UNDEFINED)
        .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)];
    let color = [vk::AttachmentReference {
        attachment: 0,
        layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
    }];
    let subpasses = [vk::SubpassDescription::default()
        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
        .color_attachments(&color)];
    let dependencies = [vk::SubpassDependency::default()
        .src_subpass(0)
        .dst_subpass(vk::SUBPASS_EXTERNAL)
        .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
        .dst_stage_mask(vk::PipelineStageFlags::TRANSFER)
        .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
        .dst_access_mask(vk::AccessFlags::TRANSFER_READ)];
    let pass = unsafe {
        device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&attachments)
                .subpasses(&subpasses)
                .dependencies(&dependencies),
            None,
        )
    }
    .map_err(|e| format!("render pass {e:?}"))?;
    let views = [view];
    let framebuffer = unsafe {
        device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(pass)
                .attachments(&views)
                .width(WIDTH)
                .height(HEIGHT)
                .layers(1),
            None,
        )
    }
    .map_err(|e| format!("framebuffer {e:?}"))?;
    let vert = ash::util::read_spv(&mut std::io::Cursor::new(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/checker.vert.spv"
    ))))
    .map_err(|e| format!("vertex SPIR-V {e}"))?;
    let frag = ash::util::read_spv(&mut std::io::Cursor::new(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/panel.frag.spv"
    ))))
    .map_err(|e| format!("fragment SPIR-V {e}"))?;
    let vertex = unsafe {
        device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&vert), None)
    }
    .map_err(|e| format!("vertex shader {e:?}"))?;
    let fragment = unsafe {
        device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&frag), None)
    }
    .map_err(|e| format!("fragment shader {e:?}"))?;
    let stages = [
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(vertex)
            .name(c"main"),
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(fragment)
            .name(c"main"),
    ];
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
        .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewports = [vk::Viewport {
        x: 0.0,
        y: 0.0,
        width: WIDTH as f32,
        height: HEIGHT as f32,
        min_depth: 0.0,
        max_depth: 1.0,
    }];
    let area = vk::Rect2D {
        offset: vk::Offset2D { x: 0, y: 0 },
        extent: vk::Extent2D {
            width: WIDTH,
            height: HEIGHT,
        },
    };
    let scissors = [area];
    let viewport = vk::PipelineViewportStateCreateInfo::default()
        .viewports(&viewports)
        .scissors(&scissors);
    let raster = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
        .line_width(1.0);
    let samples = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let blend_attachments = [vk::PipelineColorBlendAttachmentState::default()
        .color_write_mask(vk::ColorComponentFlags::RGBA)];
    let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachments);
    let layout =
        unsafe { device.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default(), None) }
            .map_err(|e| format!("pipeline layout {e:?}"))?;
    let descriptions = [vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(&vertex_input)
        .input_assembly_state(&assembly)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&samples)
        .color_blend_state(&blend)
        .layout(layout)
        .render_pass(pass)];
    let pipeline =
        unsafe { device.create_graphics_pipelines(vk::PipelineCache::null(), &descriptions, None) }
            .map_err(|(_, e)| format!("graphics pipeline {e:?}"))?[0];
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
    .map_err(|e| format!("command begin {e:?}"))?;
    let clear = [vk::ClearValue {
        color: vk::ClearColorValue {
            float32: [0.0, 0.0, 0.0, 0.0],
        },
    }];
    unsafe {
        let host_write = [vk::BufferMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::HOST_WRITE)
            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(buffer)
            .size(BYTES)];
        device.cmd_pipeline_barrier(
            command,
            vk::PipelineStageFlags::HOST,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &[],
            &host_write,
            &[],
        );
        device.cmd_begin_render_pass(
            command,
            &vk::RenderPassBeginInfo::default()
                .render_pass(pass)
                .framebuffer(framebuffer)
                .render_area(area)
                .clear_values(&clear),
            vk::SubpassContents::INLINE,
        );
        device.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
        device.cmd_draw(command, 3, 1, 0, 0);
        device.cmd_end_render_pass(command);
        let layers = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1);
        device.cmd_copy_image_to_buffer(
            command,
            image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            buffer,
            &[vk::BufferImageCopy::default()
                .image_subresource(layers)
                .image_extent(extent)],
        );
        let barrier = [vk::BufferMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::HOST_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(buffer)
            .size(BYTES)];
        device.cmd_pipeline_barrier(
            command,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::HOST,
            vk::DependencyFlags::empty(),
            &[],
            &barrier,
            &[],
        );
        device
            .end_command_buffer(command)
            .map_err(|e| format!("command end {e:?}"))?;
    }
    let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }
        .map_err(|e| format!("Vulkan fence {e:?}"))?;
    let commands = [command];
    let submits = [vk::SubmitInfo::default().command_buffers(&commands)];
    dross_rt::println!(
        "adreno-panel-present: submitting real1080x2280 procedural vertex/fragment render"
    );
    unsafe { device.queue_submit(queue, &submits, fence) }
        .map_err(|e| format!("GPU submit {e:?}"))?;
    unsafe { device.wait_for_fences(&[fence], true, 1_000_000_000) }
        .map_err(|e| format!("GPU fence {e:?}"))?;
    dross_abi::io::device_fence();
    let pixels = mapped as *const u32;
    for y in 0..HEIGHT as usize {
        for x in 0..WIDTH as usize {
            let expected = 0xff0000ff
                | (((x / 64 & 1) as u32 * 255) << 16)
                | (((y / 64 & 1) as u32 * 255) << 8);
            let actual = unsafe { pixels.add(y * WIDTH as usize + x).read_volatile() };
            if actual != expected {
                return Err(format!(
                    "pixel({x},{y}) BGRA={actual:08x} expected={expected:08x}"
                ));
            }
        }
    }
    let verified = dross_rt::sys::clock();
    dross_rt::println!(
        "adreno-panel-present: all2462400 shader BGRA pixels match poisoned NC readback; elapsed_ns={}",
        verified.saturating_sub(started)
    );
    // This is the firmware-owned display capability, not a GPU DMA buffer.
    // Its mapping suppresses ordinary console drawing while the image is held.
    let mut display = dross_native_turnip::present::Display::open(boot)?;
    unsafe {
        display.present(pixels, PIXELS)?;
    }
    let copied = dross_rt::sys::clock();
    let deadline = copied
        .checked_add(2_000_000_000)
        .ok_or("display hold deadline overflow")?;
    while dross_rt::sys::clock() < deadline {
        dross_rt::sys::yield_now();
    }
    display.close()?;
    dross_rt::println!(
        "adreno-panel-present: GPU full-panel image copied through display capability; copy_ns={} visible_hold_ns=2000000000",
        copied.saturating_sub(verified)
    );
    unsafe {
        device.unmap_memory(buffer_memory);
        device.destroy_fence(fence, None);
        device.destroy_command_pool(pool, None);
        device.destroy_pipeline(pipeline, None);
        device.destroy_pipeline_layout(layout, None);
        device.destroy_shader_module(vertex, None);
        device.destroy_shader_module(fragment, None);
        device.destroy_framebuffer(framebuffer, None);
        device.destroy_render_pass(pass, None);
        device.destroy_image_view(view, None);
        device.destroy_buffer(buffer, None);
        device.free_memory(buffer_memory, None);
        device.destroy_image(image, None);
        device.free_memory(image_memory, None);
        device.destroy_device(None);
        instance.destroy_instance(None);
    }
    Ok(())
}
