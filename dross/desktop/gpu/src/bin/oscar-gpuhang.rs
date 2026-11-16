//! A test program (the catalog's [tests], `tools/ship.py --test gpu-hang`, then `open gpu-hang` on the machine): one
//! compute dispatch that never finishes, so the GPU hangs as a buggy shader would hang it. The GPU service's stall
//! watch then ends its run and the next run resets the GPU (driver/gpud/src/stop.rs `hung`); this program reports
//! what its wait saw, and exits. It has no window.
use anyhow::{Result, anyhow};
use ash::vk;
use std::{
    ffi::CStr,
    time::{Duration, Instant},
};

const CODE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hang.comp.spv"));
/// How long to wait for the dispatch before giving up on seeing the GPU lost.
const WAIT: Duration = Duration::from_secs(60);

fn main() -> Result<()> {
    #[cfg(target_os = "dross")]
    let entry = {
        use dross_native_vulkan as provider;
        let b = provider::take_bootstrap().ok_or_else(|| anyhow!("bootstrap"))?;
        provider::initialize(&b).map_err(anyhow::Error::msg)?;
        provider::entry().map_err(anyhow::Error::msg)?
    };
    #[cfg(not(target_os = "dross"))]
    let entry = unsafe { ash::Entry::load()? };
    unsafe { hang(entry) }
}

unsafe fn hang(entry: ash::Entry) -> Result<()> {
    unsafe {
        let app = vk::ApplicationInfo::default().application_name(c"GPU hang").api_version(vk::API_VERSION_1_1);
        let instance = entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None)?;
        let (pdev, family) = instance
            .enumerate_physical_devices()?
            .into_iter()
            .find_map(|pdev| {
                let families = instance.get_physical_device_queue_family_properties(pdev);
                families
                    .iter()
                    .position(|q| q.queue_count > 0 && q.queue_flags.contains(vk::QueueFlags::COMPUTE))
                    .map(|family| (pdev, family as u32))
            })
            .ok_or_else(|| anyhow!("no compute queue"))?;
        let props = instance.get_physical_device_properties(pdev);
        println!("gpuhang: device {}", CStr::from_ptr(props.device_name.as_ptr()).to_string_lossy());
        let priorities = [1.0];
        let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&priorities)];
        let device = instance.create_device(pdev, &vk::DeviceCreateInfo::default().queue_create_infos(&queues), None)?;
        let queue = device.get_device_queue(family, 0);
        let buffer = device.create_buffer(
            &vk::BufferCreateInfo::default().size(256).usage(vk::BufferUsageFlags::STORAGE_BUFFER),
            None,
        )?;
        let need = device.get_buffer_memory_requirements(buffer);
        let types = instance.get_physical_device_memory_properties(pdev);
        let kind = (0..types.memory_type_count)
            .find(|&i| {
                need.memory_type_bits & (1 << i) != 0
                    && types.memory_types[i as usize].property_flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE)
            })
            .ok_or_else(|| anyhow!("no host-visible memory"))?;
        let memory = device.allocate_memory(
            &vk::MemoryAllocateInfo::default().allocation_size(need.size).memory_type_index(kind),
            None,
        )?;
        device.bind_buffer_memory(buffer, memory, 0)?;
        let words = device.map_memory(memory, 0, need.size, vk::MemoryMapFlags::empty())? as *mut u32;
        words.write_volatile(0);
        words.add(1).write_volatile(0);
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_count(1)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .stage_flags(vk::ShaderStageFlags::COMPUTE)];
        let set_layout =
            device.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)?;
        let sizes = [vk::DescriptorPoolSize::default().ty(vk::DescriptorType::STORAGE_BUFFER).descriptor_count(1)];
        let pool =
            device.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes), None)?;
        let layouts = [set_layout];
        let set = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts),
        )?[0];
        let info = [vk::DescriptorBufferInfo::default().buffer(buffer).range(256)];
        device.update_descriptor_sets(
            &[vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&info)],
            &[],
        );
        let layout = device.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts), None)?;
        let code = ash::util::read_spv(&mut std::io::Cursor::new(CODE))?;
        let shader = device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?;
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(shader)
            .name(c"main");
        let pipeline = device
            .create_compute_pipelines(
                vk::PipelineCache::null(),
                &[vk::ComputePipelineCreateInfo::default().stage(stage).layout(layout)],
                None,
            )
            .map_err(|(_, e)| anyhow!("compute pipeline: {e:?}"))?[0];
        let commands = device.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family), None)?;
        let command = device.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default().command_pool(commands).command_buffer_count(1),
        )?[0];
        device.begin_command_buffer(command, &vk::CommandBufferBeginInfo::default())?;
        device.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, pipeline);
        device.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::COMPUTE, layout, 0, &[set], &[]);
        device.cmd_dispatch(command, 1, 1, 1);
        device.end_command_buffer(command)?;
        let fence = device.create_fence(&vk::FenceCreateInfo::default(), None)?;
        let started = Instant::now();
        device.queue_submit(queue, &[vk::SubmitInfo::default().command_buffers(&[command])], fence)?;
        println!("gpuhang: submitted a dispatch that never finishes");
        while started.elapsed() < WAIT {
            match device.wait_for_fences(&[fence], true, 2_000_000_000) {
                Err(vk::Result::TIMEOUT) => {
                    println!("gpuhang: still waiting after {} s", started.elapsed().as_secs())
                }
                Ok(()) => {
                    println!("gpuhang: the dispatch finished after {} ms, which it never should", started.elapsed().as_millis());
                    return Ok(());
                }
                Err(error) => {
                    println!("gpuhang: the GPU was lost after {} ms ({error:?})", started.elapsed().as_millis());
                    return Ok(());
                }
            }
        }
        println!("gpuhang: still waiting after {} s; giving up", WAIT.as_secs());
        Ok(())
    }
}
