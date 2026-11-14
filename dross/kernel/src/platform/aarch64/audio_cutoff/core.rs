// SPDX-License-Identifier: GPL-2.0-or-later
//! Proposed private kernel state; no userspace ABI or hardware admission here.
//! Every method requires the same IRQ-masked kernel lock. It never returns a
//! detached high action: arm, high and postcheck execute within that lock.

pub const FEEDBACK_WINDOW_NS: u64 = 250_000_000;
pub const CAPTURE_MIN_NS: u64 = 85_333_333;
pub const CAPTURE_MAX_NS: u64 = 85_333_334;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unqualified,
    Bounds,
    Owner,
    Epoch,
    Closed,
    Clock,
    Expired,
    Replay,
    Feedback,
    Hardware,
    Timer,
    LateHigh,
    LateCutoff,
    Exhausted,
}
/// A failure of the owner's protocol (late, malformed, replayed or misdirected
/// feedback), not of the pin, clock or timer: the cut itself completed normally.
pub const fn protocol_only(error: Error) -> bool {
    matches!(error, Error::Expired | Error::Feedback | Error::Replay | Error::Epoch | Error::Owner)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Expired,
    OwnerLost,
    Revoke,
    Reset,
    Fault,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Cold,
    Prepared,
    MutedInit,
    Protected,
    Closed(Reason),
    Fault,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Epoch(u64);
impl Epoch {
    pub fn raw(self) -> u64 {
        self.0
    }
    pub fn from_untrusted_raw(raw: u64) -> Self {
        Self(raw)
    }
}

/// Kernel-profile evidence, never accepted from a syscall argument. There is
/// deliberately no default native profile or public safe constructor.
#[derive(Clone, Copy)]
pub struct QualifiedLimits {
    init_window_ns: u64,
    irq_ns: u64,
    critical_ns: u64,
    sdz_ns: u64,
    tick_round_ns: u64,
}
impl QualifiedLimits {
    /// QEMU/RAM integration fixtures only. This does not assert native evidence.
    /// No Native actuator or Apple bootstrap can call this factory.
    #[cfg(feature = "audio-cutoff-fixture")]
    pub(super) fn ram_fixture() -> Self {
        Self {
            init_window_ns: 200_000_000,
            irq_ns: 1_000_000,
            critical_ns: 1_000_000,
            sdz_ns: 1_000_000,
            tick_round_ns: 1000,
        }
    }

    /// # Safety
    /// The board-specific no-output initialization contract and every latency
    /// bound must have independent native evidence. CPU fixtures do not provide it.
    pub unsafe fn from_native_evidence(
        init_window_ns: u64,
        irq_ns: u64,
        critical_ns: u64,
        sdz_ns: u64,
        tick_round_ns: u64,
    ) -> Result<Self, Error> {
        let limits = Self {
            init_window_ns,
            irq_ns,
            critical_ns,
            sdz_ns,
            tick_round_ns,
        };
        if [init_window_ns, irq_ns, critical_ns, sdz_ns, tick_round_ns].contains(&0)
            || init_window_ns > FEEDBACK_WINDOW_NS
            || limits.reserve()? >= init_window_ns
            || limits.reserve()? >= FEEDBACK_WINDOW_NS
        {
            return Err(Error::Unqualified);
        }
        Ok(limits)
    }
    /// J413 speaker lease: an initial 250 ms window (amplifier init plus the
    /// first 85.33 ms feedback capture), then 250 ms after each renewed capture.
    /// The owner keeps the amplifiers muted until the model admits output. The
    /// measured native low-check fired
    /// 5.3-5.8 µs late (results/apple-m2/20261110-preflight/audio/low-checker-1,
    /// sio-refusal-native-1); 1 ms IRQ and critical budgets cover that with
    /// margin. 2 ms SDZ follows the pinned SN012776 probe's 1-2 ms settle.
    pub(super) fn j413_muted_init() -> Self {
        // SAFETY: Native89/103 measured the cut 4.2-4.7 µs after its deadline,
        // inside the 2.001 ms IRQ/critical/tick slack.
        unsafe { Self::from_native_evidence(250_000_000, 1_000_000, 1_000_000, 2_000_000, 1000) }
            .unwrap_or_else(|_| panic!("J413 muted-init limits"))
    }
    fn reserve(self) -> Result<u64, Error> {
        self.irq_ns
            .checked_add(self.critical_ns)
            .and_then(|n| n.checked_add(self.sdz_ns))
            .and_then(|n| n.checked_add(self.tick_round_ns))
            .ok_or(Error::Bounds)
    }
    fn low_slack(self) -> Result<u64, Error> {
        self.irq_ns
            .checked_add(self.critical_ns)
            .and_then(|n| n.checked_add(self.tick_round_ns))
            .ok_or(Error::Bounds)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Feedback {
    pub sequence: u64,
    pub command_serial: u64,
    pub started_ns: u64,
    pub completed_ns: u64,
    pub gains_observed_ns: u64,
    pub gain_mask: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub epoch: Epoch,
    pub deadline_ns: Option<u64>,
    pub observed_ns: u64,
    /// Latch observation only; never a codec mute, PCM or DMA proof.
    pub latch_high: bool,
}

/// Fixed private adapter. Implementations must not allocate, log, call IPC,
/// wait for a driver or touch codecs. GPIO/PMGR reads are uncached fixed words.
pub trait Actuator {
    fn now_ns(&mut self) -> u64;
    fn home_cpu(&self) -> bool;
    /// Require already retained force-active GPIO, mux0/output1/unlocked AP88.
    fn read_latch(&mut self) -> Result<bool, Error>;
    /// Fresh checked RMW of DATA bit0 only, then fence/power/mode/raw readback.
    fn set_latch(&mut self, high: bool) -> Result<(), Error>;
    /// Must preserve an earlier comparator; cannot cancel the old cutoff.
    fn arm_by(&mut self, absolute_ns: u64) -> Result<(), Error>;
}

pub struct Core {
    limits: QualifiedLimits,
    epoch: u64,
    owner: u64,
    phase: Phase,
    last_ns: u64,
    deadline: Option<u64>,
    init_high_ns: u64,
    sequence: u64,
    command_serial: u64,
    capture_end: Option<u64>,
    fault: Option<Error>,
    last_cut: Option<Cut>,
}
/// Kernel receipt of the latest low action: the deadline it served (if any),
/// monotonic time before the store and after its checked readback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cut {
    pub reason: Reason,
    pub deadline_ns: Option<u64>,
    pub started_ns: u64,
    pub observed_ns: u64,
}
impl Core {
    pub const fn new(limits: QualifiedLimits) -> Self {
        Self {
            limits,
            epoch: 0,
            owner: 0,
            phase: Phase::Cold,
            last_ns: 0,
            deadline: None,
            init_high_ns: 0,
            sequence: 0,
            command_serial: 0,
            capture_end: None,
            fault: None,
            last_cut: None,
        }
    }
    pub fn last_cut(&self) -> Option<Cut> {
        self.last_cut
    }
    pub fn init_high_ns(&self) -> u64 {
        self.init_high_ns
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn deadline(&self) -> Option<u64> {
        self.deadline
    }
    pub fn fault(&self) -> Option<Error> {
        self.fault
    }
    fn armed(&self) -> bool {
        matches!(self.phase, Phase::MutedInit | Phase::Protected)
    }
    fn receipt(&self, observed_ns: u64, high: bool) -> Receipt {
        Receipt {
            epoch: Epoch(self.epoch),
            deadline_ns: self.deadline,
            observed_ns,
            latch_high: high,
        }
    }
    fn time(&mut self, io: &mut impl Actuator) -> Result<u64, Error> {
        let now = io.now_ns();
        if now < self.last_ns {
            return Err(Error::Clock);
        }
        self.last_ns = now;
        Ok(now)
    }
    fn cut(&mut self, reason: Reason, io: &mut impl Actuator) -> Result<Receipt, Error> {
        let deadline = self.deadline;
        // Linearization point: close before any physical low attempt. The same
        // lock protects all later high/renew requests and every IRQ callback.
        self.phase = Phase::Closed(reason);
        self.deadline = None;
        let before = io.now_ns();
        let operation = io.set_latch(false);
        let observed = io.now_ns();
        self.last_cut = Some(Cut {
            reason,
            deadline_ns: deadline,
            started_ns: before,
            observed_ns: observed,
        });
        let error = if before < self.last_ns || observed < before {
            Some(Error::Clock)
        } else if operation.is_err() {
            Some(Error::Hardware)
        } else if deadline.is_some_and(|d| {
            self.limits
                .low_slack()
                .ok()
                .and_then(|s| d.checked_add(s))
                .is_none_or(|last| observed > last)
        }) {
            Some(Error::LateCutoff)
        } else {
            None
        };
        self.last_ns = self.last_ns.max(observed);
        if let Some(error) = error {
            self.phase = Phase::Fault;
            self.fault = Some(error);
            return Err(error);
        }
        Ok(self.receipt(observed, false))
    }
    fn fail<T>(&mut self, error: Error, io: &mut impl Actuator) -> Result<T, Error> {
        let _ = self.cut(Reason::Fault, io);
        // Keep the first fault, except that a pin, clock or timer fault replaces a
        // protocol one: whether a later owner may re-arm depends on the worst.
        if self.fault.is_none_or(|f| protocol_only(f) && !protocol_only(error)) {
            self.fault = Some(error);
        }
        Err(error)
    }
    fn enter(&mut self, io: &mut impl Actuator) -> Result<u64, Error> {
        let now = match self.time(io) {
            Ok(now) => now,
            Err(error) => return self.fail(error, io),
        };
        if self.armed() && self.deadline.is_some_and(|d| now >= d) {
            self.cut(Reason::Expired, io)?;
            return Err(Error::Expired);
        }
        Ok(now)
    }
    fn check(&self, owner: u64, epoch: Epoch) -> Result<(), Error> {
        if self.owner != owner || owner == 0 {
            return Err(Error::Owner);
        }
        if self.epoch != epoch.0 {
            return Err(Error::Epoch);
        }
        if matches!(self.phase, Phase::Cold | Phase::Closed(_) | Phase::Fault) {
            return Err(Error::Closed);
        }
        Ok(())
    }
    /// Supervisor/kernel-only reinitialization after a separately admitted reset
    /// and no-output contract. This is NOT exported by the initial native ABI;
    /// initial native recovery is a whole system reset. Tests use this entry to
    /// qualify incarnation races. It performs no high transition.
    pub fn prepare_epoch(&mut self, owner: u64, io: &mut impl Actuator) -> Result<Epoch, Error> {
        if owner == 0 || !io.home_cpu() {
            return Err(Error::Owner);
        }
        let next = match self.epoch.checked_add(1) {
            Some(n) => n,
            None => return self.fail(Error::Exhausted, io),
        };
        // A new qualified reset may follow a historical late cutoff. It must
        // establish a fresh actual low; it does not erase that historical fault.
        self.phase = Phase::Closed(Reason::Reset);
        self.deadline = None;
        let before = io.now_ns();
        let low = io.set_latch(false);
        let after = io.now_ns();
        if low.is_err() {
            self.phase = Phase::Fault;
            self.fault = Some(Error::Hardware);
            return Err(Error::Hardware);
        }
        if before < self.last_ns || after < before {
            self.phase = Phase::Fault;
            self.fault = Some(Error::Clock);
            return Err(Error::Clock);
        }
        self.last_ns = after;
        self.epoch = next;
        self.owner = owner;
        self.phase = Phase::Prepared;
        self.sequence = 0;
        self.command_serial = 0;
        self.capture_end = None;
        self.init_high_ns = 0;
        Ok(Epoch(next))
    }
    pub fn begin_muted_init(
        &mut self,
        owner: u64,
        epoch: Epoch,
        io: &mut impl Actuator,
    ) -> Result<Receipt, Error> {
        let now = self.enter(io)?;
        self.check(owner, epoch)?;
        if !io.home_cpu() || self.phase != Phase::Prepared {
            return Err(Error::Closed);
        }
        match io.read_latch() {
            Ok(false) => (),
            _ => return self.fail(Error::Hardware, io),
        }
        let deadline = match now
            .checked_add(self.limits.init_window_ns)
            .and_then(|t| t.checked_sub(self.limits.reserve().ok()?))
        {
            Some(d) if d > now => d,
            _ => return self.fail(Error::Bounds, io),
        };
        self.phase = Phase::MutedInit;
        self.deadline = Some(deadline);
        if io.arm_by(deadline).is_err() {
            return self.fail(Error::Timer, io);
        }
        let before = self.enter(io)?;
        if before
            .checked_add(self.limits.critical_ns)
            .is_none_or(|tail| tail >= deadline)
        {
            return self.fail(Error::Expired, io);
        }
        if io.set_latch(true).is_err() {
            return self.fail(Error::Hardware, io);
        }
        let after = match self.time(io) {
            Ok(t) => t,
            Err(e) => return self.fail(e, io),
        };
        if after >= deadline {
            return self.fail(Error::LateHigh, io);
        }
        self.init_high_ns = after;
        Ok(self.receipt(after, true))
    }
    pub fn renew(
        &mut self,
        owner: u64,
        epoch: Epoch,
        feedback: Feedback,
        io: &mut impl Actuator,
    ) -> Result<Receipt, Error> {
        let now = self.enter(io)?;
        self.check(owner, epoch)?;
        if !io.home_cpu() || !self.armed() {
            return Err(Error::Closed);
        }
        let next = match self.sequence.checked_add(1) {
            Some(n) => n,
            None => return self.fail(Error::Exhausted, io),
        };
        if feedback.sequence != next || feedback.command_serial <= self.command_serial {
            return self.fail(Error::Replay, io);
        }
        let duration = feedback.completed_ns.checked_sub(feedback.started_ns);
        if feedback.gain_mask != 15
            || !duration.is_some_and(|d| (CAPTURE_MIN_NS..=CAPTURE_MAX_NS).contains(&d))
            || feedback.started_ns < self.init_high_ns
            || self
                .capture_end
                .is_some_and(|end| end != feedback.started_ns)
            || feedback.completed_ns > feedback.gains_observed_ns
            || feedback.gains_observed_ns > now
        {
            return self.fail(Error::Feedback, io);
        }
        let deadline = match feedback
            .completed_ns
            .checked_add(FEEDBACK_WINDOW_NS)
            .and_then(|t| t.checked_sub(self.limits.reserve().ok()?))
        {
            Some(d) if d > now && self.deadline.is_some_and(|old| d > old) => d,
            _ => return self.fail(Error::Expired, io),
        };
        if io.read_latch() != Ok(true) {
            return self.fail(Error::Hardware, io);
        }
        // Old deadline stays in state and comparator until every check finishes.
        if io.arm_by(deadline).is_err() {
            return self.fail(Error::Timer, io);
        }
        let after = self.enter(io)?;
        if self.deadline.is_none_or(|old| {
            after
                .checked_add(self.limits.critical_ns)
                .is_none_or(|tail| tail >= old)
        }) {
            return self.fail(Error::Expired, io);
        }
        self.sequence = feedback.sequence;
        self.command_serial = feedback.command_serial;
        self.capture_end = Some(feedback.completed_ns);
        self.deadline = Some(deadline);
        self.phase = Phase::Protected;
        Ok(self.receipt(self.last_ns, true))
    }
    pub fn revoke(
        &mut self,
        owner: u64,
        epoch: Epoch,
        io: &mut impl Actuator,
    ) -> Result<Receipt, Error> {
        if !io.home_cpu() {
            return Err(Error::Owner);
        }
        self.enter(io)?;
        self.check(owner, epoch)?;
        self.cut(Reason::Revoke, io)
    }
    /// Kernel death/last-control-loss hook: not an owner-thread callback. A stale
    /// owner's loss cannot affect a later owner's current incarnation.
    pub fn owner_lost(
        &mut self,
        owner: u64,
        epoch: Epoch,
        io: &mut impl Actuator,
    ) -> Result<bool, Error> {
        if owner == 0
            || owner != self.owner
            || epoch.0 != self.epoch
            || !matches!(
                self.phase,
                Phase::Prepared | Phase::MutedInit | Phase::Protected
            )
        {
            return Ok(false);
        }
        self.cut(Reason::OwnerLost, io)?;
        Ok(true)
    }
    /// Reserved kernel IRQ path, before ordinary Timer expiry batches. An old
    /// comparator interrupt observes current state and cannot close a renewed
    /// future deadline. Re-arm after any earlier comparator fired/disarmed.
    pub fn timer_irq(&mut self, io: &mut impl Actuator) -> Result<(), Error> {
        if !io.home_cpu() {
            return Ok(());
        }
        match self.enter(io) {
            Err(Error::Expired) => return Ok(()),
            Err(e) => return Err(e),
            Ok(_) => (),
        }
        if self.armed() {
            if io.arm_by(self.deadline.ok_or(Error::Timer)?).is_err() {
                return self.fail(Error::Timer, io);
            }
            self.enter(io)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
