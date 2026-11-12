// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed BCM4387 Passive1 sequence. No addresses, arbitrary values, or MMIO.
//! Pinned source: fc0a069587a6588426d9d9a87b6ad45389ef629d brcmfmac/chip.c
//! ai_coredisable/ai_resetcore, disable_arm and cr4_set_passive; BCMA registers
//! and brcmu_utils.h SPINWAIT. Evidence: results/apple-m2/20261110-preflight/
//! wifi-cold-passive1-next/. The adapter owns guards, raw evidence and custody.

use dross_abi::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Core {
    Cr4,
    D11_0,
    D11_1,
    D11_2,
}
impl Core {
    pub const fn index(self) -> usize {
        self as usize
    }
}
pub const CORES: [Core; 4] = [Core::Cr4, Core::D11_0, Core::D11_1, Core::D11_2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Word {
    Ioctl,
    Reset,
}
impl Word {
    pub const fn offset(self) -> u16 {
        match self {
            Self::Ioctl => 0x408,
            Self::Reset => 0x800,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    PreReset,
    AssertReset,
    InReset,
    ReleaseReset,
    FinalIoctl,
}
impl Write {
    pub const fn word(self) -> Word {
        match self {
            Self::AssertReset | Self::ReleaseReset => Word::Reset,
            _ => Word::Ioctl,
        }
    }
    /// Only the adapter's first freshly validated CR4 IOCTL may supply HALT.
    /// Subsequent readbacks must not replace that initial snapshot.
    pub const fn value(self, core: Core, initial_ioctl: u32) -> Option<u32> {
        match (core, self) {
            (Core::Cr4, Self::PreReset) => Some((initial_ioctl & 0x20) | 3),
            (Core::Cr4, Self::InReset) => Some(0x23),
            (Core::Cr4, Self::FinalIoctl) => Some(0x21),
            (_, Self::AssertReset) => Some(1),
            (Core::Cr4, Self::ReleaseReset) => Some(0),
            (_, Self::PreReset) => Some(0xf),
            (_, Self::InReset) => Some(7),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delay {
    Assertion,
    AssertPoll,
    Release,
}
impl Delay {
    pub const fn ns(self) -> u64 {
        match self {
            Self::Assertion | Self::AssertPoll => 10_000,
            Self::Release => 40_000,
        }
    }
}

pub const ASSERT_POLL_NS: u64 = 300_000;
pub const ASSERT_POLL_WAITS: usize = 30;
pub const RELEASE_WRITES: usize = 51;
/// Conservative trace reservation for read/write/wait events, excluding clocks.
/// Maximum: 198 reads +64 writes +174 delays, including the final state reread.
pub const MAX_EVENTS: usize = 436;
const MAX_RUN_NS: u64 = 2_000_000_000;

pub trait Executor {
    /// A checked clock sample in the same original attempt/deadline history.
    fn now(&mut self) -> Result<u64, Error>;
    fn read(&mut self, core: Core, word: Word) -> Result<u32, Error>;
    /// The adapter derives the value from this closed operation and its own
    /// freshly validated initial CR4 IOCTL; no caller-supplied value is accepted.
    fn write(&mut self, core: Core, write: Write) -> Result<(), Error>;
    /// Wait outside the commit gate. The adapter must bound its own wait loop,
    /// checking the unchanged deadline/owner/closure while it waits.
    fn wait(&mut self, core: Core, delay: Delay) -> Result<(), Error>;
}

struct Sequence<'a, E> {
    io: &'a mut E,
    last: u64,
    deadline: u64,
}
impl<E: Executor> Sequence<'_, E> {
    fn tick(&mut self) -> Result<u64, Error> {
        let now = self.io.now()?;
        if now < self.last || now >= self.deadline {
            return Err(Error::TimedOut);
        }
        self.last = now;
        Ok(now)
    }
    fn read(&mut self, core: Core, word: Word) -> Result<u32, Error> {
        self.tick()?;
        let raw = self.io.read(core, word)?;
        self.tick()?;
        if (word == Word::Reset && raw > 1) || (word == Word::Ioctl && raw == u32::MAX) {
            return Err(Error::NotSupported);
        }
        Ok(raw)
    }
    fn write(&mut self, core: Core, write: Write) -> Result<(), Error> {
        self.tick()?;
        self.io.write(core, write)?;
        self.tick()?;
        Ok(())
    }
    fn wait(&mut self, core: Core, delay: Delay) -> Result<(), Error> {
        let start = self.tick()?;
        if self.deadline - start <= delay.ns() {
            return Err(Error::TimedOut);
        }
        self.io.wait(core, delay)?;
        if self.tick()? - start < delay.ns() {
            return Err(Error::TimedOut);
        }
        Ok(())
    }
    fn ioctl(&mut self, core: Core, expected: u32) -> Result<(), Error> {
        if self.read(core, Word::Ioctl)? != expected {
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn asserted(&mut self, core: Core) -> Result<(), Error> {
        // Unlike C's delay-only SPINWAIT countdown, this also caps elapsed
        // checked clock time, including guarded observations, at300us. A slow
        // but otherwise healthy source can therefore safely refuse here.
        let start = self.tick()?;
        for waits in 0..=ASSERT_POLL_WAITS {
            if self.tick()? - start > ASSERT_POLL_NS {
                return Err(Error::TimedOut);
            }
            let reset = self.read(core, Word::Reset)?;
            if self.last - start > ASSERT_POLL_NS {
                return Err(Error::TimedOut);
            }
            if reset == 1 {
                return Ok(());
            }
            if waits == ASSERT_POLL_WAITS || self.last - start >= ASSERT_POLL_NS {
                return Err(Error::TimedOut);
            }
            if ASSERT_POLL_NS - (self.last - start) < Delay::AssertPoll.ns() {
                return Err(Error::TimedOut);
            }
            self.wait(core, Delay::AssertPoll)?;
        }
        Err(Error::TimedOut)
    }
    fn disable(&mut self, core: Core, initial_ioctl: u32) -> Result<(), Error> {
        if self.read(core, Word::Reset)? == 0 {
            self.write(core, Write::PreReset)?;
            self.ioctl(core, Write::PreReset.value(core, initial_ioctl).unwrap())?;
            self.write(core, Write::AssertReset)?;
            self.wait(core, Delay::Assertion)?;
            self.asserted(core)?;
        }
        // Even an initially reset D11 must receive this in-reset IOCTL.
        self.write(core, Write::InReset)?;
        self.ioctl(core, Write::InReset.value(core, initial_ioctl).unwrap())
    }
    fn cr4(&mut self) -> Result<(), Error> {
        let initial = self.read(Core::Cr4, Word::Ioctl)?;
        self.disable(Core::Cr4, initial)?;
        let mut writes = 0;
        loop {
            if self.read(Core::Cr4, Word::Reset)? == 0 {
                break;
            }
            if writes == RELEASE_WRITES {
                return Err(Error::TimedOut);
            }
            self.write(Core::Cr4, Write::ReleaseReset)?;
            writes += 1;
            // The source count>50 branch skips delay after its51st write.
            // Our next read must actually observe release, or fail closed.
            if writes < RELEASE_WRITES {
                self.wait(Core::Cr4, Delay::Release)?;
            }
        }
        self.write(Core::Cr4, Write::FinalIoctl)?;
        self.ioctl(Core::Cr4, 0x21)
    }
}

/// The adapter supplies the original absolute deadline and latest watermark.
/// A successful result includes fresh final IOCTL/reset observations for all
/// four cores, but conveys no physical requester, drain or DMA-stop guarantee.
pub fn run<E: Executor>(io: &mut E, deadline: u64, not_before: u64) -> Result<(), Error> {
    let mut sequence = Sequence {
        io,
        last: not_before,
        deadline,
    };
    let now = sequence.tick()?;
    if deadline - now > MAX_RUN_NS {
        return Err(Error::TimedOut);
    }
    sequence.cr4()?;
    for core in [Core::D11_0, Core::D11_1, Core::D11_2] {
        sequence.disable(core, 0)?;
    }
    for core in CORES {
        sequence.ioctl(core, if core == Core::Cr4 { 0x21 } else { 7 })?;
        if sequence.read(core, Word::Reset)? != u32::from(core != Core::Cr4) {
            return Err(Error::Busy);
        }
    }
    sequence.tick()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Event {
        Read(Core, Word, u32),
        Write(Core, Write, u32),
        Wait(Core, Delay),
    }
    struct Model {
        ioctl: [u32; 4],
        reset: [u32; 4],
        initial: Option<u32>,
        clock: u64,
        events: Vec<Event>,
        assert_reads: [usize; 4],
        pending: [bool; 4],
        release_after: usize,
        release_writes: usize,
        short_wait: bool,
        slow_poll: bool,
        fail: Option<usize>,
        clock_fail: Option<usize>,
        clock_regress: Option<usize>,
        clock_calls: usize,
        final_drift: bool,
        bad_readback: Option<Write>,
        read_ns: u64,
    }
    impl Model {
        fn new() -> Self {
            Self {
                ioctl: [0x21, 0, 0, 0],
                reset: [0, 1, 1, 1],
                initial: None,
                clock: 100,
                events: Vec::new(),
                assert_reads: [0; 4],
                pending: [false; 4],
                release_after: 1,
                release_writes: 0,
                short_wait: false,
                slow_poll: false,
                fail: None,
                clock_fail: None,
                clock_regress: None,
                clock_calls: 0,
                final_drift: false,
                bad_readback: None,
                read_ns: 0,
            }
        }
        fn event(&mut self, event: Event) -> Result<(), Error> {
            self.events.push(event);
            if self.fail == Some(self.events.len() - 1) {
                Err(Error::AccessDenied)
            } else {
                Ok(())
            }
        }
        fn writes(&self, core: Core, write: Write) -> usize {
            self.events
                .iter()
                .filter(|e| matches!(e,Event::Write(c,w,_)if *c==core&&*w==write))
                .count()
        }
        fn waits(&self, core: Core, delay: Delay) -> usize {
            self.events
                .iter()
                .filter(|e| **e == Event::Wait(core, delay))
                .count()
        }
    }
    impl Executor for Model {
        fn now(&mut self) -> Result<u64, Error> {
            let call = self.clock_calls;
            self.clock_calls += 1;
            if self.clock_fail == Some(call) {
                return Err(Error::AccessDenied);
            }
            Ok(if self.clock_regress == Some(call) {
                0
            } else {
                self.clock
            })
        }
        fn read(&mut self, core: Core, word: Word) -> Result<u32, Error> {
            self.clock += self.read_ns;
            let i = core.index();
            let raw = match word {
                Word::Ioctl => {
                    if core == Core::Cr4 && self.initial.is_none() {
                        self.initial = Some(self.ioctl[i]);
                    }
                    self.ioctl[i]
                }
                Word::Reset => {
                    if self.pending[i] {
                        if self.assert_reads[i] == 0 {
                            self.reset[i] = 1;
                            self.pending[i] = false;
                        } else {
                            self.assert_reads[i] -= 1;
                        }
                    }
                    self.reset[i]
                }
            };
            self.event(Event::Read(core, word, raw))?;
            if self.final_drift && core == Core::D11_2 && word == Word::Ioctl {
                self.reset[0] = 1;
            }
            Ok(raw)
        }
        fn write(&mut self, core: Core, write: Write) -> Result<(), Error> {
            let value = write
                .value(core, self.initial.unwrap_or(0))
                .ok_or(Error::AccessDenied)?;
            self.event(Event::Write(core, write, value))?;
            let i = core.index();
            match write {
                Write::AssertReset => {
                    self.pending[i] = true;
                }
                Write::ReleaseReset => {
                    self.release_writes += 1;
                    if self.release_writes >= self.release_after {
                        self.reset[i] = 0;
                    }
                }
                _ => {
                    self.ioctl[i] = value ^ u32::from(self.bad_readback == Some(write));
                }
            }
            Ok(())
        }
        fn wait(&mut self, core: Core, delay: Delay) -> Result<(), Error> {
            self.event(Event::Wait(core, delay))?;
            if !self.short_wait {
                self.clock += delay.ns();
            }
            if self.slow_poll && delay == Delay::AssertPoll {
                self.clock += ASSERT_POLL_NS;
            }
            Ok(())
        }
    }

    #[test]
    fn matching_cr4_still_runs_exact_assert_release_and_all_d11_in_reset_configuration() {
        let mut m = Model::new();
        assert_eq!(run(&mut m, 1_000_000_000, 100), Ok(()));
        assert_eq!(
            &m.events[..15],
            &[
                Event::Read(Core::Cr4, Word::Ioctl, 0x21),
                Event::Read(Core::Cr4, Word::Reset, 0),
                Event::Write(Core::Cr4, Write::PreReset, 0x23),
                Event::Read(Core::Cr4, Word::Ioctl, 0x23),
                Event::Write(Core::Cr4, Write::AssertReset, 1),
                Event::Wait(Core::Cr4, Delay::Assertion),
                Event::Read(Core::Cr4, Word::Reset, 1),
                Event::Write(Core::Cr4, Write::InReset, 0x23),
                Event::Read(Core::Cr4, Word::Ioctl, 0x23),
                Event::Read(Core::Cr4, Word::Reset, 1),
                Event::Write(Core::Cr4, Write::ReleaseReset, 0),
                Event::Wait(Core::Cr4, Delay::Release),
                Event::Read(Core::Cr4, Word::Reset, 0),
                Event::Write(Core::Cr4, Write::FinalIoctl, 0x21),
                Event::Read(Core::Cr4, Word::Ioctl, 0x21),
            ]
        );
        for core in [Core::D11_0, Core::D11_1, Core::D11_2] {
            assert_eq!(m.writes(core, Write::PreReset), 0);
            assert_eq!(m.writes(core, Write::AssertReset), 0);
            assert_eq!(m.writes(core, Write::InReset), 1);
            assert_eq!(m.writes(core, Write::ReleaseReset), 0);
            assert_eq!(m.writes(core, Write::FinalIoctl), 0);
        }
        assert_eq!(m.ioctl, [0x21, 7, 7, 7]);
        assert_eq!(m.reset, [0, 1, 1, 1]);
        assert!(m.events.len() <= MAX_EVENTS);
    }

    #[test]
    fn initial_cr4_read_preserves_only_halt_and_never_infers_passive_from_initial_values() {
        for initial in [0, 1, 2, 0x20, 0x21, 0xdeadbeef, 0xffffffdf] {
            let mut m = Model::new();
            m.ioctl[0] = initial;
            run(&mut m, 1_000_000_000, 100).unwrap();
            assert!(m.events.contains(&Event::Write(
                Core::Cr4,
                Write::PreReset,
                (initial & 0x20) | 3
            )));
            assert_eq!(m.writes(Core::Cr4, Write::AssertReset), 1);
            assert_eq!(m.writes(Core::Cr4, Write::ReleaseReset), 1);
        }
    }

    #[test]
    fn already_reset_cr4_skips_assertion_but_is_released_and_initially_live_d11s_are_only_disabled()
    {
        let mut m = Model::new();
        m.reset = [1, 0, 0, 0];
        run(&mut m, 1_000_000_000, 100).unwrap();
        assert_eq!(m.writes(Core::Cr4, Write::PreReset), 0);
        assert_eq!(m.writes(Core::Cr4, Write::AssertReset), 0);
        assert_eq!(m.writes(Core::Cr4, Write::InReset), 1);
        assert_eq!(m.writes(Core::Cr4, Write::ReleaseReset), 1);
        for core in [Core::D11_0, Core::D11_1, Core::D11_2] {
            assert!(m.events.contains(&Event::Write(core, Write::PreReset, 0xf)));
            assert_eq!(m.writes(core, Write::AssertReset), 1);
            assert_eq!(m.writes(core, Write::ReleaseReset), 0);
            assert_eq!(m.writes(core, Write::FinalIoctl), 0);
        }
    }

    #[test]
    fn reset_assertion_requires_actual_observation_and_is_bounded_for_every_core() {
        for core in CORES {
            let mut m = Model::new();
            m.reset[core.index()] = 0;
            m.assert_reads[core.index()] = usize::MAX;
            assert_eq!(run(&mut m, 1_000_000_000, 100), Err(Error::TimedOut));
            assert_eq!(m.waits(core, Delay::Assertion), 1);
            assert_eq!(m.waits(core, Delay::AssertPoll), 30);
            assert_eq!(m.writes(core, Write::InReset), 0);
        }
        let mut m = Model::new();
        m.assert_reads[0] = 1;
        m.slow_poll = true;
        assert_eq!(run(&mut m, 1_000_000_000, 100), Err(Error::TimedOut));
        assert_eq!(m.waits(Core::Cr4, Delay::AssertPoll), 1);
        assert_eq!(m.writes(Core::Cr4, Write::InReset), 0);
    }

    #[test]
    fn last_legal_assertion_and_release_are_observed_with_the_exact_source_delay_counts() {
        let mut m = Model::new();
        m.reset = [0; 4];
        m.assert_reads = [30; 4];
        m.release_after = 51;
        run(&mut m, 1_000_000_000, 100).unwrap();
        for core in CORES {
            assert_eq!(m.waits(core, Delay::AssertPoll), 30);
        }
        assert_eq!(m.writes(Core::Cr4, Write::ReleaseReset), 51);
        assert_eq!(m.waits(Core::Cr4, Delay::Release), 50);
        assert_eq!(m.events.len(), MAX_EVENTS);
    }

    #[test]
    fn failed_final_release_observation_never_permits_final_ioctl_or_d11_actions() {
        let mut m = Model::new();
        m.release_after = usize::MAX;
        assert_eq!(run(&mut m, 1_000_000_000, 100), Err(Error::TimedOut));
        assert_eq!(m.writes(Core::Cr4, Write::ReleaseReset), 51);
        assert_eq!(m.waits(Core::Cr4, Delay::Release), 50);
        assert_eq!(m.writes(Core::Cr4, Write::FinalIoctl), 0);
        assert!(!m.events.iter().any(|e| match e {
            Event::Read(c, _, _) | Event::Write(c, _, _) | Event::Wait(c, _) => *c != Core::Cr4,
        }));
    }

    #[test]
    fn ioctl_posted_write_readbacks_and_elapsed_observation_cost_are_enforced() {
        for write in [Write::PreReset, Write::InReset, Write::FinalIoctl] {
            let mut m = Model::new();
            m.bad_readback = Some(write);
            assert_eq!(run(&mut m, 1_000_000_000, 100), Err(Error::Busy));
            assert!(matches!(
                m.events.last(),
                Some(Event::Read(Core::Cr4, Word::Ioctl, _))
            ));
        }
        let mut m = Model::new();
        m.assert_reads[0] = 30;
        m.read_ns = 1;
        assert_eq!(run(&mut m, 1_000_000_000, 100), Err(Error::TimedOut));
        assert!(m.waits(Core::Cr4, Delay::AssertPoll) < ASSERT_POLL_WAITS);
        assert_eq!(m.writes(Core::Cr4, Write::InReset), 0);
    }

    #[test]
    fn unsupported_reset_words_and_all_ones_ioctl_are_never_used() {
        for core in CORES {
            for raw in [2, 3, 0x80000001, u32::MAX] {
                let mut m = Model::new();
                m.reset[core.index()] = raw;
                assert_eq!(run(&mut m, 1_000_000_000, 100), Err(Error::NotSupported));
                assert_eq!(m.writes(core, Write::PreReset), 0);
                assert_eq!(m.writes(core, Write::InReset), 0);
            }
        }
        let mut m = Model::new();
        m.ioctl[0] = u32::MAX;
        assert_eq!(run(&mut m, 1_000_000_000, 100), Err(Error::NotSupported));
        assert_eq!(m.events.len(), 1);
        for core in [Core::D11_0, Core::D11_1, Core::D11_2] {
            assert_eq!(Write::ReleaseReset.value(core, 0), None);
            assert_eq!(Write::FinalIoctl.value(core, 0), None);
        }
    }

    #[test]
    fn short_delays_deadlines_clock_regressions_and_final_drift_fail_closed() {
        let mut m = Model::new();
        m.short_wait = true;
        assert_eq!(run(&mut m, 1_000_000_000, 100), Err(Error::TimedOut));
        assert_eq!(m.writes(Core::Cr4, Write::InReset), 0);
        for (deadline, floor) in [
            (100, 100),
            (99, 100),
            (1_000_000_000, 101),
            (2_000_000_101, 100),
        ] {
            let mut m = Model::new();
            assert_eq!(run(&mut m, deadline, floor), Err(Error::TimedOut));
            assert!(m.events.is_empty());
        }
        let mut m = Model::new();
        assert_eq!(run(&mut m, 10_100, 100), Err(Error::TimedOut));
        assert_eq!(m.writes(Core::Cr4, Write::InReset), 0);
        let mut m = Model::new();
        m.final_drift = true;
        assert_eq!(run(&mut m, 1_000_000_000, 100), Err(Error::Busy));
    }

    #[test]
    fn every_executor_and_clock_failure_is_terminal_without_a_followup_action() {
        let mut good = Model::new();
        run(&mut good, 1_000_000_000, 100).unwrap();
        for fail in 0..good.events.len() {
            let mut m = Model::new();
            m.fail = Some(fail);
            assert_eq!(run(&mut m, 1_000_000_000, 100), Err(Error::AccessDenied));
            assert_eq!(m.events.len(), fail + 1);
        }
        for call in 0..good.clock_calls {
            let mut m = Model::new();
            m.clock_fail = Some(call);
            assert_eq!(run(&mut m, 1_000_000_000, 100), Err(Error::AccessDenied));
            assert_eq!(m.clock_calls, call + 1);
            let mut m = Model::new();
            m.clock_regress = Some(call);
            assert_eq!(run(&mut m, 1_000_000_000, 100), Err(Error::TimedOut));
            assert_eq!(m.clock_calls, call + 1);
        }
    }
}
