//! Local-VRAM Evergreen DMA. No PCI BME, system DMA, firmware or MSI needed.
use super::*;
use alloc::sync::Arc;
use cedar_engine::{Engine, Io, Memory};
use core::ptr::NonNull;

const RING_OFFSET: u64 = 16 << 20;
const TABLE_OFFSET: u64 = RING_OFFSET + 20480;
const WB_OFFSET: u64 = RING_OFFSET + 16384;
const SOURCE_OFFSET: u64 = 20 << 20;
const DESTINATION_OFFSET: u64 = 21 << 20;
const TEST_BYTES: u64 = 1 << 20;

const IH_OFFSET: u64 = RING_OFFSET + (64 << 10);
const IH_BYTES: u64 = 64 << 10;
const GFX_RING_OFFSET: u64 = RING_OFFSET + (128 << 10);
const GFX_RING_BYTES: u64 = 64 << 10;
const IB_OFFSET: u64 = RING_OFFSET + (192 << 10);
const CURSOR_OFFSET: u64 = RING_OFFSET + (256 << 10);
const CURSOR_SIDE: usize = 64;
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

struct Registers {
    base: u64,
    interrupt: Option<Handle>,
}
impl Io for Registers {
    fn read(&mut self, register: u32) -> u32 {
        assert!(register & 3 == 0 && (register as u64) < cedar::REGISTER_BYTES);
        designware::fence();
        let value = unsafe { ((self.base + register as u64) as *const u32).read_volatile() };
        designware::fence();
        value
    }
    fn write(&mut self, register: u32, value: u32) {
        assert!(register & 3 == 0 && (register as u64) < cedar::REGISTER_BYTES);
        designware::fence();
        unsafe {
            ((self.base + register as u64) as *mut u32).write_volatile(value);
        }
        designware::fence();
    }
    fn delay_us(&mut self, us: u32) {
        let end = sys::clock().saturating_add(us as u64 * 1000);
        while sys::clock() < end {
            core::hint::spin_loop();
        }
    }
    fn barrier(&mut self) {
        designware::fence();
    }
    fn wait_interrupt(&mut self, timeout_us: u32) -> u32 {
        let start = sys::clock();
        let deadline = start.saturating_add(timeout_us as u64 * 1000);
        // A timeout is the caller's to judge from the fence it reads next.
        let _ = sys::notify_wait(self.interrupt.expect("interrupts started"), deadline);
        ((sys::clock() - start) / 1000).min(u32::MAX as u64) as u32
    }
}
// Drop engine before unmapping its command memory and MMIO authority.
pub(super) struct Acceleration {
    engine: Engine<Registers>,
    _ring: Mapping,
    _writeback: Mapping,
    _mmio: Arc<Mapping>,
    table: Mapping,
    ih: Mapping,
    gfx_ring: Mapping,
    ib: Mapping,
    cursors: Mapping,
    hot_spots: [(i32, i32); oscar_desktop::server::CURSOR_SHAPES as usize],
    gpu_base: u64,
}
impl Acceleration {
    pub(super) fn mmio(&self) -> &Mapping { &self._mmio }
    pub(super) fn start(
        mmio: Mapping,
        gpu_base: u64,
        vram_bytes: u64,
        mapping: impl Fn(u64, u64, bool) -> Mapping,
        aperture: u64,
    ) -> Self {
        assert!(vram_bytes >= 64 << 20);
        let ring = mapping(aperture + RING_OFFSET, 16384, true);
        let writeback = mapping(aperture + WB_OFFSET, 4096, true);
        let memory = Memory {
            ring: NonNull::new(ring.base as *mut u32).unwrap(),
            ring_gpu: gpu_base + RING_OFFSET,
            writeback: NonNull::new(writeback.base as *mut u32).unwrap(),
            writeback_gpu: gpu_base + WB_OFFSET,
            vram_start: gpu_base,
            vram_end: gpu_base.checked_add(vram_bytes).unwrap(),
        };
        println!(
            "rv-gpu: Cedar DMA before init: cntl {:#x}, status {:#x}, rptr {:#x}, wptr {:#x}",
            mmio.read(0xd000),
            mmio.read(0xd034),
            mmio.read(0xd008),
            mmio.read(0xd00c)
        );
        let result = unsafe { Engine::start(Registers { base: mmio.base, interrupt: None }, memory, 100_000) };
        if let Err(error) = result.as_ref() {
            println!(
                "rv-gpu: Cedar DMA init failed {error:?}: cntl {:#x}, status {:#x}, rptr {:#x}, wptr {:#x}, SRBM {:#x}",
                mmio.read(0xd000),
                mmio.read(0xd034),
                mmio.read(0xd008),
                mmio.read(0xd00c),
                mmio.read(0xe50)
            );
        }
        let engine = result.expect("Cedar bounded upstream DMA ring test");
        println!("rv-gpu: Cedar upstream Radeon DMA ring test PASS");
        let mut acceleration = Self {
            engine,
            _ring: ring,
            _writeback: writeback,
            _mmio: Arc::new(mmio),
            table: mapping(aperture + TABLE_OFFSET, 32768, true),
            ih: mapping(aperture + IH_OFFSET, IH_BYTES, true),
            gfx_ring: mapping(aperture + GFX_RING_OFFSET, GFX_RING_BYTES, true),
            ib: mapping(aperture + IB_OFFSET, 4096, true),
            cursors: mapping(aperture + CURSOR_OFFSET, CURSOR_BYTES * oscar_desktop::server::CURSOR_SHAPES as u64, true),
            hot_spots: [(0, 0); oscar_desktop::server::CURSOR_SHAPES as usize],
            gpu_base,
        };
        let source = mapping(aperture + SOURCE_OFFSET, TEST_BYTES, true);
        let destination = mapping(aperture + DESTINATION_OFFSET, TEST_BYTES, true);
        // Exercise the complete transfer, high GPU address bits, fence and
        // CPU visibility. Do not infer throughput from this correctness test.
        for i in 0..(TEST_BYTES / 4) as u32 {
            source.write(i * 4, 0xc3a5_96e1u32 ^ i.wrapping_mul(0x9e37_79b9));
            destination.write(i * 4, 0);
        }
        acceleration
            .copy_pages(SOURCE_OFFSET, DESTINATION_OFFSET, 256)
            .expect("Cedar GPU copy/fence");
        assert!(
            (0..(TEST_BYTES / 4) as u32)
                .all(|i| destination.read(i * 4) == 0xc3a5_96e1u32 ^ i.wrapping_mul(0x9e37_79b9)),
            "Cedar GPU copy CPU readback"
        );
        println!("rv-gpu: Cedar 1 MiB GPU copy, polled fence and complete CPU readback PASS");
        acceleration
    }
    pub(super) fn clock_sampler(&self, rom: Vec<u8>) -> ClockSampler {
        ClockSampler::new(rom, self._mmio.clone())
    }
    /// Requires MSI routed to `notification` and PCI bus mastering on.
    pub(super) fn start_interrupts(&mut self, notification: Handle) -> Result<(), cedar_engine::Error> {
        self.engine.io_mut().interrupt = Some(notification);
        unsafe {
            self.engine.start_interrupts(NonNull::new(self.ih.base as *mut u32).unwrap(), self.gpu_base + IH_OFFSET)
        }
    }
    /// Bring up the GFX ring from Linux's Evergreen sequence and test an IB.
    pub(super) fn start_gfx(&mut self) -> Result<(), cedar_engine::Error> {
        unsafe {
            self.engine.start_gfx(
                NonNull::new(self.gfx_ring.base as *mut u32).unwrap(),
                self.gpu_base + GFX_RING_OFFSET,
                GFX_RING_BYTES as u32,
            )?;
            self.engine.gfx_ib_test(NonNull::new(self.ib.base as *mut u32).unwrap(), self.gpu_base + IB_OFFSET)
        }
    }
    /// Write every cursor shape to VRAM and enable the arrow at the top left.
    pub(super) fn start_cursor(&mut self) {
        let mut image = alloc::vec![0u32; CURSOR_SIDE * CURSOR_SIDE];
        for shape in 0..oscar_desktop::server::CURSOR_SHAPES {
            self.hot_spots[shape as usize] = oscar_desktop::server::cursor_image(shape, CURSOR_SIDE, &mut image);
            for (i, &pixel) in image.iter().enumerate() {
                self.cursors.write(shape * CURSOR_BYTES as u32 + i as u32 * 4, pixel);
            }
        }
        self.set_cursor(0, 0, 0);
    }
    pub(super) fn set_cursor(&mut self, shape: u32, x: i32, y: i32) {
        let address = self.gpu_base + CURSOR_OFFSET + shape as u64 * CURSOR_BYTES;
        let (hot_x, hot_y) = self.hot_spots[shape as usize];
        let (x, y) = (x - hot_x, y - hot_y);
        // Off the top or left edge, the cursor origin moves into the image.
        let (origin_x, origin_y) = ((-x).clamp(0, 63) as u32, (-y).clamp(0, 63) as u32);
        let mmio = &self._mmio;
        let update = mmio.read(CUR_UPDATE);
        mmio.write(CUR_UPDATE, update | CUR_UPDATE_LOCK);
        mmio.write(CUR_SURFACE_ADDRESS_HIGH, (address >> 32) as u32);
        mmio.write(CUR_SURFACE_ADDRESS, address as u32);
        mmio.write(CUR_SIZE, ((CURSOR_SIDE as u32 - 1) << 16) | (CURSOR_SIDE as u32 - 1));
        mmio.write(CUR_POSITION, (x.max(0) as u32) << 16 | y.max(0) as u32);
        mmio.write(CUR_HOT_SPOT, origin_x << 16 | origin_y);
        mmio.write(CUR_CONTROL, CUR_ENABLE_PREMULTIPLIED);
        mmio.write(CUR_UPDATE, update & !CUR_UPDATE_LOCK);
    }
    pub(super) fn cursor_registers(&self) -> (u32, u32, u32) {
        (self._mmio.read(CUR_CONTROL), self._mmio.read(CUR_SURFACE_ADDRESS), self._mmio.read(CUR_POSITION))
    }
    pub(super) fn stop_cursor(&mut self) {
        let mmio = &self._mmio;
        let update = mmio.read(CUR_UPDATE);
        mmio.write(CUR_UPDATE, update | CUR_UPDATE_LOCK);
        mmio.write(CUR_CONTROL, 0);
        mmio.write(CUR_UPDATE, update & !CUR_UPDATE_LOCK);
    }
    pub(super) fn interrupt_counts(&mut self) -> [u32; 4] {
        self.engine.interrupt_counts()
    }
    pub(super) fn map_host(&mut self, bus: u64, bytes: u32) -> Result<(), cedar_engine::Error> {
        unsafe {
            self.engine.map_coherent_host(
                NonNull::new(self.table.base as *mut u64).unwrap(),
                self.gpu_base + TABLE_OFFSET,
                bus,
                bytes,
            )
        }
    }
    pub(super) fn upload(
        &mut self,
        page: u32,
        pages: u32,
        destination: u64,
    ) -> Result<(), cedar_engine::Error> {
        self.engine.copy_pages(
            cedar_engine::HOST_APERTURE + page as u64 * 4096,
            self.gpu_base + destination,
            pages,
        )
    }
    pub(super) fn readback(
        &mut self,
        source: u64,
        page: u32,
        pages: u32,
    ) -> Result<(), cedar_engine::Error> {
        self.engine.copy_pages(
            self.gpu_base + source,
            cedar_engine::HOST_APERTURE + page as u64 * 4096,
            pages,
        )
    }
    pub(super) fn status(&self) {
        println!(
            "rv-gpu: Cedar DMA cntl {:#x}, status {:#x}, rptr {:#x}, wptr {:#x}, VM0 {:#x}, TLB {:#x}",
            self._mmio.read(0xd000),
            self._mmio.read(0xd034),
            self._mmio.read(0xd008),
            self._mmio.read(0xd00c),
            self._mmio.read(0x1410),
            self._mmio.read(0x1470)
        );
    }
    pub(super) fn stop(&mut self) -> Result<(), cedar_engine::Error> {
        self.engine.stop()
    }
    pub(super) fn copy_pages(
        &mut self,
        source: u64,
        destination: u64,
        pages: u32,
    ) -> Result<(), cedar_engine::Error> {
        let Some(source) = self.gpu_base.checked_add(source) else {
            return Err(cedar_engine::Error(-22));
        };
        let Some(destination) = self.gpu_base.checked_add(destination) else {
            return Err(cedar_engine::Error(-22));
        };
        self.engine.copy_pages(source, destination, pages)
    }
}

/// The display owns configuration only during startup and final teardown.
/// GPU presentation uses BAR MMIO only. USB startup/stop must be serialized
/// around this owner by the desktop supervisor (the host has one iATU view).
pub(super) struct BusAuthority {
    pub broker: PciBroker,
    pub bdf: u16,
    pub bridges: Vec<(u16, u16)>,
    enabled: bool,
    bridges_enabled: bool,
}
impl BusAuthority {
    pub(super) fn new(broker: PciBroker, bdf: u16, bridges: Vec<(u16, u16)>) -> Self {
        Self {
            broker,
            bdf,
            bridges,
            enabled: false,
            bridges_enabled: false,
        }
    }
    pub(super) fn enable(&mut self) {
        assert!(!self.enabled);
        let mut host = self.broker.lock();
        for &(bridge, old) in &self.bridges {
            host.write16(bridge, 4, old | 6).unwrap();
        }
        let old = host.read32(self.bdf, 4).unwrap() as u16;
        host.write16(self.bdf, 4, old | 6 | 0x400).unwrap();
        assert_ne!(host.read32(self.bdf, 4).unwrap() & 4, 0);
        self.enabled = true;
        self.bridges_enabled = true;
    }
    pub(super) fn disable_device(&mut self) {
        if !self.enabled {
            return;
        }
        let mut host = self.broker.lock();
        let old = host.read32(self.bdf, 4).unwrap() as u16;
        host.write16(self.bdf, 4, old & !4).unwrap();
        assert_eq!(
            host.read32(self.bdf, 4).unwrap() & 4,
            0,
            "Cedar PCI BME off"
        );
        self.enabled = false;
        designware::fence();
    }
    pub(super) fn disable(&mut self) {
        self.disable_device();
        if !self.bridges_enabled {
            return;
        }
        let mut host = self.broker.lock();
        for &(bridge, old) in &self.bridges {
            host.write16(bridge, 4, old).unwrap();
        }
        self.bridges_enabled = false;
        designware::fence();
    }
}
pub(super) struct PinnedMapping {
    pub memory: Mapping,
    pub authority: Handle,
}
impl PinnedMapping {
    pub(super) fn allocate(authority: Handle, len: u64) -> Result<(Self, u64), dross_rt::Error> {
        let (memory, bus) = sys::dma_buffer_create(authority, len)?;
        let base = match sys::vm_map(memory, 0, len, 0, vm::READ | vm::WRITE) {
            Ok(base) => base,
            Err(error) => {
                sys::dma_buffer_reclaim(authority, memory).unwrap();
                sys::close(memory).unwrap();
                return Err(error);
            }
        };
        Ok((
            Self {
                memory: Mapping { memory, base, len },
                authority,
            },
            bus,
        ))
    }
    // Dropping a mapping never frees its kernel DMA pin. Only the verified
    // quiescent owner may call this after the engine halts and BME is off.
    pub(super) fn reclaim(&self) {
        sys::dma_buffer_reclaim(self.authority, self.memory.memory).unwrap();
    }
}
