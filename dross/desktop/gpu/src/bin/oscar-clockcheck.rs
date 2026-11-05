//! Same-wave shader cycles versus fixed RTC, without SMU or policy writes.
//! AMD RDNA2 ISA70648 Table 16/section 7.2.3; ACO shader_clock lowering.
//! Evidence/provenance: results/deck-20261104/gpu-clockcheck-1/.
use anyhow::{Result, anyhow, bail, ensure};
use ash::vk;
use std::{
    ffi::CStr,
    time::{Duration, Instant},
};

const CODE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/clockcheck.comp.spv"));
const WORDS: usize = 64;
const GUARD: u32 = 0xa55a_c33c;
const CYCLE_LIMIT: u32 = 1 << 20;
const WAIT_NS: u64 = 500_000_000;
const MAX_RTC_TICKS: u64 = 9_000; // <95us for the admitted >=95MHz RTC.

fn checksum(seed: u32) -> u32 {
    (0..1024).fold(seed, |v, i| {
        (v ^ i).wrapping_mul(1664525).wrapping_add(1013904223)
    })
}
#[derive(Clone, Copy, Debug)]
struct Sample {
    cycles0: u32,
    cycles1: u32,
    rtc0: u64,
    rtc1: u64,
}
fn decode(words: &[u32; WORDS], seed: u32) -> Result<Sample> {
    ensure!(
        words[0] == 0xc10c_c10c
            && words[1] == seed
            && words[2] == checksum(seed)
            && words[3] == 1024,
        "shader result differs"
    );
    ensure!(
        words[12..].iter().all(|&v| v == GUARD),
        "shader wrote outside result"
    );
    ensure!(
        words[5] == 0 && words[7] == 0 && words[4] < CYCLE_LIMIT && words[6] < CYCLE_LIMIT,
        "subgroup counter is not the documented 20-bit value"
    );
    Ok(Sample {
        cycles0: words[4],
        cycles1: words[6],
        rtc0: words[8] as u64 | (words[9] as u64) << 32,
        rtc1: words[10] as u64 | (words[11] as u64) << 32,
    })
}
fn deltas(s: Sample) -> Result<(u32, u64)> {
    ensure!(
        s.cycles1 > s.cycles0,
        "20-bit counter wrapped or did not advance"
    );
    let rtc = s
        .rtc1
        .checked_sub(s.rtc0)
        .filter(|&v| v > 0 && v < MAX_RTC_TICKS)
        .ok_or_else(|| anyhow!("RTC interval is zero, backward or exceeds the <100us bound"))?;
    let cycles = s.cycles1 - s.cycles0;
    // The strict RTC bound is below one 20-bit period even at a conservative
    // 10GHz ceiling, far above this part's validated 1.6GHz maximum policy.
    // Visible wrap is rejected rather than reconstructed. The measurement
    // remains a shader-cycle rate, not a PLL or SMU target observation.
    ensure!(
        cycles as u64 <= rtc * 100,
        "cycle rate exceeds diagnostic ceiling"
    );
    Ok((cycles, rtc))
}
#[derive(Clone, Copy)]
struct Timed {
    sample: Sample,
    before: u64,
    after: u64,
}
fn calibration(a: Timed, b: Timed) -> Result<(f64, f64)> {
    let ticks = b
        .sample
        .rtc1
        .checked_sub(a.sample.rtc1)
        .filter(|&v| v != 0)
        .ok_or_else(|| anyhow!("RTC did not advance between completed submissions"))?;
    let min_ns = b
        .before
        .checked_sub(a.after)
        .filter(|&v| v >= 190_000_000)
        .ok_or_else(|| anyhow!("RTC calibration envelopes overlap"))?;
    let max_ns = b
        .after
        .checked_sub(a.before)
        .ok_or_else(|| anyhow!("host clock reversed"))?;
    ensure!(max_ns >= min_ns, "invalid host interval");
    let low = ticks as f64 * 1e9 / max_ns as f64;
    let high = ticks as f64 * 1e9 / min_ns as f64;
    ensure!(
        low >= 95e6 && high <= 105e6 && high / low < 1.02,
        "RTC calibration is not a tight interval around 100MHz: {low}..{high}Hz"
    );
    Ok((low, high))
}

struct Gpu {
    _entry: ash::Entry,
    instance: ash::Instance,
    device: ash::Device,
    queue: vk::Queue,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    mapped: *mut u32,
    descriptor_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    descriptor: vk::DescriptorSet,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    shader: vk::ShaderModule,
    pool: vk::CommandPool,
    command: vk::CommandBuffer,
    fence: vk::Fence,
}
impl Gpu {
    unsafe fn new(bus: u32) -> Result<Self> {
        unsafe {
            let entry = ash::Entry::load()?;
            let app = vk::ApplicationInfo::default()
                .application_name(c"Shader clock check")
                .api_version(vk::API_VERSION_1_1);
            let instance = entry.create_instance(
                &vk::InstanceCreateInfo::default().application_info(&app),
                None,
            )?;
            let mut selected = None;
            for pdev in instance.enumerate_physical_devices()? {
                let mut pci = vk::PhysicalDevicePCIBusInfoPropertiesEXT::default();
                let mut driver = vk::PhysicalDeviceDriverProperties::default();
                let mut props = vk::PhysicalDeviceProperties2::default()
                    .push_next(&mut pci)
                    .push_next(&mut driver);
                instance.get_physical_device_properties2(pdev, &mut props);
                let props = props.properties;
                if props.vendor_id != 0x1002 || props.device_id != 0x163f || pci.pci_bus != bus {
                    continue;
                }
                ensure!(
                    driver.driver_id == vk::DriverId::MESA_RADV,
                    "this fixture requires the reviewed RADV clock lowering"
                );
                let extensions = instance.enumerate_device_extension_properties(pdev)?;
                ensure!(
                    extensions
                        .iter()
                        .any(|e| CStr::from_ptr(e.extension_name.as_ptr())
                            == ash::khr::shader_clock::NAME),
                    "VK_KHR_shader_clock unavailable"
                );
                let mut clocks = vk::PhysicalDeviceShaderClockFeaturesKHR::default();
                instance.get_physical_device_features2(
                    pdev,
                    &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut clocks),
                );
                ensure!(
                    clocks.shader_subgroup_clock != 0 && clocks.shader_device_clock != 0,
                    "subgroup and device clocks are both required"
                );
                let families = instance.get_physical_device_queue_family_properties(pdev);
                if let Some(qfi) = families.iter().position(|q| {
                    q.queue_count > 0 && q.queue_flags.contains(vk::QueueFlags::COMPUTE)
                }) {
                    println!(
                        "clockcheck device: {}",
                        CStr::from_ptr(props.device_name.as_ptr()).to_string_lossy()
                    );
                    selected = Some((pdev, qfi as u32));
                    break;
                }
            }
            let (pdev, qfi) =
                selected.ok_or_else(|| anyhow!("no matching Van Gogh compute queue"))?;
            let priorities = [1.0];
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(qfi)
                .queue_priorities(&priorities)];
            let extensions = [ash::khr::shader_clock::NAME.as_ptr()];
            let mut clocks = vk::PhysicalDeviceShaderClockFeaturesKHR::default()
                .shader_subgroup_clock(true)
                .shader_device_clock(true);
            let device = instance.create_device(
                pdev,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queues)
                    .enabled_extension_names(&extensions)
                    .push_next(&mut clocks),
                None,
            )?;
            let queue = device.get_device_queue(qfi, 0);
            let buffer = device.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size((WORDS * 4) as u64)
                    .usage(vk::BufferUsageFlags::STORAGE_BUFFER)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE),
                None,
            )?;
            let req = device.get_buffer_memory_requirements(buffer);
            let mem = instance.get_physical_device_memory_properties(pdev);
            let ty = (0..mem.memory_type_count)
                .find(|&i| {
                    req.memory_type_bits & (1 << i) != 0
                        && mem.memory_types[i as usize].property_flags.contains(
                            vk::MemoryPropertyFlags::HOST_VISIBLE
                                | vk::MemoryPropertyFlags::HOST_COHERENT,
                        )
                })
                .ok_or_else(|| anyhow!("coherent host-visible storage unavailable"))?;
            let memory = device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(ty),
                None,
            )?;
            device.bind_buffer_memory(buffer, memory, 0)?;
            let mapped =
                device.map_memory(memory, 0, req.size, vk::MemoryMapFlags::empty())? as *mut u32;
            let bindings = [vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_count(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)];
            let descriptor_layout = device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?;
            let sizes = [vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)];
            let descriptor_pool = device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )?;
            let layouts = [descriptor_layout];
            let descriptor = device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(descriptor_pool)
                    .set_layouts(&layouts),
            )?[0];
            let buffers = [vk::DescriptorBufferInfo::default()
                .buffer(buffer)
                .range((WORDS * 4) as u64)];
            device.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(descriptor)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&buffers)],
                &[],
            );
            let push = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
                .size(4)];
            let layout = device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&layouts)
                    .push_constant_ranges(&push),
                None,
            )?;
            let words = ash::util::read_spv(&mut std::io::Cursor::new(CODE))?;
            let shader = device
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)?;
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(shader)
                .name(c"main");
            let pipeline = device
                .create_compute_pipelines(
                    vk::PipelineCache::null(),
                    &[vk::ComputePipelineCreateInfo::default()
                        .stage(stage)
                        .layout(layout)],
                    None,
                )
                .map_err(|(_, e)| anyhow!("compute pipeline: {e:?}"))?[0];
            let pool = device.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(qfi),
                None,
            )?;
            let command = device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )?[0];
            let fence = device.create_fence(&vk::FenceCreateInfo::default(), None)?;
            Ok(Self {
                _entry: entry,
                instance,
                device,
                queue,
                buffer,
                memory,
                mapped,
                descriptor_layout,
                descriptor_pool,
                descriptor,
                layout,
                pipeline,
                shader,
                pool,
                command,
                fence,
            })
        }
    }
    unsafe fn sample(&self, seed: u32, epoch: Instant) -> Result<Timed> {
        unsafe {
            std::slice::from_raw_parts_mut(self.mapped, WORDS).fill(GUARD);
            self.device
                .reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty())?;
            self.device.reset_fences(&[self.fence])?;
            self.device.begin_command_buffer(
                self.command,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            self.device.cmd_bind_pipeline(
                self.command,
                vk::PipelineBindPoint::COMPUTE,
                self.pipeline,
            );
            self.device.cmd_bind_descriptor_sets(
                self.command,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                0,
                &[self.descriptor],
                &[],
            );
            self.device.cmd_push_constants(
                self.command,
                self.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &seed.to_le_bytes(),
            );
            self.device.cmd_dispatch(self.command, 1, 1, 1);
            let barrier = [vk::BufferMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::HOST_READ)
                .buffer(self.buffer)
                .offset(0)
                .size(vk::WHOLE_SIZE)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)];
            self.device.cmd_pipeline_barrier(
                self.command,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &[],
                &barrier,
                &[],
            );
            self.device.end_command_buffer(self.command)?;
            let commands = [self.command];
            let before = u64::try_from(epoch.elapsed().as_nanos())?;
            self.device.queue_submit(
                self.queue,
                &[vk::SubmitInfo::default().command_buffers(&commands)],
                self.fence,
            )?;
            // On timeout/error no Vulkan objects are freed or reused. There is no
            // Drop implementation that could unmap uncertain GPU backing.
            self.device.wait_for_fences(&[self.fence], true, WAIT_NS)?;
            let after = u64::try_from(epoch.elapsed().as_nanos())?;
            let words: &[u32; WORDS] = &*(self.mapped as *const [u32; WORDS]);
            Ok(Timed {
                sample: decode(words, seed)?,
                before,
                after,
            })
        }
    }
    unsafe fn finish(self) {
        unsafe {
            // Only called after every submission's fence completed successfully.
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_shader_module(self.shader, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device
                .destroy_descriptor_pool(self.descriptor_pool, None);
            self.device
                .destroy_descriptor_set_layout(self.descriptor_layout, None);
            self.device.unmap_memory(self.memory);
            self.device.destroy_buffer(self.buffer, None);
            self.device.free_memory(self.memory, None);
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}
fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let bus = match args.next().as_deref() {
        None => 4,
        Some("--bus") => args
            .next()
            .ok_or_else(|| anyhow!("--bus requires a number"))?
            .parse()?,
        _ => bail!("usage: oscar-clockcheck [--bus NUMBER]"),
    };
    ensure!(
        args.next().is_none(),
        "usage: oscar-clockcheck [--bus NUMBER]"
    );
    let gpu = unsafe { Gpu::new(bus)? };
    let epoch = Instant::now();
    let a = unsafe { gpu.sample(1, epoch)? };
    std::thread::sleep(Duration::from_millis(200)); // no pending GPU work
    let b = unsafe { gpu.sample(2, epoch)? };
    let (rtc_low, rtc_high) = calibration(a, b)?;
    println!("clockcheck RTC calibrated Hz: {rtc_low:.0}..{rtc_high:.0}");
    let mut rates = Vec::new();
    let mut rejected = 0;
    for seed in 3..67 {
        ensure!(
            epoch.elapsed() < Duration::from_secs(5),
            "clock fixture exceeded 5s host deadline"
        );
        let s = unsafe { gpu.sample(seed, epoch)? }.sample;
        match deltas(s) {
            Ok((cycles, rtc)) => {
                let ratio = cycles as f64 / rtc as f64;
                println!(
                    "clockcheck sample: cycles={cycles} rtc_ticks={rtc} MHz={:.1}..{:.1}",
                    ratio * rtc_low / 1e6,
                    ratio * rtc_high / 1e6
                );
                rates.push(ratio);
            }
            Err(e) => {
                println!("clockcheck rejected sample: {e}");
                rejected += 1;
            }
        }
        if rates.len() == 32 {
            break;
        }
    }
    ensure!(rates.len() == 32, "insufficient unwrapped <100us samples");
    rates.sort_by(f64::total_cmp);
    println!(
        "ok: 32 exact shader checks; {rejected} rejected intervals; median shader-cycle rate MHz={:.1}..{:.1}",
        rates[16] * rtc_low / 1e6,
        rates[16] * rtc_high / 1e6
    );
    unsafe { gpu.finish() };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dependent_work_matches_independent_reference_vectors() {
        for (seed, expected) in [
            (1, 0x9f48_e001),
            (2, 0xa552_b802),
            (7, 0x2d37_7807),
            (66, 0xa4da_e842),
            (u32::MAX, 0x762a_77ff),
        ] {
            assert_eq!(checksum(seed), expected);
        }
    }
    fn valid(seed: u32) -> [u32; WORDS] {
        let mut w = [GUARD; WORDS];
        w[..12].copy_from_slice(&[
            0xc10c_c10c,
            seed,
            checksum(seed),
            1024,
            10,
            0,
            16010,
            0,
            100,
            0,
            1100,
            0,
        ]);
        w
    }
    #[test]
    fn exact_result_and_unwritten_guards_are_required() {
        let w = valid(7);
        let s = decode(&w, 7).unwrap();
        assert_eq!(deltas(s).unwrap(), (16000, 1000));
        for i in [0, 1, 2, 3, 5, 7, 12, 63] {
            let mut bad = w;
            bad[i] ^= 1;
            assert!(decode(&bad, 7).is_err());
        }
    }
    #[test]
    fn wrapping_and_long_or_backward_intervals_are_rejected() {
        for s in [
            Sample {
                cycles0: 1_048_500,
                cycles1: 200,
                rtc0: 1,
                rtc1: 101,
            },
            Sample {
                cycles0: 10,
                cycles1: 10,
                rtc0: 1,
                rtc1: 101,
            },
            Sample {
                cycles0: 10,
                cycles1: 20,
                rtc0: 101,
                rtc1: 1,
            },
            Sample {
                cycles0: 10,
                cycles1: 20,
                rtc0: 1,
                rtc1: 9_001,
            },
        ] {
            assert!(deltas(s).is_err());
        }
    }
    #[test]
    fn calibration_uses_envelopes_and_rejects_uncertain_host_delays() {
        let s = decode(&valid(1), 1).unwrap();
        let a = Timed {
            sample: s,
            before: 0,
            after: 100_000,
        };
        let mut b = Timed {
            sample: Sample {
                rtc1: s.rtc1 + 20_000_000,
                ..s
            },
            before: 200_000_000,
            after: 200_100_000,
        };
        let (lo, hi) = calibration(a, b).unwrap();
        assert!(lo < 100e6 && hi > 100e6);
        b.after += 5_000_000;
        assert!(calibration(a, b).is_err());
    }
}
