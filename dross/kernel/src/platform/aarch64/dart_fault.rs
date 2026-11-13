// SPDX-License-Identifier: GPL-2.0-or-later
//! What the kernel does to one T8110 DART when a stream group faults, as register reads and writes
//! through closures, so the sequence is tested without hardware:
//!   rustc --edition 2024 --test kernel/src/platform/aarch64/dart_fault.rs -o /tmp/dart_fault && /tmp/dart_fault
//! Registers follow Linux apple-dart.c (T8110), copyright The Asahi Linux Contributors.
pub const ERROR: u64 = 0x100;
pub const ERROR_MASK: u64 = 0x104;
pub const ERROR_ADDRESS: u64 = 0x170;
pub const ERROR_STREAMS: u64 = 0x1c0;
pub const ENABLE_STREAMS: u64 = 0xc00;
pub const DISABLE_STREAMS: u64 = 0xc20;
pub const TCR: u64 = 0x1000;
pub const ERROR_FLAG: u32 = 1 << 31;

/// A DART reports an error of its own.
pub fn flagged(error: u32) -> bool {
    error & ERROR_FLAG != 0
}

/// Blocks stream `sid` and quiets the DART: the stream is disabled and its translation control cleared; the
/// error is acknowledged as Linux's apple_dart_t8110_irq does (the error word written back, then every
/// per-stream error bit); and all of this DART's errors are masked, because a master that keeps running
/// faults on every access from here on and would hold the interrupt line. Returns the error word and the
/// faulting device address, read before anything is written.
pub fn block(sid: u32, mut read: impl FnMut(u64) -> u32, mut write: impl FnMut(u64, u32)) -> (u32, u64) {
    let error = read(ERROR);
    let address = read(ERROR_ADDRESS) as u64 | (read(ERROR_ADDRESS + 4) as u64) << 32;
    write(DISABLE_STREAMS + (sid / 32) as u64 * 4, 1 << (sid % 32));
    write(TCR + sid as u64 * 4, 0);
    write(ERROR, error);
    write(ERROR_STREAMS, u32::MAX);
    write(ERROR_MASK, u32::MAX);
    (error, address)
}

/// A DART whose power has just come up: clear the error state it came up with and unmask its errors,
/// before its interrupt is enabled.
pub fn fresh(mut read: impl FnMut(u64) -> u32, mut write: impl FnMut(u64, u32)) {
    let error = read(ERROR);
    write(ERROR, error);
    write(ERROR_STREAMS, u32::MAX);
    write(ERROR_MASK, 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::HashMap};

    /// A DART whose error word clears the bits written to it and whose interrupt line follows the flag,
    /// the per-stream bits and the mask.
    struct Dart(RefCell<HashMap<u64, u32>>, RefCell<Vec<(u64, u32)>>);
    impl Dart {
        fn new(words: &[(u64, u32)]) -> Self {
            Self(RefCell::new(words.iter().copied().collect()), RefCell::new(Vec::new()))
        }
        fn read(&self, at: u64) -> u32 {
            self.0.borrow().get(&at).copied().unwrap_or(0)
        }
        fn write(&self, at: u64, value: u32) {
            self.1.borrow_mut().push((at, value));
            let mut words = self.0.borrow_mut();
            match at {
                ERROR | ERROR_STREAMS => *words.entry(at).or_default() &= !value,
                DISABLE_STREAMS => *words.entry(ENABLE_STREAMS).or_default() &= !value,
                _ => { words.insert(at, value); }
            }
        }
        fn interrupt(&self) -> bool {
            (flagged(self.read(ERROR)) || self.read(ERROR_STREAMS) != 0) && self.read(ERROR_MASK) != u32::MAX
        }
    }

    #[test]
    fn a_fault_is_reported_then_fully_acknowledged_and_the_stream_blocked() {
        // A no-PTE fault on stream 0 at 0x1004000, with stream 0 enabled and translating.
        let dart = Dart::new(&[(ERROR, ERROR_FLAG | 8), (ERROR_ADDRESS, 0x100_4000), (ERROR_ADDRESS + 4, 0),
            (ERROR_STREAMS, 1), (ENABLE_STREAMS, 1), (TCR, 1)]);
        assert!(dart.interrupt());
        let (error, address) = block(0, |at| dart.read(at), |at, value| dart.write(at, value));
        assert_eq!((error, address), (ERROR_FLAG | 8, 0x100_4000));
        assert_eq!((dart.read(ERROR), dart.read(ERROR_STREAMS), dart.read(ENABLE_STREAMS), dart.read(TCR)), (0, 0, 0, 0));
        assert!(!dart.interrupt());
        // Writing only the flag, as before, left the per-stream bit set and the line asserted.
        let old = Dart::new(&[(ERROR, ERROR_FLAG | 8), (ERROR_STREAMS, 1)]);
        old.write(ERROR, ERROR_FLAG);
        assert!(old.interrupt());
    }

    #[test]
    fn a_master_that_keeps_faulting_cannot_raise_the_line_again() {
        let dart = Dart::new(&[(ERROR, ERROR_FLAG | 8), (ERROR_STREAMS, 1 << 5), (ENABLE_STREAMS, 1 << 5), (TCR + 20, 1)]);
        block(5, |at| dart.read(at), |at, value| dart.write(at, value));
        assert_eq!(dart.1.borrow()[..2], [(DISABLE_STREAMS, 1 << 5), (TCR + 20, 0)]);
        // The next access faults at once: the error state comes back, the interrupt does not.
        dart.0.borrow_mut().extend([(ERROR, ERROR_FLAG | 8), (ERROR_STREAMS, 1 << 5)]);
        assert!(!dart.interrupt());
    }

    #[test]
    fn a_fresh_dart_starts_clean_and_unmasked() {
        let dart = Dart::new(&[(ERROR, ERROR_FLAG | 1), (ERROR_STREAMS, 0xffff), (ERROR_MASK, u32::MAX)]);
        fresh(|at| dart.read(at), |at, value| dart.write(at, value));
        assert_eq!((dart.read(ERROR), dart.read(ERROR_STREAMS), dart.read(ERROR_MASK)), (0, 0, 0));
        assert!(!dart.interrupt());
        // And a later fault does interrupt.
        dart.0.borrow_mut().insert(ERROR, ERROR_FLAG | 8);
        assert!(dart.interrupt());
    }

    #[test]
    fn a_dart_without_the_flag_is_not_the_one_that_faulted() {
        assert!(!flagged(8) && flagged(ERROR_FLAG));
    }
}
