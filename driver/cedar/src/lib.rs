//! Cedar's synchronous local-VRAM DMA engine, hosted from Linux Radeon C.
//!
//! The owner must initialize the ASIC/VRAM first and exclusively own the GPU.
//! This interface never enables PCI bus mastering. Host DMA and interrupts
//! need an explicit coherent pinned-buffer mapping and owner-managed BME/MSI.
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
    /// Wait for the interrupt notification or `timeout_us`; return elapsed us.
    /// Only called after `start_interrupts`.
    fn wait_interrupt(&mut self, timeout_us: u32) -> u32;
}
/// Linux firmware for this chip, unmodified: `driver/linux/firmware/radeon`.
pub mod firmware {
    pub static RLC: &[u8; 3072] = include_bytes!("../../linux/firmware/radeon/CEDAR_rlc.bin");
    pub static PFP: &[u8; 4480] = include_bytes!("../../linux/firmware/radeon/CEDAR_pfp.bin");
    pub static ME: &[u8; 5504] = include_bytes!("../../linux/firmware/radeon/CEDAR_me.bin");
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
    wait_interrupt: unsafe extern "C" fn(*mut c_void, u32) -> u32,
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
    fn cedar_irq_start(state: *mut c_void, rlc: *const u8, ih: *mut u32, ih_gpu: u64) -> i32;
    fn cedar_irq_stats(state: *mut c_void, out: *mut u32);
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
unsafe extern "C" fn wait_interrupt<I: Io>(ctx: *mut c_void, us: u32) -> u32 {
    unsafe { &mut *ctx.cast::<I>() }.wait_interrupt(us)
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
            wait_interrupt: wait_interrupt::<I>,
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
    pub fn io_mut(&mut self) -> &mut I {
        &mut self._io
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
    /// Start the interrupt handler ring and take fences from interrupts.
    ///
    /// # Safety
    /// `ih` must exclusively map 64 KiB of local VRAM at `ih_gpu`, 256-byte
    /// aligned and disjoint from everything else, for this engine's lifetime.
    /// The owner must already have enabled the function's MSI and bus
    /// mastering, with a route that `Io::wait_interrupt` wakes on.
    pub unsafe fn start_interrupts(&mut self, ih: NonNull<u32>, ih_gpu: u64) -> Result<(), Error> {
        if !self.running {
            return Err(Error(-5));
        }
        let result = unsafe {
            cedar_irq_start(self.state.as_mut_ptr().cast(), firmware::RLC.as_ptr(), ih.as_ptr(), ih_gpu)
        };
        if result == 0 { Ok(()) } else { Err(Error(result)) }
    }
    /// Interrupt vectors seen: DMA trap, CP end of pipe, other, missed.
    pub fn interrupt_counts(&mut self) -> [u32; 4] {
        let mut out = [0; 4];
        unsafe { cedar_irq_stats(self.state.as_mut_ptr().cast(), out.as_mut_ptr()) };
        out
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
