//! Cedar (HD 5450) behind the classic Radeon DRM interface. Mesa's r600 reaches
//! this through libgpud_drm.so. The native display owner has already run ATOM
//! init and scanout, and enabled MSI and bus mastering; this process owns every
//! ring, the GART and the interrupt ring from then on. RV64 has no IOMMU, so
//! GTT buffers are explicit coherent physical pins and nothing falls back to
//! pretending otherwise. Evergreen has no per-process GPU VM either: Linux's
//! command checker is what confines a client to the buffers it names.
use crate::proto::{self, MAX_MSG, Req};
use crate::serve::{listen, recv, send};
use anyhow::{Context, Result, anyhow, bail};
use cedar_engine::{Cursor, Engine, Io, Memory, Reloc};
use dross_abi::vm;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    sys,
};
use std::collections::{BTreeMap, HashMap};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::ptr::NonNull;
use std::sync::{Arc, Condvar, Mutex, atomic::{AtomicBool, Ordering}};
use std::time::{Duration, Instant};

const RING_OFFSET: u64 = 16 << 20;
const WB_OFFSET: u64 = RING_OFFSET + 16384;
const IH_OFFSET: u64 = RING_OFFSET + (64 << 10);
const GFX_RING_OFFSET: u64 = RING_OFFSET + (128 << 10);
const GFX_RING_BYTES: u64 = 64 << 10;
const IB_TEST_OFFSET: u64 = RING_OFFSET + (192 << 10);
const CURSOR_OFFSET: u64 = RING_OFFSET + (256 << 10);
const GART_OFFSET: u64 = RING_OFFSET + (512 << 10);
// 64 MiB of GTT addresses; the kernel's DMA pin budget is the same size.
const GART_PAGES: u32 = 16384;
const IB_POOL_BYTES: u64 = 1 << 20;
const IB_SLOT_BYTES: u64 = 64 << 10;
/// Linux's limit for r600 command streams is 16 KiB dwords; relocations follow.
const WINDOW_BYTES: usize = 256 << 10;
const MAX_IB_DW: u32 = 16 << 10;
/// Well under amdgpu's 2 s lockup timeout, per AGENTS.md.
const FENCE_BOUND: Duration = Duration::from_millis(1500);
const FLIP_LATE: Duration = Duration::from_millis(50);
const FLIP_BOUND: Duration = Duration::from_millis(1500);
const GFX: usize = 0;
const DMA: usize = 1;

// Operations after amdgpu's, on the same socket framing as gpud_proto.h.
pub const R_INFO: u32 = 32;
pub const R_GEM_INFO: u32 = 33;
pub const R_GEM_CREATE: u32 = 34;
pub const R_GEM_CLOSE: u32 = 35;
pub const R_GEM_MAP: u32 = 36;
pub const R_GEM_BUSY: u32 = 37;
pub const R_GEM_WAIT: u32 = 38;
pub const R_GEM_TILING: u32 = 39;
pub const R_CS: u32 = 40;
pub const R_SCANOUT: u32 = 41;

const GEM_DOMAIN_GTT: u32 = 2;
const GEM_DOMAIN_VRAM: u32 = 4;
const GEM_NO_CPU_ACCESS: u32 = 1 << 4;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct InfoReq { pub request: u32, pub input: u32 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct InfoRep { pub value: u64 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct GemInfoRep { pub gart_size: u64, pub vram_size: u64, pub vram_visible: u64 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CreateReq { pub size: u64, pub alignment: u64, pub domain: u32, pub flags: u32 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct HandleMsg { pub handle: u32, pub domain: u32 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MapRep { pub size: u64 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TilingMsg { pub handle: u32, pub set: u32, pub tiling: u32, pub pitch: u32 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CsReq { pub ib_dw: u32, pub reloc_dw: u32, pub flags: u32, pub ring: u32 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ScanoutReq { pub token: u64, pub index: u32, pub pad: u32 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ScanoutRep { pub handle: u32, pub pad: u32, pub size: u64 }

/// Mapped register BAR. Accesses are ordered by RISC-V I/O fences.
struct Registers { base: u64, interrupt: Handle }
// SAFETY: the mapping lives until exit and the device serializes register access.
unsafe impl Send for Registers {}
impl Io for Registers {
    fn read(&mut self, register: u32) -> u32 {
        dross_rt::io::device_fence();
        let value = unsafe { ((self.base + register as u64) as *const u32).read_volatile() };
        dross_rt::io::device_fence();
        value
    }
    fn write(&mut self, register: u32, value: u32) {
        dross_rt::io::device_fence();
        unsafe { ((self.base + register as u64) as *mut u32).write_volatile(value) };
        dross_rt::io::device_fence();
    }
    fn delay_us(&mut self, us: u32) {
        std::thread::sleep(Duration::from_micros(us as u64));
    }
    fn barrier(&mut self) {
        dross_rt::io::device_fence();
    }
    fn wait_interrupt(&mut self, timeout_us: u32) -> u32 {
        let start = sys::clock();
        let _ = sys::notify_wait(self.interrupt, start.saturating_add(timeout_us as u64 * 1000));
        ((sys::clock() - start) / 1000).min(u32::MAX as u64) as u32
    }
}

fn map(memory: Handle, len: u64) -> Result<u64> {
    sys::vm_map(memory, 0, len, 0, vm::READ | vm::WRITE).map_err(|e| anyhow!("device mapping: {e:?}"))
}

/// First-fit over free byte ranges, by start address.
#[derive(Default)]
struct Ranges(BTreeMap<u64, u64>);
impl Ranges {
    fn new(start: u64, end: u64) -> Self {
        let mut map = BTreeMap::new();
        if end > start { map.insert(start, end - start); }
        Self(map)
    }
    fn take(&mut self, size: u64, align: u64) -> Option<u64> {
        let (&start, &len, at) = self.0.iter().find_map(|(start, len)| {
            let at = start.checked_add(align - 1)? & !(align - 1);
            (at + size <= start + len).then_some((start, len, at))
        })?;
        self.0.remove(&start);
        if at > start { self.0.insert(start, at - start); }
        if at + size < start + len { self.0.insert(at + size, start + len - at - size); }
        Some(at)
    }
    fn give(&mut self, start: u64, size: u64) {
        let mut merged = (start, size);
        if let Some((&before, &len)) = self.0.range(..start).next_back() {
            if before + len == start {
                self.0.remove(&before);
                merged = (before, len + size);
            }
        }
        if let Some(&len) = self.0.get(&(start + size)) {
            self.0.remove(&(start + size));
            merged.1 += len;
        }
        self.0.insert(merged.0, merged.1);
    }
}

enum Placement {
    Vram { offset: u64 },
    /// A scanout surface: lent to the compositor, never freed.
    Scanout { offset: u64 },
    Gtt { memory: Handle, page: u32 },
}
struct Bo {
    size: u64,
    gpu: u64,
    domain: u32,
    placement: Placement,
    tiling: u32,
    pitch: u32,
    /// Ring sequence that must signal before this buffer is idle.
    busy: [u32; 2],
}
/// Resources that outlive any one client.
struct Pools {
    visible: Ranges,
    invisible: Ranges,
    gtt: Ranges,
    /// A freed buffer stays reachable until these rings pass these sequences.
    retired: Vec<(Bo, [u32; 2])>,
    vram_used: u64,
    gtt_used: u64,
    next_ib: u64,
    ib_busy: Vec<[u32; 2]>,
}
pub struct Device {
    engine: Mutex<Engine<Registers>>,
    wake: Condvar,
    woken: Mutex<u64>,
    pools: Mutex<Pools>,
    writeback: u64,
    dma_authority: Handle,
    vram_resource: Handle,
    vram_cpu: u64,
    vram_gpu: u64,
    vram_bytes: u64,
    vram_visible: u64,
    gtt_gpu: u64,
    ib_memory: u64,
    ib_gpu: u64,
    info: cedar_engine::Info,
    submitted: Mutex<[u32; 2]>,
    /// A ring has gone without progress for longer than any job should run.
    stalled: AtomicBool,
    sclk_khz: u32,
    /// Only the compositor, given this by the supervisor, may draw on the screen.
    scanout_token: u64,
    scanout_offsets: [u64; 2],
    scanout_bytes: u64,
}
// SAFETY: every mapping lives until exit and shared state is behind the mutexes.
unsafe impl Send for Device {}
unsafe impl Sync for Device {}

impl Device {
    fn completed(&self, ring: usize) -> u32 {
        let dword = if ring == GFX { cedar_engine::FENCE_GFX_DWORD } else { cedar_engine::FENCE_DMA_DWORD };
        dross_rt::io::device_fence();
        // SAFETY: the writeback page is mapped for the life of the process.
        unsafe { ((self.writeback + dword as u64 * 4) as *const u32).read_volatile() }
    }
    fn signaled(&self, busy: [u32; 2]) -> bool {
        (0..2).all(|ring| (self.completed(ring).wrapping_sub(busy[ring]) as i32) >= 0)
    }
    /// Wait within the bound. Interrupts wake this; a lost one costs one poll
    /// interval. Missing the bound only means not yet: ETIMEDOUT, and nothing changes.
    /// ECANCELED means a ring has stopped for good, and the rings stop for everyone.
    fn wait(&self, busy: [u32; 2]) -> std::result::Result<(), i32> {
        let deadline = Instant::now() + FENCE_BOUND;
        let mut woken = self.woken.lock().unwrap();
        loop {
            if self.signaled(busy) {
                return Ok(());
            }
            let now = Instant::now();
            if now >= deadline {
                drop(woken);
                if !self.stalled.load(Ordering::Acquire) {
                    return Err(libc::ETIMEDOUT);
                }
                eprintln!("[cedar] GPU stalled: fence {busy:?} at {:?}", [self.completed(GFX), self.completed(DMA)]);
                self.engine.lock().unwrap().poison();
                return Err(libc::ECANCELED);
            }
            let wait = (deadline - now).min(Duration::from_millis(10));
            woken = self.wake.wait_timeout(woken, wait).unwrap().0;
        }
    }
    /// Wait for as long as the GPU keeps working.
    fn wait_out(&self, busy: [u32; 2]) -> std::result::Result<(), i32> {
        loop {
            match self.wait(busy) {
                Err(libc::ETIMEDOUT) => {}
                other => return other,
            }
        }
    }
    fn reap(&self, pools: &mut Pools) {
        let mut keep = Vec::new();
        for (bo, busy) in std::mem::take(&mut pools.retired) {
            if self.signaled(busy) {
                self.release(pools, bo);
            } else {
                keep.push((bo, busy));
            }
        }
        pools.retired = keep;
    }
    fn release(&self, pools: &mut Pools, bo: Bo) {
        match bo.placement {
            Placement::Scanout { .. } => {}
            Placement::Vram { offset } => {
                pools.vram_used -= bo.size;
                if offset < self.vram_visible { pools.visible.give(offset, bo.size) } else { pools.invisible.give(offset, bo.size) }
            }
            Placement::Gtt { memory, page } => {
                pools.gtt_used -= bo.size;
                let pages = (bo.size >> 12) as u32;
                // SAFETY: the buffer's fences signaled, so nothing can reach these entries.
                unsafe { self.engine.lock().unwrap().gart_bind(page, 0, pages) }.expect("GART unbind");
                pools.gtt.give(page as u64, pages as u64);
                sys::dma_buffer_reclaim(self.dma_authority, memory).expect("reclaim idle GTT buffer");
                let _ = sys::close(memory);
            }
        }
    }
    fn create(&self, request: CreateReq) -> std::result::Result<Bo, i32> {
        let size = request.size.checked_add(4095).ok_or(libc::EINVAL)? & !4095;
        if size == 0 { return Err(libc::EINVAL); }
        let align = request.alignment.max(4096);
        if !align.is_power_of_two() { return Err(libc::EINVAL); }
        let mut pools = self.pools.lock().unwrap();
        self.reap(&mut pools);
        let vram = |pools: &mut Pools| {
            let offset = if request.flags & GEM_NO_CPU_ACCESS != 0 {
                pools.invisible.take(size, align).or_else(|| pools.visible.take(size, align))
            } else {
                pools.visible.take(size, align)
            }?;
            pools.vram_used += size;
            Some(Bo {
                size, gpu: self.vram_gpu + offset, domain: GEM_DOMAIN_VRAM, placement: Placement::Vram { offset },
                tiling: 0, pitch: 0, busy: [0; 2],
            })
        };
        // Linux retries a VRAM request in GTT too, and the reverse.
        if request.domain & GEM_DOMAIN_VRAM != 0 {
            if let Some(bo) = vram(&mut pools) { return Ok(bo); }
        }
        if request.domain & GEM_DOMAIN_GTT == 0 && request.domain & GEM_DOMAIN_VRAM == 0 { return Err(libc::EINVAL); }
        if size > 16 << 20 || align > 16 << 20 { return if request.domain & GEM_DOMAIN_GTT != 0 { Err(libc::ENOMEM) } else { vram(&mut pools).ok_or(libc::ENOMEM) }; }
        let page = pools.gtt.take(size >> 12, align >> 12).ok_or(libc::ENOMEM)? as u32;
        let (memory, bus) = match sys::dma_buffer_create(self.dma_authority, size) {
            Ok(v) => v,
            Err(_) => { pools.gtt.give(page as u64, size >> 12); return Err(libc::ENOMEM); }
        };
        // SAFETY: the pin holds this RAM until release clears these entries.
        if let Err(error) = unsafe { self.engine.lock().unwrap().gart_bind(page, bus, (size >> 12) as u32) } {
            let _ = sys::dma_buffer_reclaim(self.dma_authority, memory);
            let _ = sys::close(memory);
            pools.gtt.give(page as u64, size >> 12);
            return Err(-error.0);
        }
        pools.gtt_used += size;
        Ok(Bo {
            size, gpu: self.gtt_gpu + ((page as u64) << 12), domain: GEM_DOMAIN_GTT, placement: Placement::Gtt { memory, page },
            tiling: 0, pitch: 0, busy: [0; 2],
        })
    }
    /// A file descriptor for mapping this buffer's CPU view.
    fn map_fd(&self, bo: &Bo) -> std::result::Result<OwnedFd, i32> {
        let memory = match bo.placement {
            Placement::Gtt { memory, .. } => sys::dup(memory, dross_abi::rights::READ | dross_abi::rights::WRITE | dross_abi::rights::MAP | dross_abi::rights::TRANSFER).map_err(|_| libc::ENOMEM)?,
            Placement::Vram { offset } | Placement::Scanout { offset } => {
                if offset + bo.size > self.vram_visible { return Err(libc::EINVAL); }
                sys::mem_physical(self.vram_resource, self.vram_cpu + offset, bo.size).map_err(|_| libc::ENOMEM)?
            }
        };
        let fd = sys::handle_fd(memory).map_err(|_| libc::ENOMEM);
        let _ = sys::close(memory);
        // SAFETY: handle_fd returned a new descriptor this process owns.
        fd.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) })
    }
    fn info(&self, request: InfoReq) -> std::result::Result<u64, i32> {
        let info = &self.info;
        let pools = self.pools.lock().unwrap();
        Ok(match request.request {
            0x00 => 0x68f9,
            0x05 => 1,
            0x06 => info.tile_config as u64,
            0x09 => 27_000,
            0x0a => info.max_backends as u64,
            0x0b => info.max_tile_pipes as u64,
            0x0d => info.backend_map as u64,
            0x10 => info.max_pipes as u64,
            0x12 => info.num_ses as u64,
            0x15 => (request.input == 0 || request.input == 2) as u64,
            0x1a => self.sclk_khz as u64,
            0x1d => 0,
            0x1e => pools.vram_used,
            0x1f => pools.gtt_used,
            0x20 => info.active_simds as u64,
            0x26 => 0,
            _ => return Err(libc::EINVAL),
        })
    }
    /// Check and submit one command stream. Runs under the engine lock so ring
    /// order matches the order buffers were marked busy.
    fn submit(&self, bos: &mut HashMap<u32, Bo>, window: &[u32], request: CsReq) -> std::result::Result<(), i32> {
        let ring = match request.ring { 0 => GFX, 2 => DMA, _ => return Err(libc::EINVAL) };
        if request.ib_dw == 0 || request.ib_dw > MAX_IB_DW || request.reloc_dw % 4 != 0 {
            return Err(libc::EINVAL);
        }
        let total = request.ib_dw as usize + request.reloc_dw as usize;
        if total > window.len() { return Err(libc::EINVAL); }
        // Private copies: the client can still write the window while this runs.
        let mut ib = window[..request.ib_dw as usize].to_vec();
        let mut reloc_chunk = window[request.ib_dw as usize..total].to_vec();
        let mut relocs = Vec::with_capacity(reloc_chunk.len() / 4);
        let mut handles = Vec::with_capacity(reloc_chunk.len() / 4);
        for entry in reloc_chunk.chunks_exact(4) {
            let bo = bos.get(&entry[0]).ok_or(libc::ENOENT)?;
            relocs.push(Reloc { gpu_offset: bo.gpu, size: bo.size, tiling: bo.tiling, pad: 0 });
            handles.push(entry[0]);
        }
        let slot = {
            let mut pools = self.pools.lock().unwrap();
            self.reap(&mut pools);
            let slot = pools.next_ib;
            pools.next_ib = (slot + 1) % (IB_POOL_BYTES / IB_SLOT_BYTES);
            let busy = pools.ib_busy[slot as usize];
            drop(pools);
            self.wait_out(busy)?;
            slot
        };
        let out_ptr = (self.ib_memory + slot * IB_SLOT_BYTES) as *mut u32;
        // SAFETY: this slot is idle and no other submission holds it: slots are taken in
        // order and the pool outlasts any burst of concurrent clients.
        let out = unsafe { std::slice::from_raw_parts_mut(out_ptr, request.ib_dw as usize) };
        let mut engine = self.engine.lock().unwrap();
        engine.check_commands(&mut ib, out, &mut reloc_chunk, &relocs, request.flags, ring == DMA).map_err(|e| {
            eprintln!("[cedar] command stream rejected: {}", e.0);
            -e.0
        })?;
        dross_rt::io::dma_release();
        let ib_gpu = self.ib_gpu + slot * IB_SLOT_BYTES;
        // SAFETY: the IB slot and every named buffer stay pinned until the fence
        // recorded on them below signals; closing a busy buffer only retires it.
        let seq = unsafe {
            if ring == GFX { engine.gfx_submit(ib_gpu, request.ib_dw) } else { engine.dma_submit_ib(ib_gpu, request.ib_dw) }
        }
        .map_err(|e| -e.0)?;
        let mut submitted = self.submitted.lock().unwrap();
        submitted[ring] = seq;
        let busy = *submitted;
        drop(submitted);
        drop(engine);
        for handle in handles {
            if let Some(bo) = bos.get_mut(&handle) { bo.busy = busy; }
        }
        self.pools.lock().unwrap().ib_busy[slot as usize] = busy;
        Ok(())
    }
}

struct Client {
    device: Arc<Device>,
    bos: HashMap<u32, Bo>,
    next_handle: u32,
    window: *const u32,
    window_fd: OwnedFd,
}
type Reply = std::result::Result<(Vec<u8>, Option<OwnedFd>), i32>;
fn reply<T: Copy>(value: &T) -> Reply {
    Ok((proto::bytes(value).to_vec(), None))
}
impl Client {
    fn handle(&mut self, op: u32, payload: &[u8]) -> Reply {
        let device = self.device.clone();
        match op {
            proto::HELLO => {
                let hello = proto::HelloRep {
                    version: proto::VERSION,
                    bo_file_size: WINDOW_BYTES as u64,
                    vendor_id: 0x1002,
                    device_id: 0x68f9,
                    pci_bus: 7,
                    ..Default::default()
                };
                let duplicate = self.window_fd.try_clone().map_err(|_| libc::ENOMEM)?;
                Ok((proto::bytes(&hello).to_vec(), Some(duplicate)))
            }
            R_INFO => {
                let request = proto::read::<InfoReq>(payload, 0).ok_or(libc::EINVAL)?;
                reply(&InfoRep { value: device.info(request)? })
            }
            R_GEM_INFO => reply(&GemInfoRep {
                gart_size: (GART_PAGES as u64) << 12,
                vram_size: device.vram_bytes,
                vram_visible: device.vram_visible,
            }),
            R_GEM_CREATE => {
                let request = proto::read::<CreateReq>(payload, 0).ok_or(libc::EINVAL)?;
                let bo = device.create(request)?;
                let handle = self.next_handle;
                self.next_handle = handle.checked_add(1).ok_or(libc::ENOSPC)?;
                self.bos.insert(handle, bo);
                reply(&HandleMsg { handle, domain: 0 })
            }
            R_GEM_CLOSE => {
                let request = proto::read::<HandleMsg>(payload, 0).ok_or(libc::EINVAL)?;
                let bo = self.bos.remove(&request.handle).ok_or(libc::ENOENT)?;
                let busy = bo.busy;
                device.pools.lock().unwrap().retired.push((bo, busy));
                Ok((Vec::new(), None))
            }
            R_GEM_MAP => {
                let request = proto::read::<HandleMsg>(payload, 0).ok_or(libc::EINVAL)?;
                let bo = self.bos.get(&request.handle).ok_or(libc::ENOENT)?;
                let fd = device.map_fd(bo)?;
                Ok((proto::bytes(&MapRep { size: bo.size }).to_vec(), Some(fd)))
            }
            R_GEM_BUSY => {
                let request = proto::read::<HandleMsg>(payload, 0).ok_or(libc::EINVAL)?;
                let bo = self.bos.get(&request.handle).ok_or(libc::ENOENT)?;
                if device.signaled(bo.busy) {
                    reply(&HandleMsg { handle: request.handle, domain: bo.domain })
                } else {
                    Err(libc::EBUSY)
                }
            }
            R_GEM_WAIT => {
                let request = proto::read::<HandleMsg>(payload, 0).ok_or(libc::EINVAL)?;
                let busy = self.bos.get(&request.handle).ok_or(libc::ENOENT)?.busy;
                // Mesa asks again on EBUSY.
                device.wait(busy).map_err(|errno| if errno == libc::ETIMEDOUT { libc::EBUSY } else { errno })?;
                Ok((Vec::new(), None))
            }
            R_GEM_TILING => {
                let request = proto::read::<TilingMsg>(payload, 0).ok_or(libc::EINVAL)?;
                let bo = self.bos.get_mut(&request.handle).ok_or(libc::ENOENT)?;
                if request.set != 0 {
                    bo.tiling = request.tiling;
                    bo.pitch = request.pitch;
                }
                reply(&TilingMsg { handle: request.handle, set: 0, tiling: bo.tiling, pitch: bo.pitch })
            }
            R_SCANOUT => {
                let request = proto::read::<ScanoutReq>(payload, 0).ok_or(libc::EINVAL)?;
                if request.token != device.scanout_token || request.index as usize >= device.scanout_offsets.len() {
                    return Err(libc::EACCES);
                }
                let offset = device.scanout_offsets[request.index as usize];
                let handle = self.next_handle;
                self.next_handle = handle.checked_add(1).ok_or(libc::ENOSPC)?;
                self.bos.insert(handle, Bo {
                    size: device.scanout_bytes, gpu: device.vram_gpu + offset, domain: GEM_DOMAIN_VRAM,
                    placement: Placement::Scanout { offset }, tiling: 0, pitch: 0, busy: [0; 2],
                });
                reply(&ScanoutRep { handle, pad: 0, size: device.scanout_bytes })
            }
            R_CS => {
                let request = proto::read::<CsReq>(payload, 0).ok_or(libc::EINVAL)?;
                // SAFETY: the window is mapped for this client's life; submit copies before use.
                let window = unsafe { std::slice::from_raw_parts(self.window, WINDOW_BYTES / 4) };
                device.submit(&mut self.bos, window, request)?;
                Ok((Vec::new(), None))
            }
            _ => Err(libc::ENOSYS),
        }
    }
}

fn serve_client(device: Arc<Device>, connection: OwnedFd) -> Result<()> {
    let window_fd = unsafe {
        let fd = libc::memfd_create(c"gpud-cedar".as_ptr(), libc::MFD_CLOEXEC);
        if fd < 0 { bail!("memfd: {}", std::io::Error::last_os_error()); }
        let fd = OwnedFd::from_raw_fd(fd);
        if libc::ftruncate(fd.as_raw_fd(), WINDOW_BYTES as _) < 0 { bail!("window size"); }
        fd
    };
    // SAFETY: a fresh shared mapping of the descriptor just created, for this client.
    let window = unsafe {
        libc::mmap(std::ptr::null_mut(), WINDOW_BYTES, libc::PROT_READ, libc::MAP_SHARED, window_fd.as_raw_fd(), 0)
    };
    if window == libc::MAP_FAILED { bail!("window map"); }
    let mut client = Client { device: device.clone(), bos: HashMap::new(), next_handle: 1, window: window.cast(), window_fd };
    let mut buffer = vec![0u8; MAX_MSG];
    let result = loop {
        let (n, _) = match recv(connection.as_raw_fd(), &mut buffer) {
            Ok((0, _)) => break Ok(()),
            Ok(v) => v,
            Err(error) => break Err(error),
        };
        let Some(request) = proto::read::<Req>(&buffer[..n], 0) else { break Err(anyhow!("short request")) };
        if n != 8 + request.len as usize { break Err(anyhow!("invalid request length")); }
        let (status, payload, fd) = match client.handle(request.op, &buffer[8..n]) {
            Ok((payload, fd)) => (0, payload, fd),
            Err(errno) => (-errno, Vec::new(), None),
        };
        if let Err(error) = send(connection.as_raw_fd(), status, &payload, fd.as_ref().map(|fd| fd.as_raw_fd() as RawFd)) {
            break Err(error);
        }
    };
    let mut pools = device.pools.lock().unwrap();
    for (_, bo) in client.bos.drain() {
        let busy = bo.busy;
        pools.retired.push((bo, busy));
    }
    drop(pools);
    // SAFETY: nothing else refers to this client's window mapping.
    unsafe { libc::munmap(window, WINDOW_BYTES) };
    result
}

/// Presentation from the compositor: page copies from staging RAM to scanout,
/// and cursor moves, on the channel the display supervisor connected it to.
fn serve_present(device: Arc<Device>, channel: Handle, staging_gpu: u64, staging_bytes: u64, scanout_gpu: u64, width: u32, height: u32) {
    use oscar_desktop_native::present::{self, Request};
    let mut bytes = [0; present::MAX_REQUEST];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    loop {
        let Ok((n, nh)) = sys::channel_read(channel, &mut bytes, &mut handles, dross_rt::FOREVER) else { return };
        for &handle in &handles[..nh] { let _ = sys::close(handle); }
        let request = if nh == 0 { present::decode(&bytes[..n]) } else { Err(dross_rt::Error::InvalidArgs) };
        let status = match request {
            Ok(Request::Stop) => {
                // The display owner turns bus mastering off after this exit.
                let mut engine = device.engine.lock().unwrap();
                engine.flip_start(device.vram_gpu + device.scanout_offsets[0]);
                let stopped = engine.stop();
                eprintln!("[cedar] stopped: {stopped:?}");
                std::process::exit(if stopped.is_ok() { 0 } else { 1 });
            }
            Ok(Request::Flip { buffer }) => {
                match device.scanout_offsets.get(buffer as usize) {
                    Some(_) if device.stalled.load(Ordering::Acquire) => -libc::ECANCELED,
                    Some(&offset) => flip(&device, device.vram_gpu + offset),
                    None => -22,
                }
            }
            Ok(Request::Present(ranges)) => {
                if ranges.iter().any(|r| (r.page as u64 + r.pages as u64) * 4096 > staging_bytes) {
                    -22
                } else {
                    let mut status = 0;
                    let mut last = None;
                    'copy: for range in ranges {
                        let (mut page, mut left) = (range.page, range.pages);
                        while left != 0 {
                            let pages = left.min(256);
                            let offset = page as u64 * 4096;
                            match device.engine.lock().unwrap().dma_submit(staging_gpu + offset, scanout_gpu + offset, pages) {
                                Ok(seq) => {
                                    device.submitted.lock().unwrap()[DMA] = seq;
                                    last = Some(seq);
                                }
                                Err(error) => { status = error.0; break 'copy; }
                            }
                            page += pages;
                            left -= pages;
                        }
                    }
                    if let (0, Some(seq)) = (status, last) {
                        let gfx = device.completed(GFX);
                        if let Err(errno) = device.wait_out([gfx, seq]) { status = -errno; }
                    }
                    status
                }
            }
            Err(_) => -22,
        };
        let mut response = [0; 8];
        response[..4].copy_from_slice(&present::MAGIC.to_le_bytes());
        response[4..].copy_from_slice(&status.to_le_bytes());
        if sys::channel_write(channel, &response, &[]).is_err() { return; }
    }
}

/// Trace only, not for main: where scanout was when flips latched, and whether a surface changed after its flip was asked for.
#[derive(Default)]
struct FlipTrace {
    flips: u64,
    sampled: u64,
    lines: BTreeMap<u32, u32>,
    rows_read: u64,
    rows_changed: u64,
    windows: HashMap<u64, u64>,
}
static FLIP_TRACE: Mutex<Option<FlipTrace>> = Mutex::new(None);
const TRACE_ROW_BYTES: usize = 4096;
/// A page of the surface's middle, 600 rows of 6400 bytes down.
fn trace_row(device: &Device, trace: &mut FlipTrace, address: u64) -> Vec<u32> {
    let offset = (address - device.vram_gpu + 600 * 6400) & !4095;
    let at = *trace.windows.entry(offset).or_insert_with(|| {
        let memory = sys::mem_physical(device.vram_resource, device.vram_cpu + offset, TRACE_ROW_BYTES as u64).unwrap();
        map(memory, TRACE_ROW_BYTES as u64).unwrap()
    }) as *const u32;
    // SAFETY: a mapping of one page of the scanout surface, kept for the life of the process.
    (0..TRACE_ROW_BYTES / 4).map(|i| unsafe { at.add(i).read_volatile() }).collect()
}

/// Point CRTC0 at a surface and wait for the vblank that latches it. Each flip
/// is one register write; the wait sleeps, within two frames at any mode here.
fn flip(device: &Device, address: u64) -> i32 {
    let start = Instant::now();
    let (sample, check) = {
        let mut trace = FLIP_TRACE.lock().unwrap();
        let trace = trace.get_or_insert_with(FlipTrace::default);
        trace.flips += 1;
        (trace.flips % 8 == 0, (trace.flips % 30 == 0).then(|| trace_row(device, trace, address)))
    };
    device.engine.lock().unwrap().flip_start(address);
    loop {
        let (pending, position) = {
            let mut engine = device.engine.lock().unwrap();
            (engine.flip_pending(), engine.crtc_position())
        };
        if !pending {
            let mut trace = FLIP_TRACE.lock().unwrap();
            let trace = trace.as_mut().unwrap();
            if let Some(row) = check {
                trace.rows_read += 1;
                trace.rows_changed += u64::from(row != trace_row(device, trace, address));
            }
            if sample {
                trace.sampled += 1;
                *trace.lines.entry((position.0 & 0x1fff) / 25 * 25).or_default() += 1;
                if trace.sampled % 240 == 0 {
                    eprintln!(
                        "[cedar] flip trace: {} flips, {} sampled, position {:#x} blank {:#x}, lines at latch {:?}, rows changed after flip {} of {}",
                        trace.flips, trace.sampled, position.0, position.1, trace.lines, trace.rows_changed, trace.rows_read
                    );
                }
            }
            drop(trace);
            // The engine lock is shared with every client's submissions, so this can run long on a busy system.
            if start.elapsed() > FLIP_LATE {
                eprintln!("[cedar] flip took {} ms", start.elapsed().as_millis());
            }
            return 0;
        }
        // Inside the compositor's 2 s bound on this request. Late isn't failure: only a stalled GPU or a flip
        // that never latches is.
        if start.elapsed() >= FLIP_BOUND {
            eprintln!("[cedar] flip not latched after {} ms", start.elapsed().as_millis());
            return -110;
        }
        // One flip in eight polls without sleeping, so its position is where it latched, not up to 37 lines later.
        if !sample {
            std::thread::sleep(Duration::from_micros(500));
        }
    }
}

/// Everything the display supervisor delegates, named in the bootstrap message.
pub fn run(socket: &str) -> Result<()> {
    let boot = Bootstrap::read(Handle(1)).map_err(|e| anyhow!("bootstrap: {e:?}"))?;
    let handle = |name: &str| boot.handle(name).with_context(|| format!("bootstrap handle {name}"));
    let value = |name: &str| boot.value_u64(name).with_context(|| format!("bootstrap value {name}"));
    let mmio = map(handle("mmio")?, value("mmio-bytes")?)?;
    let vram_cpu = value("vram-cpu")?;
    let vram_visible = value("vram-visible")?;
    let vram_gpu = value("vram-gpu")?;
    let vram_bytes = value("vram-bytes")?;
    let vram_resource = handle("vram-resource")?;
    let interrupt = handle("interrupt")?;
    let dma_authority = handle("dma")?;
    let scanout_offset = value("scanout-offset")?;
    let scanout_bytes = value("scanout-bytes")?;
    let reserved = scanout_offset + 2 * scanout_bytes;
    let window = |offset: u64, len: u64| -> Result<u64> {
        let memory = sys::mem_physical(vram_resource, vram_cpu + offset, len).map_err(|e| anyhow!("VRAM capability: {e:?}"))?;
        map(memory, len)
    };
    let ring = window(RING_OFFSET, 16384)?;
    let writeback = window(WB_OFFSET, 4096)?;
    let memory = Memory {
        ring: NonNull::new(ring as *mut u32).unwrap(),
        ring_gpu: vram_gpu + RING_OFFSET,
        writeback: NonNull::new(writeback as *mut u32).unwrap(),
        writeback_gpu: vram_gpu + WB_OFFSET,
        vram_start: vram_gpu,
        vram_end: vram_gpu + vram_bytes,
    };
    // SAFETY: these mappings are never unmapped, and the supervisor stopped its own engine.
    let mut engine = unsafe { Engine::start(Registers { base: mmio, interrupt }, memory, 100_000) }
        .map_err(|e| anyhow!("Cedar DMA ring: {}", e.0))?;
    let ih = window(IH_OFFSET, 64 << 10)?;
    let table = window(GART_OFFSET, GART_PAGES as u64 * 8)?;
    let gfx = window(GFX_RING_OFFSET, GFX_RING_BYTES)?;
    let ib_test = window(IB_TEST_OFFSET, 4096)?;
    let cursors = window(CURSOR_OFFSET, 16384 * oscar_desktop::server::CURSOR_SHAPES as u64)?;
    // SAFETY: as above; each mapping is reserved VRAM used only by this engine.
    let gtt_gpu = unsafe {
        engine.start_interrupts(NonNull::new(ih as *mut u32).unwrap(), vram_gpu + IH_OFFSET)
            .map_err(|e| anyhow!("Cedar interrupts: {}", e.0))?;
        let gtt = engine.gart_start(NonNull::new(table as *mut u64).unwrap(), vram_gpu + GART_OFFSET, GART_PAGES)
            .map_err(|e| anyhow!("Cedar GART: {}", e.0))?;
        engine.start_gfx(NonNull::new(gfx as *mut u32).unwrap(), vram_gpu + GFX_RING_OFFSET, GFX_RING_BYTES as u32)
            .map_err(|e| anyhow!("Cedar GFX ring: {}", e.0))?;
        engine.gfx_ib_test(NonNull::new(ib_test as *mut u32).unwrap(), vram_gpu + IB_TEST_OFFSET)
            .map_err(|e| anyhow!("Cedar IB test: {}", e.0))?;
        gtt
    };
    eprintln!("[cedar] CP, GFX ring, IB and IH ready: interrupts {:?}", engine.interrupt_counts());
    let info = engine.info();
    // The pointer has its own thread and register access: nothing a ring or a
    // frame does holds it up. Shapes live in reserved VRAM, written once.
    // SAFETY: the mapping is reserved for the cursor and never unmapped.
    let mut cursor = unsafe {
        Cursor::start(
            Registers { base: mmio, interrupt },
            cursors as *mut u32,
            vram_gpu + CURSOR_OFFSET,
            |shape, image| oscar_desktop::server::cursor_image(shape, cedar_engine::CURSOR_SIDE, image),
            oscar_desktop::server::CURSOR_SHAPES,
        )
    };
    let cursor_channel = handle("cursor")?;
    std::thread::spawn(move || {
        let mut bytes = [0; oscar_desktop_native::present::CURSOR_MESSAGE];
        let mut latest = None;
        loop {
            let deadline = if latest.is_some() { 0 } else { dross_rt::FOREVER };
            match sys::channel_read(cursor_channel, &mut bytes, &mut [], deadline) {
                Ok((n, 0)) => {
                    if let Some(position) = oscar_desktop_native::present::decode_cursor(&bytes[..n]) {
                        latest = Some(position);
                    }
                }
                Ok(_) => {}
                Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {
                    if let Some((shape, x, y)) = latest.take() {
                        if shape < oscar_desktop::server::CURSOR_SHAPES && x >= 0 && y >= 0 {
                            cursor.set(shape, x, y);
                        }
                    }
                }
                Err(_) => {
                    cursor.stop();
                    return;
                }
            }
        }
    });
    let mut gtt = Ranges::new(0, GART_PAGES as u64);
    // Staging pixels and the command stream pool are pinned for the process's life.
    let staging_bytes = value("staging-bytes")?;
    let (staging, staging_bus) = sys::dma_buffer_create(dma_authority, staging_bytes).map_err(|e| anyhow!("staging: {e:?}"))?;
    let staging_page = gtt.take(staging_bytes >> 12, 1).context("GTT space for staging")? as u32;
    let (ib_pool, ib_bus) = sys::dma_buffer_create(dma_authority, IB_POOL_BYTES).map_err(|e| anyhow!("IB pool: {e:?}"))?;
    let ib_page = gtt.take(IB_POOL_BYTES >> 12, 1).context("GTT space for IB pool")? as u32;
    // SAFETY: these pins are never reclaimed while this engine runs.
    unsafe {
        engine.gart_bind(staging_page, staging_bus, (staging_bytes >> 12) as u32).map_err(|e| anyhow!("staging GART: {}", e.0))?;
        engine.gart_bind(ib_page, ib_bus, (IB_POOL_BYTES >> 12) as u32).map_err(|e| anyhow!("IB GART: {}", e.0))?;
    }
    let ib_memory = map(ib_pool, IB_POOL_BYTES)?;
    let visible_end = vram_visible.min(vram_bytes);
    let device = Arc::new(Device {
        engine: Mutex::new(engine),
        wake: Condvar::new(),
        woken: Mutex::new(0),
        pools: Mutex::new(Pools {
            visible: Ranges::new(reserved, visible_end),
            invisible: Ranges::new(visible_end, vram_bytes),
            gtt,
            retired: Vec::new(),
            vram_used: 0,
            gtt_used: 0,
            next_ib: 0,
            ib_busy: vec![[0; 2]; (IB_POOL_BYTES / IB_SLOT_BYTES) as usize],
        }),
        writeback,
        dma_authority,
        vram_resource,
        vram_cpu,
        vram_gpu,
        vram_bytes,
        vram_visible: visible_end,
        gtt_gpu,
        ib_memory,
        ib_gpu: gtt_gpu + ((ib_page as u64) << 12),
        info,
        submitted: Mutex::new([0; 2]),
        stalled: AtomicBool::new(false),
        sclk_khz: value("sclk-khz")? as u32,
        scanout_token: value("scanout-token")?,
        scanout_offsets: [scanout_offset, scanout_offset + scanout_bytes],
        scanout_bytes,
    });
    {
        let device = device.clone();
        std::thread::spawn(move || {
            let (start, mut watch) = (Instant::now(), crate::stall::Watch::default());
            loop {
                let _ = sys::notify_wait(interrupt, sys::after_ms(100));
                device.engine.lock().unwrap().process_interrupts();
                *device.woken.lock().unwrap() += 1;
                device.wake.notify_all();
                let submitted = *device.submitted.lock().unwrap();
                let now = start.elapsed().as_millis() as u64;
                for ring in [GFX, DMA] {
                    match watch.observe(ring as i32, now, device.completed(ring), submitted[ring]) {
                        Some(crate::stall::Note::Stalled(ms)) => eprintln!("[cedar] ring {ring}: no progress for {ms} ms"),
                        Some(crate::stall::Note::Advanced(ms)) => eprintln!("[cedar] ring {ring}: progress again after {ms} ms"),
                        None => {}
                    }
                }
                device.stalled.store([GFX, DMA].iter().any(|&ring| watch.stalled(ring as i32)), Ordering::Release);
            }
        });
    }
    let listener = listen(socket)?;
    // Tell the supervisor the driver is up and give it the staging RAM for the compositor.
    let control = handle("control")?;
    let staging_share = sys::dup(staging, dross_abi::rights::READ | dross_abi::rights::WRITE | dross_abi::rights::MAP | dross_abi::rights::TRANSFER | dross_abi::rights::DUPLICATE)
        .map_err(|e| anyhow!("staging handle: {e:?}"))?;
    sys::channel_write(control, &0i64.to_le_bytes(), &[staging_share]).map_err(|e| anyhow!("ready message: {e:?}"))?;
    eprintln!("[cedar] serving on {socket}");
    if let Some(present) = boot.handle("present") {
        let device = device.clone();
        let scanout_gpu = vram_gpu + scanout_offset;
        let staging_gpu = gtt_gpu + ((staging_page as u64) << 12);
        let (width, height) = (value("width")? as u32, value("height")? as u32);
        std::thread::spawn(move || serve_present(device, present, staging_gpu, staging_bytes, scanout_gpu, width, height));
    }
    loop {
        // SAFETY: accept on our listening socket.
        let connection = unsafe { libc::accept4(listener.as_raw_fd(), std::ptr::null_mut(), std::ptr::null_mut(), libc::SOCK_CLOEXEC) };
        if connection < 0 {
            eprintln!("[cedar] accept: {}", std::io::Error::last_os_error());
            continue;
        }
        // SAFETY: accept returned a new descriptor.
        let connection = unsafe { OwnedFd::from_raw_fd(connection) };
        let device = device.clone();
        std::thread::spawn(move || {
            if let Err(error) = serve_client(device, connection) {
                eprintln!("[cedar] client: {error:#}");
            }
        });
    }
}
