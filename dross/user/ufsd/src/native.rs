//! What only makes sense on dross: registers through a mapped PCI BAR, DMA memory, the block channel. `Buffer` is the seam
//! for the DMA backend. This one is for QEMU's PCI model on x86, where DMA is coherent and the IOMMU maps it; the phone's
//! needs cache maintenance and a non-cacheable or cleaned mapping, and replaces this type without changing the driver.
use crate::block::{Channel, REQUEST_BYTES};
use crate::hci::Hardware;
use alloc::vec::Vec;
use dma_memory::DmaMemory;
use dross_abi::io::{dma_acquire, dma_release};
use dross_abi::rights;
use dross_rt::pci::{DmaBuffer, DmaSpace, Mmio};
use dross_rt::{Error, FOREVER, Handle, sys};

/// A UFS host controller on PCI: UFSHCI's class, subclass and programming interface.
pub const PCI_CLASS: u32 = 0x010901;

pub struct Registers(pub Mmio);

impl Hardware for Registers {
    fn read32(&self, offset: usize) -> u32 {
        self.0.read32(offset)
    }
    fn write32(&mut self, offset: usize, value: u32) {
        self.0.write32(offset, value)
    }
    fn deadline(&self, ms: u64) -> u64 {
        sys::after_ms(ms)
    }
    fn expired(&self, deadline: u64) -> bool {
        sys::clock() >= deadline
    }
    fn pause(&mut self) {
        sys::yield_now();
    }
    fn delay_us(&mut self, us: u32) {
        let end = sys::clock().saturating_add(us as u64 * 1000);
        while sys::clock() < end {
            sys::yield_now();
        }
    }
}

/// Memory the device reaches. Dropping it leaves it mapped: only a stopped controller can be trusted with less.
pub struct Buffer(DmaBuffer);

impl Buffer {
    pub fn new(space: &mut DmaSpace, bytes: usize) -> Result<Buffer, Error> {
        space.alloc(bytes).map(Buffer)
    }
    pub fn handle(&self) -> Handle {
        self.0.mem
    }
}

impl DmaMemory for Buffer {
    fn device_address(&self) -> u64 {
        self.0.iova
    }
    fn len(&self) -> usize {
        self.0.len
    }
    fn read(&self, offset: usize, bytes: &mut [u8]) {
        bytes.copy_from_slice(&self.0.slice()[offset..offset + bytes.len()]);
    }
    fn write(&self, offset: usize, bytes: &[u8]) {
        self.0.slice()[offset..offset + bytes.len()].copy_from_slice(bytes);
    }
    fn flush(&self, _offset: usize, _length: usize) {
        dma_release();
    }
    fn invalidate(&self, _offset: usize, _length: usize) {
        dma_acquire();
    }
}

/// The channel to the block client, and the window it gets once.
pub struct BlockChannel {
    channel: Handle,
    window: Handle,
    buffer: Vec<u8>,
}

impl BlockChannel {
    pub fn new(channel: Handle, window: Handle) -> BlockChannel {
        // As big as a message can be, so that no client can make a read fail by sending too much.
        BlockChannel { channel, window, buffer: alloc::vec![0; dross_abi::MSG_BYTES] }
    }
}

impl Channel for BlockChannel {
    fn receive(&mut self, request: &mut [u8; REQUEST_BYTES]) -> Option<usize> {
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (length, count) = sys::channel_read(self.channel, &mut self.buffer, &mut handles, FOREVER).ok()?;
        for &handle in &handles[..count] {
            let _ = sys::close(handle);
        }
        let take = length.min(REQUEST_BYTES);
        request[..take].copy_from_slice(&self.buffer[..take]);
        Some(length)
    }
    fn send(&mut self, reply: &[u8], window: bool) -> bool {
        if !window {
            return sys::channel_write(self.channel, reply, &[]).is_ok();
        }
        let Ok(handle) = sys::dup(self.window, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER) else {
            return false;
        };
        let sent = sys::channel_write(self.channel, reply, &[handle]).is_ok();
        if !sent {
            let _ = sys::close(handle);
        }
        sent
    }
}
