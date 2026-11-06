//! One virtio-mmio transport, modern interface only: what starting a device and its queues takes.
use dross_abi::io::{device_fence, read32, read8, write32, write8};
use dross_rt::{Handle, sys};
use virtiod::queue::{self, Queue};

const MAGIC: u64 = 0;
const VERSION: u64 = 4;
const DEVICE_ID: u64 = 8;
const DEVICE_FEATURES: u64 = 0x10;
const DEVICE_FEATURES_SELECT: u64 = 0x14;
const DRIVER_FEATURES: u64 = 0x20;
const DRIVER_FEATURES_SELECT: u64 = 0x24;
const QUEUE_SELECT: u64 = 0x30;
const QUEUE_SIZE_MAX: u64 = 0x34;
const QUEUE_SIZE: u64 = 0x38;
const QUEUE_READY: u64 = 0x44;
const QUEUE_NOTIFY: u64 = 0x50;
const INTERRUPT_STATUS: u64 = 0x60;
const INTERRUPT_ACK: u64 = 0x64;
const STATUS: u64 = 0x70;
const QUEUE_DESCRIPTOR: u64 = 0x80;
const QUEUE_DRIVER: u64 = 0x90;
const QUEUE_DEVICE: u64 = 0xa0;
const CONFIG: u64 = 0x100;
const ACKNOWLEDGE: u32 = 1;
const DRIVER: u32 = 2;
const DRIVER_OK: u32 = 4;
const FEATURES_OK: u32 = 8;
const VERSION_1: u64 = 1 << 32;
/// A device has this long to finish anything, so a stuck one fails a request instead of hanging its client.
pub const COMMAND_MS: u64 = 30_000;

/// Coherent memory the device can reach. Its physical address never changes.
pub struct Dma {
    pub handle: Handle,
    pub physical: u64,
    pub address: u64,
    pub bytes: u64,
    resource: Handle,
}
impl Dma {
    pub fn new(resource: Handle, bytes: u64) -> Dma {
        let bytes = bytes.next_multiple_of(4096);
        let (handle, physical) = sys::dma_buffer_create(resource, bytes).expect("virtio DMA memory");
        let address = sys::vm_map(handle, 0, bytes, 0, dross_abi::vm::READ | dross_abi::vm::WRITE).expect("map virtio DMA");
        Dma { handle, physical, address, bytes, resource }
    }
    /// The device must have been reset first: the kernel holds this memory until it's told nothing can reach it.
    pub fn reclaim(self) {
        let _ = sys::vm_unmap(self.address, self.bytes);
        let _ = sys::dma_buffer_reclaim(self.resource, self.handle);
        let _ = sys::close(self.handle);
    }
}

pub struct Device {
    registers: u64,
    resource: Handle,
    source: u32,
    pub dma: Handle,
}
impl Device {
    pub fn new(registers: u64, resource: Handle, source: u32, dma: Handle) -> Device {
        Device { registers, resource, source, dma }
    }
    fn read(&self, offset: u64) -> u32 {
        read32(self.registers + offset)
    }
    fn write(&self, offset: u64, value: u32) {
        write32(self.registers + offset, value);
    }
    /// 0 for an empty transport or the legacy interface, which this driver doesn't speak.
    /// QEMU needs `-global virtio-mmio.force-legacy=false` for the modern one.
    pub fn id(&self) -> u32 {
        if self.read(MAGIC) != 0x7472_6976 || self.read(VERSION) != 2 {
            return 0;
        }
        self.read(DEVICE_ID)
    }
    pub fn reset(&self) {
        self.write(STATUS, 0);
        device_fence();
        let until = sys::after_ms(COMMAND_MS);
        while self.read(STATUS) != 0 {
            assert!(sys::clock() < until, "virtio device did not reset");
            sys::yield_now();
        }
    }
    /// Starts feature negotiation; the features both sides have, with `wanted` the device-class ones to take.
    pub fn negotiate(&self, wanted: u64) -> u64 {
        self.reset();
        self.write(STATUS, ACKNOWLEDGE);
        self.write(STATUS, ACKNOWLEDGE | DRIVER);
        self.write(DEVICE_FEATURES_SELECT, 0);
        let low = self.read(DEVICE_FEATURES) as u64;
        self.write(DEVICE_FEATURES_SELECT, 1);
        let offered = low | (self.read(DEVICE_FEATURES) as u64) << 32;
        assert!(offered & VERSION_1 != 0, "virtio device without VERSION_1");
        let features = offered & (wanted | VERSION_1);
        self.write(DRIVER_FEATURES_SELECT, 0);
        self.write(DRIVER_FEATURES, features as u32);
        self.write(DRIVER_FEATURES_SELECT, 1);
        self.write(DRIVER_FEATURES, (features >> 32) as u32);
        self.write(STATUS, ACKNOWLEDGE | DRIVER | FEATURES_OK);
        assert!(self.read(STATUS) & FEATURES_OK != 0, "virtio device refused its features");
        features
    }
    /// Sets up queue `index` with at most `limit` entries, in memory of its own.
    pub fn queue(&self, index: u32, limit: u16) -> (Queue, Dma) {
        self.write(QUEUE_SELECT, index);
        assert!(self.read(QUEUE_READY) == 0, "virtio queue already live");
        let most = self.read(QUEUE_SIZE_MAX);
        assert!(most != 0, "virtio queue missing");
        let size = (limit as u32).min(most);
        let size = (1u32 << (31 - size.leading_zeros())) as u16;
        let layout = queue::layout(size);
        let memory = Dma::new(self.dma, layout.bytes as u64);
        self.write(QUEUE_SIZE, size as u32);
        let set = |offset: u64, value: u64| {
            self.write(offset, value as u32);
            self.write(offset + 4, (value >> 32) as u32);
        };
        set(QUEUE_DESCRIPTOR, memory.physical);
        set(QUEUE_DRIVER, memory.physical + layout.driver as u64);
        set(QUEUE_DEVICE, memory.physical + layout.device as u64);
        self.write(QUEUE_READY, 1);
        // SAFETY: fresh zeroed memory of the size the layout asks for, kept by the caller for the queue's life.
        (unsafe { Queue::new(memory.address as *mut u8, size) }, memory)
    }
    pub fn start(&self) {
        self.write(STATUS, ACKNOWLEDGE | DRIVER | FEATURES_OK | DRIVER_OK);
    }
    pub fn notify(&self, index: u32) {
        device_fence();
        self.write(QUEUE_NOTIFY, index);
    }
    pub fn bind(&self, notification: Handle, bits: u64) -> Handle {
        sys::irq_bind(self.resource, self.source, notification, bits, 0).expect("virtio interrupt")
    }
    /// Takes the transport's interrupt status: bit 0 is the queues, bit 1 a configuration change.
    pub fn interrupted(&self) -> u32 {
        let status = self.read(INTERRUPT_STATUS);
        if status != 0 {
            self.write(INTERRUPT_ACK, status);
        }
        status
    }
    pub fn config32(&self, offset: u64) -> u32 {
        self.read(CONFIG + offset)
    }
    pub fn config8(&self, offset: u64) -> u8 {
        read8(self.registers + CONFIG + offset)
    }
    pub fn set_config8(&self, offset: u64, value: u8) {
        write8(self.registers + CONFIG + offset, value);
    }
}
