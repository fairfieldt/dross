// SPDX-License-Identifier: GPL-2.0-or-later
//! Powers off the PMGR domains nothing in Dross uses (`bootinfo::apple_pmgr::GATED`), once, at the owner's start.
//! m1n1 leaves them active, and nothing here ever asks for them. Each is written to target state 0 (power-gated),
//! child before parent, keeping its unrelated controls, as Linux's apple/pmgr-pwrstate.c does; only GATED's offsets
//! are ever written, and a domain the hardware reports in reset or disabled is left alone. The result is logged per
//! domain: already off, powered off, or still on when its time ran out.
use crate::NODES;
use bootinfo::apple_pmgr::{GATED, Gated};

const AUTO_ENABLE: u32 = 1 << 28;
/// Write-one-to-clear history bits: never written back as ones.
const FLAGS: u32 = (1 << 9) | (1 << 8);
const RESET_OR_DISABLE: u32 = (1 << 31) | (1 << 10);
const TARGET: u32 = 15;
const ACTUAL_SHIFT: u32 = 4;
/// The longest one domain may take to report power-gated.
pub const PER_DOMAIN_NS: u64 = 10_000_000;

pub trait Io {
    fn now(&mut self) -> u64;
    /// The power-state register at `offset` in the PMGR page.
    fn read(&mut self, offset: u16) -> u32;
    fn write(&mut self, offset: u16, value: u32);
    fn wait(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    AlreadyOff,
    PoweredOff,
    /// Reset or disabled by the hardware: not touched.
    Held,
    /// Still not power-gated when PER_DOMAIN_NS ran out (its parent stays on as before).
    TimedOut,
}

/// Powers off every GATED domain, in order; one outcome per domain.
pub fn power_off_unused(io: &mut impl Io) -> [(Gated, Outcome); GATED.len()] {
    debug_assert!(GATED.iter().all(|g| NODES.iter().all(|n| n.offset != g.offset)));
    core::array::from_fn(|i| (GATED[i], power_off(io, GATED[i].offset)))
}

fn power_off(io: &mut impl Io, offset: u16) -> Outcome {
    let before = io.read(offset);
    if before & RESET_OR_DISABLE != 0 {
        return Outcome::Held;
    }
    if (before >> ACTUAL_SHIFT) & 15 == 0 && before & TARGET == 0 {
        return Outcome::AlreadyOff;
    }
    io.write(offset, before & !(AUTO_ENABLE | FLAGS | TARGET));
    let until = io.now().saturating_add(PER_DOMAIN_NS);
    loop {
        if (io.read(offset) >> ACTUAL_SHIFT) & 15 == 0 {
            return Outcome::PoweredOff;
        }
        if io.now() >= until {
            return Outcome::TimedOut;
        }
        io.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::{collections::BTreeMap, vec::Vec};

    /// A PMGR page: each write's target becomes the actual state after `lag` reads; offsets outside GATED panic.
    struct Fake {
        regs: BTreeMap<u16, u32>,
        writes: Vec<(u16, u32)>,
        reads_left: BTreeMap<u16, u32>,
        lag: u32,
        clock: u64,
        stuck: Option<u16>,
    }
    impl Fake {
        fn new(value: u32) -> Self {
            Self {
                regs: GATED.iter().map(|g| (g.offset, value)).collect(),
                writes: Vec::new(),
                reads_left: BTreeMap::new(),
                lag: 2,
                clock: 0,
                stuck: None,
            }
        }
    }
    impl Io for Fake {
        fn now(&mut self) -> u64 {
            self.clock += 1_000;
            self.clock
        }
        fn read(&mut self, offset: u16) -> u32 {
            let reg = self.regs.get_mut(&offset).expect("only GATED offsets are read");
            if let Some(left) = self.reads_left.get_mut(&offset) {
                if *left == 0 && self.stuck != Some(offset) {
                    *reg = (*reg & !0xf0) | ((*reg & TARGET) << ACTUAL_SHIFT);
                } else {
                    *left = left.saturating_sub(1);
                }
            }
            *reg
        }
        fn write(&mut self, offset: u16, value: u32) {
            assert!(GATED.iter().any(|g| g.offset == offset), "a write outside GATED");
            self.writes.push((offset, value));
            *self.regs.get_mut(&offset).unwrap() = (self.regs[&offset] & 0xf0) | (value & !0xf0);
            self.reads_left.insert(offset, self.lag);
        }
        fn wait(&mut self) {}
    }

    #[test]
    fn active_domains_power_off_child_first_keeping_other_controls() {
        // Active (0xff), auto-enable and a history flag set, and a PS_MIN-like control bit (bit 12) to keep.
        let mut io = Fake::new(0xff | AUTO_ENABLE | (1 << 8) | (1 << 12));
        let report = power_off_unused(&mut io);
        assert!(report.iter().all(|(_, o)| *o == Outcome::PoweredOff));
        let order: Vec<u16> = io.writes.iter().map(|w| w.0).collect();
        assert_eq!(order, GATED.iter().map(|g| g.offset).collect::<Vec<_>>());
        for (_, value) in &io.writes {
            assert_eq!(value & (TARGET | AUTO_ENABLE | FLAGS), 0);
            assert_ne!(value & (1 << 12), 0, "unrelated control kept");
        }
        let dispext = |label| GATED.iter().position(|g| g.label == label).unwrap();
        assert!(dispext("dispext_cpu0") < dispext("dispext_fe") && dispext("dispext_fe") < dispext("dispext_sys"));
    }
    #[test]
    fn off_held_and_stuck_domains_are_reported_not_forced() {
        let mut io = Fake::new(0);
        assert!(power_off_unused(&mut io).iter().all(|(_, o)| *o == Outcome::AlreadyOff));
        assert!(io.writes.is_empty());
        let mut io = Fake::new(0xff | (1 << 31));
        assert!(power_off_unused(&mut io).iter().all(|(_, o)| *o == Outcome::Held));
        assert!(io.writes.is_empty());
        let mut io = Fake::new(0xff);
        io.stuck = Some(GATED[5].offset);
        let report = power_off_unused(&mut io);
        assert_eq!(report[5].1, Outcome::TimedOut);
        assert!(report.iter().enumerate().all(|(i, (_, o))| i == 5 || *o == Outcome::PoweredOff));
    }
}
