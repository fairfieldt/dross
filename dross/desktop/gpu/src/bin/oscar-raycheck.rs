//! Traces three rays through a scene of two instances, on the device's own buffers. Each ray that reaches an instance
//! loads its node, which on RADV is at an address made by setting the top 16 bits. That stopped the Deck's GPU for good
//! while gpud offered only low addresses: results/deck-20261105-power/quake-i.
use anyhow::{Context, Result, anyhow, bail, ensure};
use ash::{khr, vk};
use std::ffi::{CStr, c_char};
use std::path::PathBuf;

const CODE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/raycheck.comp.spv"));
/// Long enough for lavapipe to compile the shaders that build a structure, and for gpud to report a stalled ring.
const WAIT_NS: u64 = 10_000_000_000;
const USAGE: &str = "usage: oscar-raycheck [--bus NUMBER] [--library PATH]";
/// The first address of the high range. RADV's traversal only works on buffers from there up.
const HIGH_RANGE: u64 = 0xffff_8000_0000_0000;

struct Gpu {
    instance: ash::Instance,
    device: ash::Device,
    pdev: vk::PhysicalDevice,
}

struct Buffer {
    buffer: vk::Buffer,
    address: u64,
    cpu: *mut u8,
}

impl Gpu {
    fn buffer(&self, size: u64, usage: vk::BufferUsageFlags, wanted: vk::MemoryPropertyFlags) -> Result<Buffer> {
        let d = &self.device;
        // SAFETY: objects of this device, created and bound here and kept until the process exits.
        unsafe {
            let buffer = d.create_buffer(
                &vk::BufferCreateInfo::default().size(size).usage(usage | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS),
                None,
            )?;
            let needs = d.get_buffer_memory_requirements(buffer);
            let types = self.instance.get_physical_device_memory_properties(self.pdev);
            let index = (0..types.memory_type_count)
                .find(|&i| {
                    needs.memory_type_bits & (1 << i) != 0
                        && types.memory_types[i as usize].property_flags.contains(wanted)
                })
                .ok_or_else(|| anyhow!("no memory type with {wanted:?}"))?;
            let mut flags = vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
            let memory = d.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(needs.size)
                    .memory_type_index(index)
                    .push_next(&mut flags),
                None,
            )?;
            d.bind_buffer_memory(buffer, memory, 0)?;
            let cpu = if wanted.contains(vk::MemoryPropertyFlags::HOST_VISIBLE) {
                d.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())?.cast()
            } else {
                std::ptr::null_mut()
            };
            let address = d.get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(buffer));
            Ok(Buffer { buffer, address, cpu })
        }
    }

    /// Records `record` and runs it, waiting a bounded time.
    fn run(&self, pool: vk::CommandPool, queue: vk::Queue, record: impl FnOnce(vk::CommandBuffer)) -> Result<()> {
        let d = &self.device;
        // SAFETY: objects of this device; the fence shows the command buffer has finished before this returns.
        unsafe {
            let cb = d.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1),
            )?[0];
            d.begin_command_buffer(
                cb,
                &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            record(cb);
            d.end_command_buffer(cb)?;
            let fence = d.create_fence(&vk::FenceCreateInfo::default(), None)?;
            let buffers = [cb];
            d.queue_submit(queue, &[vk::SubmitInfo::default().command_buffers(&buffers)], fence)?;
            d.wait_for_fences(&[fence], true, WAIT_NS).context("the GPU didn't finish")?;
            Ok(())
        }
    }

    fn pick(instance: &ash::Instance, bus: Option<u32>) -> Result<(vk::PhysicalDevice, u32)> {
        // SAFETY: queries on this instance.
        unsafe {
            for pdev in instance.enumerate_physical_devices()? {
                if let Some(bus) = bus {
                    let mut pci = vk::PhysicalDevicePCIBusInfoPropertiesEXT::default();
                    instance.get_physical_device_properties2(
                        pdev,
                        &mut vk::PhysicalDeviceProperties2::default().push_next(&mut pci),
                    );
                    if pci.pci_bus != bus {
                        continue;
                    }
                }
                let families = instance.get_physical_device_queue_family_properties(pdev);
                if let Some(family) = families.iter().position(|q| q.queue_flags.contains(vk::QueueFlags::COMPUTE)) {
                    return Ok((pdev, family as u32));
                }
            }
        }
        bail!("no matching Vulkan compute queue")
    }
}

fn barrier(d: &ash::Device, cb: vk::CommandBuffer, from: vk::PipelineStageFlags, to: vk::PipelineStageFlags, src: vk::AccessFlags, dst: vk::AccessFlags) {
    let memory = [vk::MemoryBarrier::default().src_access_mask(src).dst_access_mask(dst)];
    // SAFETY: cb is recording.
    unsafe { d.cmd_pipeline_barrier(cb, from, to, vk::DependencyFlags::empty(), &memory, &[], &[]) };
}

fn main() -> Result<()> {
    let mut bus = None;
    let mut library = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bus" => bus = Some(args.next().ok_or_else(|| anyhow!(USAGE))?.parse()?),
            "--library" => library = Some(PathBuf::from(args.next().ok_or_else(|| anyhow!(USAGE))?)),
            _ => bail!(USAGE),
        }
    }
    // SAFETY: ash keeps the library for the instance's lifetime; the process keeps every object until it exits.
    unsafe {
        let entry = match &library {
            Some(path) => ash::Entry::load_from(path)?,
            None => ash::Entry::load()?,
        };
        let app = vk::ApplicationInfo::default().application_name(c"Oscar raycheck").api_version(vk::API_VERSION_1_2);
        let instance = entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None)?;
        let (pdev, family) = Gpu::pick(&instance, bus)?;

        let wanted: [&CStr; 3] = [khr::acceleration_structure::NAME, khr::deferred_host_operations::NAME, khr::ray_query::NAME];
        let present = instance.enumerate_device_extension_properties(pdev)?;
        for name in wanted {
            ensure!(
                present.iter().any(|e| CStr::from_ptr(e.extension_name.as_ptr()) == name),
                "the device doesn't offer {}",
                name.to_string_lossy()
            );
        }
        let names: Vec<*const c_char> = wanted.iter().map(|n| n.as_ptr()).collect();
        let mut addresses = vk::PhysicalDeviceVulkan12Features::default().buffer_device_address(true);
        let mut structures = vk::PhysicalDeviceAccelerationStructureFeaturesKHR::default().acceleration_structure(true);
        let mut queries = vk::PhysicalDeviceRayQueryFeaturesKHR::default().ray_query(true);
        let priority = [1.0];
        let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&priority)];
        let device = instance.create_device(
            pdev,
            &vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .enabled_extension_names(&names)
                .push_next(&mut addresses)
                .push_next(&mut structures)
                .push_next(&mut queries),
            None,
        )?;
        let queue = device.get_device_queue(family, 0);
        let structure_device = khr::acceleration_structure::Device::new(&instance, &device);

        let mut limits = vk::PhysicalDeviceAccelerationStructurePropertiesKHR::default();
        let mut driver = vk::PhysicalDeviceDriverProperties::default();
        instance.get_physical_device_properties2(
            pdev,
            &mut vk::PhysicalDeviceProperties2::default().push_next(&mut limits).push_next(&mut driver),
        );
        let scratch_align = limits.min_acceleration_structure_scratch_offset_alignment as u64;

        let gpu = Gpu { instance, device, pdev };
        let d = &gpu.device;
        let host = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let local = vk::MemoryPropertyFlags::DEVICE_LOCAL;
        let input = vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR;

        let vertices = gpu.buffer(36, input, host)?;
        let triangle: [f32; 9] = [-1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 0.0, 1.0, 1.0];
        std::ptr::copy_nonoverlapping(triangle.as_ptr(), vertices.cpu.cast(), triangle.len());

        // The structure behind a build: its storage, where a scratch buffer goes, and its handle.
        let build = |geometry: vk::AccelerationStructureGeometryKHR, kind, count: u32| -> Result<_> {
            let geometries = [geometry];
            let info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
                .ty(kind)
                .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
                .geometries(&geometries);
            let mut sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
            structure_device.get_acceleration_structure_build_sizes(
                vk::AccelerationStructureBuildTypeKHR::DEVICE,
                &info,
                &[count],
                &mut sizes,
            );
            let storage = gpu.buffer(sizes.acceleration_structure_size, vk::BufferUsageFlags::ACCELERATION_STRUCTURE_STORAGE_KHR, local)?;
            let scratch = gpu.buffer(sizes.build_scratch_size + scratch_align, vk::BufferUsageFlags::STORAGE_BUFFER, local)?;
            let handle = structure_device.create_acceleration_structure(
                &vk::AccelerationStructureCreateInfoKHR::default()
                    .buffer(storage.buffer)
                    .size(sizes.acceleration_structure_size)
                    .ty(kind),
                None,
            )?;
            Ok((storage, (scratch.address + scratch_align - 1) & !(scratch_align - 1), handle))
        };

        let triangles = vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::TRIANGLES)
            .flags(vk::GeometryFlagsKHR::OPAQUE)
            .geometry(vk::AccelerationStructureGeometryDataKHR {
                triangles: vk::AccelerationStructureGeometryTrianglesDataKHR::default()
                    .vertex_format(vk::Format::R32G32B32_SFLOAT)
                    .vertex_data(vk::DeviceOrHostAddressConstKHR { device_address: vertices.address })
                    .vertex_stride(12)
                    .max_vertex(2)
                    .index_type(vk::IndexType::NONE_KHR),
            });
        let (storage, bottom_scratch, bottom) = build(triangles, vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL, 1)?;
        let bottom_address = structure_device.get_acceleration_structure_device_address(
            &vk::AccelerationStructureDeviceAddressInfoKHR::default().acceleration_structure(bottom),
        );

        // The two instances the rays are meant to find.
        let placed = |x: f32, id: u32| vk::AccelerationStructureInstanceKHR {
            transform: vk::TransformMatrixKHR { matrix: [1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0] },
            instance_custom_index_and_mask: vk::Packed24_8::new(id, 0xff),
            instance_shader_binding_table_record_offset_and_flags: vk::Packed24_8::new(0, 0),
            acceleration_structure_reference: vk::AccelerationStructureReferenceKHR { device_handle: bottom_address },
        };
        let scene = [placed(0.0, 7), placed(10.0, 9)];
        let instances = gpu.buffer(size_of_val(&scene) as u64, input, host)?;
        std::ptr::copy_nonoverlapping(scene.as_ptr(), instances.cpu.cast(), scene.len());
        let listed = vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::INSTANCES)
            .geometry(vk::AccelerationStructureGeometryDataKHR {
                instances: vk::AccelerationStructureGeometryInstancesDataKHR::default()
                    .data(vk::DeviceOrHostAddressConstKHR { device_address: instances.address }),
            });
        let (top_storage, top_scratch, top) = build(listed, vk::AccelerationStructureTypeKHR::TOP_LEVEL, scene.len() as u32)?;

        println!("raycheck driver: {}", CStr::from_ptr(driver.driver_name.as_ptr()).to_string_lossy());
        println!("raycheck addresses: {:#x}, {:#x}", storage.address, top_storage.address);
        if driver.driver_id == vk::DriverId::MESA_RADV {
            ensure!(storage.address >= HIGH_RANGE && top_storage.address >= HIGH_RANGE, "RADV's buffers aren't in the high range");
        }

        let pool = d.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family), None)?;
        gpu.run(pool, queue, |cb| {
            let bottom_geometry = [triangles];
            let bottom_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
                .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL)
                .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
                .dst_acceleration_structure(bottom)
                .geometries(&bottom_geometry)
                .scratch_data(vk::DeviceOrHostAddressKHR { device_address: bottom_scratch });
            let one = [vk::AccelerationStructureBuildRangeInfoKHR::default().primitive_count(1)];
            structure_device.cmd_build_acceleration_structures(cb, &[bottom_info], &[&one]);
            let stage = vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR;
            barrier(d, cb, stage, stage, vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR, vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR);
            let top_geometry = [listed];
            let top_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
                .ty(vk::AccelerationStructureTypeKHR::TOP_LEVEL)
                .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
                .dst_acceleration_structure(top)
                .geometries(&top_geometry)
                .scratch_data(vk::DeviceOrHostAddressKHR { device_address: top_scratch });
            let two = [vk::AccelerationStructureBuildRangeInfoKHR::default().primitive_count(scene.len() as u32)];
            structure_device.cmd_build_acceleration_structures(cb, &[top_info], &[&two]);
        })
        .context("building")?;
        println!("ok: raycheck built the structures");

        let results = gpu.buffer(24, vk::BufferUsageFlags::STORAGE_BUFFER, host)?;
        std::ptr::write_bytes(results.cpu, 0xee, 24);
        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
        ];
        let layout = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)?;
        let sizes = [
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR).descriptor_count(1),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::STORAGE_BUFFER).descriptor_count(1),
        ];
        let descriptors = d.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes), None)?;
        let layouts = [layout];
        let set = d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(descriptors).set_layouts(&layouts))?[0];
        let tops = [top];
        let mut scene_write = vk::WriteDescriptorSetAccelerationStructureKHR::default().acceleration_structures(&tops);
        let result_info = [vk::DescriptorBufferInfo::default().buffer(results.buffer).range(vk::WHOLE_SIZE)];
        d.update_descriptor_sets(
            &[
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
                    .descriptor_count(1)
                    .push_next(&mut scene_write),
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&result_info),
            ],
            &[],
        );
        let pipeline_layout = d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts), None)?;
        let words = ash::util::read_spv(&mut std::io::Cursor::new(CODE))?;
        let module = d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)?;
        let stage = vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(module).name(c"main");
        let pipeline = d
            .create_compute_pipelines(
                vk::PipelineCache::null(),
                &[vk::ComputePipelineCreateInfo::default().stage(stage).layout(pipeline_layout)],
                None,
            )
            .map_err(|(_, e)| e)?[0];

        gpu.run(pool, queue, |cb| {
            barrier(
                d,
                cb,
                vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR,
                vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR,
            );
            d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, pipeline);
            d.cmd_bind_descriptor_sets(cb, vk::PipelineBindPoint::COMPUTE, pipeline_layout, 0, &[set], &[]);
            d.cmd_dispatch(cb, 1, 1, 1);
            barrier(d, cb, vk::PipelineStageFlags::COMPUTE_SHADER, vk::PipelineStageFlags::HOST, vk::AccessFlags::SHADER_WRITE, vk::AccessFlags::HOST_READ);
        })
        .context("tracing")?;

        let found = std::slice::from_raw_parts(results.cpu.cast::<i32>(), 3);
        let distance = std::slice::from_raw_parts(results.cpu.cast::<f32>().add(3), 3);
        println!("raycheck rays: instances {found:?}, distances {distance:?}");
        ensure!(found == [7, 9, -1], "rays found the wrong instances");
        ensure!(distance[0] == 1.0 && distance[1] == 1.0 && distance[2] == -1.0, "rays hit at the wrong distance");
        println!("ok: ray queries found the right instances at {:#x}", top_storage.address);
    }
    Ok(())
}
