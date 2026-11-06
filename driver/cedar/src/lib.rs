//! Cedar's synchronous local-VRAM DMA engine, hosted from Linux Radeon C.
//!
//! The owner must initialize the ASIC/VRAM first and exclusively own the GPU.
//! This interface never enables PCI bus mastering, IRQs or shaders. Host DMA
//! requires an explicit coherent pinned-buffer mapping and owner-managed BME.
#![no_std]
extern crate alloc;
use alloc::{boxed::Box, vec};
use core::{ffi::c_void, ptr::NonNull};

/// MMIO offsets are bytes. Implementations must order device and VRAM accesses.
pub trait Io {
    fn read(&mut self, register: u32) -> u32;
    fn write(&mut self, register: u32, value: u32);
    fn delay_us(&mut self, us: u32);
    fn barrier(&mut self);
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub i32);
#[repr(C)]
struct Callbacks {
    context: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void, u32) -> u32,
    write: unsafe extern "C" fn(*mut c_void, u32, u32),
    delay: unsafe extern "C" fn(*mut c_void, u32),
    barrier: unsafe extern "C" fn(*mut c_void),
}
unsafe extern "C" {
    fn cedar_state_size() -> usize;
    fn cedar_start(
        state: *mut c_void,
        callbacks: *const Callbacks,
        ring: *mut u32,
        ring_gpu: u64,
        wb: *mut u32,
        wb_gpu: u64,
        vram_start: u64,
        vram_end: u64,
        timeout_us: u32,
    ) -> i32;
    fn cedar_map_host(state: *mut c_void, table: *mut u64, table_gpu: u64, bus: u64, bytes: u32) -> i32;
    fn cedar_copy_pages(state: *mut c_void, src: u64, dst: u64, pages: u32) -> i32;
    fn cedar_stop(state: *mut c_void) -> i32;
}
unsafe extern "C" fn read<I: Io>(ctx: *mut c_void, r: u32) -> u32 {
    unsafe { &mut *ctx.cast::<I>() }.read(r)
}
unsafe extern "C" fn write<I: Io>(ctx: *mut c_void, r: u32, v: u32) {
    unsafe { &mut *ctx.cast::<I>() }.write(r, v);
}
unsafe extern "C" fn delay<I: Io>(ctx: *mut c_void, us: u32) {
    unsafe { &mut *ctx.cast::<I>() }.delay_us(us);
}
unsafe extern "C" fn barrier<I: Io>(ctx: *mut c_void) {
    unsafe { &mut *ctx.cast::<I>() }.barrier();
}

/// Reserved local VRAM mappings. Ring is 16 KiB, writeback is 4 KiB.
#[derive(Clone, Copy)]
pub struct Memory {
    pub ring: NonNull<u32>,
    pub ring_gpu: u64,
    pub writeback: NonNull<u32>,
    pub writeback_gpu: u64,
    pub vram_start: u64,
    pub vram_end: u64,
}
pub const HOST_APERTURE: u64 = 0x1000_0000;

/// Hardware cursor images are this many pixels square, one per 16 KiB of VRAM.
pub const CURSOR_SIDE: usize = 64;
const CURSOR_BYTES: u64 = 16 << 10;
// CRTC0 cursor registers from Linux's evergreen_reg.h.
const CUR_CONTROL: u32 = 0x6998;
const CUR_SURFACE_ADDRESS: u32 = 0x699c;
const CUR_SIZE: u32 = 0x69a0;
const CUR_SURFACE_ADDRESS_HIGH: u32 = 0x69a4;
const CUR_POSITION: u32 = 0x69a8;
const CUR_HOT_SPOT: u32 = 0x69ac;
const CUR_UPDATE: u32 = 0x69b8;
const CUR_UPDATE_LOCK: u32 = 1 << 16;
const CUR_ENABLE_PREMULTIPLIED: u32 = 1 | 2 << 8 | 4 << 24;

/// CRTC0's hardware cursor. It has its own register access, because moving the
/// pointer must not wait for whatever the rings or the compositor are doing.
pub struct Cursor<I: Io> {
    io: I,
    vram_gpu: u64,
    hot_spots: alloc::vec::Vec<(i32, i32)>,
}
impl<I: Io> Cursor<I> {
    /// Write every shape to VRAM and show the first at the top left. `image`
    /// fills one square image for a shape and returns its hot spot.
    ///
    /// # Safety
    /// `vram` must exclusively map `shapes` images of local VRAM at `vram_gpu`
    /// while the cursor can show them.
    pub unsafe fn start(
        io: I,
        vram: *mut u32,
        vram_gpu: u64,
        mut image: impl FnMut(u32, &mut [u32]) -> (i32, i32),
        shapes: u32,
    ) -> Self {
        let mut pixels = vec![0u32; CURSOR_SIDE * CURSOR_SIDE];
        let mut hot_spots = alloc::vec::Vec::new();
        for shape in 0..shapes {
            hot_spots.push(image(shape, &mut pixels));
            for (i, &pixel) in pixels.iter().enumerate() {
                unsafe {
                    vram.add(shape as usize * CURSOR_BYTES as usize / 4 + i).write_volatile(pixel);
                }
            }
        }
        let mut cursor = Self { io, vram_gpu, hot_spots };
        cursor.set(0, 0, 0);
        cursor
    }
    /// Show a shape with its hot spot at this position.
    pub fn set(&mut self, shape: u32, x: i32, y: i32) {
        let address = self.vram_gpu + shape as u64 * CURSOR_BYTES;
        let (hot_x, hot_y) = self.hot_spots[shape as usize];
        let (x, y) = (x - hot_x, y - hot_y);
        // Off the top or left edge, the cursor origin moves into the image.
        let (origin_x, origin_y) = ((-x).clamp(0, 63) as u32, (-y).clamp(0, 63) as u32);
        let side = CURSOR_SIDE as u32 - 1;
        let io = &mut self.io;
        let update = io.read(CUR_UPDATE);
        io.write(CUR_UPDATE, update | CUR_UPDATE_LOCK);
        io.write(CUR_SURFACE_ADDRESS_HIGH, (address >> 32) as u32);
        io.write(CUR_SURFACE_ADDRESS, address as u32);
        io.write(CUR_SIZE, side << 16 | side);
        io.write(CUR_POSITION, (x.max(0) as u32) << 16 | y.max(0) as u32);
        io.write(CUR_HOT_SPOT, origin_x << 16 | origin_y);
        io.write(CUR_CONTROL, CUR_ENABLE_PREMULTIPLIED);
        io.write(CUR_UPDATE, update & !CUR_UPDATE_LOCK);
    }
    /// Control, surface address and position, as the hardware reads them.
    pub fn registers(&mut self) -> (u32, u32, u32) {
        (self.io.read(CUR_CONTROL), self.io.read(CUR_SURFACE_ADDRESS), self.io.read(CUR_POSITION))
    }
    pub fn stop(&mut self) {
        let update = self.io.read(CUR_UPDATE);
        self.io.write(CUR_UPDATE, update | CUR_UPDATE_LOCK);
        self.io.write(CUR_CONTROL, 0);
        self.io.write(CUR_UPDATE, update & !CUR_UPDATE_LOCK);
    }
}

pub struct Engine<I: Io> {
    state: Box<[u64]>,
    // Box keeps C's callback context stable when Engine is moved.
    _io: Box<I>,
    running: bool,
}
impl<I: Io> Engine<I> {
    /// Run the upstream bounded ring write/readback test and start the ring.
    ///
    /// # Safety
    /// Ring and writeback must be disjoint, uncached/device mapped VRAM with
    /// at least 16 KiB and 4 KiB respectively. Both mappings and the MMIO
    /// authority in `io` must outlive this engine, remain exclusively owned,
    /// and survive failed/timeout commands until the GPU has stopped. All
    /// addresses are GPU local addresses (not PCI BAR/CPU addresses).
    pub unsafe fn start(io: I, memory: Memory, timeout_us: u32) -> Result<Self, Error> {
        let bytes = unsafe { cedar_state_size() };
        let mut state = vec![0u64; bytes.div_ceil(8)].into_boxed_slice();
        let mut io = Box::new(io);
        let callbacks = Callbacks {
            context: (&mut *io as *mut I).cast(),
            read: read::<I>,
            write: write::<I>,
            delay: delay::<I>,
            barrier: barrier::<I>,
        };
        let result = unsafe {
            cedar_start(
                state.as_mut_ptr().cast(),
                &callbacks,
                memory.ring.as_ptr(),
                memory.ring_gpu,
                memory.writeback.as_ptr(),
                memory.writeback_gpu,
                memory.vram_start,
                memory.vram_end,
                timeout_us,
            )
        };
        if result != 0 {
            return Err(Error(result));
        }
        Ok(Self { state, _io: io, running: true })
    }
    /// Install upstream Radeon GART mapping for one coherent host buffer.
    /// The returned GPU aperture begins at `HOST_APERTURE`.
    ///
    /// # Safety
    /// `table` must exclusively map 32 KiB of local VRAM at `table_gpu`,
    /// disjoint from command memory and display surfaces. The table mapping
    /// must outlive this engine. `bus` must identify contiguous coherent,
    /// pinned RAM of `bytes` bytes, which must remain pinned until `stop`
    /// succeeds and PCI bus mastering is disabled by the owner. Bus mastering
    /// must be disabled during this call. No IOMMU fallback is performed.
    pub unsafe fn map_coherent_host(
        &mut self,
        table: NonNull<u64>,
        table_gpu: u64,
        bus: u64,
        bytes: u32,
    ) -> Result<(), Error> {
        if !self.running {
            return Err(Error(-5));
        }
        let result = unsafe { cedar_map_host(self.state.as_mut_ptr().cast(), table.as_ptr(), table_gpu, bus, bytes) };
        if result == 0 { Ok(()) } else { Err(Error(result)) }
    }
    /// Copy disjoint, page-aligned VRAM ranges. Each submission is at most
    /// 1 MiB and completes before the next starts. Reserved engine pages and
    /// out-of-VRAM addresses are rejected before writing the ring.
    pub fn copy_pages(&mut self, src: u64, dst: u64, pages: u32) -> Result<(), Error> {
        if !self.running {
            return Err(Error(-5));
        }
        // C validates the entire request before enqueue; split only after all
        // arithmetic and range checks in the single-submission API succeed.
        let result = unsafe { cedar_copy_pages(self.state.as_mut_ptr().cast(), src, dst, pages) };
        if result == 0 { Ok(()) } else { Err(Error(result)) }
    }
    /// Drain within the configured bound, then disable the ring. A timeout
    /// still disables the ring and permanently rejects future submissions.
    pub fn stop(&mut self) -> Result<(), Error> {
        if !self.running {
            return Ok(());
        }
        self.running = false;
        let result = unsafe { cedar_stop(self.state.as_mut_ptr().cast()) };
        if result == 0 { Ok(()) } else { Err(Error(result)) }
    }
}
impl<I: Io> Drop for Engine<I> {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
#[cfg(test)]
mod tests;
