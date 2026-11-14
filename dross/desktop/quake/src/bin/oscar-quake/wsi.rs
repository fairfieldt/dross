//! The Vulkan surface and swapchain vkQuake asks for, without any window system in Mesa.
//!
//! The engine finds these through the `vkGetInstanceProcAddr` `SDL_Vulkan_GetVkGetInstanceProcAddr` gives it, and gets
//! Mesa for everything else. Its swapchain images are ordinary images on the GPU. Presenting one copies it into the
//! window's native Memory, imported as a Vulkan buffer, as `oscar-vkdraw` does. A thread of its own waits for the copy's
//! fence, gives the window server the frame and waits for it to be done with it; the engine waits for neither, so its
//! next frame overlaps both. A frame that comes while the last is still on its way is dropped, and waits are bounded,
//! so a stuck window server can't hold the GPU.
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
    /// Natively there's no loader: the granted driver module's, once dross-native-vulkan has loaded and admitted it.
    #[cfg_attr(target_os = "dross", link_name = "dross_native_vkGetInstanceProcAddr")]
    fn vkGetInstanceProcAddr(instance: vk::Instance, name: *const c_char) -> vk::PFN_vkVoidFunction;
}
unsafe extern "C" {
    fn oscar_quake_queue() -> *mut c_void;
    fn oscar_quake_queue_family() -> c_uint;
    fn oscar_quake_lock_queue();
    fn oscar_quake_unlock_queue();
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
    /// Copies each image to `buffer`.
    copies: Vec<vk::CommandBuffer>,
    /// Does nothing: for signalling and waiting on semaphores when there's nothing to do.
    nothing: vk::CommandBuffer,
    buffer: vk::Buffer,
    buffer_memory: vk::DeviceMemory,
    /// Where `buffer` is: the window's own Memory, imported, or memory of the GPU's that each frame is copied from.
    target: Target,
    fence: vk::Fence,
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
            buffer: vk::Buffer::null(),
            buffer_memory: vk::DeviceMemory::null(),
            target: Target::Window(None),
            fence: vk::Fence::null(),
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

    /// Makes `buffer` the window's Memory itself, imported. Honeykrisp takes only whole 16 KiB granules at a 16 KiB
    /// address (the window server sizes surfaces so); where this process's mapping isn't so placed, an alias that is
    /// is made, and returned so that it lives as long as the import.
    fn import(
        &mut self,
        host_properties: vk::PFN_vkGetMemoryHostPointerPropertiesEXT,
        pointer: *mut u8,
        bytes: u64,
    ) -> Result<Option<Alias>, vk::Result> {
        let device = self.device;
        let alias = if pointer as u64 % GRANULE == 0 { None } else { Some(Alias::new(pointer, bytes)?) };
        let at = alias.as_ref().map_or(pointer, |alias| alias.at as *mut u8);
        // SAFETY: valid structures, on this chain's device.
        unsafe {
            let mut external = vk::ExternalMemoryBufferCreateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT);
            let create = vk::BufferCreateInfo::default()
                .size(bytes)
                .usage(vk::BufferUsageFlags::TRANSFER_DST)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .push_next(&mut external);
            (self.f.create_buffer)(device, &create, std::ptr::null(), &mut self.buffer).result()?;
            let mut needs = vk::MemoryRequirements::default();
            (self.f.get_buffer_memory_requirements)(device, self.buffer, &mut needs);
            let mut host = vk::MemoryHostPointerPropertiesEXT::default();
            host_properties(device, vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT, at.cast(), &mut host).result()?;
            let kind = self.memory_type(
                host.memory_type_bits & needs.memory_type_bits,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )?;
            let mut import = vk::ImportMemoryHostPointerInfoEXT::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT)
                .host_pointer(at.cast());
            let allocate = vk::MemoryAllocateInfo::default().allocation_size(bytes).memory_type_index(kind).push_next(&mut import);
            (self.f.allocate_memory)(device, &allocate, std::ptr::null(), &mut self.buffer_memory).result()?;
            (self.f.bind_buffer_memory)(device, self.buffer, self.buffer_memory, 0).result()?;
        }
        Ok(alias)
    }

    /// Makes `buffer` ordinary host-visible memory of the GPU's, mapped; returns the mapping.
    fn host_buffer(&mut self, bytes: u64) -> Result<*mut u8, vk::Result> {
        let device = self.device;
        // SAFETY: valid structures, on this chain's device.
        unsafe {
            let create = vk::BufferCreateInfo::default()
                .size(bytes)
                .usage(vk::BufferUsageFlags::TRANSFER_DST)
                .sharing_mode(vk::SharingMode::EXCLUSIVE);
            (self.f.create_buffer)(device, &create, std::ptr::null(), &mut self.buffer).result()?;
            let mut needs = vk::MemoryRequirements::default();
            (self.f.get_buffer_memory_requirements)(device, self.buffer, &mut needs);
            let visible = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let kind = self
                .memory_type(needs.memory_type_bits, visible | vk::MemoryPropertyFlags::HOST_CACHED)
                .or_else(|_| self.memory_type(needs.memory_type_bits, visible))?;
            let allocate = vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(kind);
            (self.f.allocate_memory)(device, &allocate, std::ptr::null(), &mut self.buffer_memory).result()?;
            (self.f.bind_buffer_memory)(device, self.buffer, self.buffer_memory, 0).result()?;
            let mut mapped = std::ptr::null_mut();
            (self.f.map_memory)(device, self.buffer_memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty(), &mut mapped)
                .result()?;
            Ok(mapped.cast())
        }
    }

    fn release_buffer(&mut self) {
        // SAFETY: not yet used by the GPU.
        unsafe {
            if self.buffer != vk::Buffer::null() {
                (self.f.destroy_buffer)(self.device, self.buffer, std::ptr::null());
                self.buffer = vk::Buffer::null();
            }
            if self.buffer_memory != vk::DeviceMemory::null() {
                (self.f.free_memory)(self.device, self.buffer_memory, std::ptr::null());
                self.buffer_memory = vk::DeviceMemory::null();
            }
        }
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

            let (pointer, bytes) = platform::surface();
            match self.import(host_properties, pointer, bytes) {
                Ok(alias) => {
                    self.target = Target::Window(alias);
                    println!("oscar-quake: frames are copied on the GPU into the window's Memory");
                }
                Err(error) => {
                    // The agreed fallback: the GPU copies into memory of its own, and the CPU into the window.
                    println!("oscar-quake: window Memory import failed ({error:?}); copying each frame on the CPU");
                    self.release_buffer();
                    self.target = Target::Copy(self.host_buffer(bytes)?);
                }
            }

            let create = vk::FenceCreateInfo::default();
            (self.f.create_fence)(device, &create, std::ptr::null(), &mut self.fence).result()?;
            let create = vk::CommandPoolCreateInfo::default().queue_family_index(oscar_quake_queue_family());
            (self.f.create_command_pool)(device, &create, std::ptr::null(), &mut self.pool).result()?;
            let allocate = vk::CommandBufferAllocateInfo::default()
                .command_pool(self.pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(IMAGES + 1);
            let mut buffers = vec![vk::CommandBuffer::null(); IMAGES as usize + 1];
            (self.f.allocate_command_buffers)(device, &allocate, buffers.as_mut_ptr()).result()?;
            self.nothing = buffers.pop().unwrap();
            self.copies = buffers;
            for index in 0..IMAGES as usize {
                self.record_copy(index, extent)?;
            }
            self.record_nothing()?;
        }
        Ok(())
    }

    /// # Safety: from `build`, with this chain's command buffers.
    unsafe fn record_copy(&self, index: usize, extent: vk::Extent2D) -> Result<(), vk::Result> {
        let commands = self.copies[index];
        let image = self.images[index].0;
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
            (self.f.cmd_copy_image_to_buffer)(commands, image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, self.buffer, 1, &region);
            let to_host = vk::BufferMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::HOST_READ)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .buffer(self.buffer)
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
            if self.fence != vk::Fence::null() {
                (self.f.destroy_fence)(device, self.fence, std::ptr::null());
            }
            self.release_buffer();
            // After the import that used it.
            self.target = Target::Window(None);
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
        Self { since: None, last: None, frames: 0, intervals: 0, slow: 0, shown: 0, dropped: 0, interval: (Duration::ZERO, Duration::ZERO),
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
                "oscar-quake: timing seconds={:.1} frames={} shown={} dropped={} interval_ms={} fence_ms={} server_ms={}",
                (at - since).as_secs_f64(),
                self.frames,
                self.shown,
                self.dropped,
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
    fn presented(&mut self, shown: bool) {
        if shown { self.shown += 1 } else { self.dropped += 1 }
    }
}

/// The thread that takes copied frames to the window server.
struct Presenter {
    /// A copy is on its way, or the window server has the surface: a frame that comes now is dropped.
    busy: Arc<AtomicBool>,
    stopping: Arc<AtomicBool>,
    go: mpsc::Sender<()>,
    thread: std::thread::JoinHandle<()>,
}

impl Presenter {
    fn start(chain: &Chain) -> Self {
        let busy = Arc::new(AtomicBool::new(false));
        let stopping = Arc::new(AtomicBool::new(false));
        let (go, frames) = mpsc::channel::<()>();
        let (device, f, fence) = (chain.device.as_raw(), chain.f.clone(), chain.fence.as_raw());
        let copy = match chain.target {
            Target::Copy(from) => Some(from as usize),
            Target::Window(_) => None,
        };
        let (thread_busy, thread_stopping) = (busy.clone(), stopping.clone());
        let thread = std::thread::spawn(move || {
            let (device, fence) = (vk::Device::from_raw(device), vk::Fence::from_raw(fence));
            while frames.recv().is_ok() {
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
                // SAFETY: as above; the fence is signalled and nothing else uses it until `busy` clears.
                unsafe {
                    let _ = (f.reset_fences)(device, 1, &fence);
                }
                if let Some(from) = copy {
                    let (to, bytes) = platform::surface();
                    let (width, height) = platform::window_size();
                    let frame = (width as usize * height as usize * 4).min(bytes as usize);
                    // SAFETY: the copy's fence has signalled, the mapping is coherent and holds a whole frame, and
                    // the window server is done with the surface (`busy` was clear when the copy was submitted).
                    unsafe { std::ptr::copy_nonoverlapping(from as *const u8, to, frame) };
                }
                let presented = Instant::now();
                platform::present_ready();
                while !platform::wait_for_frame(SERVER_LIMIT) {
                    if thread_stopping.load(Ordering::Acquire) {
                        return;
                    }
                }
                TIMING.lock().unwrap().server_seen(presented.elapsed());
                thread_busy.store(false, Ordering::Release);
            }
        });
        Self { busy, stopping, go, thread }
    }

    /// Ends the thread, after which the fence and target can go.
    fn stop(self) {
        self.stopping.store(true, Ordering::Release);
        drop(self.go);
        let _ = self.thread.join();
    }
}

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
        let (memory, offset, remaining) = sys::vm_memory(pointer as u64).map_err(|_| failed)?;
        let mapped = if remaining < bytes {
            Err(failed)
        } else {
            oscar_desktop_native::window::map_aligned(memory, offset, bytes, GRANULE).map_err(|_| failed)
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
        // The native Honeykrisp has no window system; the swapchain the engine asks for is this file's.
        if cfg!(target_os = "dross") {
            names.retain(|&name| !CStr::from_ptr(name).to_bytes().starts_with(b"VK_KHR_swapchain"));
        }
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
    let semaphores = [semaphore];
    let buffers = [nothing];
    let info = vk::SubmitInfo::default().command_buffers(&buffers).signal_semaphores(&semaphores);
    // SAFETY: the engine's lock on its queue, which is also what it holds around using it.
    unsafe {
        oscar_quake_lock_queue();
        let result = submit(vk::Queue::from_raw(oscar_quake_queue() as u64), 1, &info, vk::Fence::null());
        oscar_quake_unlock_queue();
        result
    }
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
    let free = !presenter.busy.load(Ordering::Acquire);
    let buffers = [if free { chain.copies[index] } else { chain.nothing }];
    let stages = vec![vk::PipelineStageFlags::ALL_COMMANDS; waits.len()];
    let submit = vk::SubmitInfo::default().wait_semaphores(waits).wait_dst_stage_mask(&stages).command_buffers(&buffers);
    let fence = if free { chain.fence } else { vk::Fence::null() };
    // SAFETY: the engine holds the queue, and the buffers and fence are idle: `busy` was clear, and `nothing` is
    // recorded for simultaneous use.
    let result = unsafe { (chain.f.queue_submit)(queue, 1, &submit, fence) };
    if result == vk::Result::SUCCESS {
        if free {
            presenter.busy.store(true, Ordering::Release);
            let _ = presenter.go.send(());
        }
        TIMING.lock().unwrap().presented(free);
    }
    if !results.is_null() {
        // SAFETY: one result per swapchain.
        unsafe { *results = result };
    }
    result
}
