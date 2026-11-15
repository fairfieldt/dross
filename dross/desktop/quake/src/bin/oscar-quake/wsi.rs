//! The Vulkan surface and swapchain vkQuake asks for, without any window system in Mesa.
//!
//! The engine finds these through the `vkGetInstanceProcAddr` `SDL_Vulkan_GetVkGetInstanceProcAddr` gives it, and gets
//! Mesa for everything else. Its swapchain images are ordinary images on the GPU. Presenting one copies it into the
//! window's native Memory, imported as a Vulkan buffer, as `oscar-vkdraw` does. A thread of its own waits for the copy's
//! fence, gives the window server the frame and waits for it to be done with it; the engine waits for neither, so its
//! next frame overlaps both. A frame that comes while the last is still on its way is dropped, and waits are bounded,
//! so a stuck window server can't hold the GPU.
//!
//! If the GPU device is lost (its owner restarted), acquiring and presenting succeed without the GPU and frames are
//! dropped, as native.c makes the engine's own submits do, until the engine recreates the device: it destroys this
//! swapchain, with its thread and its imports of the window's surfaces, and makes a new one on the new device.
use crate::platform;
use ash::vk::{self, Handle as _};
use std::{
    ffi::{CStr, c_char, c_int, c_uint, c_void},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

/// How long the next frame waits for the last one's copy.
const COPY_LIMIT_NS: u64 = 500_000_000;
/// How long it waits for the window server to take the last one.
const SERVER_LIMIT: Duration = Duration::from_millis(100);
const FORMAT: vk::Format = vk::Format::B8G8R8A8_UNORM;
const IMAGES: u32 = 2;
/// The one surface, as a handle: the driver never sees it.
const SURFACE: u64 = 0x05ca_0001;
const SWAPCHAIN: u64 = 0x05ca_0002;

unsafe extern "system" {
    /// There's no loader: the granted driver module's, once dross-native-vulkan has loaded and admitted it.
    #[link_name = "dross_native_vkGetInstanceProcAddr"]
    fn vkGetInstanceProcAddr(instance: vk::Instance, name: *const c_char) -> vk::PFN_vkVoidFunction;
}
unsafe extern "C" {
    fn oscar_quake_queue() -> *mut c_void;
    fn oscar_quake_queue_family() -> c_uint;
    fn oscar_quake_lock_queue();
    fn oscar_quake_unlock_queue();
    /// native.c's: whether the device is lost, and marking it so.
    fn oscar_vulkan_device_lost() -> c_int;
    fn oscar_vulkan_note_lost(call: *const c_char, result: c_int);
}

fn device_lost() -> bool {
    // SAFETY: no arguments; native.c reads an atomic.
    unsafe { oscar_vulkan_device_lost() != 0 }
}

/// A submit of the swapchain's failed: the device is taken as lost, as native.c takes the engine's.
fn submit_failed(call: &CStr, result: vk::Result) {
    // SAFETY: a C string that outlives the call.
    unsafe { oscar_vulkan_note_lost(call.as_ptr(), result.as_raw()) };
}

static INSTANCE: Mutex<vk::Instance> = Mutex::new(vk::Instance::null());
static CHAIN: Mutex<Option<Chain>> = Mutex::new(None);

fn instance() -> vk::Instance {
    *INSTANCE.lock().unwrap()
}

/// Loads a function by its type.
macro_rules! load {
    ($loader:expr, $handle:expr, $name:literal, $type:ty) => {{
        // SAFETY: Vulkan names this function as this type.
        unsafe { std::mem::transmute::<vk::PFN_vkVoidFunction, Option<$type>>($loader($handle, $name.as_ptr())) }
    }};
}

fn device_loader(device: vk::Device, name: *const c_char) -> vk::PFN_vkVoidFunction {
    let real = load!(vkGetInstanceProcAddr, instance(), c"vkGetDeviceProcAddr", vk::PFN_vkGetDeviceProcAddr).unwrap();
    // SAFETY: a live device and a C string.
    unsafe { real(device, name) }
}

struct Chain {
    device: vk::Device,
    f: ash::DeviceFnV1_0,
    images: Vec<(vk::Image, vk::DeviceMemory)>,
    pool: vk::CommandPool,
    /// Copies each image to each slot's buffer: `copies[image][slot]`.
    copies: Vec<Vec<vk::CommandBuffer>>,
    /// Does nothing: for signalling and waiting on semaphores when there's nothing to do.
    nothing: vk::CommandBuffer,
    /// One for each of the window's surfaces that frames go to.
    slots: Vec<Slot>,
    /// The window server gives each surface back itself as it's done with it (`PresentSurface`, from a server that
    /// says `window-surfaces`), rather than at FrameDone.
    released: bool,
    presenter: Option<Presenter>,
    next: u32,
}
// SAFETY: Vulkan handles and function pointers, used under CHAIN's lock.
unsafe impl Send for Chain {}

impl Chain {
    fn new(device: vk::Device, info: &vk::SwapchainCreateInfoKHR) -> Result<Self, vk::Result> {
        let f = ash::DeviceFnV1_0::load(|name| {
            // SAFETY: the type comes from the name, as ash's loader expects.
            unsafe { std::mem::transmute(device_loader(device, name.as_ptr())) }
        });
        let mut chain = Self {
            device,
            f,
            images: Vec::new(),
            pool: vk::CommandPool::null(),
            copies: Vec::new(),
            nothing: vk::CommandBuffer::null(),
            slots: Vec::new(),
            released: false,
            presenter: None,
            next: 0,
        };
        match chain.build(info) {
            Ok(()) => {
                chain.presenter = Some(Presenter::start(&chain));
                Ok(chain)
            }
            Err(error) => {
                chain.destroy();
                Err(error)
            }
        }
    }

    fn memory_type(&self, bits: u32, wanted: vk::MemoryPropertyFlags) -> Result<u32, vk::Result> {
        let get = load!(
            vkGetInstanceProcAddr,
            instance(),
            c"vkGetPhysicalDeviceMemoryProperties",
            vk::PFN_vkGetPhysicalDeviceMemoryProperties
        )
        .ok_or(vk::Result::ERROR_INITIALIZATION_FAILED)?;
        let mut properties = vk::PhysicalDeviceMemoryProperties::default();
        // SAFETY: the device the swapchain is for; see PHYSICAL_DEVICE.
        unsafe { get(*PHYSICAL_DEVICE.lock().unwrap(), &mut properties) };
        (0..properties.memory_type_count)
            .find(|&i| bits & (1 << i) != 0 && properties.memory_types[i as usize].property_flags.contains(wanted))
            .ok_or(vk::Result::ERROR_FEATURE_NOT_PRESENT)
    }

    /// A buffer that is the window surface at `pointer` itself, imported. Honeykrisp takes only whole 16 KiB granules
    /// at a 16 KiB address (the window server sizes surfaces so); where this process's mapping isn't so placed, an
    /// alias that is is made, and returned so that it lives as long as the import.
    fn import(
        &self,
        host_properties: vk::PFN_vkGetMemoryHostPointerPropertiesEXT,
        pointer: *mut u8,
        bytes: u64,
    ) -> Result<(vk::Buffer, vk::DeviceMemory, Option<Alias>), vk::Result> {
        let device = self.device;
        // Which step refused, for the kernel log: the import has failed on hallow without saying where.
        let failed = |step: &str, error: vk::Result| {
            println!("oscar-quake: window Memory import: {step}: {error:?} (surface at {pointer:p}, {bytes} bytes)");
            error
        };
        let alias = if pointer as u64 % GRANULE == 0 { None } else { Some(Alias::new(pointer, bytes).map_err(|e| failed("aligned alias", e))?) };
        let at = alias.as_ref().map_or(pointer, |alias| alias.at as *mut u8);
        let (mut buffer, mut memory) = (vk::Buffer::null(), vk::DeviceMemory::null());
        // SAFETY: valid structures, on this chain's device.
        let made = unsafe {
            (|| {
                let mut external = vk::ExternalMemoryBufferCreateInfo::default()
                    .handle_types(vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT);
                let create = vk::BufferCreateInfo::default()
                    .size(bytes)
                    .usage(vk::BufferUsageFlags::TRANSFER_DST)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE)
                    .push_next(&mut external);
                (self.f.create_buffer)(device, &create, std::ptr::null(), &mut buffer).result().map_err(|e| failed("buffer", e))?;
                let mut needs = vk::MemoryRequirements::default();
                (self.f.get_buffer_memory_requirements)(device, buffer, &mut needs);
                let mut host = vk::MemoryHostPointerPropertiesEXT::default();
                host_properties(device, vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT, at.cast(), &mut host)
                    .result()
                    .map_err(|e| failed("host pointer properties", e))?;
                let kind = self
                    .memory_type(
                        host.memory_type_bits & needs.memory_type_bits,
                        vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
                    )
                    .map_err(|e| failed(&format!("memory type (host {:#x}, buffer {:#x}, size {})", host.memory_type_bits, needs.memory_type_bits, needs.size), e))?;
                let mut import = vk::ImportMemoryHostPointerInfoEXT::default()
                    .handle_type(vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT)
                    .host_pointer(at.cast());
                let allocate = vk::MemoryAllocateInfo::default().allocation_size(bytes).memory_type_index(kind).push_next(&mut import);
                (self.f.allocate_memory)(device, &allocate, std::ptr::null(), &mut memory)
                    .result()
                    .map_err(|e| failed(&format!("allocate at {at:p}"), e))?;
                (self.f.bind_buffer_memory)(device, buffer, memory, 0).result().map_err(|e| failed("bind", e))
            })()
        };
        match made {
            Ok(()) => Ok((buffer, memory, alias)),
            Err(error) => {
                self.release(buffer, memory);
                Err(error)
            }
        }
    }

    /// A buffer of ordinary host-visible memory of the GPU's, and its mapping.
    fn host_buffer(&self, bytes: u64) -> Result<(vk::Buffer, vk::DeviceMemory, *mut u8), vk::Result> {
        let device = self.device;
        let (mut buffer, mut memory) = (vk::Buffer::null(), vk::DeviceMemory::null());
        let mut mapped = std::ptr::null_mut();
        // SAFETY: valid structures, on this chain's device.
        let made = unsafe {
            (|| {
                let create = vk::BufferCreateInfo::default()
                    .size(bytes)
                    .usage(vk::BufferUsageFlags::TRANSFER_DST)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE);
                (self.f.create_buffer)(device, &create, std::ptr::null(), &mut buffer).result()?;
                let mut needs = vk::MemoryRequirements::default();
                (self.f.get_buffer_memory_requirements)(device, buffer, &mut needs);
                let visible = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
                let kind = self
                    .memory_type(needs.memory_type_bits, visible | vk::MemoryPropertyFlags::HOST_CACHED)
                    .or_else(|_| self.memory_type(needs.memory_type_bits, visible))?;
                let allocate = vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(kind);
                (self.f.allocate_memory)(device, &allocate, std::ptr::null(), &mut memory).result()?;
                (self.f.bind_buffer_memory)(device, buffer, memory, 0).result()?;
                (self.f.map_memory)(device, memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty(), &mut mapped).result()
            })()
        };
        match made {
            Ok(()) => Ok((buffer, memory, mapped.cast())),
            Err(error) => {
                self.release(buffer, memory);
                Err(error)
            }
        }
    }

    fn release(&self, buffer: vk::Buffer, memory: vk::DeviceMemory) {
        // SAFETY: not in use by the GPU.
        unsafe {
            if buffer != vk::Buffer::null() {
                (self.f.destroy_buffer)(self.device, buffer, std::ptr::null());
            }
            if memory != vk::DeviceMemory::null() {
                (self.f.free_memory)(self.device, memory, std::ptr::null());
            }
        }
    }

    /// The slot for window surface `index`: its own Memory imported, or, failing that, the GPU's memory that each
    /// frame is copied from on the CPU (the agreed fallback).
    fn slot(&self, host_properties: vk::PFN_vkGetMemoryHostPointerPropertiesEXT, index: u32) -> Result<Slot, vk::Result> {
        let (pointer, bytes) = platform::surface_at(index).ok_or(vk::Result::ERROR_INITIALIZATION_FAILED)?;
        let (buffer, memory, target) = match self.import(host_properties, pointer, bytes) {
            Ok((buffer, memory, alias)) => (buffer, memory, Target::Window(alias)),
            Err(error) => {
                println!("oscar-quake: window Memory import failed ({error:?}); copying each frame on the CPU");
                let (buffer, memory, mapped) = self.host_buffer(bytes)?;
                (buffer, memory, Target::Copy(mapped))
            }
        };
        let mut fence = vk::Fence::null();
        // SAFETY: a valid structure, on this chain's device.
        if let Err(error) = unsafe { (self.f.create_fence)(self.device, &vk::FenceCreateInfo::default(), std::ptr::null(), &mut fence).result() } {
            self.release(buffer, memory);
            return Err(error);
        }
        Ok(Slot { buffer, memory, target, fence })
    }

    fn build(&mut self, info: &vk::SwapchainCreateInfoKHR) -> Result<(), vk::Result> {
        let device = self.device;
        let extent = info.image_extent;
        let (window_width, window_height) = platform::window_size();
        if (extent.width, extent.height) != (window_width, window_height) {
            println!("oscar-quake: swapchain {}x{} on a {window_width}x{window_height} window", extent.width, extent.height);
            return Err(vk::Result::ERROR_INITIALIZATION_FAILED);
        }
        let host_properties = load!(
            device_loader,
            device,
            c"vkGetMemoryHostPointerPropertiesEXT",
            vk::PFN_vkGetMemoryHostPointerPropertiesEXT
        )
        .ok_or(vk::Result::ERROR_EXTENSION_NOT_PRESENT)?;
        // SAFETY: valid structures, on the device these functions came from, for all the calls below.
        unsafe {
            for _ in 0..IMAGES {
                let create = vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(info.image_format)
                    .extent(vk::Extent3D { width: extent.width, height: extent.height, depth: 1 })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(info.image_usage | vk::ImageUsageFlags::TRANSFER_SRC)
                    .initial_layout(vk::ImageLayout::UNDEFINED);
                let mut image = vk::Image::null();
                (self.f.create_image)(device, &create, std::ptr::null(), &mut image).result()?;
                let mut needs = vk::MemoryRequirements::default();
                (self.f.get_image_memory_requirements)(device, image, &mut needs);
                let allocate = vk::MemoryAllocateInfo::default()
                    .allocation_size(needs.size)
                    .memory_type_index(self.memory_type(needs.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?);
                let mut memory = vk::DeviceMemory::null();
                let allocated = (self.f.allocate_memory)(device, &allocate, std::ptr::null(), &mut memory).result();
                self.images.push((image, memory));
                allocated?;
                (self.f.bind_image_memory)(device, image, memory, 0).result()?;
            }

            // A server that gives surfaces back (window-surfaces) gets frames in up to SURFACES of them. A swapchain
            // made again (a new mode, a new device) finds those an earlier one asked for.
            if let Some(limit) = platform::window_surfaces() {
                self.released = true;
                let wanted = limit.clamp(1, SURFACES);
                platform::request_surfaces(wanted.saturating_sub(platform::surface_count()));
                let until = Instant::now() + SURFACES_LIMIT;
                while platform::surface_count() < wanted && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            for index in 0..platform::surface_count() {
                let slot = self.slot(host_properties, index)?;
                self.slots.push(slot);
            }
            println!(
                "oscar-quake: frames go to {} window surface(s), {}",
                self.slots.len(),
                if self.slots.iter().all(|s| matches!(s.target, Target::Window(_))) { "copied on the GPU" } else { "some copied on the CPU" }
            );

            let create = vk::CommandPoolCreateInfo::default().queue_family_index(oscar_quake_queue_family());
            (self.f.create_command_pool)(device, &create, std::ptr::null(), &mut self.pool).result()?;
            let count = IMAGES as usize * self.slots.len() + 1;
            let allocate = vk::CommandBufferAllocateInfo::default()
                .command_pool(self.pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(count as u32);
            let mut buffers = vec![vk::CommandBuffer::null(); count];
            (self.f.allocate_command_buffers)(device, &allocate, buffers.as_mut_ptr()).result()?;
            self.nothing = buffers.pop().unwrap();
            self.copies = buffers.chunks(self.slots.len()).map(<[_]>::to_vec).collect();
            for image in 0..IMAGES as usize {
                for slot in 0..self.slots.len() {
                    self.record_copy(image, slot, extent)?;
                }
            }
            self.record_nothing()?;
        }
        Ok(())
    }

    /// # Safety: from `build`, with this chain's command buffers.
    unsafe fn record_copy(&self, index: usize, slot: usize, extent: vk::Extent2D) -> Result<(), vk::Result> {
        let commands = self.copies[index][slot];
        let image = self.images[index].0;
        let target = self.slots[slot].buffer;
        let whole = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1);
        let barrier = |from, to, source, destination| {
            vk::ImageMemoryBarrier::default()
                .old_layout(from)
                .new_layout(to)
                .src_access_mask(source)
                .dst_access_mask(destination)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image)
                .subresource_range(whole)
        };
        // SAFETY: as this function's.
        unsafe {
            let begin = vk::CommandBufferBeginInfo::default();
            (self.f.begin_command_buffer)(commands, &begin).result()?;
            let to_source = barrier(
                vk::ImageLayout::PRESENT_SRC_KHR,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                vk::AccessFlags::TRANSFER_READ,
            );
            (self.f.cmd_pipeline_barrier)(
                commands,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                1,
                &to_source,
            );
            let region = vk::BufferImageCopy::default()
                .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1))
                .image_extent(vk::Extent3D { width: extent.width, height: extent.height, depth: 1 });
            (self.f.cmd_copy_image_to_buffer)(commands, image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, target, 1, &region);
            let to_host = vk::BufferMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::HOST_READ)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .buffer(target)
                .size(vk::WHOLE_SIZE);
            let to_present = barrier(
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::ImageLayout::PRESENT_SRC_KHR,
                vk::AccessFlags::TRANSFER_READ,
                vk::AccessFlags::empty(),
            );
            (self.f.cmd_pipeline_barrier)(
                commands,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::HOST | vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                0,
                std::ptr::null(),
                1,
                &to_host,
                1,
                &to_present,
            );
            (self.f.end_command_buffer)(commands).result()
        }
    }

    /// # Safety: from `build`, with this chain's command buffer.
    unsafe fn record_nothing(&self) -> Result<(), vk::Result> {
        // SAFETY: as this function's. An empty submit would take a path in Mesa that needs sync files, which gpud's DRM
        // adapter doesn't have; a command buffer with one barrier in it is an ordinary submission.
        unsafe {
            let begin = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::SIMULTANEOUS_USE);
            (self.f.begin_command_buffer)(self.nothing, &begin).result()?;
            let barrier = vk::MemoryBarrier::default();
            (self.f.cmd_pipeline_barrier)(
                self.nothing,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::DependencyFlags::empty(),
                1,
                &barrier,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
            );
            (self.f.end_command_buffer)(self.nothing).result()
        }
    }

    fn destroy(&mut self) {
        if let Some(presenter) = self.presenter.take() {
            presenter.stop();
        }
        let device = self.device;
        // SAFETY: the device is idle or these were never used, and each is only destroyed here.
        unsafe {
            let _ = (self.f.device_wait_idle)(device);
            if self.pool != vk::CommandPool::null() {
                (self.f.destroy_command_pool)(device, self.pool, std::ptr::null());
            }
            for slot in std::mem::take(&mut self.slots) {
                (self.f.destroy_fence)(device, slot.fence, std::ptr::null());
                self.release(slot.buffer, slot.memory);
                // Its alias, if any, goes after the import that used it.
                drop(slot.target);
            }
            for (image, memory) in self.images.drain(..) {
                (self.f.destroy_image)(device, image, std::ptr::null());
                if memory != vk::DeviceMemory::null() {
                    (self.f.free_memory)(device, memory, std::ptr::null());
                }
            }
        }
    }
}

/// What a frame's presentation costs, logged every `Timing::EVERY` as `oscar-quake: timing ...`: the interval between
/// acquires (the engine's whole frame), from submitting a frame's copy to its fence (the GPU finishing the frame and
/// the copy), from Present to the window server being done with it, and how many frames reached the window.
struct Timing {
    since: Option<Instant>,
    last: Option<Instant>,
    frames: u32,
    intervals: u32,
    /// Slow frames logged in this window, at most `Timing::SLOW_LINES`.
    slow: u32,
    shown: u32,
    dropped: u32,
    /// Shown frames by how they reached the window: copied on the GPU into its imported surface, or by the CPU.
    gpu_copied: u32,
    cpu_copied: u32,
    interval: (Duration, Duration),
    fence: (Duration, Duration, u32),
    server: (Duration, Duration, u32),
}
static TIMING: Mutex<Timing> = Mutex::new(Timing::new());

impl Timing {
    const EVERY: Duration = Duration::from_secs(10);
    /// A frame interval this long is logged on its own line (`oscar-quake: slow frame`), whose kernel log time places
    /// it among what else the system logged then.
    const SLOW: Duration = Duration::from_millis(40);
    const SLOW_LINES: u32 = 8;
    const fn new() -> Self {
        Self { since: None, last: None, frames: 0, intervals: 0, slow: 0, shown: 0, dropped: 0, gpu_copied: 0, cpu_copied: 0, interval: (Duration::ZERO, Duration::ZERO),
               fence: (Duration::ZERO, Duration::ZERO, 0), server: (Duration::ZERO, Duration::ZERO, 0) }
    }
    fn add(sum: &mut (Duration, Duration), value: Duration) {
        sum.0 += value;
        sum.1 = sum.1.max(value);
    }
    fn wait(sum: &mut (Duration, Duration, u32), value: Duration) {
        sum.0 += value;
        sum.1 = sum.1.max(value);
        sum.2 += 1;
    }
    fn frame(&mut self, at: Instant) {
        let since = *self.since.get_or_insert(at);
        if let Some(last) = self.last.replace(at) {
            Self::add(&mut self.interval, at - last);
            self.intervals += 1;
            if at - last >= Self::SLOW && self.slow < Self::SLOW_LINES {
                self.slow += 1;
                println!("oscar-quake: slow frame {:.1} ms (frame {} of the window)", (at - last).as_secs_f64() * 1e3, self.frames);
            }
        }
        self.frames += 1;
        if at - since >= Self::EVERY {
            let ms = |(sum, max): (Duration, Duration), n: u32| {
                format!("{:.3}/{:.3}", sum.as_secs_f64() * 1e3 / n.max(1) as f64, max.as_secs_f64() * 1e3)
            };
            println!(
                "oscar-quake: timing seconds={:.1} frames={} shown={} dropped={} gpu_copied={} cpu_copied={} interval_ms={} fence_ms={} server_ms={}",
                (at - since).as_secs_f64(),
                self.frames,
                self.shown,
                self.dropped,
                self.gpu_copied,
                self.cpu_copied,
                ms(self.interval, self.intervals),
                ms((self.fence.0, self.fence.1), self.fence.2),
                ms((self.server.0, self.server.1), self.server.2)
            );
            *self = Self { since: Some(at), last: Some(at), ..Self::new() };
        }
    }
    fn fence_seen(&mut self, value: Duration) {
        Self::wait(&mut self.fence, value);
    }
    fn server_seen(&mut self, value: Duration) {
        Self::wait(&mut self.server, value);
    }
    /// A frame shown, copied on the GPU (true) or by the CPU (false), or None if it was dropped.
    fn presented(&mut self, gpu: Option<bool>) {
        match gpu {
            Some(true) => (self.shown, self.gpu_copied) = (self.shown + 1, self.gpu_copied + 1),
            Some(false) => (self.shown, self.cpu_copied) = (self.shown + 1, self.cpu_copied + 1),
            None => self.dropped += 1,
        }
    }
}

/// The thread that takes copied frames to the window server.
struct Presenter {
    /// Each slot's frame: its copy is on its way, or (without `released`) the window server has it. A slot is taken
    /// for a frame only when this is clear and, with `released`, the server has given its surface back.
    pending: Arc<Vec<AtomicBool>>,
    stopping: Arc<AtomicBool>,
    go: mpsc::Sender<usize>,
    thread: std::thread::JoinHandle<()>,
}

impl Presenter {
    fn start(chain: &Chain) -> Self {
        let pending = Arc::new((0..chain.slots.len()).map(|_| AtomicBool::new(false)).collect::<Vec<_>>());
        let stopping = Arc::new(AtomicBool::new(false));
        let (go, frames) = mpsc::channel::<usize>();
        let (device, f, released) = (chain.device.as_raw(), chain.f.clone(), chain.released);
        let slots: Vec<(u64, Option<usize>)> = chain
            .slots
            .iter()
            .map(|slot| {
                let copy = match slot.target {
                    Target::Copy(from) => Some(from as usize),
                    Target::Window(_) => None,
                };
                (slot.fence.as_raw(), copy)
            })
            .collect();
        let (thread_pending, thread_stopping) = (pending.clone(), stopping.clone());
        let thread = std::thread::spawn(move || {
            let device = vk::Device::from_raw(device);
            while let Ok(slot) = frames.recv() {
                let (fence, copy) = (vk::Fence::from_raw(slots[slot].0), slots[slot].1);
                let submitted = Instant::now();
                // The GPU's work is bounded by its own job limits; this only stops waiting when the swapchain goes.
                loop {
                    // SAFETY: this chain's device and fence, which `stop` keeps alive until this thread ends.
                    let waited = unsafe { (f.wait_for_fences)(device, 1, &fence, vk::TRUE, COPY_LIMIT_NS) };
                    if waited == vk::Result::SUCCESS {
                        break;
                    }
                    if waited != vk::Result::TIMEOUT || thread_stopping.load(Ordering::Acquire) {
                        println!("oscar-quake: frame copy: {waited:?}");
                        return;
                    }
                }
                TIMING.lock().unwrap().fence_seen(submitted.elapsed());
                // SAFETY: as above; the fence is signalled and nothing else uses it until `pending` clears.
                unsafe {
                    let _ = (f.reset_fences)(device, 1, &fence);
                }
                if let Some(from) = copy
                    && let Some((to, bytes)) = platform::surface_at(slot as u32)
                {
                    let (width, height) = platform::window_size();
                    let frame = (width as usize * height as usize * 4).min(bytes as usize);
                    // SAFETY: the copy's fence has signalled, the mapping is coherent and holds a whole frame, and
                    // the window server isn't reading the surface (it was free when the copy was submitted).
                    unsafe { std::ptr::copy_nonoverlapping(from as *const u8, to, frame) };
                }
                if released {
                    // The server gives the surface back when it's done; the next frame may go into another.
                    platform::present_surface(slot as u32);
                    thread_pending[slot].store(false, Ordering::Release);
                } else {
                    let presented = Instant::now();
                    platform::present_ready();
                    while !platform::wait_for_frame(SERVER_LIMIT) {
                        if thread_stopping.load(Ordering::Acquire) {
                            return;
                        }
                    }
                    TIMING.lock().unwrap().server_seen(presented.elapsed());
                    thread_pending[slot].store(false, Ordering::Release);
                }
            }
        });
        Self { pending, stopping, go, thread }
    }

    /// A slot to copy the next frame into, if any is free.
    fn free(&self, released: bool) -> Option<usize> {
        (0..self.pending.len())
            .find(|&slot| !self.pending[slot].load(Ordering::Acquire) && (!released || platform::surface_free(slot as u32)))
    }

    /// Ends the thread, after which the fences and targets can go.
    fn stop(self) {
        self.stopping.store(true, Ordering::Release);
        drop(self.go);
        let _ = self.thread.join();
    }
}

/// One window surface that frames go to: a buffer over it (or the GPU's memory copied into it) and the fence of the
/// copy into it.
struct Slot {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    target: Target,
    fence: vk::Fence,
}

/// The most window surfaces frames go to, the server permitting: one the server holds, one being copied into, one free.
const SURFACES: u32 = 3;
/// How long the swapchain waits for the server's added surfaces before going on with those it has.
const SURFACES_LIMIT: Duration = Duration::from_secs(2);

/// Honeykrisp's import granule, VkPhysicalDeviceExternalMemoryHostPropertiesEXT's minImportedHostPointerAlignment.
const GRANULE: u64 = 16384;

enum Target {
    /// The window's Memory, with the aligned alias made for it if any, held for as long as the import.
    Window(#[allow(dead_code)] Option<Alias>),
    /// A mapping of the GPU's memory, copied into the window's after each frame.
    Copy(*mut u8),
}

/// A second mapping of the window's Memory at a 16 KiB-aligned address.
struct Alias {
    at: u64,
    bytes: u64,
}

impl Alias {
    fn new(pointer: *mut u8, bytes: u64) -> Result<Self, vk::Result> {
        use dross_rt::sys;
        let failed = vk::Result::ERROR_INVALID_EXTERNAL_HANDLE;
        let (memory, offset, remaining) = sys::vm_memory(pointer as u64).map_err(|e| {
            println!("oscar-quake: aligned alias: vm_memory: {e:?}");
            failed
        })?;
        let mapped = if remaining < bytes {
            println!("oscar-quake: aligned alias: {remaining} bytes mapped from offset {offset}, {bytes} needed");
            Err(failed)
        } else {
            oscar_desktop_native::window::map_aligned(memory, offset, bytes, GRANULE).map_err(|e| {
                println!("oscar-quake: aligned alias: map_aligned at offset {offset}: {e:?}");
                failed
            })
        };
        let _ = sys::close(memory);
        Ok(Self { at: mapped?, bytes })
    }
}

impl Drop for Alias {
    fn drop(&mut self) {
        let _ = dross_rt::sys::vm_unmap(self.at, self.bytes);
    }
}

static PHYSICAL_DEVICE: Mutex<vk::PhysicalDevice> = Mutex::new(vk::PhysicalDevice::null());

/// The engine's `vkCreateDevice`, by way of a define in `build.rs`: the swapchain's copy needs the device to import host
/// memory. It can't simply have that name, which would be what the loader finds for itself too.
///
/// # Safety
/// As `vkCreateDevice`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn oscar_quake_create_device(
    physical: vk::PhysicalDevice,
    info: *const vk::DeviceCreateInfo,
    allocator: *const vk::AllocationCallbacks,
    device: *mut vk::Device,
) -> vk::Result {
    *PHYSICAL_DEVICE.lock().unwrap() = physical;
    let Some(real) = load!(vkGetInstanceProcAddr, instance(), c"vkCreateDevice", vk::PFN_vkCreateDevice) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    // SAFETY: the caller's valid structure and its names.
    unsafe {
        let mut info = *info;
        let mut names: Vec<*const c_char> =
            std::slice::from_raw_parts(info.pp_enabled_extension_names, info.enabled_extension_count as usize).to_vec();
        for wanted in [c"VK_EXT_external_memory_host", c"VK_KHR_external_memory"] {
            if !names.iter().any(|&name| CStr::from_ptr(name) == wanted) {
                names.push(wanted.as_ptr());
            }
        }
        // The driver modules have no window system; the swapchain the engine asks for is this file's.
        names.retain(|&name| !CStr::from_ptr(name).to_bytes().starts_with(b"VK_KHR_swapchain"));
        info.enabled_extension_count = names.len() as u32;
        info.pp_enabled_extension_names = names.as_ptr();
        real(physical, &info, allocator, device)
    }
}

/// # Safety
/// `surface` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SDL_Vulkan_CreateSurface(_window: *mut c_void, instance: vk::Instance, surface: *mut u64) -> c_int {
    *INSTANCE.lock().unwrap() = instance;
    // SAFETY: the caller's.
    unsafe { *surface = SURFACE };
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn SDL_Vulkan_GetVkGetInstanceProcAddr() -> *const c_void {
    get_instance_proc_addr as *const c_void
}

/// What's answered here, in Vulkan's own names. All else is Mesa's.
fn ours(name: &CStr) -> vk::PFN_vkVoidFunction {
    // SAFETY: the engine calls each with the signature its name stands for, which is the one given here.
    unsafe {
        use std::mem::transmute as t;
        Some(match name.to_bytes() {
            b"vkGetInstanceProcAddr" => t(get_instance_proc_addr as *const ()),
            b"vkGetDeviceProcAddr" => t(get_device_proc_addr as *const ()),
            b"vkDestroySurfaceKHR" => t(destroy_surface as *const ()),
            b"vkGetPhysicalDeviceSurfaceSupportKHR" => t(surface_support as *const ()),
            b"vkGetPhysicalDeviceSurfaceCapabilitiesKHR" => t(surface_capabilities as *const ()),
            b"vkGetPhysicalDeviceSurfaceCapabilities2KHR" => t(surface_capabilities2 as *const ()),
            b"vkGetPhysicalDeviceSurfaceFormatsKHR" => t(surface_formats as *const ()),
            b"vkGetPhysicalDeviceSurfacePresentModesKHR" => t(present_modes as *const ()),
            b"vkCreateSwapchainKHR" => t(create_swapchain as *const ()),
            b"vkDestroySwapchainKHR" => t(destroy_swapchain as *const ()),
            b"vkGetSwapchainImagesKHR" => t(swapchain_images as *const ()),
            b"vkAcquireNextImageKHR" => t(acquire as *const ()),
            b"vkQueuePresentKHR" => t(present as *const ()),
            _ => return None,
        })
    }
}

unsafe extern "system" fn get_instance_proc_addr(instance: vk::Instance, name: *const c_char) -> vk::PFN_vkVoidFunction {
    // SAFETY: the caller's C string, and its instance.
    unsafe { ours(CStr::from_ptr(name)).or_else(|| vkGetInstanceProcAddr(instance, name)) }
}

unsafe extern "system" fn get_device_proc_addr(device: vk::Device, name: *const c_char) -> vk::PFN_vkVoidFunction {
    // SAFETY: the caller's C string.
    ours(unsafe { CStr::from_ptr(name) }).or_else(|| device_loader(device, name))
}

unsafe extern "system" fn destroy_surface(_instance: vk::Instance, _surface: u64, _allocator: *const c_void) {}

unsafe extern "system" fn surface_support(_physical: vk::PhysicalDevice, _family: u32, _surface: u64, supported: *mut vk::Bool32) -> vk::Result {
    // SAFETY: the caller's.
    unsafe { *supported = vk::TRUE };
    vk::Result::SUCCESS
}

fn capabilities() -> vk::SurfaceCapabilitiesKHR {
    let (width, height) = platform::window_size();
    let extent = vk::Extent2D { width, height };
    vk::SurfaceCapabilitiesKHR {
        min_image_count: IMAGES,
        max_image_count: IMAGES,
        current_extent: extent,
        min_image_extent: extent,
        max_image_extent: extent,
        max_image_array_layers: 1,
        supported_transforms: vk::SurfaceTransformFlagsKHR::IDENTITY,
        current_transform: vk::SurfaceTransformFlagsKHR::IDENTITY,
        supported_composite_alpha: vk::CompositeAlphaFlagsKHR::OPAQUE,
        supported_usage_flags: vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST,
    }
}

unsafe extern "system" fn surface_capabilities(_physical: vk::PhysicalDevice, _surface: u64, out: *mut vk::SurfaceCapabilitiesKHR) -> vk::Result {
    // SAFETY: the caller's.
    unsafe { *out = capabilities() };
    vk::Result::SUCCESS
}

/// Leaves whatever is chained on `out` as it came: none of the features they ask about are here.
unsafe extern "system" fn surface_capabilities2(
    _physical: vk::PhysicalDevice,
    _info: *const c_void,
    out: *mut vk::SurfaceCapabilities2KHR<'static>,
) -> vk::Result {
    // SAFETY: the caller's.
    unsafe { (*out).surface_capabilities = capabilities() };
    vk::Result::SUCCESS
}

/// Vulkan's two-call way of returning a list.
///
/// # Safety
/// `count` is writable, and `out` null or as long as `*count` says.
unsafe fn list<T: Copy>(values: &[T], count: *mut u32, out: *mut T) -> vk::Result {
    // SAFETY: as this function's.
    unsafe {
        if out.is_null() {
            *count = values.len() as u32;
            return vk::Result::SUCCESS;
        }
        let written = values.len().min(*count as usize);
        std::ptr::copy_nonoverlapping(values.as_ptr(), out, written);
        *count = written as u32;
        if written < values.len() { vk::Result::INCOMPLETE } else { vk::Result::SUCCESS }
    }
}

unsafe extern "system" fn surface_formats(
    _physical: vk::PhysicalDevice,
    _surface: u64,
    count: *mut u32,
    out: *mut vk::SurfaceFormatKHR,
) -> vk::Result {
    let format = vk::SurfaceFormatKHR { format: FORMAT, color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR };
    // SAFETY: the caller's.
    unsafe { list(&[format], count, out) }
}

unsafe extern "system" fn present_modes(_physical: vk::PhysicalDevice, _surface: u64, count: *mut u32, out: *mut vk::PresentModeKHR) -> vk::Result {
    // SAFETY: the caller's.
    unsafe { list(&[vk::PresentModeKHR::FIFO], count, out) }
}

unsafe extern "system" fn create_swapchain(
    device: vk::Device,
    info: *const vk::SwapchainCreateInfoKHR<'static>,
    _allocator: *const c_void,
    swapchain: *mut u64,
) -> vk::Result {
    // SAFETY: the caller's valid structure.
    match Chain::new(device, unsafe { &*info }) {
        Ok(chain) => {
            *CHAIN.lock().unwrap() = Some(chain);
            // SAFETY: the caller's.
            unsafe { *swapchain = SWAPCHAIN };
            vk::Result::SUCCESS
        }
        Err(error) => error,
    }
}

unsafe extern "system" fn destroy_swapchain(_device: vk::Device, _swapchain: u64, _allocator: *const c_void) {
    if let Some(mut chain) = CHAIN.lock().unwrap().take() {
        chain.destroy();
    }
}

unsafe extern "system" fn swapchain_images(_device: vk::Device, _swapchain: u64, count: *mut u32, out: *mut vk::Image) -> vk::Result {
    let chain = CHAIN.lock().unwrap();
    let Some(chain) = chain.as_ref() else { return vk::Result::ERROR_SURFACE_LOST_KHR };
    let images: Vec<vk::Image> = chain.images.iter().map(|(image, _)| *image).collect();
    // SAFETY: the caller's.
    unsafe { list(&images, count, out) }
}

/// The new image's semaphore is signalled at once, since nothing is using the image: the engine waits for a frame's own
/// fences before reusing one, and a copy from it was submitted before this, in queue order.
unsafe extern "system" fn acquire(
    _device: vk::Device,
    _swapchain: u64,
    _timeout: u64,
    semaphore: vk::Semaphore,
    _fence: vk::Fence,
    index: *mut u32,
) -> vk::Result {
    let (submit, nothing) = {
        let mut guard = CHAIN.lock().unwrap();
        let Some(chain) = guard.as_mut() else { return vk::Result::ERROR_SURFACE_LOST_KHR };
        TIMING.lock().unwrap().frame(Instant::now());
        // SAFETY: the caller's.
        unsafe { *index = chain.next };
        chain.next = (chain.next + 1) % IMAGES;
        (chain.f.queue_submit, chain.nothing)
    };
    // The engine's submits wait for nothing once the device is lost.
    if device_lost() {
        return vk::Result::SUCCESS;
    }
    let semaphores = [semaphore];
    let buffers = [nothing];
    let info = vk::SubmitInfo::default().command_buffers(&buffers).signal_semaphores(&semaphores);
    // SAFETY: the engine's lock on its queue, which is also what it holds around using it.
    let result = unsafe {
        oscar_quake_lock_queue();
        let result = submit(vk::Queue::from_raw(oscar_quake_queue() as u64), 1, &info, vk::Fence::null());
        oscar_quake_unlock_queue();
        result
    };
    if result != vk::Result::SUCCESS {
        submit_failed(c"vkAcquireNextImageKHR", result);
    }
    vk::Result::SUCCESS
}

/// The engine holds its queue lock around this. If the window isn't free for this frame the frame is dropped, though
/// its semaphores are still waited for.
unsafe extern "system" fn present(queue: vk::Queue, info: *const vk::PresentInfoKHR<'static>) -> vk::Result {
    // SAFETY: the caller's valid structure, naming one swapchain.
    let (index, waits, results) = unsafe {
        let info = &*info;
        (
            *info.p_image_indices as usize,
            std::slice::from_raw_parts(info.p_wait_semaphores, info.wait_semaphore_count as usize),
            info.p_results,
        )
    };
    let mut guard = CHAIN.lock().unwrap();
    let Some(chain) = guard.as_mut() else { return vk::Result::ERROR_SURFACE_LOST_KHR };
    let Some(presenter) = chain.presenter.as_ref() else { return vk::Result::ERROR_SURFACE_LOST_KHR };
    // A lost device's frame is dropped; the engine recreates the device before its next.
    if device_lost() {
        TIMING.lock().unwrap().presented(None);
        return answer(results, vk::Result::SUCCESS);
    }
    let slot = presenter.free(chain.released);
    let buffers = [slot.map_or(chain.nothing, |slot| chain.copies[index][slot])];
    let stages = vec![vk::PipelineStageFlags::ALL_COMMANDS; waits.len()];
    let submit = vk::SubmitInfo::default().wait_semaphores(waits).wait_dst_stage_mask(&stages).command_buffers(&buffers);
    let fence = slot.map_or(vk::Fence::null(), |slot| chain.slots[slot].fence);
    // SAFETY: the engine holds the queue, and the buffers and fence are idle: the slot wasn't pending, and `nothing` is
    // recorded for simultaneous use.
    let result = unsafe { (chain.f.queue_submit)(queue, 1, &submit, fence) };
    if result == vk::Result::SUCCESS {
        if let Some(slot) = slot {
            presenter.pending[slot].store(true, Ordering::Release);
            let _ = presenter.go.send(slot);
        }
        let gpu = slot.map(|slot| matches!(chain.slots[slot].target, Target::Window(_)));
        TIMING.lock().unwrap().presented(gpu);
    } else {
        submit_failed(c"vkQueuePresentKHR", result);
        TIMING.lock().unwrap().presented(None);
    }
    answer(results, vk::Result::SUCCESS)
}

/// Present's result, in the caller's `pResults` too if it gave one.
fn answer(results: *mut vk::Result, result: vk::Result) -> vk::Result {
    if !results.is_null() {
        // SAFETY: one result per swapchain.
        unsafe { *results = result };
    }
    result
}
