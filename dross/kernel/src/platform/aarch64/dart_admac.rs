// SPDX-License-Identifier: GPL-2.0-only
//! The proof that J413's ADMAC has stopped, which lets the SIO DART stream it masters pass from one apple-audio
//! run to the next after a crash or a stop without a handoff. Register reads and writes go through closures, so
//! the sequence is tested without hardware:
//!   rustc --edition 2024 --test kernel/src/platform/aarch64/dart_admac.rs -o /tmp/dart_admac && /tmp/dart_admac
//! ADMAC registers follow Linux drivers/dma/apple-admac.c and the PMGR power-state word
//! drivers/pmdomain/apple/pmgr-pwrstate.c, copyright The Asahi Linux Contributors (6ba0637d).
pub const TX_STOP: u64 = 0x4;
pub const RX_STOP: u64 = 0xc;
pub const fn chan_ctl(ch: u32) -> u64 {
    0x8000 + ch as u64 * 0x200
}
pub const fn desc_ring(ch: u32) -> u64 {
    0x8070 + ch as u64 * 0x200
}
pub const CTL_RST_RINGS: u32 = 1;
pub const RING_EMPTY: u32 = 1 << 8;
pub const RING_FULL: u32 = 1 << 9;
/// Power-state word: target 3:0 and actual 7:4 at 15 (on), and no reset, device disable, parent off or
/// automatic gating, as apple-pmgr leaves a domain it turned on. Its registers answer only then: a load
/// from an unpowered block stalls the CPU.
const ON_MASK: u32 = 255 | 1 << 31 | 1 << 28 | 1 << 11 | 1 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// Unpowered: it cannot master the bus. Nothing was read but the power word.
    Unpowered,
    /// Powered, every channel told to stop and its rings reset, and every descriptor ring reads empty.
    Quiesced,
}

/// Stops every one of ADMAC's `channels` (`regs` reads and writes its register window, `power` reads its
/// PMGR word) as Linux's terminate_all does for one: the channel's stop bit (channel / 2 in the TX register for
/// even channels, RX for odd), then its rings reset. True if it then holds no descriptor, so it has no address
/// to transfer to; None if it is neither off nor fully on, when its registers must not be touched.
pub fn stop(power: impl Fn() -> u32, channels: u32, mut read: impl FnMut(u64) -> u32,
            mut write: impl FnMut(u64, u32)) -> Option<Result<Stopped, u32>> {
    let word = power();
    if word >> 4 & 15 == 0 {
        return Some(Ok(Stopped::Unpowered));
    }
    if word & ON_MASK != 255 {
        return None;
    }
    let bits = (1u32 << channels.div_ceil(2)) - 1;
    write(TX_STOP, bits);
    write(RX_STOP, bits);
    for ch in 0..channels {
        write(chan_ctl(ch), CTL_RST_RINGS);
        write(chan_ctl(ch), 0);
    }
    // The power word again: still on, or the reads below were never safe to trust.
    if power() & ON_MASK != 255 {
        return None;
    }
    for ch in 0..channels {
        let ring = read(desc_ring(ch));
        if ring & (RING_EMPTY | RING_FULL) != RING_EMPTY {
            return Some(Err(ch));
        }
    }
    Some(Ok(Stopped::Quiesced))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::HashMap};

    /// An ADMAC whose descriptor rings empty on a ring reset, except for `stuck` channels.
    struct Admac { words: RefCell<HashMap<u64, u32>>, writes: RefCell<Vec<(u64, u32)>>, stuck: Vec<u32> }
    impl Admac {
        fn new(channels: u32, stuck: &[u32]) -> Self {
            let words = (0..channels).map(|ch| (desc_ring(ch), 1)).collect();
            Self { words: RefCell::new(words), writes: RefCell::new(Vec::new()), stuck: stuck.to_vec() }
        }
        fn read(&self, at: u64) -> u32 {
            self.words.borrow().get(&at).copied().unwrap_or(0)
        }
        fn write(&self, at: u64, value: u32) {
            self.writes.borrow_mut().push((at, value));
            for ch in 0..24 {
                if at == chan_ctl(ch) && value & CTL_RST_RINGS != 0 && !self.stuck.contains(&ch) {
                    self.words.borrow_mut().insert(desc_ring(ch), RING_EMPTY);
                }
            }
        }
    }
    // On, with a was-clock-gated flag that says nothing about now.
    const ON: u32 = 0xff | 1 << 9;

    #[test]
    fn unpowered_needs_no_register_access() {
        let a = Admac::new(24, &[]);
        assert_eq!(stop(|| 0x200, 24, |at| a.read(at), |at, v| a.write(at, v)), Some(Ok(Stopped::Unpowered)));
        assert!(a.writes.borrow().is_empty());
    }

    #[test]
    fn powered_stops_every_channel_and_proves_the_rings_empty() {
        let a = Admac::new(24, &[]);
        assert_eq!(stop(|| ON, 24, |at| a.read(at), |at, v| a.write(at, v)), Some(Ok(Stopped::Quiesced)));
        let writes = a.writes.borrow();
        assert_eq!(writes[..2], [(TX_STOP, 0xfff), (RX_STOP, 0xfff)]);
        for ch in 0..24 {
            assert!(writes.contains(&(chan_ctl(ch), CTL_RST_RINGS)) && writes.contains(&(chan_ctl(ch), 0)));
        }
    }

    #[test]
    fn a_ring_that_keeps_a_descriptor_is_not_a_proof() {
        let a = Admac::new(24, &[11]);
        assert_eq!(stop(|| ON, 24, |at| a.read(at), |at, v| a.write(at, v)), Some(Err(11)));
    }

    #[test]
    fn a_domain_in_transition_or_held_is_never_touched() {
        for word in [0x5f, 0xf5, ON | 1 << 31, ON | 1 << 28, ON | 1 << 11, ON | 1 << 10] {
            let a = Admac::new(24, &[]);
            assert_eq!(stop(|| word, 24, |at| a.read(at), |at, v| a.write(at, v)), None, "{word:#x}");
            assert!(a.writes.borrow().is_empty());
        }
    }

    #[test]
    fn power_lost_during_the_stop_is_not_a_proof() {
        let a = Admac::new(24, &[]);
        let calls = RefCell::new(0);
        let power = || {
            *calls.borrow_mut() += 1;
            if *calls.borrow() == 1 { ON } else { 0x200 }
        };
        assert_eq!(stop(power, 24, |at| a.read(at), |at, v| a.write(at, v)), None);
    }
}
