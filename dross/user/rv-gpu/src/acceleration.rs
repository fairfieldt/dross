//! Local-VRAM Evergreen DMA. No PCI BME, system DMA, firmware or MSI needed.
use super::*;
use cedar_engine::{Engine, Io, Memory};
use core::ptr::NonNull;

const RING_OFFSET: u64 = 16 << 20;
const WB_OFFSET: u64 = RING_OFFSET + 16384;
const SOURCE_OFFSET: u64 = 20 << 20;
const DESTINATION_OFFSET: u64 = 21 << 20;
const TEST_BYTES: u64 = 1 << 20;

struct Registers {
    base: u64,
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
}
// Drop engine before unmapping its command memory and MMIO authority.
pub(super) struct Acceleration {
    engine: Engine<Registers>,
    _ring: Mapping,
    _writeback: Mapping,
    _mmio: Mapping,
    gpu_base: u64,
}
impl Acceleration {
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
        let result = unsafe { Engine::start(Registers { base: mmio.base }, memory, 100_000) };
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
            _mmio: mmio,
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
