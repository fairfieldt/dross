//! A split virtqueue in caller-provided coherent memory.
use alloc::vec::Vec;
use dross_abi::io::{dma_acquire, dma_release};

const NEXT: u16 = 1;
const WRITE: u16 = 2;
const DESCRIPTOR_BYTES: usize = 16;

/// A device-visible buffer: its address, length and whether the device writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub address: u64,
    pub length: u32,
    pub writable: bool,
}

/// Where a queue's three parts go, from the start of its memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub driver: usize,
    pub device: usize,
    pub bytes: usize,
}

pub fn layout(size: u16) -> Layout {
    let size = size as usize;
    let driver = size * DESCRIPTOR_BYTES;
    let device = (driver + 6 + 2 * size).next_multiple_of(4);
    Layout { driver, device, bytes: device + 6 + 8 * size }
}

pub struct Queue {
    size: u16,
    memory: *mut u8,
    layout: Layout,
    free: Vec<u16>,
    chains: Vec<u16>,
    next_available: u16,
    last_used: u16,
}
// SAFETY: the queue is the only user of its memory on the driver's side, and moves between threads whole.
unsafe impl Send for Queue {}

impl Queue {
    /// # Safety
    /// `memory` is zeroed, valid for `layout(size).bytes` and aligned to 16 bytes, for as long as the queue lives.
    pub unsafe fn new(memory: *mut u8, size: u16) -> Queue {
        assert!(size.is_power_of_two());
        Queue {
            size,
            memory,
            layout: layout(size),
            free: (0..size).rev().collect(),
            chains: alloc::vec![0; size as usize],
            next_available: 0,
            last_used: 0,
        }
    }

    pub fn free(&self) -> usize {
        self.free.len()
    }

    fn write_descriptor(&mut self, index: u16, segment: Segment, next: Option<u16>) {
        let flags = if segment.writable { WRITE } else { 0 } | if next.is_some() { NEXT } else { 0 };
        // SAFETY: the index is below the queue's size, and the device doesn't read a descriptor until it's published.
        unsafe {
            let at = self.memory.add(index as usize * DESCRIPTOR_BYTES);
            (at as *mut u64).write_volatile(segment.address.to_le());
            (at.add(8) as *mut u32).write_volatile(segment.length.to_le());
            (at.add(12) as *mut u16).write_volatile(flags.to_le());
            (at.add(14) as *mut u16).write_volatile(next.unwrap_or(0).to_le());
        }
    }

    /// Publishes a chain. Returns its head, which `pop` gives back, or None if there is no room for it.
    pub fn push(&mut self, chain: &[Segment]) -> Option<u16> {
        if chain.is_empty() || chain.len() > self.free.len() {
            return None;
        }
        let first = self.free.len() - chain.len();
        let indices: Vec<u16> = self.free.drain(first..).rev().collect();
        for (position, segment) in chain.iter().enumerate() {
            self.write_descriptor(indices[position], *segment, indices.get(position + 1).copied());
        }
        let head = indices[0];
        self.chains[head as usize] = chain.len() as u16;
        // SAFETY: inside the queue's memory; the ring entry goes out before the index that publishes it.
        unsafe {
            let ring = self.memory.add(self.layout.driver + 4) as *mut u16;
            ring.add((self.next_available & (self.size - 1)) as usize).write_volatile(head.to_le());
            dma_release();
            self.next_available = self.next_available.wrapping_add(1);
            (self.memory.add(self.layout.driver + 2) as *mut u16).write_volatile(self.next_available.to_le());
        }
        Some(head)
    }

    /// The oldest chain the device has finished: its head and how many bytes it wrote.
    pub fn pop(&mut self) -> Option<(u16, u32)> {
        // SAFETY: inside the queue's memory. The acquire orders the entry after the index that published it.
        let (id, written) = unsafe {
            let used = u16::from_le((self.memory.add(self.layout.device + 2) as *const u16).read_volatile());
            if used == self.last_used {
                return None;
            }
            dma_acquire();
            let entry = self.memory.add(self.layout.device + 4 + (self.last_used & (self.size - 1)) as usize * 8);
            (u32::from_le((entry as *const u32).read_volatile()), u32::from_le((entry.add(4) as *const u32).read_volatile()))
        };
        self.last_used = self.last_used.wrapping_add(1);
        let head = id as u16;
        // An index from outside the queue would mean the device broke the protocol; stop rather than corrupt the list.
        assert!(id < self.size as u32 && self.chains[head as usize] != 0, "virtio device returned a bad descriptor");
        let mut index = head;
        for _ in 1..core::mem::replace(&mut self.chains[head as usize], 0) {
            self.free.push(index);
            // SAFETY: the index is below the queue's size, and the device has given this chain back.
            let next = unsafe { (self.memory.add(index as usize * DESCRIPTOR_BYTES + 14) as *const u16).read_volatile() };
            index = u16::from_le(next);
        }
        self.free.push(index);
        Some((head, written))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    #[repr(align(16))]
    struct Memory([u8; 4096]);

    fn word(memory: &[u8], at: usize) -> u16 {
        u16::from_le_bytes(memory[at..at + 2].try_into().unwrap())
    }
    fn finish(memory: &mut [u8], layout: Layout, position: u16, head: u16, written: u32, size: u16) {
        let entry = layout.device + 4 + (position & (size - 1)) as usize * 8;
        memory[entry..entry + 4].copy_from_slice(&(head as u32).to_le_bytes());
        memory[entry + 4..entry + 8].copy_from_slice(&written.to_le_bytes());
        memory[layout.device + 2..layout.device + 4].copy_from_slice(&(position + 1).to_le_bytes());
    }

    #[test]
    fn layout_meets_each_part_s_alignment() {
        let l = layout(8);
        assert_eq!((l.driver, l.device, l.bytes), (128, 152, 222));
        assert_eq!(layout(128).device % 4, 0);
    }

    #[test]
    fn a_chain_links_descriptors_and_publishes_its_head() {
        let mut memory = Box::new(Memory([0; 4096]));
        let mut queue = unsafe { Queue::new(memory.0.as_mut_ptr(), 8) };
        let chain = [
            Segment { address: 0x1000, length: 16, writable: false },
            Segment { address: 0x2000, length: 512, writable: true },
            Segment { address: 0x3000, length: 1, writable: true },
        ];
        let head = queue.push(&chain).unwrap();
        let l = layout(8);
        assert_eq!(word(&memory.0, l.driver + 2), 1);
        assert_eq!(word(&memory.0, l.driver + 4), head);
        let mut index = head as usize;
        for (position, segment) in chain.iter().enumerate() {
            let d = &memory.0[index * 16..index * 16 + 16];
            assert_eq!(u64::from_le_bytes(d[..8].try_into().unwrap()), segment.address);
            assert_eq!(u32::from_le_bytes(d[8..12].try_into().unwrap()), segment.length);
            let flags = u16::from_le_bytes(d[12..14].try_into().unwrap());
            assert_eq!(flags & WRITE != 0, segment.writable);
            assert_eq!(flags & NEXT != 0, position < 2);
            index = u16::from_le_bytes(d[14..16].try_into().unwrap()) as usize;
        }
        assert_eq!(queue.free(), 5);
    }

    #[test]
    fn pop_returns_whole_chains_across_index_wrap() {
        let mut memory = Box::new(Memory([0; 4096]));
        let mut queue = unsafe { Queue::new(memory.0.as_mut_ptr(), 4) };
        let l = layout(4);
        let segment = Segment { address: 0x1000, length: 8, writable: true };
        let start = u16::MAX - 1;
        queue.next_available = start;
        queue.last_used = start;
        memory.0[l.device + 2..l.device + 4].copy_from_slice(&start.to_le_bytes());
        for step in 0..6u16 {
            assert_eq!(queue.pop(), None);
            let head = queue.push(&[segment, segment]).unwrap();
            let position = start.wrapping_add(step);
            let entry = l.device + 4 + (position & 3) as usize * 8;
            memory.0[entry..entry + 4].copy_from_slice(&(head as u32).to_le_bytes());
            memory.0[entry + 4..entry + 8].copy_from_slice(&8u32.to_le_bytes());
            memory.0[l.device + 2..l.device + 4].copy_from_slice(&position.wrapping_add(1).to_le_bytes());
            assert_eq!(queue.pop(), Some((head, 8)));
            assert_eq!(queue.free(), 4);
        }
    }

    #[test]
    fn a_chain_without_room_changes_nothing() {
        let mut memory = Box::new(Memory([0; 4096]));
        let mut queue = unsafe { Queue::new(memory.0.as_mut_ptr(), 2) };
        let segment = Segment { address: 0, length: 1, writable: false };
        assert_eq!(queue.push(&vec![segment; 3]), None);
        assert_eq!(queue.push(&[]), None);
        assert_eq!(queue.free(), 2);
        assert_eq!(word(&memory.0, layout(2).driver + 2), 0);
    }

    #[test]
    #[should_panic(expected = "bad descriptor")]
    fn a_bad_index_from_the_device_stops_the_driver() {
        let mut memory = Box::new(Memory([0; 4096]));
        let mut queue = unsafe { Queue::new(memory.0.as_mut_ptr(), 4) };
        finish(&mut memory.0, layout(4), 0, 9, 0, 4);
        queue.pop();
    }
}
