//! Bounded offscreen Vulkan graphics renderer. Native window policy supplies Painter
//! operations; neither the API nor the scene depends on Linux, DRM or Mesa.
//! The present adapter still owns scanout. A readback fence is not a display fence.
use anyhow::{Context, Result, bail, ensure};
use ash::vk;
use noto_sans_mono_bitmap::{FontWeight, RasterHeight, get_raster};
use oscar_desktop::canvas::{Canvas, Painter, Rect, char_w, notdef_box};
use oscar_desktop::server::Server;
use std::{ffi::CStr, ops::Range, path::Path, sync::atomic::{AtomicU64, Ordering}, time::Instant};

#[doc(hidden)]
pub mod power_protocol;

/// Window snapshots stay within the window server's pixel budget.
pub use oscar_desktop::server::TOTAL_PIXELS;
/// Window pixels, then the title bars' glyphs or masks: at most 16 windows of about 40 Ki words.
const MAX_WORDS: usize = TOTAL_PIXELS + 1024 * 1024;
const MAX_DRAWS: usize = 8192;
const MAX_UPLOAD_RANGES: usize = MAX_DRAWS;
/// Client surfaces the renderer reads in place at once (desktop/gpu/ZERO-COPY.md): one per window's surface.
pub const MAX_SURFACES: usize = 64;
/// A bounded upload allocation, independent of output dimensions. The actual
/// frame owns these words; no client mapping is aliased into GPU memory.
fn upload_capacity(words: usize) -> Result<u64> {
    ensure!(words <= MAX_WORDS, "composition upload exceeds recording bound");
    let bytes = words.checked_mul(4).context("upload byte count overflow")?;
    let capacity = bytes.max(4096).checked_next_power_of_two().context("upload capacity overflow")?;
    Ok(capacity.min(MAX_WORDS * 4) as u64)
}
static NEXT_FRAME: AtomicU64 = AtomicU64::new(0);
const WAIT_NS: u64 = 500_000_000;
/// How long one turn of the window server waits for a frame before going back to its clients: a whole normal frame.
pub const TURN_WAIT_NS: u64 = 20_000_000;
const FORMAT: vk::Format = vk::Format::B8G8R8A8_UNORM;
const VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/quad.vert.spv"));
const FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/quad.frag.spv"));

/// What became of a frame: done, or still on the GPU. Late isn't a failure: the frame is left in flight, and everything
/// the GPU may touch stays as it is until a later wait says Done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Done,
    Late,
}
struct Draw {
    push: [u32; 12],
    clip: Rect,
    /// 0: the frame's own words; n: the client surface `Frame::surfaces[n - 1]`, read in place.
    set: u32,
}
#[derive(Clone, Copy)]
struct WindowWords {
    canvas: u64,
    generation: u64,
    at: usize,
    len: usize,
    width: u32,
    height: u32,
}
#[derive(Default)]
struct UploadState { last: Option<(u64, u64)> }
impl UploadState {
    fn full(&self, frame: &Frame) -> bool {
        frame.full_upload || !self.last.is_some_and(|(id, epoch)| id == frame.id
            && (epoch == frame.epoch || epoch == frame.epoch.wrapping_sub(1)))
    }
    fn commit(&mut self, frame: &Frame) { self.last = Some((frame.id, frame.epoch)); }
}
/// CPU command recording has fixed limits and owns its upload data. A client cannot
/// change a surface after recording and race the GPU's read of that snapshot.
pub struct Frame {
    width: u32,
    height: u32,
    words: Vec<u32>,
    draws: Vec<Draw>,
    failed: bool,
    id: u64,
    epoch: u64,
    used: usize,
    previous_windows: Vec<WindowWords>,
    windows: Vec<WindowWords>,
    window_index: usize,
    cache_recording: bool,
    changed: Vec<Range<usize>>,
    full_upload: bool,
    /// The imported client surfaces this frame's draws read, by the key the renderer imported them under.
    surfaces: Vec<u64>,
    /// Windows drawn from an imported surface (`set_direct`): window, key, width, height.
    direct: Vec<(u32, u64, u32, u32)>,
}
impl Frame {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        ensure!(
            width > 0
                && height > 0
                && width <= 4096
                && height <= 4096,
            "invalid frame dimensions"
        );
        Ok(Self {
            width,
            height,
            words: Vec::new(),
            draws: Vec::new(),
            failed: false,
            id: NEXT_FRAME.fetch_add(1, Ordering::Relaxed),
            epoch: 0,
            used: 0,
            previous_windows: Vec::new(),
            windows: Vec::new(),
            window_index: 0,
            cache_recording: true,
            changed: Vec::new(),
            full_upload: false,
            surfaces: Vec::new(),
            direct: Vec::new(),
        })
    }
    pub fn reset(&mut self) {
        // Reuse only the previous frame's exact canvas/offset layout. These
        // words are ours, never an Arc of client-writable pixels.
        self.epoch = self.epoch.wrapping_add(1);
        self.used = 0;
        std::mem::swap(&mut self.previous_windows, &mut self.windows);
        self.windows.clear();
        self.window_index = 0;
        self.cache_recording = true;
        self.changed.clear();
        self.full_upload = false;
        self.draws.clear();
        self.surfaces.clear();
        self.failed = false;
    }
    /// The windows the next paint draws from imported surfaces, as (window, key, width, height); every other window
    /// is copied from its `front`. Kept until set again.
    pub fn set_direct(&mut self, windows: &[(u32, u64, u32, u32)]) {
        self.direct.clear();
        if self.direct.try_reserve(windows.len()).is_ok() {
            self.direct.extend_from_slice(windows);
        }
    }
    /// Draws a window from a client surface the renderer has imported under `key` (`Renderer::import_surface`),
    /// `width` x `height` pixels at `x`, `y`, read in place by the GPU: no copy into this frame's words. The surface
    /// must stay as it is until the frame is done.
    pub fn surface(&mut self, key: u64, width: u32, height: u32, x: i32, y: i32) {
        let index = match self.surfaces.iter().position(|&k| k == key) {
            Some(index) => index,
            None if self.surfaces.len() < MAX_SURFACES && self.surfaces.try_reserve(1).is_ok() => {
                self.surfaces.push(key);
                self.surfaces.len() - 1
            }
            None => {
                self.failed = true;
                return;
            }
        };
        let before = self.draws.len();
        self.draw(Rect::new(x, y, width, height), self.bounds(), 0, 1, 0, width);
        if self.draws.len() > before {
            self.draws.last_mut().unwrap().set = index as u32 + 1;
        }
    }
    pub fn check(&self) -> Result<()> {
        ensure!(
            !self.failed && self.used <= self.words.len() && self.used <= MAX_WORDS,
            "composition exceeds bounded recording storage"
        );
        Ok(())
    }
    fn reserve_words(&mut self, n: usize) -> Option<usize> {
        if n > MAX_WORDS.saturating_sub(self.used) {
            self.failed = true;
            return None;
        }
        let at = self.used;
        let end = at + n;
        if end > self.words.len() {
            if self.words.try_reserve(end - self.words.len()).is_err() {
                self.failed = true;return None;
            }
            self.words.resize(end, 0);
        }
        self.used = end;
        Some(at)
    }
    fn changed(&mut self, range: Range<usize>) {
        if self.full_upload || range.is_empty() { return; }
        if let Some(last) = self.changed.last_mut() {
            if range.start <= last.end && range.end >= last.start {
                last.start = last.start.min(range.start);last.end = last.end.max(range.end);return;
            }
        }
        if self.changed.len() == MAX_UPLOAD_RANGES || self.changed.try_reserve(1).is_err() {
            self.full_upload = true;self.changed.clear();
        } else { self.changed.push(range); }
    }
    fn upload(&mut self, words: impl IntoIterator<Item = u32>, n: usize) -> Option<u32> {
        let at = self.reserve_words(n)?;
        let mut words = words.into_iter();
        for target in &mut self.words[at..at+n] {
            let Some(word) = words.next() else { self.failed = true;return None; };
            *target = word;
        }
        if words.next().is_some() { self.failed = true;return None; }
        self.changed(at..at+n);
        Some(at as u32)
    }
    fn window_words(&mut self, source: &Canvas) -> Option<u32> {
        let n = source.pixels().len();let at = self.reserve_words(n)?;
        let previous = self.previous_windows.get(self.window_index).copied().filter(|p|
            p.canvas == source.id() && p.at == at && p.len == n
            && p.width == source.width() && p.height == source.height());
        self.window_index += 1;
        // The measured native cell path copied a whole window twice per frame.
        // results/continuing-work-20261107/native-first-baseline-20261108/NATIVE-GRAPHICS-PERFORMANCE.md
        match previous.and_then(|p| source.changes_since(p.generation)) {
            Some(rects) => {
                for rect in rects.copied().map(|r|r.intersect(source.bounds())).filter(|r|r.w!=0&&r.h!=0) {
                    if rect.x == 0 && rect.w == source.width() {
                        let begin=rect.y as usize*source.width() as usize;
                        let end=begin+rect.h as usize*source.width() as usize;
                        self.words[at+begin..at+end].copy_from_slice(&source.pixels()[begin..end]);
                        self.changed(at+begin..at+end);
                        continue;
                    }
                    for y in rect.y as usize..rect.y as usize+rect.h as usize {
                        let begin=y*source.width() as usize+rect.x as usize;let end=begin+rect.w as usize;
                        self.words[at+begin..at+end].copy_from_slice(&source.pixels()[begin..end]);
                        self.changed(at+begin..at+end);
                    }
                }
            }
            None => {
                self.words[at..at+n].copy_from_slice(source.pixels());self.changed(at..at+n);
            }
        }
        if self.cache_recording {
            if self.windows.len() == MAX_DRAWS || self.windows.try_reserve(1).is_err() { self.cache_recording=false; }
            else { self.windows.push(WindowWords { canvas:source.id(),generation:source.generation(),at,len:n,width:source.width(),height:source.height() }); }
        }
        Some(at as u32)
    }
    fn draw(&mut self, rect: Rect, clip: Rect, color: u32, mode: u32, offset: u32, stride: u32) {
        let clip = clip.intersect(rect).intersect(self.bounds());
        if clip.w == 0 || clip.h == 0 {
            return;
        }
        if self.draws.len() == MAX_DRAWS || self.draws.try_reserve(1).is_err() {
            self.failed = true;
            return;
        }
        self.draws.push(Draw {
            push: [
                rect.x as u32,
                rect.y as u32,
                rect.w,
                rect.h,
                self.width,
                self.height,
                color,
                mode,
                offset,
                stride,
                0,
                0,
            ],
            clip,
            set: 0,
        });
    }
}
impl Painter for Frame {
    fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }
    fn fill(&mut self, rect: Rect, color: u32) {
        self.draw(rect, self.bounds(), color & 0xffffff, 0, 0, 0);
    }
    fn desktop(&mut self, color: u32) {
        self.draw(self.bounds(), self.bounds(), color, 3, 0, 0);
    }
    fn window(&mut self, id: u32, front: &Canvas, x: i32, y: i32) {
        // A surface of another size is from before a resize: the window's `front` is what it shows.
        let direct = self.direct.iter().find(|d| d.0 == id && (d.2, d.3) == (front.width(), front.height())).copied();
        match direct {
            Some((_, key, width, height)) => self.surface(key, width, height, x, y),
            None => self.blit(front, x, y),
        }
    }
    fn blit(&mut self, source: &Canvas, x: i32, y: i32) {
        if let Some(offset) = self.window_words(source) {
            self.draw(
                Rect::new(x, y, source.width(), source.height()),
                self.bounds(),
                0,
                1,
                offset,
                source.width(),
            );
        }
    }
    fn mask(
        &mut self,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        coverage: &[u8],
        color: u32,
        clip: Rect,
    ) {
        let n = width as usize * height as usize;
        if coverage.len() < n {
            return;
        }
        let words = coverage[..n].iter().map(|&a| (color & 0xffffff) | ((a as u32) << 24));
        if let Some(offset) = self.upload(words, n) {
            self.draw(Rect::new(x, y, width, height), clip, 0, 2, offset, width);
        }
    }
    fn text(&mut self, x: i32, y: i32, text: &str, color: u32, clip: Rect) {
        let mut x = x;
        for ch in text.chars() {
            if x as i64 >= clip.x as i64 + clip.w as i64 {
                break;
            }
            if let Some(glyph) = get_raster(ch, FontWeight::Regular, RasterHeight::Size16) {
                let n = glyph.width() * glyph.height();
                let words = glyph
                    .rows()
                    .flat_map(|r| r.iter().map(|&a| (color & 0xffffff) | ((a as u32) << 24)));
                if let Some(offset) = self.upload(words, n) {
                    self.draw(
                        Rect::new(x, y, glyph.width() as u32, glyph.height() as u32),
                        clip,
                        0,
                        2,
                        offset,
                        glyph.width() as u32,
                    );
                }
            } else {
                notdef_box(self, x, y, color, clip);
            }
            x = x.saturating_add(char_w());
        }
    }
}

/// A renderer-owned process mapping of imported native Memory. It is separate
/// from the application's window/scanout mapping, including during teardown.
struct NativeMapping {
    memory: dross_rt::Handle,
    at: u64,
    bytes: u64,
}
impl NativeMapping {
    fn alias(pointer: *mut u8, bytes: u64) -> Result<Self> {
        use dross_rt::sys;
        let (memory, offset, remaining) = sys::vm_memory(pointer as u64)
            .map_err(|error| anyhow::anyhow!("native import authority: {error:?}"))?;
        if remaining < bytes {
            let _ = sys::close(memory);
            bail!("native import exceeds the original mapping");
        }
        // Host-pointer imports need a granule-aligned address (16 KiB on Apple
        // GPUs). Map anywhere, then move to the aligned address just above or
        // below, which overlaps the range just freed.
        const GRANULE: u64 = 16384;
        let flags = dross_abi::vm::READ | dross_abi::vm::WRITE;
        let at = match sys::vm_map(memory, offset, bytes, 0, flags) {
            Ok(at) => at,
            Err(error) => {
                let _ = sys::close(memory);
                bail!("native import alias: {error:?}");
            }
        };
        if at % GRANULE == 0 {
            return Ok(Self { memory, at, bytes });
        }
        let _ = sys::vm_unmap(at, bytes);
        for aligned in [at.next_multiple_of(GRANULE), at - at % GRANULE] {
            if let Ok(placed) = sys::vm_map(memory, offset, bytes, aligned, flags) {
                if placed == aligned {
                    return Ok(Self { memory, at: placed, bytes });
                }
                let _ = sys::vm_unmap(placed, bytes);
            }
        }
        match sys::vm_map(memory, offset, bytes, 0, flags) {
            Ok(at) => Ok(Self { memory, at, bytes }),
            Err(error) => {
                let _ = sys::close(memory);
                bail!("native import alias: {error:?}");
            }
        }
    }
}
impl Drop for NativeMapping {
    fn drop(&mut self) {
        let _ = dross_rt::sys::vm_unmap(self.at, self.bytes);
        let _ = dross_rt::sys::close(self.memory);
    }
}
#[derive(Default)]
struct Buffer {
    handle: vk::Buffer,
    memory: vk::DeviceMemory,
    mapped: *mut u8,
    imported: bool,
    native: Option<NativeMapping>,
    bytes: u64,
}
/// One queue and one bounded submission in flight. All waits have a finite timeout.
pub struct Renderer {
    entry: Option<ash::Entry>,
    instance: ash::Instance,
    device: ash::Device,
    queue: vk::Queue,
    pool: vk::CommandPool,
    cb: vk::CommandBuffer,
    fence: vk::Fence,
    descriptor_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    descriptor: vk::DescriptorSet,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pass: vk::RenderPass,
    image: vk::Image,
    image_memory: vk::DeviceMemory,
    view: vk::ImageView,
    framebuffer: vk::Framebuffer,
    shaders: Vec<vk::ShaderModule>,
    upload: Buffer,
    readback: Buffer,
    width: u32,
    height: u32,
    poisoned: bool,
    in_flight: bool,
    pub device_name: String,
    pub imported_alignment: u64,
    physical_device: vk::PhysicalDevice,
    external_host: bool,
    output_pitch: u32,
    clockwise: bool,
    /// Output pixels per logical pixel in each direction (integer replication).
    scale: u32,
    upload_state: UploadState,
    /// Client surfaces imported for reading in place, each with its own descriptor set.
    surfaces: Vec<ImportedSurface>,
    surface_pool: vk::DescriptorPool,
}
struct ImportedSurface {
    key: u64,
    buffer: Buffer,
    set: vk::DescriptorSet,
}
impl Renderer {
    /// library is only a loader location (e.g. MoltenVK for host correctness tests).
    /// On Oscar, None uses the Vulkan loader and gpud's normal DRM shim.
    pub fn new(width: u32, height: u32, bus: Option<u32>, library: Option<&Path>) -> Result<Self> {
        Self::create(width, height, bus, library, false, 1)
    }
    /// Logical `width` x `height` frames on an output `scale` times larger in
    /// each direction, each logical pixel replicated as the CPU compositor does.
    pub fn new_scaled(width: u32, height: u32, scale: u32, bus: Option<u32>, library: Option<&Path>) -> Result<Self> {
        Self::create(width, height, bus, library, false, scale)
    }
    /// Clockwise quarter-turn into a portrait panel, preserving logical window
    /// coordinates. Rasterization, clipping and the final copy remain on GPU.
    pub fn new_rotated(width: u32, height: u32, bus: Option<u32>, library: Option<&Path>) -> Result<Self> {
        Self::create(width, height, bus, library, true, 1)
    }
    fn output_dimensions(&self) -> (u32, u32) {
        let (width, height) = if self.clockwise { (self.height, self.width) } else { (self.width, self.height) };
        (width * self.scale, height * self.scale)
    }
    fn create(width: u32, height: u32, bus: Option<u32>, library: Option<&Path>, clockwise: bool, scale: u32) -> Result<Self> {
        ensure!(
            width > 0
                && height > 0
                && (1..=4).contains(&scale)
                && width * scale <= 4096
                && height * scale <= 4096,
            "invalid target dimensions"
        );
        // SAFETY: ash owns the dynamic library for the instance's whole lifetime.
        #[cfg(not(target_os = "dross"))]
        let entry = unsafe {
            match library {
                Some(p) => ash::Entry::load_from(p)?,
                None => ash::Entry::load()?,
            }
        };
        #[cfg(target_os = "dross")]
        let entry = {
            ensure!(library.is_none(), "native Vulkan uses the driver the platform grants");
            dross_native_vulkan::entry().map_err(anyhow::Error::msg)?
        };
        let mut extensions = Vec::new();
        let mut flags = vk::InstanceCreateFlags::empty();
        // SAFETY: loader enumeration has no instance dependencies.
        let available = unsafe { entry.enumerate_instance_extension_properties(None)? };
        if available.iter().any(|e| unsafe { CStr::from_ptr(e.extension_name.as_ptr()) } == ash::khr::portability_enumeration::NAME) {
            extensions.push(ash::khr::portability_enumeration::NAME.as_ptr());
            flags |= vk::InstanceCreateFlags::ENUMERATE_PORTABILITY_KHR;
        }
        let app = vk::ApplicationInfo::default()
            .application_name(c"Oscar compositor")
            .api_version(vk::API_VERSION_1_1);
        let instance = unsafe {
            entry.create_instance(
                &vk::InstanceCreateInfo::default()
                    .application_info(&app)
                    .flags(flags)
                    .enabled_extension_names(&extensions),
                None,
            )?
        };
        let selection = (|| -> Result<_> {
            for pdev in unsafe { instance.enumerate_physical_devices()? } {
                let props = unsafe { instance.get_physical_device_properties(pdev) };
                let name = unsafe { CStr::from_ptr(props.device_name.as_ptr()) }
                    .to_string_lossy()
                    .into_owned();
                if let Some(bus) = bus {
                    let mut pci = vk::PhysicalDevicePCIBusInfoPropertiesEXT::default();
                    unsafe {
                        instance.get_physical_device_properties2(
                            pdev,
                            &mut vk::PhysicalDeviceProperties2::default().push_next(&mut pci),
                        )
                    };
                    if pci.pci_bus != bus {
                        continue;
                    }
                }
                let families =
                    unsafe { instance.get_physical_device_queue_family_properties(pdev) };
                if let Some(qfi) = families.iter().position(|q| {
                    q.queue_count > 0 && q.queue_flags.contains(vk::QueueFlags::GRAPHICS)
                }) {
                    let format =
                        unsafe { instance.get_physical_device_format_properties(pdev, FORMAT) };
                    ensure!(
                        format.optimal_tiling_features.contains(
                            vk::FormatFeatureFlags::COLOR_ATTACHMENT
                                | vk::FormatFeatureFlags::TRANSFER_SRC
                        ),
                        "B8G8R8A8 target unsupported"
                    );
                    return Ok((pdev, qfi as u32, name));
                }
            }
            bail!("no matching Vulkan graphics queue")
        })();
        let (pdev, qfi, name) = match selection {
            Ok(s) => s,
            Err(e) => {
                unsafe { instance.destroy_instance(None) };
                return Err(e);
            }
        };
        let priority = [1.0];
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(qfi)
            .queue_priorities(&priority)];
        let mut device_extensions = Vec::new();
        let mut external_host = false;
        for ext in unsafe { instance.enumerate_device_extension_properties(pdev)? } {
            if unsafe { CStr::from_ptr(ext.extension_name.as_ptr()) }
                == ash::ext::external_memory_host::NAME
            {
                external_host = true;
                device_extensions.push(ash::ext::external_memory_host::NAME.as_ptr());
            }
            if unsafe { CStr::from_ptr(ext.extension_name.as_ptr()) }
                == ash::khr::portability_subset::NAME
            {
                device_extensions.push(ash::khr::portability_subset::NAME.as_ptr());
            }
        }
        let device = match unsafe {
            instance.create_device(
                pdev,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queues)
                    .enabled_extension_names(&device_extensions),
                None,
            )
        } {
            Ok(d) => d,
            Err(e) => {
                unsafe { instance.destroy_instance(None) };
                return Err(e.into());
            }
        };
        let queue = unsafe { device.get_device_queue(qfi, 0) };
        let mut r = Self {
            entry: Some(entry),
            instance,
            device,
            queue,
            pool: vk::CommandPool::null(),
            cb: vk::CommandBuffer::null(),
            fence: vk::Fence::null(),
            descriptor_layout: vk::DescriptorSetLayout::null(),
            descriptor_pool: vk::DescriptorPool::null(),
            descriptor: vk::DescriptorSet::null(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            pass: vk::RenderPass::null(),
            image: vk::Image::null(),
            image_memory: vk::DeviceMemory::null(),
            view: vk::ImageView::null(),
            framebuffer: vk::Framebuffer::null(),
            shaders: Vec::new(),
            upload: Buffer::default(),
            readback: Buffer::default(),
            width,
            height,
            poisoned: false,
            in_flight: false,
            device_name: name,
            imported_alignment: 0,
            physical_device: pdev,
            external_host,
            output_pitch: if clockwise { height } else { width * scale },
            clockwise,
            scale,
            upload_state: UploadState::default(),
            surfaces: Vec::new(),
            surface_pool: vk::DescriptorPool::null(),
        };
        r.initialize(pdev, qfi)?;
        Ok(r)
    }
    fn memory_type(
        &self,
        pdev: vk::PhysicalDevice,
        bits: u32,
        flags: vk::MemoryPropertyFlags,
    ) -> Result<u32> {
        let mem = unsafe { self.instance.get_physical_device_memory_properties(pdev) };
        (0..mem.memory_type_count)
            .find(|i| {
                bits & (1 << i) != 0 && mem.memory_types[*i as usize].property_flags.contains(flags)
            })
            .context("compatible memory type")
    }
    fn buffer(
        &self,
        pdev: vk::PhysicalDevice,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<Buffer> {
        let d = &self.device;
        let handle = unsafe {
            d.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(size)
                    .usage(usage)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE),
                None,
            )?
        };
        let mut b = Buffer {
            handle,
            bytes: size,
            ..Buffer::default()
        };
        let result = (|| -> Result<()> {
            let requirements = unsafe { d.get_buffer_memory_requirements(handle) };
            let ty = self.memory_type(
                pdev,
                requirements.memory_type_bits,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )?;
            b.memory = unsafe {
                d.allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(requirements.size)
                        .memory_type_index(ty),
                    None,
                )?
            };
            unsafe {
                d.bind_buffer_memory(handle, b.memory, 0)?;
                b.mapped = d
                    .map_memory(b.memory, 0, size, vk::MemoryMapFlags::empty())?
                    .cast();
            }
            Ok(())
        })();
        if let Err(e) = result {
            unsafe {
                d.destroy_buffer(b.handle, None);
                if b.memory != vk::DeviceMemory::null() {
                    d.free_memory(b.memory, None);
                }
            }
            return Err(e);
        }
        Ok(b)
    }
    /// Import server-owned native Memory as the GPU transfer destination.
    /// The driver retains its own fd, CPU mapping and IOMMU mapping through the
    /// last completion fence, independently of the exporting process.
    ///
    /// # Safety
    /// `pointer..pointer+bytes` must be a writable native Memory mapping during
    /// this call. The renderer then owns an independent alias; do not change its
    /// contents while rendering. Reuse only after render returns successfully
    /// (a finite GPU completion fence).
    pub unsafe fn import_output(&mut self, pointer: *mut u8, bytes: u64, pitch: u32) -> Result<()> {
        let (width, height) = self.output_dimensions();
        ensure!(
            !self.poisoned && !self.in_flight && self.external_host,
            "external host memory unsupported"
        );
        ensure!(
            pitch >= width
                && pitch <= 8192
                && bytes <= 64 << 20
                && bytes >= pitch as u64 * height as u64 * 4,
            "output mapping too small"
        );
        let (replacement, align) = unsafe { self.import_host(pointer, bytes, vk::BufferUsageFlags::TRANSFER_DST)? };
        let old = core::mem::replace(&mut self.readback, replacement);
        let d = &self.device;
        unsafe {
            if !old.imported && !old.mapped.is_null() {
                d.unmap_memory(old.memory);
            }
            d.destroy_buffer(old.handle, None);
            d.free_memory(old.memory, None);
        }
        self.output_pitch = pitch;
        self.imported_alignment = align;
        Ok(())
    }
    /// A buffer over native Memory mapped at `pointer`, imported as host memory: a granule-aligned alias of the
    /// mapping, which the buffer keeps. Shared by the scanout (`import_output`) and client surfaces.
    ///
    /// # Safety
    /// As `import_output`: `pointer..pointer+bytes` must be a native Memory mapping during this call.
    unsafe fn import_host(&self, pointer: *mut u8, bytes: u64, usage: vk::BufferUsageFlags) -> Result<(Buffer, u64)> {
        let mapping = NativeMapping::alias(pointer, bytes)?;
        let pointer = mapping.at as *mut u8;
        let mut props = vk::PhysicalDeviceExternalMemoryHostPropertiesEXT::default();
        unsafe {
            self.instance.get_physical_device_properties2(
                self.physical_device,
                &mut vk::PhysicalDeviceProperties2::default().push_next(&mut props),
            );
        }
        let align = props.min_imported_host_pointer_alignment.max(1);
        ensure!(
            (pointer as u64).is_multiple_of(align) && bytes.is_multiple_of(align),
            "host memory alignment {align} required"
        );
        let d = &self.device;
        let mut external = vk::ExternalMemoryBufferCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT);
        let handle = unsafe {
            d.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(bytes)
                    .usage(usage)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE)
                    .push_next(&mut external),
                None,
            )?
        };
        let mut replacement = Buffer {
            handle,
            mapped: pointer,
            imported: true,
            native: Some(mapping),
            bytes,
            ..Buffer::default()
        };
        let result = (|| -> Result<()> {
            let requirements = unsafe { d.get_buffer_memory_requirements(handle) };
            ensure!(
                requirements.size <= bytes,
                "native mapping must cover Vulkan requirement {}",
                requirements.size
            );
            let loader = ash::ext::external_memory_host::Device::new(&self.instance, d);
            let mut host = vk::MemoryHostPointerPropertiesEXT::default();
            unsafe {
                (loader.fp().get_memory_host_pointer_properties_ext)(
                    d.handle(),
                    vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT,
                    pointer.cast(),
                    &mut host,
                )
                .result()?;
            }
            let ty = self.memory_type(
                self.physical_device,
                host.memory_type_bits & requirements.memory_type_bits,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )?;
            let mut import = vk::ImportMemoryHostPointerInfoEXT::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT)
                .host_pointer(pointer.cast());
            replacement.memory = unsafe {
                d.allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(bytes)
                        .memory_type_index(ty)
                        .push_next(&mut import),
                    None,
                )?
            };
            unsafe {
                d.bind_buffer_memory(handle, replacement.memory, 0)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            unsafe {
                d.destroy_buffer(handle, None);
                if replacement.memory != vk::DeviceMemory::null() {
                    d.free_memory(replacement.memory, None);
                }
            }
            return Err(error);
        }
        Ok((replacement, align))
    }
    /// Imports a client surface to be read in place (desktop/gpu/ZERO-COPY.md) under `key`, which `Frame::surface`
    /// names. Fails, leaving the window to be copied as before, where the memory can't be imported (not contiguous,
    /// or not granule-aligned) or `MAX_SURFACES` are imported. A key already imported stays as it is.
    ///
    /// # Safety
    /// `pointer..pointer+bytes` must be a mapping of the surface's native Memory during this call. The renderer then
    /// holds its own alias, which a frame may read until it is done; `forget_surface` lets it go.
    pub unsafe fn import_surface(&mut self, key: u64, pointer: *mut u8, bytes: u64) -> Result<()> {
        ensure!(!self.poisoned && self.external_host, "external host memory unsupported");
        if self.surfaces.iter().any(|s| s.key == key) {
            return Ok(());
        }
        ensure!(self.surfaces.len() < MAX_SURFACES, "too many imported surfaces");
        self.surfaces.try_reserve(1)?;
        let (buffer, _) = unsafe { self.import_host(pointer, bytes, vk::BufferUsageFlags::STORAGE_BUFFER)? };
        let d = &self.device;
        let set = match unsafe {
            d.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.surface_pool)
                    .set_layouts(&[self.descriptor_layout]),
            )
        } {
            Ok(sets) => sets[0],
            Err(error) => {
                unsafe { self.destroy_buffer(buffer) };
                return Err(error.into());
            }
        };
        let info = [vk::DescriptorBufferInfo::default().buffer(buffer.handle).range(buffer.bytes)];
        unsafe {
            d.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&info)],
                &[],
            );
        }
        self.surfaces.push(ImportedSurface { key, buffer, set });
        Ok(())
    }
    /// Lets go of an imported surface. Only between frames: one in flight may still read it.
    pub fn forget_surface(&mut self, key: u64) -> Result<()> {
        ensure!(!self.in_flight, "a frame is in flight");
        if let Some(index) = self.surfaces.iter().position(|s| s.key == key) {
            let surface = self.surfaces.swap_remove(index);
            unsafe {
                let _ = self.device.free_descriptor_sets(self.surface_pool, &[surface.set]);
                self.destroy_buffer(surface.buffer);
            }
        }
        Ok(())
    }
    /// Whether this device imports host memory, which reading surfaces in place needs.
    pub fn imports_host_memory(&self) -> bool {
        self.external_host && !self.poisoned
    }
    /// The keys of the surfaces imported now.
    pub fn surface_keys(&self) -> Vec<u64> {
        self.surfaces.iter().map(|s| s.key).collect()
    }
    /// Whether a surface is imported under `key`.
    pub fn has_surface(&self, key: u64) -> bool {
        self.surfaces.iter().any(|s| s.key == key)
    }
    unsafe fn destroy_buffer(&self, buffer: Buffer) {
        let d = &self.device;
        unsafe {
            if !buffer.imported && !buffer.mapped.is_null() {
                d.unmap_memory(buffer.memory);
            }
            d.destroy_buffer(buffer.handle, None);
            d.free_memory(buffer.memory, None);
        }
        drop(buffer.native);
    }
    fn initialize(&mut self, pdev: vk::PhysicalDevice, qfi: u32) -> Result<()> {
        let (output_width, output_height) = self.output_dimensions();
        let d = &self.device;
        self.pool = unsafe {
            d.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(qfi)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )?
        };
        self.cb = unsafe {
            d.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(self.pool)
                    .command_buffer_count(1),
            )?[0]
        };
        self.fence = unsafe { d.create_fence(&vk::FenceCreateInfo::default(), None)? };
        self.upload = self.buffer(
            pdev,
            if cfg!(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")) { 4096 } else { (MAX_WORDS * 4) as u64 },
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        self.readback = self.buffer(
            pdev,
            output_width as u64 * output_height as u64 * 4,
            vk::BufferUsageFlags::TRANSFER_DST,
        )?;
        let binding = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        self.descriptor_layout = unsafe {
            d.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&binding),
                None,
            )?
        };
        let sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)];
        self.descriptor_pool = unsafe {
            d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )?
        };
        self.descriptor = unsafe {
            d.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.descriptor_pool)
                    .set_layouts(&[self.descriptor_layout]),
            )?[0]
        };
        let info = [vk::DescriptorBufferInfo::default()
            .buffer(self.upload.handle)
            .range(self.upload.bytes)];
        unsafe {
            d.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(self.descriptor)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&info)],
                &[],
            );
        }
        let sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(MAX_SURFACES as u32)];
        self.surface_pool = unsafe {
            d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .flags(vk::DescriptorPoolCreateFlags::FREE_DESCRIPTOR_SET)
                    .max_sets(MAX_SURFACES as u32)
                    .pool_sizes(&sizes),
                None,
            )?
        };
        let range = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            .size(48)];
        self.layout = unsafe {
            d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&[self.descriptor_layout])
                    .push_constant_ranges(&range),
                None,
            )?
        };
        self.image = unsafe {
            d.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(FORMAT)
                    .extent(vk::Extent3D {
                        width: output_width,
                        height: output_height,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(
                        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
                    )
                    .sharing_mode(vk::SharingMode::EXCLUSIVE),
                None,
            )?
        };
        let requirements = unsafe { d.get_image_memory_requirements(self.image) };
        let ty = self.memory_type(
            pdev,
            requirements.memory_type_bits,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )?;
        self.image_memory = unsafe {
            d.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(requirements.size)
                    .memory_type_index(ty),
                None,
            )?
        };
        unsafe {
            d.bind_image_memory(self.image, self.image_memory, 0)?;
        }
        let subresource = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        self.view = unsafe {
            d.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(self.image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(FORMAT)
                    .subresource_range(subresource),
                None,
            )?
        };
        let attachments = [vk::AttachmentDescription::default()
            .format(FORMAT)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)];
        let color = [vk::AttachmentReference::default()
            .attachment(0)
            .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)];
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
        self.pass = unsafe {
            d.create_render_pass(
                &vk::RenderPassCreateInfo::default()
                    .attachments(&attachments)
                    .subpasses(&subpasses)
                    .dependencies(&dependencies),
                None,
            )?
        };
        self.framebuffer = unsafe {
            d.create_framebuffer(
                &vk::FramebufferCreateInfo::default()
                    .render_pass(self.pass)
                    .attachments(&[self.view])
                    .width(output_width)
                    .height(output_height)
                    .layers(1),
                None,
            )?
        };
        for code in [VERT, FRAG] {
            let words = ash::util::read_spv(&mut std::io::Cursor::new(code))?;
            self.shaders.push(unsafe {
                d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)?
            });
        }
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.shaders[0])
                .name(c"main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(self.shaders[1])
                .name(c"main"),
        ];
        let vertex = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let samples = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let blend = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ZERO)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blending = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend);
        let dynamic = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamics = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic);
        let create = [vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&samples)
            .color_blend_state(&blending)
            .dynamic_state(&dynamics)
            .layout(self.layout)
            .render_pass(self.pass)];
        self.pipeline = unsafe {
            d.create_graphics_pipelines(vk::PipelineCache::null(), &create, None)
                .map_err(|(created, e)| {
                    for pipeline in created {
                        if pipeline != vk::Pipeline::null() {
                            d.destroy_pipeline(pipeline, None);
                        }
                    }
                    e
                })?[0]
        };
        Ok(())
    }
    /// Complete this renderer's only possible submission before releasing any
    /// imported output or Vulkan objects. A timeout retains all backing.
    /// Checks what the window server doesn't use and other programs do: submits with no command buffers, which is what
    /// waiting for the device to be idle makes, and semaphores. RADV turns a failure of these into a lost device.
    pub fn check_queue_sync(&mut self) -> Result<()> {
        self.drain()?;
        let d = &self.device;
        // SAFETY: objects of this device, with nothing else using its queue or `cb`, which `drain` has seen finish.
        unsafe {
            let wait = |fence: vk::Fence, what: &str| -> Result<()> {
                d.wait_for_fences(&[fence], true, WAIT_NS).with_context(|| format!("{what}: fence"))?;
                d.reset_fences(&[fence]).with_context(|| format!("{what}: reset"))
            };
            let semaphore = d.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
            let semaphores = [semaphore];
            let stages = [vk::PipelineStageFlags::ALL_COMMANDS];
            let begin = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::SIMULTANEOUS_USE);
            d.begin_command_buffer(self.cb, &begin)?;
            d.cmd_pipeline_barrier(
                self.cb,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()],
                &[],
                &[],
            );
            d.end_command_buffer(self.cb)?;
            let buffers = [self.cb];
            let result = (|| -> Result<()> {
                d.queue_submit(self.queue, &[], self.fence).context("empty submit")?;
                wait(self.fence, "empty submit")?;
                d.device_wait_idle().context("waiting for the device to be idle")?;
                let signal = vk::SubmitInfo::default().command_buffers(&buffers).signal_semaphores(&semaphores);
                let on_semaphore = vk::SubmitInfo::default().wait_semaphores(&semaphores).wait_dst_stage_mask(&stages);
                d.queue_submit(self.queue, &[signal], vk::Fence::null()).context("signal")?;
                d.queue_submit(self.queue, &[on_semaphore], self.fence).context("empty submit waiting")?;
                wait(self.fence, "empty submit waiting")?;
                let on_semaphore = on_semaphore.command_buffers(&buffers);
                d.queue_submit(self.queue, &[signal], vk::Fence::null()).context("signal")?;
                d.queue_submit(self.queue, &[on_semaphore], self.fence).context("submit waiting")?;
                wait(self.fence, "submit waiting")?;
                d.device_wait_idle().context("waiting for the device to be idle")?;
                Ok(())
            })();
            if result.is_err() {
                self.poisoned = true;
            } else {
                d.destroy_semaphore(semaphore, None);
            }
            result
        }
    }
    /// Submits `count` command buffers in one queue submission, each filling its own word of the readback buffer,
    /// and checks every word: a driver that splits a large submission must still run and complete all of it.
    pub fn check_command_batch(&mut self, count: u32) -> Result<()> {
        self.drain()?;
        ensure!(count > 0 && u64::from(count) * 4 <= self.readback.bytes, "command batch larger than the readback buffer");
        let words = self.readback.mapped.cast::<u32>();
        // SAFETY: the readback mapping holds at least `count` words and no GPU work is in flight.
        unsafe { std::ptr::write_bytes(words, 0, count as usize) };
        let d = &self.device;
        // SAFETY: objects of this device; nothing else uses its queue, pool or fence while this runs.
        unsafe {
            let buffers = d.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default().command_pool(self.pool).command_buffer_count(count),
            )?;
            let result = (|| -> Result<()> {
                for (i, &cb) in buffers.iter().enumerate() {
                    d.begin_command_buffer(cb, &vk::CommandBufferBeginInfo::default())?;
                    d.cmd_fill_buffer(cb, self.readback.handle, i as u64 * 4, 4, 0x5a00_0000 | i as u32);
                    d.cmd_pipeline_barrier(
                        cb,
                        vk::PipelineStageFlags::TRANSFER,
                        vk::PipelineStageFlags::HOST,
                        vk::DependencyFlags::empty(),
                        &[vk::MemoryBarrier::default()
                            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                            .dst_access_mask(vk::AccessFlags::HOST_READ)],
                        &[],
                        &[],
                    );
                    d.end_command_buffer(cb)?;
                }
                d.queue_submit(self.queue, &[vk::SubmitInfo::default().command_buffers(&buffers)], self.fence)
                    .context("batched submit")?;
                d.wait_for_fences(&[self.fence], true, WAIT_NS).context("batched submit: fence")?;
                d.reset_fences(&[self.fence])?;
                for i in 0..count {
                    let word = words.add(i as usize).read_volatile();
                    ensure!(word == 0x5a00_0000 | i, "command {i} of {count}: {word:#010x}");
                }
                Ok(())
            })();
            match &result {
                Ok(()) => d.free_command_buffers(self.pool, &buffers),
                Err(_) => self.poisoned = true,
            }
            result
        }
    }
    /// Waits for the frame in flight, if any. A timeout is only Late. Any other failure means the driver has given up on
    /// the GPU (gpud: no progress on the ring for 10 s), so this renderer is poisoned and its backing kept to process exit.
    pub fn wait(&mut self, timeout_ns: u64) -> Result<Progress> {
        ensure!(!self.poisoned, "renderer completion is uncertain");
        if self.in_flight {
            match unsafe { self.device.wait_for_fences(&[self.fence], true, timeout_ns) } {
                Ok(()) => self.in_flight = false,
                Err(vk::Result::TIMEOUT) => return Ok(Progress::Late),
                Err(error) => {
                    self.poisoned = true;
                    bail!("GPU stalled: {error:?}");
                }
            }
        }
        Ok(Progress::Done)
    }
    pub fn in_flight(&self) -> bool {
        self.in_flight
    }
    pub fn drain(&mut self) -> Result<()> {
        ensure!(self.wait(WAIT_NS)? == Progress::Done, "graphics fence not done within {} ms", WAIT_NS / 1_000_000);
        Ok(())
    }
    /// Submits a frame and waits for it, for programs with nothing else to do.
    pub fn render(&mut self, frame: &Frame) -> Result<&[u32]> {
        self.submit(frame)?;
        self.drain()?;
        Ok(self.output())
    }
    /// This renderer's device is gone (its GPU owner restarted): dropping it then leaks its Vulkan objects, as for a
    /// poisoned one, instead of destroying each through a connection that will never answer. Destroying them
    /// blocked windowd for good after a reconnect (results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-1513).
    pub fn abandon(&mut self) {
        self.poisoned = true;
    }
    /// Finite hardware-check preparation. Imported output is never modified by
    /// this helper. The following actual GPU copy must overwrite every poison
    /// word before a compositor reference comparison can succeed.
    #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
    pub fn poison_readback_for_check(&mut self) -> Result<()> {
        ensure!(!self.in_flight && !self.poisoned && !self.readback.imported, "private completed readback required");
        ensure!(!self.readback.mapped.is_null() && self.readback.bytes % 4 == 0, "readback mapping missing");
        for word in 0..self.readback.bytes as usize / 4 {
            unsafe { self.readback.mapped.cast::<u32>().add(word).write_volatile(0x5a5a5a5a); }
        }
        dross_abi::io::device_fence();
        Ok(())
    }
    /// The last finished frame. Only meaningful once `wait` has said Done.
    pub fn output(&self) -> &[u32] {
        let (_, output_height) = self.output_dimensions();
        // SAFETY: the mapping holds this many pixels, and the fence shows the copy into it has finished.
        unsafe {
            std::slice::from_raw_parts(self.readback.mapped.cast(), self.output_pitch as usize * output_height as usize)
        }
    }
    /// Grow only after the preceding actual device fence has completed. TU's
    /// private24MiB aperture cannot cover the legacy36MiB upfront upload BO.
    /// Other providers retain that existing upfront allocation.
    fn ensure_upload(&mut self, used: usize) -> Result<()> {
        let needed = used.checked_mul(4).context("upload size overflow")? as u64;
        if needed <= self.upload.bytes { return Ok(()); }
        ensure!(!self.in_flight && !self.poisoned, "upload growth requires completed healthy owner");
        let capacity = upload_capacity(used)?;
        let replacement = self.buffer(self.physical_device, capacity, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let old = core::mem::replace(&mut self.upload, replacement);
        let info = [vk::DescriptorBufferInfo::default().buffer(self.upload.handle).range(self.upload.bytes)];
        unsafe {
            self.device.update_descriptor_sets(&[vk::WriteDescriptorSet::default()
                .dst_set(self.descriptor).dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER).buffer_info(&info)], &[]);
            self.device.unmap_memory(old.memory);
            self.device.destroy_buffer(old.handle, None);
            self.device.free_memory(old.memory, None);
        }
        // A replacement has no previous snapshot. The entire recorded frame
        // must be uploaded even if its CPU word layout otherwise matches.
        self.upload_state.last = None;
        Ok(())
    }
    /// Starts a frame. There can only be one in flight: wait for the last first.
    pub fn submit(&mut self, frame: &Frame) -> Result<()> {
        ensure!(!self.poisoned, "renderer lost; restart required");
        ensure!(!self.in_flight, "a frame is in flight");
        frame.check()?;
        ensure!(
            (frame.width, frame.height) == (self.width, self.height),
            "frame dimensions differ"
        );
        self.ensure_upload(frame.used)?;
        // Every surface a draw reads is imported, and holds what the draw reads.
        let mut sets = [vk::DescriptorSet::null(); MAX_SURFACES];
        for (index, key) in frame.surfaces.iter().enumerate() {
            let surface = self.surfaces.iter().find(|s| s.key == *key).context("surface not imported")?;
            sets[index] = surface.set;
            let needed = frame.draws.iter().filter(|d| d.set == index as u32 + 1).map(|d| {
                d.push[9] as u64 * d.push[3] as u64 * 4
            }).max().unwrap_or(0);
            ensure!(needed <= surface.buffer.bytes, "a draw reads past its surface");
        }
        let (output_width, output_height) = self.output_dimensions();
        let d = &self.device;
        // SAFETY: recording owns upload words; no preceding submission remains in flight.
        unsafe {
            if self.upload_state.full(frame) {
                std::ptr::copy_nonoverlapping(frame.words.as_ptr(), self.upload.mapped.cast(), frame.used);
            } else {
                for range in &frame.changed {
                    std::ptr::copy_nonoverlapping(frame.words.as_ptr().add(range.start), self.upload.mapped.cast::<u32>().add(range.start), range.len());
                }
            }
            d.reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty())?;
            d.begin_command_buffer(
                self.cb,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            let host = [vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::HOST_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_WRITE)];
            d.cmd_pipeline_barrier(
                self.cb,
                vk::PipelineStageFlags::HOST,
                vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &host,
                &[],
                &[],
            );
            let area = vk::Rect2D {
                offset: vk::Offset2D { x: 0, y: 0 },
                extent: vk::Extent2D {
                    width: output_width,
                    height: output_height,
                },
            };
            let clear = [vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: [0., 0., 0., 1.],
                },
            }];
            d.cmd_begin_render_pass(
                self.cb,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(self.pass)
                    .framebuffer(self.framebuffer)
                    .render_area(area)
                    .clear_values(&clear),
                vk::SubpassContents::INLINE,
            );
            d.cmd_bind_pipeline(self.cb, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            d.cmd_bind_descriptor_sets(
                self.cb,
                vk::PipelineBindPoint::GRAPHICS,
                self.layout,
                0,
                &[self.descriptor],
                &[],
            );
            d.cmd_set_viewport(
                self.cb,
                0,
                &[vk::Viewport {
                    x: 0.,
                    y: 0.,
                    width: output_width as f32,
                    height: output_height as f32,
                    min_depth: 0.,
                    max_depth: 1.,
                }],
            );
            let mut bound = 0;
            for draw in &frame.draws {
                if draw.set != bound {
                    let set = if draw.set == 0 { self.descriptor } else { sets[draw.set as usize - 1] };
                    d.cmd_bind_descriptor_sets(self.cb, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[set], &[]);
                    bound = draw.set;
                }
                let clip = if self.clockwise {
                    Rect::new(self.height as i32 - draw.clip.y - draw.clip.h as i32,
                        draw.clip.x, draw.clip.h, draw.clip.w)
                } else { draw.clip };
                // Clips are logical; the output is `scale` times larger.
                let scale = self.scale as i32;
                d.cmd_set_scissor(
                    self.cb,
                    0,
                    &[vk::Rect2D {
                        offset: vk::Offset2D {
                            x: clip.x * scale,
                            y: clip.y * scale,
                        },
                        extent: vk::Extent2D {
                            width: clip.w * self.scale,
                            height: clip.h * self.scale,
                        },
                    }],
                );
                let mut push = draw.push;
                push[10] = u32::from(self.clockwise);
                push[11] = self.scale;
                let bytes = std::slice::from_raw_parts(push.as_ptr().cast::<u8>(), 48);
                d.cmd_push_constants(
                    self.cb,
                    self.layout,
                    vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                    0,
                    bytes,
                );
                d.cmd_draw(self.cb, 6, 1, 0, 0);
            }
            d.cmd_end_render_pass(self.cb);
            let region = [vk::BufferImageCopy::default()
                .buffer_row_length(self.output_pitch)
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(vk::Extent3D {
                    width: output_width,
                    height: output_height,
                    depth: 1,
                })];
            d.cmd_copy_image_to_buffer(
                self.cb,
                self.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                self.readback.handle,
                &region,
            );
            let read = [vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::HOST_READ)];
            d.cmd_pipeline_barrier(
                self.cb,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &read,
                &[],
                &[],
            );
            d.end_command_buffer(self.cb)?;
            d.reset_fences(&[self.fence])?;
            let cbs = [self.cb];
            if let Err(e) = d.queue_submit(
                self.queue,
                &[vk::SubmitInfo::default().command_buffers(&cbs)],
                self.fence,
            ) {
                self.poisoned = true;
                return Err(e.into());
            }
            self.in_flight = true;
            self.upload_state.commit(frame);
        }
        Ok(())
    }
}
/// A window server's frames, one turn of its loop at a time, so a long job on the GPU costs frames and not its clients:
/// input and presents go on being served while a frame is late. Only a stalled GPU ends the turns, with an error.
#[derive(Default)]
pub struct Turns {
    late_since: Option<Instant>,
}
impl Turns {
    /// Finishes the frame in flight, or starts one if the scene has changed, and passes on what's finished.
    pub fn run(
        &mut self,
        renderer: &mut Renderer,
        frame: &mut Frame,
        server: &mut Server,
        present: impl FnOnce(&[u32]) -> Result<(), dross_rt::Error>,
    ) -> Result<(), dross_rt::Error> {
        let failed = |error: anyhow::Error| {
            eprintln!("windowd graphics: {error:#}");
            dross_rt::Error::NoResources
        };
        if !renderer.in_flight() {
            if !server.is_dirty() {
                return Ok(());
            }
            frame.reset();
            server.paint(frame).map_err(|_| dross_rt::Error::InvalidArgs)?;
            renderer.submit(frame).map_err(failed)?;
        }
        match renderer.wait(TURN_WAIT_NS).map_err(failed)? {
            Progress::Late => {
                if self.late_since.is_none() {
                    eprintln!("windowd graphics: frame late");
                    self.late_since = Some(Instant::now());
                }
                Ok(())
            }
            Progress::Done => {
                if let Some(since) = self.late_since.take() {
                    eprintln!("windowd graphics: frame done after {} ms", since.elapsed().as_millis());
                }
                present(renderer.output())
            }
        }
    }
}
impl Drop for Renderer {
    fn drop(&mut self) {
        // Do not free backing that a timed-out GPU may still access. The server must
        // exit. gpud retains imported and owned backing until its tracked fences finish.
        // No unbounded device_wait_idle on shutdown. A frame still in flight is the same case.
        if self.poisoned || self.in_flight {
            // The caller may drop its window/scanout now. Keep Vulkan's separate
            // CPU alias valid for worker threads until the process itself exits.
            if let Some(mapping) = self.readback.native.take() {
                core::mem::forget(mapping);
            }
            for surface in &mut self.surfaces {
                if let Some(mapping) = surface.buffer.native.take() {
                    core::mem::forget(mapping);
                }
            }
            // The leaked Vulkan objects may still have driver worker threads.
            // Keep their dynamic library loaded until process exit as well.
            if let Some(entry) = self.entry.take() {
                core::mem::forget(entry);
            }
            return;
        }
        let d = &self.device;
        unsafe {
            if self.pipeline != vk::Pipeline::null() {
                d.destroy_pipeline(self.pipeline, None);
            }
            for &s in &self.shaders {
                d.destroy_shader_module(s, None);
            }
            if self.framebuffer != vk::Framebuffer::null() {
                d.destroy_framebuffer(self.framebuffer, None);
            }
            if self.pass != vk::RenderPass::null() {
                d.destroy_render_pass(self.pass, None);
            }
            if self.view != vk::ImageView::null() {
                d.destroy_image_view(self.view, None);
            }
            if self.image != vk::Image::null() {
                d.destroy_image(self.image, None);
            }
            if self.image_memory != vk::DeviceMemory::null() {
                d.free_memory(self.image_memory, None);
            }
            if self.layout != vk::PipelineLayout::null() {
                d.destroy_pipeline_layout(self.layout, None);
            }
            if self.descriptor_pool != vk::DescriptorPool::null() {
                d.destroy_descriptor_pool(self.descriptor_pool, None);
            }
            for surface in std::mem::take(&mut self.surfaces) {
                self.destroy_buffer(surface.buffer);
            }
            if self.surface_pool != vk::DescriptorPool::null() {
                d.destroy_descriptor_pool(self.surface_pool, None);
            }
            if self.descriptor_layout != vk::DescriptorSetLayout::null() {
                d.destroy_descriptor_set_layout(self.descriptor_layout, None);
            }
            for b in [&self.upload, &self.readback] {
                if !b.imported && !b.mapped.is_null() {
                    d.unmap_memory(b.memory);
                }
                if b.handle != vk::Buffer::null() {
                    d.destroy_buffer(b.handle, None);
                }
                if b.memory != vk::DeviceMemory::null() {
                    d.free_memory(b.memory, None);
                }
            }
            if self.fence != vk::Fence::null() {
                d.destroy_fence(self.fence, None);
            }
            if self.pool != vk::CommandPool::null() {
                d.destroy_command_pool(self.pool, None);
            }
            d.destroy_device(None);
            self.instance.destroy_instance(None);
        }
        let _ = &self.entry;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oscar_desktop::{
        protocol::{Cursor, Input, MAX_TITLE_MASK_HEIGHT, MAX_TITLE_MASK_WIDTH, Message, Packet},
        server::{MAX_WINDOWS, Server},
    };

    /// What the shaders do with a frame's recorded draws, as the CPU would do it. This needs no device, and it shows the
    /// draws have the right place, clip, words and mode. The real pipeline is tested by `oscar-vkcheck`, on a GPU.
    fn replay(frame: &Frame) -> Canvas {
        replay_words(frame, &frame.words)
    }
    fn replay_words(frame: &Frame, words: &[u32]) -> Canvas {
        replay_surfaces(frame, words, &[])
    }
    /// As `replay_words`, with what each imported surface holds, by key.
    fn replay_surfaces(frame: &Frame, own: &[u32], surfaces: &[(u64, &[u32])]) -> Canvas {
        let mut out = Canvas::new(frame.width, frame.height).unwrap();
        for draw in &frame.draws {
            let [x, y, _, _, _, _, color, mode, offset, stride, ..] = draw.push;
            let words = match draw.set {
                0 => own,
                n => surfaces.iter().find(|(key, _)| *key == frame.surfaces[n as usize - 1]).unwrap().1,
            };
            let (x, y) = (x as i32, y as i32);
            for py in draw.clip.y..draw.clip.y + draw.clip.h as i32 {
                for px in draw.clip.x..draw.clip.x + draw.clip.w as i32 {
                    let (sx, sy) = ((px - x) as usize, (py - y) as usize);
                    let word = match mode {
                        1 | 2 => words[offset as usize + sy * stride as usize + sx],
                        3 if py % 4 == 0 && px % 4 == py % 8 / 4 * 2 => 0x555d61,
                        _ => color,
                    };
                    let alpha = if mode == 2 { word >> 24 } else { 255 };
                    let at = py as usize * frame.width as usize + px as usize;
                    let pixel = &mut out.pixels_mut()[at];
                    let channel = |shift: u32| {
                        (((*pixel >> shift) & 255) * (255 - alpha) + ((word >> shift) & 255) * alpha) / 255
                    };
                    *pixel = channel(0) | channel(8) << 8 | channel(16) << 16;
                }
            }
        }
        out
    }

    #[test]
    fn a_surface_draw_reads_the_surface_in_place() {
        let mut frame = Frame::new(64, 48).unwrap();
        frame.fill(Rect::new(0, 0, 64, 48), 0x102030);
        let surface: Vec<u32> = (0..20 * 10).map(|i| 0x010101 * (i % 200) as u32).collect();
        frame.surface(7, 20, 10, 5, 6);
        // Clipped at the frame's edge, reading the same surface.
        frame.surface(7, 20, 10, 50, 40);
        frame.check().unwrap();
        // Nothing of the surface is copied into the frame's own words.
        assert_eq!(frame.used, 0);
        assert_eq!(frame.surfaces, [7]);
        let drawn = replay_surfaces(&frame, &frame.words, &[(7, &surface)]);
        for (x, y) in [(5, 6), (24, 15), (10, 9)] {
            assert_eq!(drawn.pixels()[y * 64 + x], surface[(y - 6) * 20 + (x - 5)]);
        }
        assert_eq!(drawn.pixels()[47 * 64 + 63], surface[7 * 20 + 13]);
        assert_eq!(drawn.pixels()[0], 0x102030);
        // A frame names at most MAX_SURFACES surfaces.
        frame.reset();
        for key in 0..=MAX_SURFACES as u64 {
            frame.surface(key, 1, 1, 0, 0);
        }
        assert!(frame.check().is_err());
    }

    fn matches_the_cpu(server: &mut Server, what: &str) {
        let (width, height) = server.dimensions();
        let mut frame = Frame::new(width, height).unwrap();
        server.paint(&mut frame).unwrap();
        frame.check().unwrap();
        let mut cpu = Canvas::new(width, height).unwrap();
        server.paint_reference(&mut cpu);
        let drawn = replay(&frame);
        if let Some(at) = drawn.pixels().iter().zip(cpu.pixels()).position(|(a, b)| a != b) {
            panic!(
                "{what}: at {},{} the GPU's draws give {:06x} and the CPU {:06x}",
                at as u32 % width,
                at as u32 / width,
                drawn.pixels()[at],
                cpu.pixels()[at],
            );
        }
    }

    fn window(server: &mut Server, client: u32, title: &str) -> u32 {
        let message = Message::CreateShared { width: 400, height: 200, title: title.into() };
        server.request(client, Packet::new(1, 0, message))[0].packet.window
    }
    #[derive(Default)]
    struct Uploaded { state: UploadState, words: Vec<u32> }
    impl Uploaded {
        fn copy(&mut self, frame: &Frame) -> usize {
            frame.check().unwrap();self.words.resize(frame.used, 0);
            let ranges=if self.state.full(frame){vec![0..frame.used]}else{frame.changed.clone()};
            let mut copied=0;
            for range in ranges {
                assert!(range.end<=frame.used);copied+=range.len();
                self.words[range.clone()].copy_from_slice(&frame.words[range]);
            }
            self.state.commit(frame);copied*4
        }
        fn scene(&mut self, frame: &mut Frame, server: &mut Server) -> usize {
            frame.reset();server.paint(frame).unwrap();let bytes=self.copy(frame);
            let mut expected=Canvas::new(frame.width,frame.height).unwrap();server.paint_reference(&mut expected);
            assert_eq!(replay_words(frame,&self.words).pixels(),expected.pixels());bytes
        }
    }
    #[test]
    fn cached_window_uploads_match_independent_pixels_across_layouts_and_skipped_frames() {
        let mut server=Server::new(1280,800).unwrap();let one=window(&mut server,1,"One");let two=window(&mut server,2,"Two");
        let mut pixels=vec![0x315274;400*200];
        server.present_shared(1,one,1,|out|out.copy_from_slice(&pixels)).unwrap();
        server.present_shared(2,two,1,|out|out.fill(0xc08040)).unwrap();
        let mut frame=Frame::new(1280,800).unwrap();let mut gpu=Uploaded::default();let first=gpu.scene(&mut frame,&mut server);
        let rect=Rect::new(31,47,8,16);
        for y in 47..63 {pixels[y*400+31..y*400+39].fill(0x80c040);}
        server.present_damage(1,one,2,&[rect],|at,out|out.copy_from_slice(&pixels[at..at+out.len()])).unwrap();
        let cell=gpu.scene(&mut frame,&mut server);assert!(cell<first/8,"initial {first}, cell {cell}");
        let unchanged=gpu.scene(&mut frame,&mut server);assert!(unchanged<first/8);
        // New glyph/layout offsets invalidate old slots, even for untouched windows.
        server.request(1,Packet::new(3,one,Message::SetTitleMask{title:"Wider".into(),width:300,height:19,mask:vec![200;300*19]}));
        gpu.scene(&mut frame,&mut server);
        server.request(1,Packet::new(4,one,Message::Close));gpu.scene(&mut frame,&mut server);
        let three=server.request(3,Packet::new(1,0,Message::CreateShared{width:600,height:300,title:"Three".into()}))[0].packet.window;
        server.present_shared(3,three,1,|out|out.fill(0x4080c0)).unwrap();gpu.scene(&mut frame,&mut server);
        // A recorded frame can be skipped. Its dirt must not disappear from the next upload.
        server.present_damage(2,two,2,&[Rect::new(0,0,8,16)],|_,out|out.fill(0x123456)).unwrap();
        frame.reset();server.paint(&mut frame).unwrap();
        server.present_damage(2,two,3,&[Rect::new(100,100,8,16)],|_,out|out.fill(0xfedcba)).unwrap();
        gpu.scene(&mut frame,&mut server);
        // A second renderer or a different Frame never inherits another upload buffer's validity.
        let mut other_gpu=Uploaded::default();assert_eq!(other_gpu.copy(&frame),frame.used*4);
        assert_eq!(replay_words(&frame,&other_gpu.words).pixels(),replay_words(&frame,&gpu.words).pixels());
        let mut other_frame=Frame::new(1280,800).unwrap();gpu.scene(&mut other_frame,&mut server);
        assert_eq!(gpu.copy(&frame),frame.used*4);
        println!("cache independent scene pixels PASS initial_bytes={first} cell_bytes={cell} unchanged_bytes={unchanged}");
    }
    #[test]
    fn bounded_upload_range_fallback_and_repeated_canvas_are_correct() {
        let mut source=Canvas::new(600,400).unwrap();source.pixels_mut().fill(0x315274);
        let mut frame=Frame::new(1280,800).unwrap();let mut gpu=Uploaded::default();
        let record=|frame:&mut Frame,source:&Canvas|{frame.reset();frame.desktop(0x505050);frame.blit(source,-20,10);frame.blit(source,650,300);};
        record(&mut frame,&source);gpu.copy(&frame);
        let rects:Vec<_>=(0..8).map(|x|Rect::new(x*2,0,1,400)).collect();
        for round in 0..16 {
            let pixels=source.pixels_mut_in(&rects);
            for rect in &rects {for y in 0..400 {pixels[y*600+rect.x as usize]=0x4080a0+round;}}
        }
        record(&mut frame,&source);assert!(frame.full_upload);gpu.copy(&frame);
        let mut expected=Canvas::new(1280,800).unwrap();expected.desktop(0x505050);expected.blit(&source,-20,10);expected.blit(&source,650,300);
        assert_eq!(replay_words(&frame,&gpu.words).pixels(),expected.pixels());
        record(&mut frame,&source);let bytes=gpu.copy(&frame);assert_eq!(bytes,0);
        assert_eq!(replay_words(&frame,&gpu.words).pixels(),expected.pixels());
    }

    #[test]
    fn title_masks_and_bitmap_titles_draw_as_on_the_cpu() {
        let mut server = Server::new(1280, 800).unwrap();
        let doom = window(&mut server, 1, "Doom");
        let id = window(&mut server, 2, "");
        matches_the_cpu(&mut server, "no mask");
        // Coverage of every value, clipped to the tab, on an active window and then an inactive one.
        let (width, height) = (300, 19);
        let mask = (0..width * height).map(|i| i as u8).collect();
        let set = Message::SetTitleMask { title: "Mask".into(), width, height, mask };
        assert!(server.request(2, Packet::new(2, id, set)).is_empty());
        matches_the_cpu(&mut server, "a mask");
        let (width, height) = (20, 5);
        let mask = vec![200; 100];
        let set = Message::SetTitleMask { title: "Small".into(), width, height, mask };
        assert!(server.request(2, Packet::new(2, id, set)).is_empty());
        matches_the_cpu(&mut server, "a small mask");
        assert!(server.request(2, Packet::new(2, id, Message::SetDirection { rtl: true })).is_empty());
        matches_the_cpu(&mut server, "a mirrored mask");
        assert!(server.request(1, Packet::new(2, doom, Message::SetDirection { rtl: true })).is_empty());
        matches_the_cpu(&mut server, "a mirrored bitmap title");
        server.request(1, Packet::new(2, doom, Message::Close));
        matches_the_cpu(&mut server, "after another window went");
    }

    #[test]
    fn every_cursor_draws_as_on_the_cpu_even_off_the_screen() {
        let mut server = Server::new(800, 600).unwrap();
        let id = window(&mut server, 1, "Cursors");
        server.present_shared(1, id, 1, |pixels| pixels.fill(0x808080)).unwrap();
        let (x, y, ..) = server.window_rect(id).unwrap();
        for (px, py) in [(x + 50, y + 80), (x + 3, y + 24), (0, 0), (799, 599)] {
            server.input(Input::Pointer { x: px, y: py, down: false });
            for cursor in [Cursor::Arrow, Cursor::IBeam, Cursor::Hand, Cursor::ResizeHorizontal, Cursor::ResizeVertical] {
                assert!(server.request(1, Packet::new(2, id, Message::SetCursor(cursor))).is_empty());
                matches_the_cpu(&mut server, "a cursor");
            }
        }
    }

    #[test]
    fn popups_draw_as_on_the_cpu_and_their_words_stay_in_bounds() {
        let mut server = Server::new(1280, 800).unwrap();
        let id = window(&mut server, 1, "Parent");
        let (x, y, ..) = server.window_rect(id).unwrap();
        server.input(Input::Pointer { x: x + 20, y: y + 50, down: true });
        server.input(Input::Pointer { x: x + 20, y: y + 50, down: false });
        let message = Message::CreatePopup {
            anchor_x: 10,
            anchor_y: 190,
            anchor_width: 40,
            anchor_height: 10,
            width: 300,
            height: 400,
        };
        let out = server.request(1, Packet::new(5, id, message));
        let popup = out[0].packet.window;
        server.present_shared(1, popup, 1, |pixels| pixels.fill(0x336699)).unwrap();
        matches_the_cpu(&mut server, "a popup past its window");
    }

    /// What the GPU's draws show for this server's scene.
    fn drawn(server: &mut Server) -> Canvas {
        let (width, height) = server.dimensions();
        let mut frame = Frame::new(width, height).unwrap();
        server.paint(&mut frame).unwrap();
        frame.check().unwrap();
        replay(&frame)
    }

    #[test]
    fn frames_of_a_few_rectangles_draw_as_whole_frames_would_and_as_on_the_cpu() {
        // The same on both: a window, a child across it and a popup past them, each with a first frame.
        let scene = || {
            let mut server = Server::new(1280, 800).unwrap();
            let id = window(&mut server, 1, "Parent");
            assert!(server.open_child(1, id, 2, false, true));
            let child = window(&mut server, 2, "Child");
            let (x, y, ..) = server.window_rect(child).unwrap();
            server.input(Input::Pointer { x: x + 20, y: y + 50, down: true });
            server.input(Input::Pointer { x: x + 20, y: y + 50, down: false });
            let message = Message::CreatePopup {
                anchor_x: 10,
                anchor_y: 190,
                anchor_width: 40,
                anchor_height: 10,
                width: 300,
                height: 100,
            };
            let popup = server.request(2, Packet::new(5, child, message))[0].packet.window;
            let targets = [(1, id, 400), (2, child, 400), (2, popup, 300)];
            for (client, id, _) in targets {
                server.present_shared(client, id, 1, |pixels| pixels.fill(0x101010 * client)).unwrap();
            }
            (server, targets)
        };
        let (mut told, targets) = scene();
        let (mut whole, _) = scene();
        assert_eq!(drawn(&mut told).pixels(), drawn(&mut whole).pixels());
        let damage = [
            Rect::new(-4, -4, 20, 20),
            Rect::new(100, 30, 8, 16),
            Rect::new(i32::MAX, i32::MAX, u32::MAX, u32::MAX),
            Rect::new(100, 30, 8, 16),
        ];
        for (round, (client, id, width)) in targets.into_iter().enumerate() {
            // A surface that holds the last frame, and in these rectangles the new one.
            let height = if width == 300 { 100 } else { 200 };
            let bounds = Rect::new(0, 0, width, height);
            let mut surface = vec![0x101010 * client; (width * height) as usize];
            for rect in damage.map(|rect| rect.intersect(bounds)).into_iter().filter(|rect| rect.w != 0 && rect.h != 0) {
                for row in rect.y..rect.y + rect.h as i32 {
                    let start = (row as u32 * width) as usize + rect.x as usize;
                    surface[start..start + rect.w as usize].fill(0xc08040 + round as u32);
                }
            }
            told.present_damage(client, id, 2, &damage, |at, pixels| {
                pixels.copy_from_slice(&surface[at..at + pixels.len()]);
            })
            .unwrap();
            whole.present_shared(client, id, 2, |pixels| pixels.copy_from_slice(&surface)).unwrap();
            matches_the_cpu(&mut told, "rectangles");
            assert!(drawn(&mut told).pixels() == drawn(&mut whole).pixels(), "round {round}");
        }
    }

    #[test]
    fn sixteen_windows_with_the_largest_masks_fit_the_recording_storage() {
        let mut server = Server::new(4096, 2048).unwrap();
        for client in 0..MAX_WINDOWS as u32 {
            let id = window(&mut server, client, "x");
            let (width, height) = (MAX_TITLE_MASK_WIDTH, MAX_TITLE_MASK_HEIGHT);
            let set = Message::SetTitleMask {
                title: "x".into(),
                width,
                height,
                mask: vec![255; (width * height) as usize],
            };
            assert!(server.request(client, Packet::new(2, id, set)).is_empty());
        }
        let mut frame = Frame::new(4096, 2048).unwrap();
        server.paint(&mut frame).unwrap();
        frame.check().unwrap();
    }
}

#[cfg(test)]
mod upload_capacity_tests {
    use super::*;
    #[test]
    fn small_oscr_windows_fit_proven_fullpanel_aperture() {
        let words = 320 * 240 + 160 * 96 + 4096;
        assert_eq!(upload_capacity(words).unwrap(), 524288);
        assert!(19_881_984 + 172_032 + 4096 + upload_capacity(words).unwrap() < 24 << 20);
    }
    #[test]
    fn growth_is_page_aligned_and_never_exceeds_recording_bound() {
        for words in [0, 1, 1024, 1025, 1_000_000, MAX_WORDS - 1, MAX_WORDS] {
            let bytes = upload_capacity(words).unwrap();
            assert!(bytes >= words as u64 * 4 && bytes % 4096 == 0 && bytes <= (MAX_WORDS * 4) as u64);
        }
        assert!(upload_capacity(MAX_WORDS + 1).is_err());
        assert!(upload_capacity(usize::MAX).is_err());
    }
}

#[cfg(test)]
mod compositor_fixture;

#[cfg(test)]
mod phone_touch_capacity_tests {
    use super::*;
    #[test]
    fn actual_phone_touch_scene_fits_private_client_aperture() {
        use oscar_desktop::protocol::{Message, Packet};
        let scene = |width, height| {
            let mut server = Server::new(1080, 2280).unwrap();
            for (client, w, h, title) in [(1, width, height, "Touch"), (2, 160, 96, "Terminal")] {
                let out = server.request(client, Packet::new(1, 0, Message::CreateShared { width:w, height:h, title:title.into() }));
                let created = out.iter().find(|d| d.client == client && matches!(d.packet.message, Message::CreatedShared { .. })).unwrap();
                assert!(matches!(created.packet.message, Message::CreatedShared { width: a, height: b } if (a,b)==(w,h)));
                server.present_shared(client, created.packet.window, 2, |pixels| pixels.fill(0xff20d060)).unwrap();
            }
            let mut frame = Frame::new(1080, 2280).unwrap();
            frame.reset(); server.paint(&mut frame).unwrap(); frame.check().unwrap();
            (frame.used, upload_capacity(frame.used).unwrap())
        };
        // Actual native output and fixed command BO requirements were measured
        // in results/oneplus-6/port-20261111/gpu-panelreq-1/observations.json.
        let fixed = 19_881_984 + 172_032 + 2 * 4096;
        let (words, upload) = scene(480, 960);
        assert!(fixed + upload < 24 << 20);
        let (_, too_large) = scene(720, 1600);
        assert!(fixed + too_large > 24 << 20);
        println!("actual phone scene words={words} upload={upload} fixed={fixed} aperture={} oversized_upload={too_large}",24<<20);
    }
}
