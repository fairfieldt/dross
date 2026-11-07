//! Fixed-work slope of same-wave shader cycles versus RTC; diagnostic only.
//! AMD RDNA2 ISA70648 Table 16/section 7.2.3; ACO shader_clock lowering.
//! Evidence/provenance: results/deck-20261104/gpu-clockslope-3/.
use anyhow::{Result, anyhow, bail, ensure};
use ash::vk;
use std::{
    ffi::CStr,
    time::{Duration, Instant},
};

const ITERATIONS: [u32; 4] = [256, 512, 768, 1024];
const CODE: [&[u8]; 4] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/clockslope-256.comp.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/clockslope-512.comp.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/clockslope-768.comp.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/clockslope-1024.comp.spv")),
];
const WORDS: usize = 64;
const GUARD: u32 = 0xa55a_c33c;
const CYCLE_LIMIT: u32 = 1 << 20;
const WAIT_NS: u64 = 500_000_000;
const MAX_RTC_TICKS: u64 = 9_000; // <95us for the admitted >=95MHz RTC.

fn checksum(seed: u32, iterations: u32) -> u32 {
    (0..iterations).fold(seed, |v, i| {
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
fn decode(words: &[u32; WORDS], seed: u32, iterations: u32) -> Result<Sample> {
    ensure!(
        words[0] == 0xc10c_c10c
            && words[1] == seed
            && words[2] == checksum(seed, iterations)
            && words[3] == iterations,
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
    pipelines: [vk::Pipeline; 4],
    shaders: [vk::ShaderModule; 4],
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
                        "clockslope device: {}",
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
            let mut shaders = [vk::ShaderModule::null(); 4];
            let mut pipelines = [vk::Pipeline::null(); 4];
            for slot in 0..4 {
                let words = ash::util::read_spv(&mut std::io::Cursor::new(CODE[slot]))?;
                shaders[slot] = device.create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(&words),
                    None,
                )?;
                let stage = vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::COMPUTE)
                    .module(shaders[slot])
                    .name(c"main");
                pipelines[slot] = device
                    .create_compute_pipelines(
                        vk::PipelineCache::null(),
                        &[vk::ComputePipelineCreateInfo::default()
                            .stage(stage)
                            .layout(layout)],
                        None,
                    )
                    .map_err(|(_, e)| anyhow!("compute pipeline: {e:?}"))?[0];
            }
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
                pipelines,
                shaders,
                pool,
                command,
                fence,
            })
        }
    }
    unsafe fn sample(&self, slot: usize, seed: u32) -> Result<Timed> {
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
                self.pipelines[slot],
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
            let before = monotonic_ns()?;
            self.device.queue_submit(
                self.queue,
                &[vk::SubmitInfo::default().command_buffers(&commands)],
                self.fence,
            )?;
            // On timeout/error no Vulkan objects are freed or reused. There is no
            // Drop implementation that could unmap uncertain GPU backing.
            self.device.wait_for_fences(&[self.fence], true, WAIT_NS)?;
            let after = monotonic_ns()?;
            let words: &[u32; WORDS] = &*(self.mapped as *const [u32; WORDS]);
            Ok(Timed {
                sample: decode(words, seed, ITERATIONS[slot])?,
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
            for pipeline in self.pipelines {
                self.device.destroy_pipeline(pipeline, None);
            }
            for shader in self.shaders {
                self.device.destroy_shader_module(shader, None);
            }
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
// Linux native timestamps match drminfo and kernel monotonic logs. Darwin is
// only used for CPU tests/builds; no Vulkan or hardware work runs there.
#[repr(C)]
struct Timespec {
    sec: std::os::raw::c_long,
    nsec: std::os::raw::c_long,
}
unsafe extern "C" {
    fn clock_gettime(id: std::os::raw::c_int, ts: *mut Timespec) -> std::os::raw::c_int;
}
fn monotonic_ns() -> Result<u64> {
    #[cfg(target_os = "macos")]
    const CLOCK_MONOTONIC: i32 = 6;
    #[cfg(not(target_os = "macos"))]
    const CLOCK_MONOTONIC: i32 = 1;
    let mut ts = Timespec { sec: 0, nsec: 0 };
    ensure!(
        unsafe { clock_gettime(CLOCK_MONOTONIC, &mut ts) } == 0,
        "monotonic clock unavailable"
    );
    ensure!(
        ts.sec >= 0 && (0..1_000_000_000).contains(&ts.nsec),
        "invalid monotonic timestamp"
    );
    (ts.sec as u64)
        .checked_mul(1_000_000_000)
        .and_then(|v| v.checked_add(ts.nsec as u64))
        .ok_or_else(|| anyhow!("monotonic timestamp overflow"))
}

#[derive(Clone, Copy, Debug)]
struct Observation {
    block: usize,
    slot: usize,
    cycles: f64,
    ticks: f64,
}
#[derive(Clone, Copy, Debug)]
struct Line {
    slope: f64,
    intercept: f64,
    max_residual: f64,
}
fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    (v[(v.len() - 1) / 2] + v[v.len() / 2]) / 2.0
}
fn fit(points: &[(f64, f64)]) -> Result<Line> {
    ensure!(
        points.len() == 4 && points.iter().all(|(x, y)| x.is_finite() && y.is_finite()),
        "invalid fit data"
    );
    let mean_x = points.iter().map(|p| p.0).sum::<f64>() / 4.0;
    let mean_y = points.iter().map(|p| p.1).sum::<f64>() / 4.0;
    let xx = points.iter().map(|p| (p.0 - mean_x).powi(2)).sum::<f64>();
    ensure!(xx > 0.0, "fit has no cycle span");
    let slope = points
        .iter()
        .map(|p| (p.0 - mean_x) * (p.1 - mean_y))
        .sum::<f64>()
        / xx;
    let intercept = mean_y - slope * mean_x;
    let max_residual = points
        .iter()
        .map(|p| (p.1 - slope * p.0 - intercept).abs())
        .fold(0.0, f64::max);
    ensure!(
        slope.is_finite() && slope > 0.0 && intercept.is_finite(),
        "fit has non-positive or invalid slope"
    );
    Ok(Line {
        slope,
        intercept,
        max_residual,
    })
}
fn analyze(samples: &[Observation]) -> Result<(Line, Vec<(f64, f64)>)> {
    ensure!(
        samples.len() == 32
            && samples.iter().all(|s| s.block < 4
                && s.slot < 4
                && s.cycles.is_finite()
                && s.ticks.is_finite()
                && s.cycles > 0.0
                && s.ticks > 0.0),
        "incomplete slope sample set"
    );
    let mut points = Vec::new();
    for (slot, iterations) in ITERATIONS.iter().enumerate() {
        let rows: Vec<_> = samples.iter().filter(|s| s.slot == slot).collect();
        ensure!(rows.len() == 8, "fixed-work count has incomplete samples");
        let x = median(rows.iter().map(|s| s.cycles).collect());
        let y = median(rows.iter().map(|s| s.ticks).collect());
        let x_span = rows
            .iter()
            .map(|s| s.cycles)
            .fold(f64::NEG_INFINITY, f64::max)
            - rows.iter().map(|s| s.cycles).fold(f64::INFINITY, f64::min);
        let y_span = rows
            .iter()
            .map(|s| s.ticks)
            .fold(f64::NEG_INFINITY, f64::max)
            - rows.iter().map(|s| s.ticks).fold(f64::INFINITY, f64::min);
        ensure!(
            x_span <= (x * 0.01).max(16.0) && y_span <= (y * 0.05).max(8.0),
            "unstable fixed-work samples at {iterations} iterations: cycle_span={x_span}, RTC_span={y_span}",
        );
        points.push((x, y));
    }
    ensure!(
        points
            .windows(2)
            .all(|w| w[1].0 > w[0].0 && w[1].1 > w[0].1),
        "fixed-work medians do not increase"
    );
    let line = fit(&points)?;
    let residual_bound = ((points[3].1 - points[0].1) * 0.02).max(8.0);
    ensure!(
        line.max_residual <= residual_bound,
        "non-linear RTC/cycle relation: residual={} bound={residual_bound}",
        line.max_residual
    );
    ensure!(
        line.intercept >= -residual_bound,
        "materially negative edge intercept: {} ticks",
        line.intercept
    );
    for block in 0..4 {
        let mut local = Vec::new();
        for slot in 0..4 {
            let rows: Vec<_> = samples
                .iter()
                .filter(|s| s.block == block && s.slot == slot)
                .collect();
            ensure!(rows.len() == 2, "unbalanced palindromic sample block");
            local.push((
                median(rows.iter().map(|s| s.cycles).collect()),
                median(rows.iter().map(|s| s.ticks).collect()),
            ));
        }
        let block_line = fit(&local)?;
        ensure!(
            (block_line.slope / line.slope - 1.0).abs() <= 0.05,
            "slope drift in block {block}: {} versus {} ticks/cycle",
            block_line.slope,
            line.slope
        );
    }
    Ok((line, points))
}
fn intercept_ns_interval(ticks: f64, rtc_low: f64, rtc_high: f64) -> (f64, f64) {
    let a = ticks * 1e9 / rtc_high;
    let b = ticks * 1e9 / rtc_low;
    (a.min(b), a.max(b))
}
fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let bus = match args.next().as_deref() {
        None => 4,
        Some("--bus") => args
            .next()
            .ok_or_else(|| anyhow!("--bus requires a number"))?
            .parse()?,
        _ => bail!("usage: oscar-clockslope [--bus NUMBER]"),
    };
    ensure!(
        args.next().is_none(),
        "usage: oscar-clockslope [--bus NUMBER]"
    );
    let gpu = unsafe { Gpu::new(bus)? };
    let epoch = Instant::now();
    let a = unsafe { gpu.sample(0, 1)? };
    std::thread::sleep(Duration::from_millis(200)); // no pending GPU work
    let b = unsafe { gpu.sample(0, 2)? };
    let (rtc_low, rtc_high) = calibration(a, b)?;
    println!("clockslope RTC calibrated Hz: {rtc_low:.0}..{rtc_high:.0}");
    let mut observations = Vec::new();
    let mut rejected = 0;
    let mut seed = 3;
    // Balanced short/long ordering limits a monotonic ramp's correlation with
    // work size. The fit still rejects nonstationary data instead of correcting it.
    for block in 0..4 {
        for slot in [0, 1, 2, 3, 3, 2, 1, 0] {
            let mut accepted = None;
            for _ in 0..2 {
                ensure!(
                    epoch.elapsed() < Duration::from_secs(5),
                    "slope fixture exceeded 5s host deadline"
                );
                let timed = unsafe { gpu.sample(slot, seed)? };
                seed += 1;
                match deltas(timed.sample) {
                    Ok((cycles, ticks)) => {
                        println!(
                            "clockslope sample: block={block} iterations={} cycles={cycles} rtc_ticks={ticks} host_before_ns={} host_after_ns={}",
                            ITERATIONS[slot], timed.before, timed.after
                        );
                        accepted = Some(Observation {
                            block,
                            slot,
                            cycles: cycles as f64,
                            ticks: ticks as f64,
                        });
                        break;
                    }
                    Err(e) => {
                        rejected += 1;
                        println!(
                            "clockslope rejected sample: block={block} iterations={} {e}",
                            ITERATIONS[slot]
                        );
                    }
                }
            }
            observations.push(
                accepted
                    .ok_or_else(|| anyhow!("fixed-work interval failed both bounded attempts"))?,
            );
        }
    }
    // All fences completed before CPU fitting or any successful cleanup.
    unsafe { gpu.finish() };
    let (line, points) = analyze(&observations)?;
    for (slot, (cycles, ticks)) in points.iter().enumerate() {
        println!(
            "clockslope median: iterations={} cycles={cycles:.1} rtc_ticks={ticks:.1}",
            ITERATIONS[slot]
        );
    }
    let rate_low = rtc_low / line.slope / 1e6;
    let rate_high = rtc_high / line.slope / 1e6;
    ensure!(
        rate_high <= 10_000.0,
        "slope rate exceeds diagnostic ceiling"
    );
    let (intercept_low_ns, intercept_high_ns) =
        intercept_ns_interval(line.intercept, rtc_low, rtc_high);
    println!(
        "ok: 32 exact shader checks; {rejected} rejected intervals; slope_ticks_per_cycle={:.8}; fitted_intercept_ticks={:.2}; fitted_intercept_ns={:.1}..{:.1}; max_residual_ticks={:.2}; slope_shader_cycle_rate_MHz_equivalent={rate_low:.1}..{rate_high:.1}",
        line.slope, line.intercept, intercept_low_ns, intercept_high_ns, line.max_residual
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn intercept_interval_is_ordered_for_both_signs() {
        assert_eq!(intercept_ns_interval(10.0, 100e6, 125e6), (80.0, 100.0));
        assert_eq!(intercept_ns_interval(-10.0, 100e6, 125e6), (-100.0, -80.0));
        assert_eq!(intercept_ns_interval(0.0, 100e6, 125e6), (0.0, 0.0));
    }
    #[test]
    fn every_work_size_matches_independent_reference_vectors() {
        for (seed, count, expected) in [
            (7, 768, 0xa120e807),
            (66, 768, 0x11c7ae42),
            (7, 256, 0xbd12d007),
            (66, 256, 0x9d290642),
            (7, 512, 0xca126007),
            (66, 512, 0x233c6042),
            (7, 1024, 0x2d377807),
            (66, 1024, 0xa4dae842),
        ] {
            assert_eq!(checksum(seed, count), expected);
        }
    }
    fn words(seed: u32, count: u32) -> [u32; WORDS] {
        let mut w = [GUARD; WORDS];
        w[..12].copy_from_slice(&[
            0xc10c_c10c,
            seed,
            checksum(seed, count),
            count,
            10,
            0,
            3079,
            0,
            100,
            0,
            350,
            0,
        ]);
        w
    }
    #[test]
    fn output_requires_count_checksum_guards_and_counter_shape() {
        let w = words(7, 256);
        assert_eq!(deltas(decode(&w, 7, 256).unwrap()).unwrap(), (3069, 250));
        assert!(decode(&w, 7, 512).is_err());
        for i in [0, 1, 2, 3, 5, 7, 12, 63] {
            let mut bad = w;
            bad[i] ^= 1;
            assert!(decode(&bad, 7, 256).is_err());
        }
        let mut bad = w;
        bad[4] = CYCLE_LIMIT;
        assert!(decode(&bad, 7, 256).is_err());
    }
    #[test]
    fn wrapped_long_backward_and_impossible_intervals_are_rejected() {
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
                rtc1: 9001,
            },
            Sample {
                cycles0: 10,
                cycles1: 10111,
                rtc0: 1,
                rtc1: 101,
            },
        ] {
            assert!(deltas(s).is_err());
        }
    }
    #[test]
    fn rtc_calibration_rejects_uncertain_host_delay() {
        let s = decode(&words(7, 256), 7, 256).unwrap();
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
    fn data(slope: f64, intercept: f64) -> Vec<Observation> {
        (0..4)
            .flat_map(|block| {
                [0, 1, 2, 3, 3, 2, 1, 0].map(move |slot| {
                    let cycles = (24 * ITERATIONS[slot] - 3) as f64;
                    Observation {
                        block,
                        slot,
                        cycles,
                        ticks: slope * cycles + intercept,
                    }
                })
            })
            .collect()
    }
    #[test]
    fn slope_separates_constant_edge_overhead_from_execution_rate() {
        let (a, _) = analyze(&data(0.064, 50.0)).unwrap();
        let (b, _) = analyze(&data(0.064, 400.0)).unwrap();
        let (c, _) = analyze(&data(0.096, 50.0)).unwrap();
        assert!((a.slope - 0.064).abs() < 1e-12 && (a.intercept - 50.0).abs() < 1e-9);
        assert!((b.slope - a.slope).abs() < 1e-12 && (b.intercept - 400.0).abs() < 1e-9);
        assert!((c.slope / a.slope - 1.5).abs() < 1e-12);
    }
    #[test]
    fn small_quantization_noise_remains_bounded() {
        let mut rows = data(0.064, 50.0);
        for (i, s) in rows.iter_mut().enumerate() {
            s.ticks += if i % 2 == 0 { 1.0 } else { -1.0 };
        }
        let (line, _) = analyze(&rows).unwrap();
        assert!(line.max_residual <= 1.0);
        assert!((line.slope - 0.064).abs() < 1e-12);
    }
    #[test]
    fn nonlinearity_drift_and_outliers_do_not_produce_a_frequency_result() {
        let mut nonlinear = data(0.064, 50.0);
        for s in &mut nonlinear {
            s.ticks += 0.000004 * s.cycles * s.cycles;
        }
        assert!(analyze(&nonlinear).is_err());
        let mut drift = data(0.064, 50.0);
        for s in &mut drift {
            s.ticks *= 1.0 + 0.04 * s.block as f64;
        }
        assert!(analyze(&drift).is_err());
        let mut outlier = data(0.064, 50.0);
        outlier[0].ticks += 100.0;
        assert!(analyze(&outlier).is_err());
    }
    #[test]
    fn incomplete_unbalanced_and_negative_edge_models_are_rejected() {
        let rows = data(0.064, 50.0);
        assert!(analyze(&rows[..31]).is_err());
        let mut unbalanced = rows.clone();
        unbalanced[0].block = 1;
        assert!(analyze(&unbalanced).is_err());
        assert!(analyze(&data(0.064, -100.0)).is_err());
        let mut nonfinite = rows;
        nonfinite[0].ticks = f64::NAN;
        assert!(analyze(&nonfinite).is_err());
    }
}
