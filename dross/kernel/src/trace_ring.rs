//! Trace marks: a fixed ring of timestamped records that any process adds with TRACE_MARK and a reader with the System
//! handle reads with TRACE_READ (dross_abi::trace). One clock for everything that marks, the kernel's, taken here, so
//! the window server's, a driver's and an app's marks compare directly. Always on: a mark is one system call that
//! takes no lock and allocates nothing; the ring is static, RECORDS records of dross_abi::trace::RECORD_BYTES, and the
//! newest overwrite the oldest. A reader sees the gap in the sequence numbers.
//!
//! Writers on several CPUs claim a slot with one atomic add. A slot's sequence word is zero while its record is being
//! written and the record's number (plus one) once it is whole; a reader that sees the word change across its copy
//! drops that record, as it was overwritten under it.
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use dross_abi::trace::RECORD_BYTES;

/// A power of two. 256 KiB: a scenario step's few thousand marks with room, read between steps (vaio/perf).
pub const RECORDS: usize = 8192;

struct Slot {
    /// The record's number plus one, or 0 while it is written.
    sequence: AtomicU32,
    stage: AtomicU32,
    process: AtomicU32,
    id: AtomicU32,
    arg: AtomicU32,
    arg2: AtomicU32,
    time: AtomicU64,
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY: Slot = Slot {
    sequence: AtomicU32::new(0),
    stage: AtomicU32::new(0),
    process: AtomicU32::new(0),
    id: AtomicU32::new(0),
    arg: AtomicU32::new(0),
    arg2: AtomicU32::new(0),
    time: AtomicU64::new(0),
};
static RING: [Slot; RECORDS] = [EMPTY; RECORDS];
/// The next record's number.
static NEXT: AtomicU32 = AtomicU32::new(0);

/// Adds one record, stamped now.
pub fn mark(process: u32, stage: u32, id: u32, arg: u32, arg2: u32) {
    let time = crate::time::now_ns();
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let slot = &RING[number as usize % RECORDS];
    slot.sequence.store(0, Ordering::Relaxed);
    core::sync::atomic::fence(Ordering::Release);
    slot.stage.store(stage, Ordering::Relaxed);
    slot.process.store(process, Ordering::Relaxed);
    slot.id.store(id, Ordering::Relaxed);
    slot.arg.store(arg, Ordering::Relaxed);
    slot.arg2.store(arg2, Ordering::Relaxed);
    slot.time.store(time, Ordering::Relaxed);
    slot.sequence.store(number.wrapping_add(1), Ordering::Release);
}

/// The whole records from number `*cursor` on (from the oldest kept, if that one is gone), as many as `capacity` bytes
/// hold, in dross_abi::trace's layout; `*cursor` moves past them. Empty when there is nothing newer.
pub fn read(cursor: &mut u64, capacity: usize) -> alloc::vec::Vec<u8> {
    let next = NEXT.load(Ordering::Acquire);
    let oldest = next.saturating_sub(RECORDS as u32);
    let mut number = (*cursor).clamp(oldest as u64, next as u64) as u32;
    let mut out = alloc::vec::Vec::with_capacity(capacity.min(RECORDS * RECORD_BYTES) / RECORD_BYTES * RECORD_BYTES);
    while number < next && out.len() + RECORD_BYTES <= capacity {
        let slot = &RING[number as usize % RECORDS];
        let expected = number.wrapping_add(1);
        let sequence = slot.sequence.load(Ordering::Acquire);
        // Still being written: the next read has it.
        if sequence == 0 {
            break;
        }
        if sequence == expected {
            let record = [slot.stage.load(Ordering::Relaxed), slot.process.load(Ordering::Relaxed),
                          slot.id.load(Ordering::Relaxed), slot.arg.load(Ordering::Relaxed),
                          slot.arg2.load(Ordering::Relaxed)];
            let time = slot.time.load(Ordering::Relaxed);
            core::sync::atomic::fence(Ordering::Acquire);
            if slot.sequence.load(Ordering::Relaxed) == expected {
                out.extend_from_slice(&number.to_le_bytes());
                for word in record {
                    out.extend_from_slice(&word.to_le_bytes());
                }
                out.extend_from_slice(&time.to_le_bytes());
            }
        }
        number += 1;
    }
    *cursor = number as u64;
    out
}
