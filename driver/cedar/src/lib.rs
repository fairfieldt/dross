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
    fn cedar_cp_boot(state: *mut c_void, pfp: *const u8, me: *const u8, ring: *mut u32, ring_gpu: u64, ring_bytes: u32) -> i32;
    fn cedar_cp_submit(state: *mut c_void, ib_gpu: u64, length_dw: u32, seq: *mut u32) -> i32;
    fn cedar_cp_wait(state: *mut c_void, seq: u32) -> i32;
    fn cedar_cp_scratch(state: *mut c_void) -> u32;
    fn cedar_cp_ib_test_write(ib: *mut u32, value: u32);
    fn cedar_gart_start(state: *mut c_void, table: *mut u64, table_gpu: u64, pages: u32) -> i32;
    fn cedar_gart_bind(state: *mut c_void, page: u32, bus: u64, pages: u32) -> i32;
    fn cedar_gtt_start(state: *mut c_void) -> u64;
    fn cedar_dma_submit(state: *mut c_void, src: u64, dst: u64, pages: u32, seq: *mut u32) -> i32;
    fn cedar_dma_submit_ib(state: *mut c_void, ib_gpu: u64, length_dw: u32, seq: *mut u32) -> i32;
    fn cedar_process_interrupts(state: *mut c_void);
    fn cedar_poison(state: *mut c_void);
    fn cedar_get_info(state: *mut c_void, out: *mut Info);
    fn cedar_cs_check(state: *mut c_void, ib: *mut u32, out: *mut u32, length_dw: u32, reloc_chunk: *mut u32, reloc_dw: u32,
        relocs: *const Reloc, nrelocs: u32, list: *mut c_void, bos: *mut c_void, flags: u32, dma: bool) -> i32;
    fn cedar_cs_scratch_list() -> usize;
    fn cedar_cs_scratch_bo() -> usize;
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

/// What `evergreen_gpu_init` configured, for clients that build command streams.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Info {
    pub tile_config: u32,
    pub backend_map: u32,
    pub max_backends: u32,
    pub max_tile_pipes: u32,
    pub max_pipes: u32,
    pub num_ses: u32,
    pub active_simds: u32,
}
/// One buffer a command stream refers to.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Reloc {
    pub gpu_offset: u64,
    pub size: u64,
    pub tiling: u32,
    pub pad: u32,
}
/// GPU-side writeback offsets, in dwords, for an owner reading fences itself.
pub const FENCE_DMA_DWORD: usize = 4;
pub const FENCE_GFX_DWORD: usize = 768;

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
// CRTC0 surface registers, from the same file.
const GRPH_PRIMARY_SURFACE_ADDRESS: u32 = 0x6810;
const GRPH_PRIMARY_SURFACE_ADDRESS_HIGH: u32 = 0x681c;
const GRPH_UPDATE: u32 = 0x6844;
const GRPH_SURFACE_UPDATE_PENDING: u32 = 1 << 2;
const GRPH_FLIP_CONTROL: u32 = 0x6848;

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
    /// Load the CP firmware, initialize the GFX block and test the ring.
    ///
    /// # Safety
    /// `ring` must exclusively map `ring_bytes` of local VRAM at `ring_gpu`
    /// for this engine's lifetime, power of two, at least 64 KiB, page aligned.
    pub unsafe fn start_gfx(&mut self, ring: NonNull<u32>, ring_gpu: u64, ring_bytes: u32) -> Result<(), Error> {
        if !self.running {
            return Err(Error(-5));
        }
        let result = unsafe {
            cedar_cp_boot(self.state.as_mut_ptr().cast(), firmware::PFP.as_ptr(), firmware::ME.as_ptr(), ring.as_ptr(), ring_gpu, ring_bytes)
        };
        if result == 0 { Ok(()) } else { Err(Error(result)) }
    }
    /// Submit one indirect buffer; returns the sequence its fence will signal.
    ///
    /// # Safety
    /// The buffer and everything its commands reach must stay valid and
    /// pinned until `gfx_wait` for the returned sequence succeeds.
    pub unsafe fn gfx_submit(&mut self, ib_gpu: u64, length_dw: u32) -> Result<u32, Error> {
        if !self.running {
            return Err(Error(-5));
        }
        let mut seq = 0;
        let result = unsafe { cedar_cp_submit(self.state.as_mut_ptr().cast(), ib_gpu, length_dw, &mut seq) };
        if result == 0 { Ok(seq) } else { Err(Error(result)) }
    }
    /// Wait for a sequence within the engine's bound; a timeout poisons it.
    pub fn gfx_wait(&mut self, seq: u32) -> Result<(), Error> {
        let result = unsafe { cedar_cp_wait(self.state.as_mut_ptr().cast(), seq) };
        if result == 0 { Ok(()) } else { Err(Error(result)) }
    }
    /// Check CP fetch, execution and its fence with one indirect buffer. `ib`
    /// must map at least 12 bytes of VRAM at `ib_gpu`, unused by the GPU.
    ///
    /// # Safety
    /// As for `gfx_submit`.
    pub unsafe fn gfx_ib_test(&mut self, ib: NonNull<u32>, ib_gpu: u64) -> Result<(), Error> {
        const MAGIC: u32 = 0xdead_beef;
        unsafe { cedar_cp_ib_test_write(ib.as_ptr(), MAGIC) };
        let seq = unsafe { self.gfx_submit(ib_gpu, 3)? };
        self.gfx_wait(seq)?;
        let value = unsafe { cedar_cp_scratch(self.state.as_mut_ptr().cast()) };
        if value == MAGIC { Ok(()) } else { Err(Error(-5)) }
    }
    /// A GTT with `pages` entries, all invalid until `gart_bind`.
    ///
    /// # Safety
    /// `table` must exclusively map `pages * 8` bytes of local VRAM at
    /// `table_gpu` for this engine's lifetime. PCI bus mastering must be off.
    pub unsafe fn gart_start(&mut self, table: NonNull<u64>, table_gpu: u64, pages: u32) -> Result<u64, Error> {
        if !self.running {
            return Err(Error(-5));
        }
        let state = self.state.as_mut_ptr().cast();
        let result = unsafe { cedar_gart_start(state, table.as_ptr(), table_gpu, pages) };
        if result == 0 { Ok(unsafe { cedar_gtt_start(state) }) } else { Err(Error(result)) }
    }
    /// Point GTT entries at pinned coherent RAM, or clear them with `bus` 0.
    ///
    /// # Safety
    /// `bus` must be pinned, contiguous, coherent RAM until the entries are
    /// cleared, and nothing submitted may still reach entries being cleared.
    pub unsafe fn gart_bind(&mut self, page: u32, bus: u64, pages: u32) -> Result<(), Error> {
        let result = unsafe { cedar_gart_bind(self.state.as_mut_ptr().cast(), page, bus, pages) };
        if result == 0 { Ok(()) } else { Err(Error(result)) }
    }
    /// Queue a page copy with a fence and its interrupt, without waiting.
    pub fn dma_submit(&mut self, src: u64, dst: u64, pages: u32) -> Result<u32, Error> {
        if !self.running {
            return Err(Error(-5));
        }
        let mut seq = 0;
        let result = unsafe { cedar_dma_submit(self.state.as_mut_ptr().cast(), src, dst, pages, &mut seq) };
        if result == 0 { Ok(seq) } else { Err(Error(result)) }
    }
    /// Queue one checked indirect buffer on the DMA ring, without waiting.
    ///
    /// # Safety
    /// As for `gfx_submit`.
    pub unsafe fn dma_submit_ib(&mut self, ib_gpu: u64, length_dw: u32) -> Result<u32, Error> {
        if !self.running {
            return Err(Error(-5));
        }
        let mut seq = 0;
        let result = unsafe { cedar_dma_submit_ib(self.state.as_mut_ptr().cast(), ib_gpu, length_dw, &mut seq) };
        if result == 0 { Ok(seq) } else { Err(Error(result)) }
    }
    /// Linux's `evergreen_page_flip` for CRTC0, latching at the next vblank.
    pub fn flip_start(&mut self, address: u64) {
        let io = &mut *self._io;
        io.write(GRPH_FLIP_CONTROL, 0);
        io.write(GRPH_PRIMARY_SURFACE_ADDRESS_HIGH, (address >> 32) as u32);
        io.write(GRPH_PRIMARY_SURFACE_ADDRESS, address as u32);
        io.read(GRPH_PRIMARY_SURFACE_ADDRESS);
    }
    /// Trace only: where scanout is, and where its vertical blank starts and ends.
    pub fn crtc_position(&mut self) -> (u32, u32) {
        (self._io.read(0x6e90), self._io.read(0x6e34))
    }
    pub fn flip_pending(&mut self) -> bool {
        self._io.read(GRPH_UPDATE) & GRPH_SURFACE_UPDATE_PENDING != 0
    }
    /// Drain the interrupt ring. Moving its read pointer re-arms MSI.
    pub fn process_interrupts(&mut self) {
        unsafe { cedar_process_interrupts(self.state.as_mut_ptr().cast()) }
    }
    /// A fence missed its bound: stop the rings and refuse further work.
    pub fn poison(&mut self) {
        unsafe { cedar_poison(self.state.as_mut_ptr().cast()) }
    }
    pub fn info(&mut self) -> Info {
        let mut info = Info::default();
        unsafe { cedar_get_info(self.state.as_mut_ptr().cast(), &mut info) };
        info
    }
    /// Run Linux's Evergreen command checker over a private copy of a command
    /// stream. On success `out` holds the patched commands to submit. Each
    /// `relocs` entry must describe a buffer pinned at that GPU address.
    pub fn check_commands(
        &mut self,
        commands: &mut [u32],
        out: &mut [u32],
        reloc_chunk: &mut [u32],
        relocs: &[Reloc],
        flags: u32,
        dma: bool,
    ) -> Result<(), Error> {
        if out.len() < commands.len() || relocs.len() > u32::MAX as usize {
            return Err(Error(-22));
        }
        let list = unsafe { cedar_cs_scratch_list() } * relocs.len().max(1);
        let bos = unsafe { cedar_cs_scratch_bo() } * relocs.len().max(1);
        let mut scratch = vec![0u64; (list + bos).div_ceil(8)];
        let base = scratch.as_mut_ptr().cast::<u8>();
        let result = unsafe {
            cedar_cs_check(
                self.state.as_mut_ptr().cast(),
                commands.as_mut_ptr(),
                out.as_mut_ptr(),
                commands.len() as u32,
                reloc_chunk.as_mut_ptr(),
                reloc_chunk.len() as u32,
                relocs.as_ptr(),
                relocs.len() as u32,
                base.cast(),
                base.add(list).cast(),
                flags,
                dma,
            )
        };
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
