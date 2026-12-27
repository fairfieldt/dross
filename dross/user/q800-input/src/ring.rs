//! The read-only kernel input ring (kernel `platform/q800/input.rs` owns the writer side).
//!
//! Records are published by the kernel's timer interrupt with a Release store of the per-slot sequence and then of
//! `head`; this reader takes `head` with Acquire, then each slot's sequence with Acquire, copies the payload and
//! rechecks the sequence. A new run starts at the current `head`, so events from before its seat reset are not
//! replayed. If the producer laps the 256-slot ring the reader reports `lost` and jumps to `head`; the service then
//! releases all held input on its seat.

use core::sync::atomic::{fence, AtomicU32, Ordering};

pub const RING_MAGIC: u32 = 0x5149_4e50;
pub const RING_VERSION: u32 = 1;
pub const RING_SLOTS: usize = 256;
pub const RING_BYTES: usize = 8192;
/// Notification bit the kernel raises when it has published records.
pub const RING_SIGNAL: u64 = 1;
/// Notification bit the service binds its `service/stop` channel to.
pub const STOP_SIGNAL: u64 = 2;

const MAGIC_OFFSET: usize = 0;
const VERSION_OFFSET: usize = 4;
const SLOTS_OFFSET: usize = 8;
const HEAD_OFFSET: usize = 12;
const RECORDS_OFFSET: usize = 64;
const SLOT_BYTES: usize = 16;
const KIND_KEY: u32 = 1;
const KIND_MOUSE: u32 = 2;

/// One raw ADB report from the kernel ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A raw ADB keyboard byte; bit 7 set is key-up.
    Key(u8),
    /// Raw ADB mouse bytes: `y` (Y movement and left button) then `x` (X movement and right button).
    Mouse { y: u8, x: u8 },
}

/// What one drain of the ring did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Drain {
    pub events: usize,
    /// The ring lapped the reader or a slot changed under it; the cursor moved to `head` and no more records from
    /// this batch are valid. The caller should release held input and continue from the new head.
    pub lost: bool,
    /// The batch limit was reached before `head`; drain again before sleeping.
    pub more: bool,
}

/// Read-only view of the kernel ring's current cursor.
pub struct Ring {
    base: *const u8,
    cursor: u32,
}

// SAFETY: the mapped ring is read-only and only contains atomics; the service has one thread.
unsafe impl Send for Ring {}

impl Ring {
    /// Validate the mapped ring and start after its current head.
    ///
    /// SAFETY: `base` must point at a readable mapping of at least `RING_BYTES` bytes aligned to 4 bytes (and the
    /// mapping must stay alive for the lifetime of the Ring).
    pub unsafe fn new(base: *const u8) -> Option<Self> {
        // SAFETY: the caller guarantees the mapping.
        unsafe {
            if load(base, MAGIC_OFFSET, Ordering::Acquire) != RING_MAGIC
                || load(base, VERSION_OFFSET, Ordering::Acquire) != RING_VERSION
                || load(base, SLOTS_OFFSET, Ordering::Acquire) != RING_SLOTS as u32
            {
                return None;
            }
        }
        let head = unsafe { load(base, HEAD_OFFSET, Ordering::Acquire) };
        Some(Self { base, cursor: head })
    }

    /// Current record count (monotonic, wrapping).
    pub fn head(&self) -> u32 {
        // SAFETY: validated in `new`.
        unsafe { load(self.base, HEAD_OFFSET, Ordering::Acquire) }
    }

    /// Records processed so far.
    pub fn cursor(&self) -> u32 {
        self.cursor
    }

    /// Drain up to `max` records from the cursor to the current head.
    pub fn drain(&mut self, max: usize, mut emit: impl FnMut(Event)) -> Drain {
        let head = self.head();
        let mut cursor = self.cursor;
        let mut events = 0;
        let mut lost = false;
        if head.wrapping_sub(cursor) > RING_SLOTS as u32 {
            // The producer lapped the reader: every slot is now newer than cursor.
            cursor = head;
            lost = true;
        }
        while cursor != head && events < max && !lost {
            let slot = RECORDS_OFFSET + (cursor as usize & (RING_SLOTS - 1)) * SLOT_BYTES;
            let expected = cursor.wrapping_add(1);
            // SAFETY: cursor..head covers no more than RING_SLOTS slots, all within the validated mapping.
            let seq = unsafe { load(self.base, slot, Ordering::Acquire) };
            if seq != expected {
                lost = true;
                cursor = head;
                break;
            }
            let data = unsafe { load(self.base, slot + 4, Ordering::Relaxed) };
            fence(Ordering::Acquire);
            if unsafe { load(self.base, slot, Ordering::Acquire) } != expected {
                lost = true;
                cursor = head;
                break;
            }
            let kind = data & 0xff;
            let a = ((data >> 8) & 0xff) as u8;
            let b = ((data >> 16) & 0xff) as u8;
            match kind {
                KIND_KEY => emit(Event::Key(a)),
                KIND_MOUSE => emit(Event::Mouse { y: a, x: b }),
                _ => {}
            }
            cursor = cursor.wrapping_add(1);
            events += 1;
        }
        self.cursor = cursor;
        Drain { events, lost, more: cursor != head }
    }
}

unsafe fn load(base: *const u8, offset: usize, order: Ordering) -> u32 {
    // SAFETY: the caller validates the mapping; offsets are 4-byte aligned.
    unsafe { (&*base.add(offset).cast::<AtomicU32>()).load(order) }
}

/// Write one test record as the kernel would; used by unit tests and by the ring's writer-layout check.
#[cfg(test)]
fn test_publish(ring: &[AtomicU32], kind: u32, a: u8, b: u8) {
    let head = ring[HEAD_OFFSET / 4].load(Ordering::Relaxed);
    let slot = (RECORDS_OFFSET + (head as usize & (RING_SLOTS - 1)) * SLOT_BYTES) / 4;
    let data = kind | (u32::from(a) << 8) | (u32::from(b) << 16);
    ring[slot + 1].store(data, Ordering::Relaxed);
    ring[slot].store(head.wrapping_add(1), Ordering::Release);
    ring[HEAD_OFFSET / 4].store(head.wrapping_add(1), Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicU32;

    #[repr(C, align(4096))]
    struct TestRing([AtomicU32; RING_BYTES / 4]);

    impl TestRing {
        fn new() -> Self {
            let ring = Self([const { AtomicU32::new(0) }; RING_BYTES / 4]);
            ring.0[MAGIC_OFFSET / 4].store(RING_MAGIC, Ordering::Relaxed);
            ring.0[VERSION_OFFSET / 4].store(RING_VERSION, Ordering::Relaxed);
            ring.0[SLOTS_OFFSET / 4].store(RING_SLOTS as u32, Ordering::Relaxed);
            ring
        }
        fn publish(&self, kind: u32, a: u8, b: u8) {
            test_publish(&self.0, kind, a, b);
        }
        fn base(&self) -> *const u8 {
            self.0.as_ptr() as *const u8
        }
    }

    #[test]
    fn validation_rejects_wrong_identity() {
        let ring = TestRing::new();
        assert!(unsafe { Ring::new(ring.base()) }.is_some());
        ring.0[VERSION_OFFSET / 4].store(2, Ordering::Relaxed);
        assert!(unsafe { Ring::new(ring.base()) }.is_none());
        ring.0[VERSION_OFFSET / 4].store(RING_VERSION, Ordering::Relaxed);
        ring.0[MAGIC_OFFSET / 4].store(0, Ordering::Relaxed);
        assert!(unsafe { Ring::new(ring.base()) }.is_none());
    }

    #[test]
    fn a_new_run_starts_at_head_and_then_decodes_records_in_order() {
        let ring = TestRing::new();
        ring.publish(KIND_KEY, 0x00, 0);
        ring.publish(KIND_MOUSE, 0x81, 0x02);
        let mut reader = unsafe { Ring::new(ring.base()) }.unwrap();
        let mut seen = [None; 4];
        let mut count = 0;
        let d = reader.drain(4, |e| {
            seen[count] = Some(e);
            count += 1;
        });
        assert_eq!(d, Drain { events: 0, lost: false, more: false });
        ring.publish(KIND_KEY, 0x80, 0);
        ring.publish(KIND_MOUSE, 0xff, 0x80);
        let d = reader.drain(4, |e| {
            seen[count] = Some(e);
            count += 1;
        });
        assert_eq!(d, Drain { events: 2, lost: false, more: false });
        assert_eq!(seen, [Some(Event::Key(0x80)), Some(Event::Mouse { y: 0xff, x: 0x80 }), None, None]);
    }

    #[test]
    fn a_batch_limit_leaves_more_to_drain() {
        let ring = TestRing::new();
        for i in 0..3 {
            ring.publish(KIND_KEY, i, 0);
        }
        let mut reader = unsafe { Ring::new(ring.base()) }.unwrap();
        // new starts at head=3, so publish after it
        ring.publish(KIND_KEY, 7, 0);
        ring.publish(KIND_KEY, 8, 0);
        let mut got = [0u8; 2];
        let mut n = 0;
        let d = reader.drain(1, |e| {
            if let Event::Key(k) = e {
                got[n] = k;
                n += 1;
            }
        });
        assert_eq!((d.events, d.lost, d.more), (1, false, true));
        assert_eq!(got[0], 7);
        let d = reader.drain(4, |e| {
            if let Event::Key(k) = e {
                got[n] = k;
                n += 1;
            }
        });
        assert_eq!((d.events, d.lost, d.more), (1, false, false));
        assert_eq!(&got[..2], &[7, 8]);
    }

    #[test]
    fn lapping_the_reader_reports_lost_and_jumps_to_head() {
        let ring = TestRing::new();
        let mut reader = unsafe { Ring::new(ring.base()) }.unwrap();
        for i in 0..(RING_SLOTS as u32 + 3) {
            ring.publish(KIND_KEY, (i & 0xff) as u8, 0);
        }
        let mut any = false;
        let d = reader.drain(16, |_| any = true);
        assert!(d.lost);
        assert!(!any);
        assert!(!d.more);
        assert_eq!(reader.cursor(), ring.0[HEAD_OFFSET / 4].load(Ordering::Relaxed));
        // After the jump, new records flow normally.
        ring.publish(KIND_KEY, 0x42, 0);
        let mut got = None;
        let d = reader.drain(4, |e| got = Some(e));
        assert_eq!((d.events, d.lost, d.more), (1, false, false));
        assert_eq!(got, Some(Event::Key(0x42)));
    }

    #[test]
    fn sequence_wrap_continues() {
        let ring = TestRing::new();
        let start = u32::MAX - 1;
        ring.0[HEAD_OFFSET / 4].store(start, Ordering::Relaxed);
        let mut reader = unsafe { Ring::new(ring.base()) }.unwrap();
        // Publish at start, u32::MAX, 0, 1.
        for i in 0..4u32 {
            let seq = start.wrapping_add(i);
            let slot = (RECORDS_OFFSET + (seq as usize & (RING_SLOTS - 1)) * SLOT_BYTES) / 4;
            ring.0[slot + 1].store(KIND_KEY | (u32::from((8 + i) as u8) << 8), Ordering::Relaxed);
            ring.0[slot].store(seq.wrapping_add(1), Ordering::Release);
            ring.0[HEAD_OFFSET / 4].store(seq.wrapping_add(1), Ordering::Release);
        }
        let mut got = [0u8; 4];
        let mut n = 0;
        let d = reader.drain(8, |e| {
            if let Event::Key(k) = e {
                got[n] = k;
                n += 1;
            }
        });
        assert_eq!((d.events, d.lost, d.more), (4, false, false));
        assert_eq!(&got, &[8, 9, 10, 11]);
    }
}
