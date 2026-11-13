// SPDX-License-Identifier: GPL-2.0-only
//! Exclusive inherited list stop, without HCE, PHY, interrupt-clear or SMMU reset.
//! EDK2 stops task then transfer lists before resetting HCE. We use only that list-stop prefix and add
//! bounded acknowledgement/empty-doorbell checks; stock/Linux hba_stop itself resets HCE and is not used.
use crate::{Error, Result};

pub trait Controller {
    fn read(&self, offset: u32) -> Result<u32>;
    /// The native implementation accepts ONLY offset60/80,value0.
    fn stop_list(&mut self, offset: u32) -> Result<()>;
    fn now_us(&self) -> u64;
    fn pause(&mut self);
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub cap: u32,
    pub version: u32,
    pub hce: u32,
    pub hcs: u32,
    pub transfer_run: u32,
    pub transfer_doorbell: u32,
    pub task_run: u32,
    pub task_doorbell: u32,
    pub interrupts: u32,
}
impl Snapshot {
    fn read<C: Controller>(io: &C) -> Result<Self> {
        Ok(Self {
            cap: io.read(0)?,
            version: io.read(8)?,
            hce: io.read(0x34)?,
            hcs: io.read(0x30)?,
            transfer_run: io.read(0x60)?,
            transfer_doorbell: io.read(0x58)?,
            task_run: io.read(0x80)?,
            task_doorbell: io.read(0x78)?,
            interrupts: io.read(0x20)?,
        })
    }
    fn admitted(self) -> Result<()> {
        // First physical board's immutable CAP/VER; no unknown controller/MCQ/quirk is silently admitted.
        if self.cap != 0x1587031f || self.version != 0x210 {
            return Err(Error::Unsupported);
        }
        if self.hce != 1 || self.hcs != 0x10f || self.transfer_run > 1 || self.task_run > 1 {
            return Err(Error::Unsupported);
        }
        const UNSAFE_INTERRUPTS: u32 =
            (1 << 2) | (1 << 7) | (1 << 11) | (1 << 12) | (1 << 16) | (1 << 17) | (1 << 18);
        if self.interrupts & UNSAFE_INTERRUPTS != 0 {
            return Err(Error::Unsupported);
        }
        if self.transfer_doorbell != 0 || self.task_doorbell != 0 {
            return Err(Error::Busy);
        }
        Ok(())
    }
}
/// Independent observation check for the finite native probe. This returns no handoff/power receipt.
pub fn validate_stopped_snapshot(v: [u32; 9]) -> Result<()> {
    let snapshot = Snapshot {
        cap: v[0],
        version: v[1],
        hce: v[2],
        hcs: v[3],
        transfer_run: v[4],
        transfer_doorbell: v[5],
        task_run: v[6],
        task_doorbell: v[7],
        interrupts: v[8],
    };
    snapshot.admitted()?;
    if snapshot.transfer_run != 0 || snapshot.task_run != 0 {
        return Err(Error::HandoffChanged);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Prepared,
    Stopping,
    Stopped,
    Uncertain,
}
/// Cannot be fabricated from a client message, bootstrap flag or empty-doorbell observation.
pub struct Admitted {
    before: Snapshot,
}
/// One boot-epoch handoff result. Creation requires acknowledged stops plus a final empty snapshot.
/// Not a permanent quiescence proof after the device is delegated and restarted.
pub struct Stopped {
    before: Snapshot,
    after: Snapshot,
}
impl Stopped {
    pub fn before(&self) -> Snapshot {
        self.before
    }
    pub fn after(&self) -> Snapshot {
        self.after
    }
}
pub struct Stopper {
    state: State,
}
impl Stopper {
    pub fn new() -> Self {
        Self {
            state: State::Prepared,
        }
    }
    pub fn state(&self) -> State {
        self.state
    }
    /// Read-only admission before acquiring the shared conservative power/clock hold.
    pub fn admit<C: Controller>(&self, io: &C) -> Result<Admitted> {
        if self.state != State::Prepared {
            return Err(Error::Poisoned);
        }
        let before = Snapshot::read(io)?;
        before.admitted()?;
        Ok(Admitted { before })
    }
    /// # Safety
    /// Caller exclusively owns this host, has really acquired and retains its power/clock hold,
    /// and has not rebound its DMA stream or delegated MMIO since `admit`. No other writer may run.
    pub unsafe fn stop<C: Controller>(
        &mut self,
        io: &mut C,
        admitted: Admitted,
    ) -> Result<Stopped> {
        if self.state != State::Prepared {
            return Err(Error::Poisoned);
        }
        // Even a read failure after power ownership leaves this handoff attempt quarantined.
        self.state = State::Uncertain;
        let live = Snapshot::read(io)?;
        live.admitted()?;
        if live.cap != admitted.before.cap
            || live.version != admitted.before.version
            || live.hce != admitted.before.hce
            || live.hcs != admitted.before.hcs
            || live.transfer_run != admitted.before.transfer_run
            || live.task_run != admitted.before.task_run
        {
            return Err(Error::HandoffChanged);
        }
        self.state = State::Stopping;
        // Source order: task first, then transfer. An already stopped engine receives no write.
        let work = [(0x80, live.task_run), (0x60, live.transfer_run)];
        let result = (|| {
            for (offset, run) in work {
                if run == 0 {
                    continue;
                }
                if io.read(0x58)? != 0 || io.read(0x78)? != 0 {
                    return Err(Error::HandoffChanged);
                }
                io.stop_list(offset)?;
                let deadline = io.now_us().checked_add(100_000).ok_or(Error::Unsupported)?;
                loop {
                    let value = io.read(offset)?;
                    if io.read(0x58)? != 0 || io.read(0x78)? != 0 {
                        return Err(Error::HandoffChanged);
                    }
                    if value == 0 {
                        break;
                    }
                    if value != 1 {
                        return Err(Error::HandoffChanged);
                    }
                    if io.now_us() >= deadline {
                        return Err(Error::ControllerTimeout(offset));
                    }
                    io.pause();
                }
            }
            let after = Snapshot::read(io)?;
            after.admitted()?;
            if after.transfer_run != 0
                || after.task_run != 0
                || after.hce != live.hce
                || after.hcs != live.hcs
                || after.cap != live.cap
                || after.version != live.version
            {
                return Err(Error::HandoffChanged);
            }
            Ok(Stopped {
                before: admitted.before,
                after,
            })
        })();
        self.state = if result.is_ok() {
            State::Stopped
        } else {
            State::Uncertain
        };
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use std::{collections::BTreeMap, vec::Vec};
    struct Host {
        regs: BTreeMap<u32, u32>,
        writes: Vec<u32>,
        time: Cell<u64>,
        ack: bool,
        inject_doorbell: bool,
    }
    impl Host {
        fn new() -> Self {
            Self {
                regs: [
                    (0, 0x1587031f),
                    (8, 0x210),
                    (0x34, 1),
                    (0x30, 0x10f),
                    (0x60, 1),
                    (0x58, 0),
                    (0x80, 0),
                    (0x78, 0),
                    (0x20, 0x400),
                ]
                .into(),
                writes: Vec::new(),
                time: Cell::new(0),
                ack: true,
                inject_doorbell: false,
            }
        }
    }
    impl Controller for Host {
        fn read(&self, o: u32) -> Result<u32> {
            Ok(*self
                .regs
                .get(&o)
                .expect("no descriptor/error history reads"))
        }
        fn stop_list(&mut self, o: u32) -> Result<()> {
            assert!(o == 0x60 || o == 0x80);
            self.writes.push(o);
            if self.ack {
                self.regs.insert(o, 0);
            }
            if self.inject_doorbell {
                self.regs.insert(0x58, 1);
            }
            Ok(())
        }
        fn now_us(&self) -> u64 {
            self.time.get()
        }
        fn pause(&mut self) {
            self.time.set(self.time.get() + 1000);
        }
    }
    #[test]
    fn actual_empty_but_running_transfer_requires_real_stop_ack() {
        let mut h = Host::new();
        let mut s = Stopper::new();
        let a = s.admit(&h).unwrap();
        assert!(h.writes.is_empty());
        let p = unsafe { s.stop(&mut h, a) }.unwrap();
        assert_eq!(h.writes, [0x60]);
        assert_eq!(p.before().transfer_run, 1);
        assert_eq!(p.after().transfer_run, 0);
        assert_eq!(s.state(), State::Stopped);
    }
    #[test]
    fn task_then_transfer_and_no_writes_to_already_stopped_engines() {
        let mut h = Host::new();
        h.regs.insert(0x80, 1);
        let mut s = Stopper::new();
        let a = s.admit(&h).unwrap();
        unsafe { s.stop(&mut h, a) }.unwrap();
        assert_eq!(h.writes, [0x80, 0x60]);
        let mut h = Host::new();
        h.regs.insert(0x60, 0);
        let mut s = Stopper::new();
        let a = s.admit(&h).unwrap();
        unsafe { s.stop(&mut h, a) }.unwrap();
        assert!(h.writes.is_empty());
    }
    #[test]
    fn active_or_unknown_handoff_is_readonly_refusal() {
        for (offset, value) in [
            (0x58, 1),
            (0x78, 1),
            (0, 0),
            (8, 0x300),
            (0x34, 0),
            (0x60, 2),
            (0x20, 1 << 16),
        ] {
            let mut h = Host::new();
            h.regs.insert(offset, value);
            assert!(Stopper::new().admit(&h).is_err());
            assert!(h.writes.is_empty());
        }
    }
    #[test]
    fn timeout_or_race_is_uncertain_and_never_retries() {
        for race in [false, true] {
            let mut h = Host::new();
            h.ack = false;
            h.inject_doorbell = race;
            let mut s = Stopper::new();
            let a = s.admit(&h).unwrap();
            let r = unsafe { s.stop(&mut h, a) };
            assert!(matches!(
                r,
                Err(Error::ControllerTimeout(0x60)) | Err(Error::HandoffChanged)
            ));
            assert_eq!(s.state(), State::Uncertain);
            assert_eq!(h.writes, [0x60]);
            assert!(matches!(s.admit(&h), Err(Error::Poisoned)));
        }
    }
    #[test]
    fn changed_run_state_after_power_hold_never_gets_a_proof() {
        let mut h = Host::new();
        let mut s = Stopper::new();
        let a = s.admit(&h).unwrap();
        h.regs.insert(0x80, 1);
        assert!(matches!(
            unsafe { s.stop(&mut h, a) },
            Err(Error::HandoffChanged)
        ));
        assert!(h.writes.is_empty());
        assert_eq!(s.state(), State::Uncertain);
    }
    #[test]
    fn lease_probe_requires_exact_board_ready_status_and_stopped_empty_lists() {
        let after = [0x1587031f, 0x210, 1, 0x10f, 0, 0, 0, 0, 0x400];
        validate_stopped_snapshot(after).unwrap();
        for (at, value) in [
            (0, 0),
            (1, 0x300),
            (2, 0),
            (3, 0),
            (3, 0x11f),
            (3, 0x12f),
            (3, 0x50f),
            (4, 1),
            (5, 1),
            (6, 1),
            (7, 1),
            (8, 1 << 16),
        ] {
            let mut bad = after;
            bad[at] = value;
            assert!(
                validate_stopped_snapshot(bad).is_err(),
                "word{at}={value:#x}"
            );
        }
        let mut without_completion = after;
        without_completion[8] = 0;
        validate_stopped_snapshot(without_completion).unwrap();
    }
}
