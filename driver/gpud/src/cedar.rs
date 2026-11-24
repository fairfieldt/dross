//! Cedar (HD 5450) behind the classic Radeon DRM interface. Mesa's r600 reaches
//! this through libgpud_drm.so. The native display owner has already run ATOM
//! init and scanout, and enabled MSI and bus mastering; this process owns every
//! ring, the GART and the interrupt ring from then on. RV64 has no IOMMU, so
//! GTT buffers are explicit coherent physical pins and nothing falls back to
//! pretending otherwise. Evergreen has no per-process GPU VM either: Linux's
//! command checker is what confines a client to the buffers it names.
use crate::proto;
use crate::transport::{self, Attachment, Connection, Native, Spawn};
use anyhow::{Context, Result, anyhow};
use cedar_engine::{Cursor, Engine, Io, Memory, Reloc};
use dross_abi::vm;
use dross_rt::{
    Handle,
    sys,
};
#[cfg(target_os = "linux")]
use dross_rt::bootstrap::Bootstrap;
use std::collections::{BTreeMap, HashMap};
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

// Operations after amdgpu's, in the same framing as gpud_proto.h.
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
    /// A Memory handle for mapping this buffer's CPU view.
    fn map_memory(&self, bo: &Bo) -> std::result::Result<Native, i32> {
        let memory = match bo.placement {
            Placement::Gtt { memory, .. } => sys::dup(memory, CLIENT_MEMORY).map_err(|_| libc::ENOMEM)?,
            Placement::Vram { offset } | Placement::Scanout { offset } => {
                if offset + bo.size > self.vram_visible { return Err(libc::EINVAL); }
                sys::mem_physical(self.vram_resource, self.vram_cpu + offset, bo.size).map_err(|_| libc::ENOMEM)?
            }
        };
        Ok(Native::new(memory))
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
    /// From HELLO: where the client writes command streams for R_CS, mapped here read-only.
    window: Option<(Native, *const u32)>,
}
use transport::Reply;
fn reply<T: Copy>(value: &T) -> Reply {
    Ok((proto::bytes(value).to_vec(), None))
}
/// Rights of a Memory handle a client maps.
const CLIENT_MEMORY: u32 = dross_abi::rights::READ | dross_abi::rights::WRITE | dross_abi::rights::MAP | dross_abi::rights::TRANSFER;
impl Client {
    fn handle(&mut self, op: u32, payload: &[u8], incoming: Option<Attachment>) -> Reply {
        let device = self.device.clone();
        if incoming.is_some() || op != proto::HELLO && self.window.is_none() {
            return Err(libc::EINVAL);
        }
        match op {
            proto::HELLO => {
                if self.window.is_none() {
                    let memory = Native::new(sys::mem_create(WINDOW_BYTES as u64, 0).map_err(|_| libc::ENOMEM)?);
                    let address = sys::vm_map(memory.handle(), 0, WINDOW_BYTES as u64, 0, vm::READ).map_err(|_| libc::ENOMEM)?;
                    self.window = Some((memory, address as *const u32));
                }
                let hello = proto::HelloRep {
                    version: proto::VERSION,
                    bo_file_size: WINDOW_BYTES as u64,
                    vendor_id: 0x1002,
                    device_id: 0x68f9,
                    pci_bus: 7,
                    ..Default::default()
                };
                let memory = &self.window.as_ref().unwrap().0;
                let duplicate = sys::dup(memory.handle(), CLIENT_MEMORY).map_err(|_| libc::ENOMEM)?;
                Ok((proto::bytes(&hello).to_vec(), Some(Attachment::Native(Native::new(duplicate)))))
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
                let memory = device.map_memory(bo)?;
                Ok((proto::bytes(&MapRep { size: bo.size }).to_vec(), Some(Attachment::Native(memory))))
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
                let window = unsafe { std::slice::from_raw_parts(self.window.as_ref().unwrap().1, WINDOW_BYTES / 4) };
                device.submit(&mut self.bos, window, request)?;
                Ok((Vec::new(), None))
            }
            _ => Err(libc::ENOSYS),
        }
    }
}

fn serve_client(device: Arc<Device>, connection: Connection, spawn: &Spawn) -> Result<()> {
    let mut client = Client { device: device.clone(), bos: HashMap::new(), next_handle: 1, window: None };
    let result = transport::serve_client(&connection, spawn, |op, payload, incoming| client.handle(op, payload, incoming));
    let mut pools = device.pools.lock().unwrap();
    for (_, bo) in client.bos.drain() {
        let busy = bo.busy;
        pools.retired.push((bo, busy));
    }
    drop(pools);
    if let Some((_, window)) = client.window.take() {
        // Nothing else refers to this client's window mapping.
        let _ = sys::vm_unmap(window as u64, WINDOW_BYTES as u64);
    }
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

/// SCANOUT for the window server: ACQUIRE hands over the staging surface, PRESENT copies all of it to the scanned-out
/// surface on the DMA ring and answers when the copy is done, RELEASE ends the lease.
#[allow(clippy::too_many_arguments)]
fn serve_scanout(device: Arc<Device>, channel: Handle, staging: Handle, staging_gpu: u64, staging_bytes: u64, scanout_gpu: u64,
                 width: u32, height: u32, pitch: u32, mut splash: Option<BootSplash>, ending: Arc<EndScreen>,
                 desktop_shown: Arc<AtomicBool>) {
    use oscar_scanout::{self as scanout, Info, Session, Step};
    let mut session = Session::default();
    let mut bytes = [0u8; 8];
    let mut return_to_primary = false;
    loop {
        if ending.shown() {
            splash = None;
        }
        if let Some(splash) = &mut splash {
            splash.draw(&device);
        }
        let deadline = splash.as_ref().map_or(dross_rt::FOREVER, |splash| splash.log.deadline());
        let (n, nh) = match sys::channel_read(channel, &mut bytes, &mut [], deadline) {
            Ok(request) => request,
            Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => continue,
            Err(_) => return,
        };
        let Some(request) = (nh == 0).then(|| scanout::decode(&bytes[..n])).flatten() else {
            if sys::channel_write(channel, &scanout::status_reply(scanout::EINVAL), &[]).is_err() { return }
            continue;
        };
        let sent = match session.step(request) {
            Step::Refuse(status) if request == scanout::Request::Present =>
                sys::channel_write(channel, &scanout::present_reply(status, session.frame()), &[]),
            Step::Refuse(status) => sys::channel_write(channel, &scanout::status_reply(status), &[]),
            Step::Acquire => match sys::dup(staging, dross_abi::rights::READ | dross_abi::rights::WRITE | dross_abi::rights::MAP | dross_abi::rights::TRANSFER) {
                Ok(surface) => {
                    session.acquired();
                    let info = Info { width, height, pitch, frame: session.frame(), bytes: staging_bytes };
                    sys::channel_write(channel, &scanout::acquire_reply(&info), &[surface])
                }
                Err(_) => sys::channel_write(channel, &scanout::status_reply(scanout::EIO), &[]),
            },
            // The session is ending and its screen is up (serve_session_end): the desktop's last frames aren't shown.
            Step::Present if ending.shown() => {
                let result = session.presented(true);
                sys::channel_write(channel, &scanout::present_reply(result.err().unwrap_or(0), session.frame()), &[])
            }
            Step::Present => {
                // The boot screen stays up for BOOT_SCREEN_NS after the link came up: a monitor takes seconds to
                // lock onto a new mode, and until then nothing it shows is the boot screen.
                if let Some(shown) = &mut splash {
                    let until = shown.since + BOOT_SCREEN_NS;
                    let held = until.saturating_sub(sys::clock());
                    while sys::clock() < until {
                        shown.draw(&device);
                        let wake = shown.log.deadline().min(until);
                        std::thread::sleep(std::time::Duration::from_nanos(wake.saturating_sub(sys::clock())));
                    }
                    eprintln!("[cedar] boot screen shown {} ms; the desktop's first frame waited {} ms",
                              (sys::clock() - shown.since) / 1_000_000, held / 1_000_000);
                }
                // The desktop copies into the primary surface. If the splash
                // left the other surface on screen, flip only after the copy.
                if let Some(splash) = splash.take() {
                    return_to_primary = splash.front != 0;
                }
                desktop_shown.store(true, Ordering::Release);
                let pages = (staging_bytes >> 12) as u32;
                let mut status = 0;
                let mut last = None;
                let mut page = 0;
                while page < pages && status == 0 {
                    let count = (pages - page).min(256);
                    let offset = page as u64 * 4096;
                    if device.stalled.load(Ordering::Acquire) {
                        status = -libc::ECANCELED;
                        break;
                    }
                    match device.engine.lock().unwrap().dma_submit(staging_gpu + offset, scanout_gpu + offset, count) {
                        Ok(seq) => {
                            device.submitted.lock().unwrap()[DMA] = seq;
                            last = Some(seq);
                        }
                        Err(error) => status = error.0,
                    }
                    page += count;
                }
                if let (0, Some(seq)) = (status, last) {
                    let gfx = device.completed(GFX);
                    if let Err(errno) = device.wait_out([gfx, seq]) { status = -errno; }
                }
                if status == 0 && return_to_primary {
                    status = flip(&device, scanout_gpu);
                    return_to_primary = status != 0;
                }
                let result = session.presented(status == 0);
                sys::channel_write(channel, &scanout::present_reply(result.err().unwrap_or(0), session.frame()), &[])
            }
            Step::Release => sys::channel_write(channel, &scanout::status_reply(session.released(true)), &[]),
            Step::Released => sys::channel_write(channel, &scanout::status_reply(0), &[]),
        };
        if sent.is_err() { return }
    }
}

/// The session's end screen (bootinfo::splash::Ending), drawn into the second scanout surface at `surface` (CPU) and
/// flipped to once: powerd sends `restart` or `off` as the session starts to end.
#[allow(clippy::too_many_arguments)]
fn serve_session_end(device: Arc<Device>, channel: Handle, surface: u64, width: u32, height: u32, pitch: u32,
                     bytes: u64, ending: Arc<EndScreen>, hide_cursor: Handle) {
    use bootinfo::{PixelFormat, splash::{Ending, Layout, Rotation}};
    let Some(layout) = Layout::new(width as usize, height as usize, pitch as usize, bytes, PixelFormat::Bgr, Rotation::Normal)
    else { return };
    let mut message = [0u8; 16];
    while let Ok((n, _)) = sys::channel_read(channel, &mut message, &mut [], dross_rt::FOREVER) {
        let Some(end) = Ending::decode(&message[..n]) else { continue };
        // From here PRESENT stops copying (serve_scanout), so nothing else writes this surface or flips.
        ending.shown_at.store(sys::clock(), Ordering::Release);
        let _ = sys::channel_write(hide_cursor, b"end", &[]);
        let base = surface as *mut u32;
        // SAFETY: `surface` maps the second scanout surface, `bytes` long, which Layout::new checked.
        layout.draw_ending(end, |i, color| unsafe { base.add(i).write_volatile(color) });
        dross_rt::io::device_fence();
        let status = flip(&device, device.vram_gpu + device.scanout_offsets[1]);
        eprintln!("[cedar] session ending: {end:?} screen shown (flip {status})");
        return;
    }
}

/// When the session's end screen went up (sys::clock), 0 until it does.
#[derive(Default)]
struct EndScreen {
    shown_at: std::sync::atomic::AtomicU64,
}

impl EndScreen {
    fn shown(&self) -> bool {
        self.shown_at.load(Ordering::Acquire) != 0
    }
}

/// The least time the end screen is up before gpud stops (within its 5 s %stop-ms), so it can be read.
const END_SCREEN_NS: u64 = 1_500_000_000;

/// How long the boot screen stays up after Cedar's link comes up, before the desktop's first frame replaces it.
const BOOT_SCREEN_NS: u64 = 5_000_000_000;

struct BootSplash {
    layout: bootinfo::splash::Layout,
    log: oscar_scanout::boot::BootLog,
    base: u64,
    front: usize,
    /// When the link came up with the boot screen on it.
    since: u64,
}

impl BootSplash {
    fn draw(&mut self, device: &Device) {
        let Some(log) = self.log.update(sys::clock()) else { return };
        let mut engine = device.engine.lock().unwrap();
        if engine.flip_pending() {
            return;
        }
        let back = self.front ^ 1;
        let address = (self.base + back as u64 * device.scanout_bytes) as *mut u32;
        // Cedar bring-up initialized both surfaces inside the VRAM aperture.
        // Only this thread writes or flips these buffers until first PRESENT.
        self.layout.draw_log(log, |i, color| unsafe { address.add(i).write_volatile(color) });
        dross_rt::io::device_fence();
        engine.flip_start(device.vram_gpu + device.scanout_offsets[back]);
        self.front = back;
    }
}

/// Point CRTC0 at a surface and wait for the vblank that latches it. Each flip
/// is one register write; the wait sleeps, within two frames at any mode here.
/// Cedar's registers for the ATOM and AFMT code, in dwords within the register BAR.
struct AtomRegisters(u64);

impl gpud_platform::atom::execute::Hardware for AtomRegisters {
    fn read(&mut self, register: u32) -> gpud_platform::Result<u32> {
        if register as u64 * 4 >= gpud_platform::cedar::REGISTER_BYTES {
            return Err(gpud_platform::Error::Invalid(format!("register {register:#x}")));
        }
        dross_rt::io::device_fence();
        // SAFETY: within the register BAR's mapping, which lives as long as the process.
        let value = unsafe { ((self.0 + register as u64 * 4) as *const u32).read_volatile() };
        dross_rt::io::device_fence();
        Ok(value)
    }
    fn write(&mut self, register: u32, value: u32) -> gpud_platform::Result<()> {
        if register as u64 * 4 >= gpud_platform::cedar::REGISTER_BYTES {
            return Err(gpud_platform::Error::Invalid(format!("register {register:#x}")));
        }
        dross_rt::io::device_fence();
        // SAFETY: as above.
        unsafe { ((self.0 + register as u64 * 4) as *mut u32).write_volatile(value) };
        dross_rt::io::device_fence();
        Ok(())
    }
    fn now_ns(&mut self) -> u64 {
        sys::clock()
    }
    fn delay_us(&mut self, us: u32) -> gpud_platform::Result<()> {
        std::thread::sleep(std::time::Duration::from_micros(us as u64));
        Ok(())
    }
}

/// Answers audiod's START and STOP (audiod::afmt) on `channel` for as long as it is open. The encoder's audio, once on,
/// stays on across audiod's runs: a later run's START finds it so. Register work holds the engine's lock, so it never
/// meets a flip or the engine's own register use.
fn serve_hdmi(device: Arc<Device>, channel: Handle, mmio: u64, mut audio: Option<gpud_platform::atom::audio::HdmiAudio>) {
    use audiod::afmt;
    let mut request = [0u8; 8];
    loop {
        let n = match sys::channel_read(channel, &mut request, &mut [], dross_rt::FOREVER) {
            Ok((n, _)) => n,
            Err(dross_abi::Error::ShouldWait | dross_abi::Error::TimedOut) => continue,
            Err(_) => return,
        };
        let mut reply = Vec::with_capacity(4 + afmt::CTA_BYTES);
        let status = match (n, request[0], audio.as_mut()) {
            (1, _, None) => afmt::ENODEV,
            (1, afmt::START, Some(audio)) => {
                let _engine = device.engine.lock().unwrap();
                let started = if audio.active() { Ok(()) } else { audio.start(&mut AtomRegisters(mmio)) };
                match started {
                    Ok(()) => {
                        eprintln!("[cedar] HDMI audio on (DIG {}, {} kHz)", audio.dig(), audio.clock_khz());
                        reply.extend_from_slice(&0i32.to_le_bytes());
                        reply.extend_from_slice(&audio.cta());
                        let _ = sys::channel_write(channel, &reply, &[]);
                        continue;
                    }
                    Err(error) => {
                        eprintln!("[cedar] HDMI audio did not start: {error}");
                        afmt::EIO
                    }
                }
            }
            (1, afmt::STOP, Some(audio)) => {
                let _engine = device.engine.lock().unwrap();
                match audio.stop(&mut AtomRegisters(mmio)) {
                    Ok(()) => 0,
                    Err(error) => {
                        eprintln!("[cedar] HDMI audio did not stop: {error}");
                        afmt::EIO
                    }
                }
            }
            _ => -22,
        };
        reply.extend_from_slice(&status.to_le_bytes());
        let _ = sys::channel_write(channel, &reply, &[]);
    }
}

fn flip(device: &Device, address: u64) -> i32 {
    let start = Instant::now();
    device.engine.lock().unwrap().flip_start(address);
    loop {
        if !device.engine.lock().unwrap().flip_pending() {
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
        std::thread::sleep(Duration::from_micros(500));
    }
}

/// Everything the display supervisor delegates, named in the bootstrap message.
pub fn run() -> Result<()> {
    #[cfg(target_os = "linux")]
    let boot = Bootstrap::read(Handle(1)).map_err(|e| anyhow!("bootstrap: {e:?}"))?;
    #[cfg(target_os = "dross")]
    let boot = gpud_platform::dross::bootstrap().context("native Cedar bootstrap")?;
    let handle = |name: &str| boot.handle(name).with_context(|| format!("bootstrap handle {name}"));
    let value = |name: &str| boot.value_u64(name).with_context(|| format!("bootstrap value {name}"));
    // As a service line, with a pcid connection, this process brings the card up itself (five's graph); otherwise a
    // display supervisor (rv-desktop) did, and hands over what it made.
    #[cfg(target_os = "dross")]
    let pcid = boot.handle("pci").is_some();
    #[cfg(not(target_os = "dross"))]
    let pcid = false;
    let mut grant = if pcid {
        #[cfg(target_os = "dross")]
        { crate::cedar_pcid::bring_up(&boot)? }
        #[cfg(not(target_os = "dross"))]
        unreachable!()
    } else {
        crate::cedar_pcid::Grant {
            mmio: map(handle("mmio")?, value("mmio-bytes")?)?,
            vram_cpu: value("vram-cpu")?, vram_visible: value("vram-visible")?, vram_gpu: value("vram-gpu")?,
            vram_bytes: value("vram-bytes")?, vram_resource: handle("vram-resource")?, interrupt: handle("interrupt")?,
            dma_authority: handle("dma")?, scanout_offset: value("scanout-offset")?, scanout_bytes: value("scanout-bytes")?,
            staging_bytes: value("staging-bytes")?, width: value("width")? as u32, height: value("height")? as u32,
            pitch: (value("width")? as u32 + 63) & !63, sclk_khz: value("sclk-khz")? as u32,
            scanout_token: value("scanout-token")?,
            splash_base: None,
            link_up_ns: 0,
            audio: None,
        }
    };
    let mmio = grant.mmio;
    let (vram_cpu, vram_visible, vram_gpu, vram_bytes) = (grant.vram_cpu, grant.vram_visible, grant.vram_gpu, grant.vram_bytes);
    let (vram_resource, interrupt, dma_authority) = (grant.vram_resource, grant.interrupt, grant.dma_authority);
    let (scanout_offset, scanout_bytes) = (grant.scanout_offset, grant.scanout_bytes);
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
    // The session's end screen hides the pointer: serve_session_end writes to `hide_cursor`.
    let (hide_cursor, cursor_hidden) = sys::channel_create().map_err(|e| anyhow!("cursor end channel: {e:?}"))?;
    // No pointer over the boot screen: positions wait until the desktop's first frame is up (serve_scanout).
    let desktop_shown = Arc::new(AtomicBool::new(grant.splash_base.is_none()));
    let pointer_waits = desktop_shown.clone();
    // Cursor::start shows the first shape at the top left; over the boot screen, off until the desktop draws one.
    if !desktop_shown.load(Ordering::Acquire) {
        cursor.stop();
    }
    // Without a cursor channel the window server draws the pointer itself.
    if let Some(cursor_channel) = boot.handle("cursor") { std::thread::spawn(move || {
        let mut bytes = [0; oscar_desktop_native::present::CURSOR_MESSAGE];
        let mut latest = None;
        let wake = sys::notify_create().expect("cursor wake");
        sys::channel_bind(cursor_channel, wake, 1).expect("cursor wake");
        sys::channel_bind(cursor_hidden, wake, 2).expect("cursor end wake");
        loop {
            let shown = pointer_waits.load(Ordering::Acquire);
            // While the boot screen is up, look again every 100 ms for the desktop rather than draw the pointer.
            let deadline = match (latest.is_some(), shown) {
                (true, true) => 0,
                (true, false) => sys::clock() + 100_000_000,
                (false, _) => dross_rt::FOREVER,
            };
            let bits = sys::notify_wait(wake, deadline).unwrap_or(0);
            if bits & 2 != 0 {
                cursor.stop();
                return;
            }
            match sys::channel_read(cursor_channel, &mut bytes, &mut [], 0) {
                Ok((n, 0)) => {
                    if let Some(position) = oscar_desktop_native::present::decode_cursor(&bytes[..n]) {
                        latest = Some(position);
                    }
                }
                Ok(_) => {}
                Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {
                    if !pointer_waits.load(Ordering::Acquire) {
                        continue;
                    }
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
    }); } else { cursor.stop(); }
    let mut gtt = Ranges::new(0, GART_PAGES as u64);
    // Staging pixels and the command stream pool are pinned for the process's life.
    let staging_bytes = grant.staging_bytes;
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
        sclk_khz: grant.sclk_khz,
        scanout_token: grant.scanout_token,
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
    // Tell the supervisor the driver is up and give it the staging RAM for the compositor.
    if let Some(control) = boot.handle("control") {
        let staging_share = sys::dup(staging, dross_abi::rights::READ | dross_abi::rights::WRITE | dross_abi::rights::MAP | dross_abi::rights::TRANSFER | dross_abi::rights::DUPLICATE)
            .map_err(|e| anyhow!("staging handle: {e:?}"))?;
        sys::channel_write(control, &0i64.to_le_bytes(), &[staging_share]).map_err(|e| anyhow!("ready message: {e:?}"))?;
    }
    let scanout_gpu = vram_gpu + scanout_offset;
    let staging_gpu = gtt_gpu + ((staging_page as u64) << 12);
    let (width, height) = (grant.width, grant.height);
    // Set once the session's end screen is up: the desktop's frames stop reaching the display.
    let ending = Arc::new(EndScreen::default());
    if let Some(present) = boot.handle("present") {
        let device = device.clone();
        std::thread::spawn(move || serve_present(device, present, staging_gpu, staging_bytes, scanout_gpu, width, height));
    }
    // The window server's scanout (SCANOUT): the staging RAM is its surface, and each PRESENT copies it to the
    // scanned-out VRAM.
    if let Some(scanout) = boot.handle("scanout") {
        let device = device.clone();
        let pitch = grant.pitch;
        let splash = grant.splash_base.and_then(|base| {
            use bootinfo::{PixelFormat, splash::{Layout, Rotation}};
            let layout = Layout::new(width as usize, height as usize, pitch as usize, scanout_bytes, PixelFormat::Bgr, Rotation::Normal)?;
            let log = oscar_scanout::boot::BootLog::new(oscar_scanout::boot::BootLog::source(&boot)?);
            Some(BootSplash { layout, log, base, front: 0, since: grant.link_up_ns })
        });
        let ending = ending.clone();
        let desktop_shown = desktop_shown.clone();
        std::thread::spawn(move || serve_scanout(device, scanout, staging, staging_gpu, staging_bytes, scanout_gpu, width, height, pitch, splash, ending, desktop_shown));
    }
    // powerd's `session-end`: from the moment a restart or power-off starts, the screen says so, in the boot screen's
    // style, on the surface the desktop isn't drawing into, until the machine resets.
    if let Some(channel) = boot.handle("session-end") {
        let surface = window(device.scanout_offsets[1], scanout_bytes)?;
        let (device, ending, pitch) = (device.clone(), ending.clone(), grant.pitch);
        std::thread::spawn(move || serve_session_end(device, channel, surface, width, height, pitch, scanout_bytes, ending, hide_cursor));
    }
    // HDMI audio's display side for audiod (audiod::afmt): the encoder's audio packets for the attached sink.
    if let Some(channel) = boot.handle("hdmi") {
        let device = device.clone();
        let audio = grant.audio.take();
        std::thread::spawn(move || serve_hdmi(device, channel, mmio, audio));
    }
    // init's stop request (a `service` line): the engine stops as for the display supervisor's Stop, and the run ends.
    // The next run brings the card up again from what this one left.
    if let Some(stop) = boot.handle("service/stop") {
        let (device, ending) = (device.clone(), ending.clone());
        std::thread::spawn(move || {
            let mut bytes = [0u8; 8];
            if let Ok((4, 0)) = sys::channel_read(stop, &mut bytes, &mut [], dross_rt::FOREVER) {
                let mut engine = device.engine.lock().unwrap();
                // A next run starts from the primary surface; at the session's end the end screen stays, and stays
                // up at least END_SCREEN_NS: Five's drain takes a few hundred ms, too short to read.
                let surface = if ending.shown() { 1 } else { 0 };
                if surface == 1 {
                    drop(engine);
                    let until = ending.shown_at.load(Ordering::Acquire) + END_SCREEN_NS;
                    std::thread::sleep(std::time::Duration::from_nanos(until.saturating_sub(sys::clock())));
                    engine = device.engine.lock().unwrap();
                }
                engine.flip_start(device.vram_gpu + device.scanout_offsets[surface]);
                let stopped = engine.stop();
                eprintln!("[cedar] stop requested; stopped: {stopped:?}");
                std::process::exit(if stopped.is_ok() { 0 } else { 1 });
            }
        });
    }
    let clients = boot.handles.iter().filter(|(name, _)| name == "client").map(|(_, h)| *h).collect();
    let spawn = Spawn::new(move |connection, spawn| {
        let device = device.clone();
        std::thread::spawn(move || {
            if let Err(error) = serve_client(device, connection, &spawn) {
                eprintln!("[cedar] client: {error:#}");
            }
        });
    });
    transport::run(transport::Clients::Channels(clients, gpud_platform::dross::bootstrap_handles("factory")), spawn)
}
