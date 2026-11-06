//! Memory shared with a device that doesn't snoop the CPU's caches, as every device on the OnePlus 6T must be taken to be:
//! its device tree has no `dma-coherent` node. A driver written against `DmaMemory` can be tested with `SplitView`.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
use alloc::vec::Vec;
use core::cell::RefCell;

/// The most a CPU's cache line can be, on the cores this runs on. Device-owned ranges must not share one with anything else.
pub const CACHE_LINE: usize = 64;

pub trait DmaMemory {
    /// Where the device finds byte 0.
    fn device_address(&self) -> u64;
    fn len(&self) -> usize;
    /// The CPU's view of these bytes, which may be stale until `invalidate`.
    fn read(&self, offset: usize, bytes: &mut [u8]);
    /// Changes the CPU's view, which the device may not see until `flush`.
    fn write(&self, offset: usize, bytes: &[u8]);
    /// Makes what the CPU wrote in the range visible to the device.
    fn flush(&self, offset: usize, length: usize);
    /// Makes what the device wrote in the range visible to the CPU. Discards the CPU's view of whole lines, so the range must
    /// start and end on a `CACHE_LINE` boundary.
    fn invalidate(&self, offset: usize, length: usize);
}

/// Two copies of the memory, one for the CPU and one for the device, that meet only at `flush` and `invalidate`. A driver
/// missing either sync, or syncing the wrong range, sees or leaves stale bytes here as it would on hardware.
pub struct SplitView {
    address: u64,
    cpu: RefCell<Vec<u8>>,
    device: RefCell<Vec<u8>>,
}

impl SplitView {
    pub fn new(address: u64, length: usize) -> SplitView {
        SplitView { address, cpu: RefCell::new(alloc::vec![0; length]), device: RefCell::new(alloc::vec![0; length]) }
    }
    /// What a fake device reads.
    pub fn device_read(&self, offset: usize, bytes: &mut [u8]) {
        bytes.copy_from_slice(&self.device.borrow()[offset..offset + bytes.len()]);
    }
    /// What a fake device writes.
    pub fn device_write(&self, offset: usize, bytes: &[u8]) {
        self.device.borrow_mut()[offset..offset + bytes.len()].copy_from_slice(bytes);
    }
}

impl DmaMemory for SplitView {
    fn device_address(&self) -> u64 {
        self.address
    }
    fn len(&self) -> usize {
        self.cpu.borrow().len()
    }
    fn read(&self, offset: usize, bytes: &mut [u8]) {
        bytes.copy_from_slice(&self.cpu.borrow()[offset..offset + bytes.len()]);
    }
    fn write(&self, offset: usize, bytes: &[u8]) {
        self.cpu.borrow_mut()[offset..offset + bytes.len()].copy_from_slice(bytes);
    }
    fn flush(&self, offset: usize, length: usize) {
        self.device.borrow_mut()[offset..offset + length].copy_from_slice(&self.cpu.borrow()[offset..offset + length]);
    }
    fn invalidate(&self, offset: usize, length: usize) {
        assert!(offset % CACHE_LINE == 0 && length % CACHE_LINE == 0, "invalidating part of a cache line");
        self.cpu.borrow_mut()[offset..offset + length].copy_from_slice(&self.device.borrow()[offset..offset + length]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_writes_reach_the_device_only_after_flush() {
        let memory = SplitView::new(0x1000, 128);
        memory.write(8, &[1, 2, 3]);
        let mut seen = [0; 3];
        memory.device_read(8, &mut seen);
        assert_eq!(seen, [0, 0, 0]);
        memory.flush(8, 3);
        memory.device_read(8, &mut seen);
        assert_eq!(seen, [1, 2, 3]);
    }

    #[test]
    fn device_writes_reach_the_cpu_only_after_invalidate() {
        let memory = SplitView::new(0x1000, 128);
        memory.device_write(64, &[9]);
        let mut seen = [0];
        memory.read(64, &mut seen);
        assert_eq!(seen, [0]);
        memory.invalidate(64, 64);
        memory.read(64, &mut seen);
        assert_eq!(seen, [9]);
    }

    #[test]
    #[should_panic(expected = "part of a cache line")]
    fn invalidating_part_of_a_line_is_a_bug() {
        SplitView::new(0, 128).invalidate(8, 64);
    }

    #[test]
    fn invalidate_drops_what_the_cpu_had_not_flushed() {
        let memory = SplitView::new(0, 64);
        memory.write(0, &[7]);
        memory.invalidate(0, 64);
        let mut seen = [1];
        memory.read(0, &mut seen);
        assert_eq!(seen, [0]);
    }
}
