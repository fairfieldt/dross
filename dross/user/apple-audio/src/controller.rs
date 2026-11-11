// SPDX-License-Identifier: GPL-2.0-only
//! Separate controller-only qualification. Never admits a codec transaction.
//! Linux6ba common_probe writes IMASK0 then pasemi_reset before child devices.
use crate::{Bus, i2c, pins};

pub const MAX_RUN_NS: u64 = 2_000_000_000;
pub const RESET_CONTROL: u32 =
    0x700 | 0x800 | crate::REF_CLOCK_HZ.div_ceil(16 * crate::BUS_CLOCK_HZ);
const STABLE_CONTROL: u32 = 0x9ff; // EN, UJM and CLK; MTR/MRR are reset requests.
const KNOWN_CONTROL: u32 = STABLE_CONTROL | 0x600;
const OBSERVED_STATUS: u32 = 0x10106;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Revision,
    Control,
    Status,
    TransferStatus,
    InterruptMask,
    FifoCounts,
    SlaveControl,
}
impl Field {
    pub const fn offset(self) -> u16 {
        match self {
            Self::Revision => i2c::REVISION,
            Self::Control => i2c::CONTROL,
            Self::Status => i2c::STATUS,
            Self::TransferStatus => i2c::XFSTA,
            Self::InterruptMask => i2c::IMASK,
            Self::FifoCounts => i2c::FIFO_COUNTS,
            Self::SlaveControl => i2c::SLAVE_ADDRESS_CONTROL,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    MaskInterrupts,
    ResetFifos,
}
impl Action {
    pub const fn offset(self) -> u16 {
        match self {
            Self::MaskInterrupts => i2c::IMASK,
            Self::ResetFifos => i2c::CONTROL,
        }
    }
    pub const fn value(self) -> u32 {
        match self {
            Self::MaskInterrupts => 0,
            Self::ResetFifos => RESET_CONTROL,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Io,
    Power,
    Pins,
    State,
    Readback,
    Clock,
    Deadline,
    Reused,
    Stale,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Fresh,
    Preflight,
    Masking(Bus),
    Resetting(Bus),
    Configured,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub kind: Kind,
    pub phase: Phase,
    pub possibly_mutated: bool,
    pub last_read: Option<(Bus, Field, u32)>,
    pub snapshots: [Option<i2c::Snapshot>; 2],
    pub last_observation: Option<Admission>,
    pub admissions: u32,
}

/// One sticky monotonic history covers owner IPC, pin/controller reads and stores.
pub struct Clock {
    last: Option<u64>,
    failed: Option<Kind>,
}
impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}
impl Clock {
    pub const fn new() -> Self {
        Self {
            last: None,
            failed: None,
        }
    }
    pub fn observe(&mut self, now: u64, deadline: u64) -> Result<u64, Kind> {
        if let Some(failed) = self.failed {
            return Err(failed);
        }
        let error = if self.last.is_some_and(|last| now < last) {
            Some(Kind::Clock)
        } else if now >= deadline {
            Some(Kind::Deadline)
        } else {
            None
        };
        if let Some(error) = error {
            self.failed = Some(error);
            return Err(error);
        }
        self.last = Some(now);
        Ok(now)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Power {
    pub raw: u32,
    pub uncertain: bool,
    pub measured_ns: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Admission {
    pub gpio: Power,
    pub i2c: Power,
    pub pins: pins::Snapshot,
}
impl Admission {
    pub fn validate(self, start: u64, end: u64) -> Result<(), Kind> {
        for state in [self.gpio, self.i2c] {
            if state.measured_ns < start || state.measured_ns > end {
                return Err(Kind::Stale);
            }
            if !pins::stable_gpio_state(state.raw, state.uncertain) {
                return Err(Kind::Power);
            }
        }
        for raw in &self.pins.raw[..4] {
            if (raw >> 5) & 3 != 1 || raw & (1 << 9) == 0 {
                return Err(Kind::Pins);
            }
        }
        let sdz = self.pins.raw[4];
        if (sdz >> 5) & 3 != 0 || (sdz >> 1) & 7 != 1 || sdz & 1 != 0 {
            return Err(Kind::Pins);
        }
        Ok(())
    }
}
/// Native supplies only the fixed mapped owner, private PMGR client and clock.
/// No raw offset/value, GPIO store, NCO/MCA clock or PMGR change, or codec
/// operation exists. The source-defined CTL word includes its local divider.
pub trait Hardware {
    fn now(&mut self) -> u64;
    fn observe(&mut self, bus: Bus, deadline: u64, clock: &mut Clock) -> Result<Admission, Kind>;
    fn read(&mut self, bus: Bus, field: Field) -> Result<u32, Kind>;
    fn write(
        &mut self,
        bus: Bus,
        action: Action,
        deadline: u64,
        clock: &mut Clock,
    ) -> Result<(), Kind>;
}
/// Final native store boundary. Only two typed, fixed register/value pairs.
pub trait StoreIo {
    fn now(&mut self) -> u64;
    fn prepare_store(&mut self) -> Result<(), Kind>;
    fn store(&mut self, action: Action) -> Result<(), Kind>;
}
pub fn execute_store(
    io: &mut impl StoreIo,
    action: Action,
    deadline: u64,
    clock: &mut Clock,
) -> Result<(), Kind> {
    let now = clock.observe(io.now(), deadline)?;
    if deadline == u64::MAX || deadline - now > MAX_RUN_NS {
        return Err(Kind::Deadline);
    }
    let fence = io.prepare_store();
    clock.observe(io.now(), deadline)?;
    fence?;
    clock.observe(io.now(), deadline)?;
    let result = io.store(action);
    clock.observe(io.now(), deadline)?;
    result
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Proof {
    pub before: [i2c::Snapshot; 2],
    pub after: [i2c::Snapshot; 2],
    pub pins: pins::Snapshot,
    pub started_ns: u64,
    pub finished_ns: u64,
    pub first_admission: Admission,
    pub last_admission: Admission,
    pub admissions: u32,
}
pub struct Engine<H> {
    hardware: H,
    phase: Phase,
    retained: bool,
    clock: Clock,
    pins: Option<pins::Snapshot>,
    first_admission: Option<Admission>,
    last_observation: Option<Admission>,
    admissions: u32,
    last_read: Option<(Bus, Field, u32)>,
    snapshots: [Option<i2c::Snapshot>; 2],
}
impl<H: Hardware> Engine<H> {
    pub const fn new(hardware: H) -> Self {
        Self {
            hardware,
            phase: Phase::Fresh,
            retained: false,
            clock: Clock::new(),
            pins: None,
            first_admission: None,
            last_observation: None,
            admissions: 0,
            last_read: None,
            snapshots: [None; 2],
        }
    }
    pub const fn phase(&self) -> Phase {
        self.phase
    }
    pub const fn possibly_mutated(&self) -> bool {
        self.retained
    }
    pub fn custody(&mut self) -> &mut H {
        &mut self.hardware
    }
    /// The native entry consumes its owner into this engine, then parks it.
    pub fn into_custody(self) -> H {
        self.hardware
    }
    fn time(&mut self, deadline: u64) -> Result<u64, Kind> {
        self.clock.observe(self.hardware.now(), deadline)
    }
    fn admit(&mut self, bus: Bus, deadline: u64) -> Result<(), Kind> {
        let start = self.time(deadline)?;
        let result = self.hardware.observe(bus, deadline, &mut self.clock);
        let end = self.time(deadline)?;
        let admission = result?;
        self.last_observation = Some(admission);
        admission.validate(start, end)?;
        if self.pins.is_some_and(|before| before != admission.pins) {
            return Err(Kind::Pins);
        }
        self.pins = Some(admission.pins);
        if self.first_admission.is_none() {
            self.first_admission = Some(admission);
        }
        self.admissions = self.admissions.checked_add(1).ok_or(Kind::State)?;
        Ok(())
    }
    fn read(&mut self, bus: Bus, field: Field, deadline: u64) -> Result<u32, Kind> {
        self.admit(bus, deadline)?;
        let result = self.hardware.read(bus, field);
        self.time(deadline)?;
        let value = result?;
        self.last_read = Some((bus, field, value));
        Ok(value)
    }
    fn snapshot(&mut self, bus: Bus, deadline: u64) -> Result<i2c::Snapshot, Kind> {
        let snapshot = i2c::Snapshot {
            revision: self.read(bus, Field::Revision, deadline)?,
            control: self.read(bus, Field::Control, deadline)?,
            status: self.read(bus, Field::Status, deadline)?,
            transfer_status: self.read(bus, Field::TransferStatus, deadline)?,
            interrupt_mask: self.read(bus, Field::InterruptMask, deadline)?,
            fifo_counts: self.read(bus, Field::FifoCounts, deadline)?,
            slave_address_control: self.read(bus, Field::SlaveControl, deadline)?,
        };
        self.snapshots[if bus == Bus::I2c1 { 0 } else { 1 }] = Some(snapshot);
        Ok(snapshot)
    }
    fn unchanged_fields(s: i2c::Snapshot) -> bool {
        s.revision == 6
            && s.status == OBSERVED_STATUS
            && s.transfer_status == 0
            && s.interrupt_mask == 0
            && s.fifo_counts == 0
            && s.slave_address_control == 0
    }
    fn before(s: i2c::Snapshot) -> bool {
        Self::unchanged_fields(s) && s.control == 0x904
    }
    fn control(value: u32) -> bool {
        value & STABLE_CONTROL == RESET_CONTROL & STABLE_CONTROL && value & !KNOWN_CONTROL == 0
    }
    fn after(s: i2c::Snapshot) -> bool {
        Self::unchanged_fields(s) && Self::control(s.control)
    }
    fn apply(&mut self, bus: Bus, action: Action, deadline: u64) -> Result<(), Kind> {
        let field = match action {
            Action::MaskInterrupts => Field::InterruptMask,
            Action::ResetFifos => Field::Control,
        };
        let original = self.read(bus, field, deadline)?;
        if original
            != match action {
                Action::MaskInterrupts => 0,
                Action::ResetFifos => 0x904,
            }
        {
            return Err(Kind::State);
        }
        self.admit(bus, deadline)?;
        self.time(deadline)?;
        self.retained = true;
        let result = self.hardware.write(bus, action, deadline, &mut self.clock);
        self.time(deadline)?;
        result?;
        let actual = self.read(bus, field, deadline)?;
        if match action {
            Action::MaskInterrupts => actual != 0,
            Action::ResetFifos => !Self::control(actual),
        } {
            return Err(Kind::Readback);
        }
        Ok(())
    }
    pub fn run(&mut self, deadline: u64) -> Result<Proof, Failure> {
        if self.phase != Phase::Fresh {
            return Err(self.failure(Kind::Reused));
        }
        self.phase = Phase::Preflight;
        self.run_inner(deadline).map_err(|kind| self.failure(kind))
    }
    fn failure(&self, kind: Kind) -> Failure {
        Failure {
            kind,
            phase: self.phase,
            possibly_mutated: self.retained,
            last_read: self.last_read,
            snapshots: self.snapshots,
            last_observation: self.last_observation,
            admissions: self.admissions,
        }
    }
    fn run_inner(&mut self, deadline: u64) -> Result<Proof, Kind> {
        let started_ns = self.time(deadline)?;
        if deadline == u64::MAX || deadline - started_ns > MAX_RUN_NS {
            return Err(Kind::Deadline);
        }
        let before = [
            self.snapshot(Bus::I2c1, deadline)?,
            self.snapshot(Bus::I2c3, deadline)?,
        ];
        if !before.into_iter().all(Self::before) {
            return Err(Kind::State);
        }
        for bus in [Bus::I2c1, Bus::I2c3] {
            if !Self::before(self.snapshot(bus, deadline)?) {
                return Err(Kind::State);
            }
            self.phase = Phase::Masking(bus);
            self.apply(bus, Action::MaskInterrupts, deadline)?;
            if !Self::before(self.snapshot(bus, deadline)?) {
                return Err(Kind::State);
            }
            self.phase = Phase::Resetting(bus);
            self.apply(bus, Action::ResetFifos, deadline)?;
            if !Self::after(self.snapshot(bus, deadline)?) {
                return Err(Kind::State);
            }
        }
        let after = [
            self.snapshot(Bus::I2c1, deadline)?,
            self.snapshot(Bus::I2c3, deadline)?,
        ];
        if !after.into_iter().all(Self::after) {
            return Err(Kind::State);
        }
        let finished_ns = self.time(deadline)?;
        self.phase = Phase::Configured;
        Ok(Proof {
            before,
            after,
            pins: self.pins.ok_or(Kind::Pins)?,
            started_ns,
            finished_ns,
            first_admission: self.first_admission.ok_or(Kind::Pins)?,
            last_admission: self.last_observation.ok_or(Kind::Pins)?,
            admissions: self.admissions,
        })
    }
}

#[cfg(test)]
#[path = "controller_tests.rs"]
mod tests;
