//! Transfer request blocks, and rings of them that the CPU and a device can share without coherent caches.
//!
//! A TRB is 16 bytes, so four fit a cache line. If two TRBs in a line had different owners, the CPU writing one could put back
//! a stale copy of the other over what the device had just written, and `DmaMemory` forbids sharing for that reason. So a ring
//! here has one TRB to a line, followed by a link TRB to the next line, and a whole line changes hands at once. Linux uses
//! the same link TRB once per 256 entries; using it on every line is our inference that the controller doesn't mind, and only a
//! phone can confirm it.
use dma_memory::{CACHE_LINE, DmaMemory};

pub const LINE: usize = CACHE_LINE;

pub const HWO: u32 = 1 << 0;
pub const LST: u32 = 1 << 1;
pub const CHN: u32 = 1 << 2;
/// Continue on short packet: a short OUT packet finishes this TRB but not the transfer.
pub const CSP: u32 = 1 << 3;
pub const ISP_IMI: u32 = 1 << 10;
pub const IOC: u32 = 1 << 11;
pub const NORMAL: u32 = 1 << 4;
pub const CONTROL_SETUP: u32 = 2 << 4;
pub const CONTROL_STATUS2: u32 = 3 << 4;
pub const CONTROL_STATUS3: u32 = 4 << 4;
pub const CONTROL_DATA: u32 = 5 << 4;
pub const LINK: u32 = 8 << 4;
pub const TYPE_MASK: u32 = 0x3f << 4;

pub const SIZE_MASK: u32 = 0x00ff_ffff;
pub const STATUS_SHIFT: u32 = 28;
pub const STATUS_SETUP_PENDING: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trb {
    pub pointer: u64,
    pub size: u32,
    pub control: u32,
}

impl Trb {
    pub fn to_bytes(self) -> [u8; 16] {
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&self.pointer.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.size.to_le_bytes());
        bytes[12..].copy_from_slice(&self.control.to_le_bytes());
        bytes
    }
    pub fn from_bytes(bytes: [u8; 16]) -> Trb {
        Trb {
            pointer: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
            size: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            control: u32::from_le_bytes(bytes[12..].try_into().unwrap()),
        }
    }
    pub fn remaining(self) -> u32 {
        self.size & SIZE_MASK
    }
    pub fn status(self) -> u32 {
        self.size >> STATUS_SHIFT
    }
    pub fn owned_by_device(self) -> bool {
        self.control & HWO != 0
    }
}

/// Hands one TRB to the device, with HWO last so it can't see a half-written TRB. The caller holds the whole line.
pub fn publish<D: DmaMemory>(dma: &D, at: usize, trb: Trb) {
    let unowned = Trb { control: trb.control & !HWO, ..trb };
    dma.write(at, &unowned.to_bytes());
    dma.flush(at, 16);
    dma.write(at + 12, &(trb.control | HWO).to_le_bytes());
    dma.flush(at + 12, 4);
}

/// What the device last wrote, for a line the CPU holds nothing unflushed in.
pub fn fetch<D: DmaMemory>(dma: &D, at: usize) -> Trb {
    dma.invalidate(at & !(LINE - 1), LINE);
    let mut bytes = [0; 16];
    dma.read(at, &mut bytes);
    Trb::from_bytes(bytes)
}

pub struct Ring {
    base: usize,
    lines: usize,
    enqueue: usize,
    dequeue: usize,
    busy: usize,
}

impl Ring {
    pub const fn new(base: usize, lines: usize) -> Ring {
        Ring { base, lines, enqueue: 0, dequeue: 0, busy: 0 }
    }
    /// Rewrites the ring for a stopped endpoint. A forced End Transfer leaves HWO set on whatever it interrupted.
    pub fn reset<D: DmaMemory>(&mut self, dma: &D) {
        (self.enqueue, self.dequeue, self.busy) = (0, 0, 0);
        dma.invalidate(self.base, self.lines * LINE);
        let mut line = [0; LINE];
        for index in 0..self.lines {
            let next = self.base + (index + 1) % self.lines * LINE;
            let link = Trb { pointer: dma.device_address() + next as u64, size: 0, control: LINK | HWO };
            line[16..32].copy_from_slice(&link.to_bytes());
            dma.write(self.line(index), &line);
        }
        dma.flush(self.base, self.lines * LINE);
    }
    fn line(&self, index: usize) -> usize {
        self.base + index * LINE
    }
    /// Where the device starts: the first line, parked on a TRB it doesn't own yet.
    pub fn start_address<D: DmaMemory>(&self, dma: &D) -> u64 {
        dma.device_address() + self.base as u64
    }
    pub fn free(&self) -> usize {
        self.lines - self.busy
    }
    pub fn busy(&self) -> usize {
        self.busy
    }
    pub fn lines(&self) -> usize {
        self.lines
    }
    /// The line the next `push` fills, which also names that line's buffer.
    pub fn next_index(&self) -> usize {
        self.enqueue
    }
    pub fn oldest_index(&self) -> usize {
        self.dequeue
    }
    pub fn push<D: DmaMemory>(&mut self, dma: &D, pointer: u64, size: u32, control: u32) {
        debug_assert!(self.free() > 0);
        publish(dma, self.line(self.enqueue), Trb { pointer, size, control });
        self.enqueue = (self.enqueue + 1) % self.lines;
        self.busy += 1;
    }
    /// The oldest busy TRB as the device left it. It stays busy until `pop`.
    pub fn oldest<D: DmaMemory>(&self, dma: &D) -> Option<Trb> {
        (self.busy > 0).then(|| fetch(dma, self.line(self.dequeue)))
    }
    pub fn pop(&mut self) {
        debug_assert!(self.busy > 0);
        self.dequeue = (self.dequeue + 1) % self.lines;
        self.busy -= 1;
    }
    /// Clears HWO on the oldest TRB, for a controller that finished with it but couldn't write it back. Left set, the controller
    /// would treat it as new when the ring came round again. Linux does the same.
    pub fn disown_oldest<D: DmaMemory>(&self, dma: &D, trb: Trb) {
        let at = self.line(self.dequeue) + 12;
        dma.write(at, &(trb.control & !HWO).to_le_bytes());
        dma.flush(at, 4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;
    use dma_memory::SplitView;

    /// Records the order of writes and flushes, which SplitView can't see, and the control word a device could read after each.
    struct Recorder {
        memory: SplitView,
        log: RefCell<Vec<(&'static str, usize, usize)>>,
        controls: RefCell<Vec<u32>>,
    }
    impl DmaMemory for Recorder {
        fn device_address(&self) -> u64 {
            self.memory.device_address()
        }
        fn len(&self) -> usize {
            self.memory.len()
        }
        fn read(&self, offset: usize, bytes: &mut [u8]) {
            self.memory.read(offset, bytes)
        }
        fn write(&self, offset: usize, bytes: &[u8]) {
            self.log.borrow_mut().push(("write", offset, bytes.len()));
            self.memory.write(offset, bytes)
        }
        fn flush(&self, offset: usize, length: usize) {
            self.log.borrow_mut().push(("flush", offset, length));
            self.memory.flush(offset, length);
            let mut control = [0; 4];
            self.memory.device_read(76, &mut control);
            self.controls.borrow_mut().push(u32::from_le_bytes(control));
        }
        fn invalidate(&self, offset: usize, length: usize) {
            self.memory.invalidate(offset, length)
        }
    }

    #[test]
    fn hwo_reaches_the_device_after_the_rest_of_the_trb() {
        let dma = Recorder { memory: SplitView::new(0x1000, 256), log: RefCell::new(Vec::new()), controls: RefCell::new(Vec::new()) };
        publish(&dma, 64, Trb { pointer: 0x1234_5678_9abc, size: 512, control: NORMAL | IOC });
        assert_eq!(*dma.log.borrow(), [("write", 64, 16), ("flush", 64, 16), ("write", 76, 4), ("flush", 76, 4)]);
        assert_eq!(*dma.controls.borrow(), [NORMAL | IOC, NORMAL | IOC | HWO]);
        let mut seen = [0; 16];
        dma.memory.device_read(64, &mut seen);
        let trb = Trb::from_bytes(seen);
        assert_eq!((trb.pointer, trb.size, trb.control), (0x1234_5678_9abc, 512, NORMAL | IOC | HWO));
    }

    #[test]
    fn a_ring_is_one_trb_and_a_link_to_a_line_and_wraps() {
        let dma = SplitView::new(0x8000, 256);
        let mut ring = Ring::new(64, 3);
        ring.reset(&dma);
        let mut seen = [0; 16];
        for (index, next) in [(0, 128), (1, 192), (2, 64)] {
            dma.device_read(64 + index * LINE + 16, &mut seen);
            let link = Trb::from_bytes(seen);
            assert_eq!(link.pointer, 0x8000 + next);
            assert_eq!(link.control, LINK | HWO);
            dma.device_read(64 + index * LINE, &mut seen);
            assert_eq!(Trb::from_bytes(seen), Trb::default());
        }
        for round in 0..7u64 {
            let index = ring.next_index();
            ring.push(&dma, round, 64, NORMAL);
            assert_eq!(ring.free(), 2);
            dma.device_read(64 + index * LINE, &mut seen);
            assert_eq!(Trb::from_bytes(seen).pointer, round);
            dma.device_write(64 + index * LINE + 12, &NORMAL.to_le_bytes());
            assert!(!ring.oldest(&dma).unwrap().owned_by_device());
            ring.pop();
        }
        assert!(ring.oldest(&dma).is_none());
    }
}
