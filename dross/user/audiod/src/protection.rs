// SPDX-License-Identifier: MIT
//! Driver-owned speaker protection interlock; this module performs no hardware I/O.
//!
//! Only the trusted audio owner may supply capture metadata and driver observations.
//! None of these Rust values is a public service message or an application grant.
//! An acknowledgment means actual readback, not a queued write. In particular, the
//! timer adapter must enforce its absolute deadline independently of the model
//! daemon, and may arm a later deadline only after all four gains were read back.
//! There is no Apple adapter yet: tests of this policy are not physical safety proof.
//!
//! The 250 ms independent deadline follows Asahi Linux macaudio.c at revision
//! 6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434, SPEAKER_LOCK_TIMEOUT and
//! macaudio_vlimit_timeout_work. Unlike a daemon ping, renewal here is anchored to
//! a new owner-completed capture. J413's eight channels / 4096 frames / S16 follow
//! speakersafetyd a87e6da5627150edd3ac45c622739c5998ebc3a1; 48 kHz is our initial
//! native contract, not an upstream invariant. See README and primary audio evidence.

pub const WATCHDOG_NS: u64 = 250_000_000;
pub const RATE_HZ: u32 = 48_000;
pub const CHANNELS: u16 = 8;
pub const FRAMES: u32 = 4096;
pub const SAMPLE_BITS: u16 = 16;
pub const SAMPLES: usize = CHANNELS as usize * FRAMES as usize;
pub const SPEAKERS: usize = 4;
pub const INTERVAL_NS_FLOOR: u64 = FRAMES as u64 * 1_000_000_000 / RATE_HZ as u64;
pub const INTERVAL_NS_CEIL: u64 = (FRAMES as u64 * 1_000_000_000).div_ceil(RATE_HZ as u64);

/// The sole admitted profile. Unknown wire values must be rejected before a stamp
/// is constructed; no wire decoder or authority discovery is provided here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    J41348kS16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Epoch,
    Provenance,
    Shape,
    Rate,
    Interval,
    Future,
    Replay,
    MissingFeedback,
    Busy,
    GainBounds,
    Incomplete,
    ModelFailed,
    DriverFailed,
    WrongCommand,
    Readback,
    Timer,
    Expired,
    ClockReversed,
    Suspended,
    Disconnected,
    Blocked,
    Exhausted,
}

/// Metadata established by the trusted owner from actual codec controls. The
/// minimum is a representable attenuation, not a desired software clamp. Values
/// below it must cause mute, never an upward clamp to weaker protection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerConfig {
    amp_gain_mb: [i32; SPEAKERS],
    minimum_mb: [i32; SPEAKERS],
}
impl OwnerConfig {
    pub fn j413_48k(
        amp_gain_mb: [i32; SPEAKERS],
        minimum_mb: [i32; SPEAKERS],
    ) -> Result<Self, Error> {
        if minimum_mb.iter().any(|&gain| gain > 0) {
            return Err(Error::GainBounds);
        }
        Ok(Self {
            amp_gain_mb,
            minimum_mb,
        })
    }
    pub const fn amp_gain_mb(self) -> [i32; SPEAKERS] {
        self.amp_gain_mb
    }
    pub const fn minimum_mb(self) -> [i32; SPEAKERS] {
        self.minimum_mb
    }
}

/// Original owner completion metadata. Times are complete sample-interval
/// boundaries mapped to monotonic nanoseconds from one owner-validated sample
/// clock epoch. They are not IRQ, DMA-copy or model-processing timestamps.
/// Successive blocks cover that clock continuously, including no hidden idle
/// or powered gap. A backend without a proven clock mapping stays unavailable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedbackStamp {
    pub profile: Profile,
    pub epoch: u64,
    pub sequence: u64,
    pub capture_started_ns: u64,
    pub capture_completed_ns: u64,
    pub rate_hz: u32,
    pub channels: u16,
    pub frames: u32,
    pub sample_bits: u16,
    pub amp_gain_mb: [i32; SPEAKERS],
}

/// The model echoes the full original stamp. This type does not itself grant
/// output: the guard still checks the actual owner bounds and driver proofs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelDecision {
    pub stamp: FeedbackStamp,
    pub attenuation_mb: [i32; SPEAKERS],
}
impl ModelDecision {
    pub fn from_slice(stamp: FeedbackStamp, gains: &[i32]) -> Result<Self, Error> {
        let attenuation_mb: [i32; SPEAKERS] = gains.try_into().map_err(|_| Error::Incomplete)?;
        if attenuation_mb.iter().any(|&gain| gain > 0) {
            return Err(Error::GainBounds);
        }
        Ok(Self {
            stamp,
            attenuation_mb,
        })
    }
}

/// Opaque nonwrapping command identity; only this guard issues one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandId {
    epoch: u64,
    generation: u64,
    serial: u64,
}
impl CommandId {
    pub const fn epoch(self) -> u64 {
        self.epoch
    }
    pub const fn generation(self) -> u64 {
        self.generation
    }
    pub const fn serial(self) -> u64 {
        self.serial
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Mute {
        id: CommandId,
        issued_ns: u64,
    },
    /// Keep the previous independent deadline in force until actual completion.
    /// Confirm all four gains before arming this later deadline. Any partial or
    /// uncertain operation must be reported as failure and followed by mute.
    ApplyAndArm {
        id: CommandId,
        issued_ns: u64,
        decision: ModelDecision,
        deadline_ns: u64,
    },
}
impl Command {
    pub const fn id(self) -> CommandId {
        match self {
            Self::Mute { id, .. } | Self::ApplyAndArm { id, .. } => id,
        }
    }
}

/// All four actual mute readbacks, from the trusted driver. A successful command
/// enqueue is not this observation. Bit0..3 name the four fixed profile speakers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MuteReadback {
    pub command: CommandId,
    pub observed_ns: u64,
    pub muted_mask: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttenuationReadback {
    pub command: CommandId,
    pub observed_ns: u64,
    pub attenuation_mb: [i32; SPEAKERS],
}
impl AttenuationReadback {
    pub fn from_slice(command: CommandId, observed_ns: u64, gains: &[i32]) -> Result<Self, Error> {
        Ok(Self {
            command,
            observed_ns,
            attenuation_mb: gains.try_into().map_err(|_| Error::Incomplete)?,
        })
    }
}
/// Actual acknowledgment of an independently enforced absolute timer. No
/// implementation in this module can create a real hardware timer guarantee.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerArmAck {
    pub command: CommandId,
    pub observed_ns: u64,
    pub deadline_ns: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub output_eligible: bool,
    /// Only matching actual mute readback establishes quiescence. This says
    /// nothing about DMA drain or whether device backing may be reclaimed.
    pub mute_confirmed: bool,
    pub deadline_ns: Option<u64>,
    pub pending: Option<Command>,
    pub blocked_reason: Option<Error>,
}
#[derive(Clone, Copy)]
struct Applied {
    deadline_ns: u64,
}

/// One trusted driver epoch. It owns no device handles, mappings or DMA backing;
/// dropping it performs no stop, mute, drain, acknowledgment or resource release.
pub struct Guard {
    epoch: u64,
    generation: u64,
    serial: u64,
    config: OwnerConfig,
    authorized: bool,
    last_now: u64,
    last_sequence: u64,
    last_capture_end: u64,
    capture: Option<FeedbackStamp>,
    decision: Option<ModelDecision>,
    applied: Option<Applied>,
    pending: Option<Command>,
    mute_confirmed: bool,
    blocked_reason: Option<Error>,
    exhausted: bool,
}
impl Guard {
    pub fn new(now: u64, epoch: u64, config: OwnerConfig) -> Result<Self, Error> {
        if epoch == 0 {
            return Err(Error::Epoch);
        }
        let mut guard = Self {
            epoch,
            generation: 1,
            serial: 0,
            config,
            authorized: true,
            last_now: now,
            last_sequence: 0,
            last_capture_end: 0,
            capture: None,
            decision: None,
            applied: None,
            pending: None,
            mute_confirmed: false,
            blocked_reason: None,
            exhausted: false,
        };
        guard.request_mute()?;
        Ok(guard)
    }
    fn id(&mut self) -> Result<CommandId, Error> {
        let Some(serial) = self.serial.checked_add(1) else {
            self.exhausted = true;
            self.authorized = false;
            self.applied = None;
            self.pending = None;
            self.mute_confirmed = false;
            self.blocked_reason = Some(Error::Exhausted);
            return Err(Error::Exhausted);
        };
        self.serial = serial;
        Ok(CommandId {
            epoch: self.epoch,
            generation: self.generation,
            serial,
        })
    }
    fn request_mute(&mut self) -> Result<(), Error> {
        self.mute_confirmed = false;
        if matches!(self.pending, Some(Command::Mute { id, .. }) if id.epoch == self.epoch && id.generation == self.generation)
        {
            return Ok(());
        }
        self.pending = Some(Command::Mute {
            id: self.id()?,
            issued_ns: self.last_now,
        });
        Ok(())
    }
    fn fault(&mut self, error: Error) -> Error {
        let error = if self.exhausted {
            Error::Exhausted
        } else {
            error
        };
        self.authorized = false;
        self.capture = None;
        self.decision = None;
        self.applied = None;
        self.blocked_reason = Some(error);
        let mute = self.request_mute();
        if error == Error::Exhausted || mute.is_err() {
            self.exhausted = true;
            self.blocked_reason = Some(Error::Exhausted);
            Error::Exhausted
        } else {
            error
        }
    }
    fn entry(&mut self, now: u64) -> Result<(), Error> {
        if self.exhausted {
            return Err(Error::Exhausted);
        }
        if now < self.last_now {
            return Err(self.fault(Error::ClockReversed));
        }
        self.last_now = now;
        let capture_expired = self.capture.is_some_and(|s| {
            s.capture_completed_ns
                .checked_add(WATCHDOG_NS)
                .is_none_or(|end| now >= end)
        });
        if self.applied.is_some_and(|old| now >= old.deadline_ns) || capture_expired {
            return Err(self.fault(Error::Expired));
        }
        Ok(())
    }
    fn reject<T>(&mut self, error: Error) -> Result<T, Error> {
        Err(self.fault(error))
    }
    fn observation(&self, at: u64, issued: u64) -> bool {
        issued <= at && at <= self.last_now
    }
    fn issue_apply_if_ready(&mut self) -> Result<(), Error> {
        if !self.authorized {
            return Err(Error::Blocked);
        }
        let Some(decision) = self.decision else {
            return Ok(());
        };
        if self.pending.is_some() {
            return Ok(());
        }
        if self.applied.is_none() && !self.mute_confirmed {
            return Err(Error::Blocked);
        }
        // Reserve the final serial for a terminal mute request. No Apply can
        // consume it and leave an eligible lease with no fresh mute identity.
        if self.serial >= u64::MAX - 1 {
            return self.reject(Error::Exhausted);
        }
        let deadline_ns = decision
            .stamp
            .capture_completed_ns
            .checked_add(WATCHDOG_NS)
            .ok_or_else(|| self.fault(Error::Interval))?;
        let id = self.id()?;
        self.pending = Some(Command::ApplyAndArm {
            id,
            issued_ns: self.last_now,
            decision,
            deadline_ns,
        });
        // The apply may change hardware state: only a subsequent actual mute
        // readback can establish quiescence again.
        self.mute_confirmed = false;
        Ok(())
    }

    /// The owner alone calls this after actual complete capture, using the
    /// completion's sample count. Accepting a capture never renews a lease.
    pub fn complete_feedback(
        &mut self,
        now: u64,
        stamp: FeedbackStamp,
        completed_samples: usize,
    ) -> Result<(), Error> {
        self.entry(now)?;
        if !self.authorized {
            return Err(Error::Blocked);
        }
        if self.capture.is_some() || matches!(self.pending, Some(Command::ApplyAndArm { .. })) {
            return self.reject(Error::Busy);
        }
        if stamp.epoch != self.epoch {
            return self.reject(Error::Epoch);
        }
        if stamp.amp_gain_mb != self.config.amp_gain_mb {
            return self.reject(Error::Provenance);
        }
        if stamp.rate_hz != RATE_HZ {
            return self.reject(Error::Rate);
        }
        if stamp.channels != CHANNELS
            || stamp.frames != FRAMES
            || stamp.sample_bits != SAMPLE_BITS
            || completed_samples != SAMPLES
        {
            return self.reject(Error::Shape);
        }
        let Some(expected) = self.last_sequence.checked_add(1) else {
            return self.reject(Error::Exhausted);
        };
        if stamp.sequence != expected {
            return self.reject(if stamp.sequence <= self.last_sequence {
                Error::Replay
            } else {
                Error::MissingFeedback
            });
        }
        let Some(duration) = stamp
            .capture_completed_ns
            .checked_sub(stamp.capture_started_ns)
        else {
            return self.reject(Error::Interval);
        };
        if !(INTERVAL_NS_FLOOR..=INTERVAL_NS_CEIL).contains(&duration)
            || (self.last_sequence != 0 && stamp.capture_started_ns != self.last_capture_end)
            || stamp
                .capture_completed_ns
                .checked_add(WATCHDOG_NS)
                .is_none()
        {
            return self.reject(Error::Interval);
        }
        if stamp.capture_completed_ns > now {
            return self.reject(Error::Future);
        }
        // The whole input batch must be fresh when admitted, not just its end.
        if now - stamp.capture_started_ns >= WATCHDOG_NS {
            return self.reject(Error::Expired);
        }
        self.last_sequence = stamp.sequence;
        self.last_capture_end = stamp.capture_completed_ns;
        self.capture = Some(stamp);
        self.decision = None;
        Ok(())
    }

    /// Feed model failures through this same boundary. The fixed-array DTO
    /// excludes partial output; from_slice failures still revoke the lease.
    pub fn model_decision(
        &mut self,
        now: u64,
        result: Result<ModelDecision, Error>,
    ) -> Result<(), Error> {
        self.entry(now)?;
        if !self.authorized {
            return Err(Error::Blocked);
        }
        let decision = match result {
            Ok(value) => value,
            Err(error) => return self.reject(error),
        };
        if self.capture != Some(decision.stamp) || self.decision.is_some() {
            return self.reject(Error::Provenance);
        }
        if decision
            .attenuation_mb
            .iter()
            .zip(self.config.minimum_mb)
            .any(|(&gain, minimum)| gain > 0 || gain < minimum)
        {
            return self.reject(Error::GainBounds);
        }
        self.decision = Some(decision);
        self.issue_apply_if_ready()
    }

    pub fn acknowledge_mute(
        &mut self,
        now: u64,
        result: Result<MuteReadback, Error>,
    ) -> Result<(), Error> {
        // Expiry must revoke eligibility even on this entry, but must not prevent
        // matching actual mute proof from establishing quiescence afterward.
        if self.exhausted && now < self.last_now {
            return Err(Error::ClockReversed);
        }
        let time = self.entry(now);
        if matches!(time, Err(Error::ClockReversed)) {
            return time;
        }
        if matches!(time, Err(Error::Exhausted))
            && !matches!(self.pending, Some(Command::Mute { .. }))
        {
            return time;
        }
        let value = match result {
            Ok(value) => value,
            Err(error) => return self.reject(error),
        };
        let Some(Command::Mute { id, issued_ns }) = self.pending else {
            return self.reject(Error::WrongCommand);
        };
        if value.command != id {
            return self.reject(Error::WrongCommand);
        }
        // Normal entry advances time. Permanent exhaustion deliberately does
        // not; only a complete matching terminal mute observation may advance
        // its observation bound, without issuing commands or reauthorizing.
        let observed_until = if self.exhausted { now } else { self.last_now };
        if value.muted_mask != 0x0f
            || value.observed_ns < issued_ns
            || value.observed_ns > observed_until
        {
            return self.reject(Error::Readback);
        }
        if self.exhausted {
            self.last_now = now;
        }
        self.applied = None;
        self.pending = None;
        self.mute_confirmed = true;
        if self.authorized {
            self.issue_apply_if_ready()?;
        }
        Ok(())
    }

    pub fn acknowledge_apply(
        &mut self,
        now: u64,
        gains: Result<AttenuationReadback, Error>,
        timer: Result<TimerArmAck, Error>,
    ) -> Result<(), Error> {
        self.entry(now)?;
        if !self.authorized {
            return Err(Error::Blocked);
        }
        let gains = match gains {
            Ok(value) => value,
            Err(error) => return self.reject(error),
        };
        let timer = match timer {
            Ok(value) => value,
            Err(error) => return self.reject(error),
        };
        let Some(Command::ApplyAndArm {
            id,
            issued_ns,
            decision,
            deadline_ns,
        }) = self.pending
        else {
            return self.reject(Error::WrongCommand);
        };
        if gains.command != id || timer.command != id {
            return self.reject(Error::WrongCommand);
        }
        // A real codec may round down to a stronger representable attenuation.
        // Never admit weaker protection or a value below its actual range.
        let protective = gains
            .attenuation_mb
            .iter()
            .zip(decision.attenuation_mb)
            .zip(self.config.minimum_mb)
            .all(|((&actual, required), minimum)| {
                minimum <= actual && actual <= required && actual <= 0
            });
        if !protective || !self.observation(gains.observed_ns, issued_ns) {
            return self.reject(Error::Readback);
        }
        if timer.deadline_ns != deadline_ns
            || !self.observation(timer.observed_ns, issued_ns)
            || timer.observed_ns < gains.observed_ns
            || now >= deadline_ns
        {
            return self.reject(Error::Timer);
        }
        self.applied = Some(Applied { deadline_ns });
        self.capture = None;
        self.decision = None;
        self.pending = None;
        self.blocked_reason = None;
        Ok(())
    }

    /// Independent driver timer callback. It must run without model-daemon
    /// progress. Every data/control method also performs this expiry check.
    pub fn watchdog(&mut self, now: u64) -> Result<(), Error> {
        self.entry(now)
    }
    pub fn driver_failed(&mut self, now: u64) {
        let _ = self.entry(now);
        self.fault(Error::DriverFailed);
    }
    fn invalidate_generation(&mut self, now: u64, error: Error) -> Result<(), Error> {
        let _ = self.entry(now);
        let Some(generation) = self.generation.checked_add(1) else {
            return self.reject(Error::Exhausted);
        };
        self.generation = generation;
        self.pending = None;
        self.fault(error);
        if self.exhausted {
            Err(Error::Exhausted)
        } else {
            Ok(())
        }
    }
    pub fn suspend(&mut self, now: u64) -> Result<(), Error> {
        self.invalidate_generation(now, Error::Suspended)
    }
    pub fn disconnect(&mut self, now: u64) -> Result<(), Error> {
        self.invalidate_generation(now, Error::Disconnected)
    }

    /// Trusted owner reauthorization, never a daemon heartbeat or public app
    /// operation. Even a clean resume needs a fresh epoch and actual mute proof.
    pub fn begin_epoch(&mut self, now: u64, epoch: u64, config: OwnerConfig) -> Result<(), Error> {
        let time = self.entry(now);
        if matches!(time, Err(Error::ClockReversed | Error::Exhausted)) {
            return time;
        }
        if epoch <= self.epoch {
            return self.reject(Error::Epoch);
        }
        let Some(generation) = self.generation.checked_add(1) else {
            return self.reject(Error::Exhausted);
        };
        self.epoch = epoch;
        self.generation = generation;
        self.config = config;
        self.authorized = true;
        self.last_sequence = 0;
        self.last_capture_end = 0;
        self.capture = None;
        self.decision = None;
        self.applied = None;
        self.pending = None;
        self.blocked_reason = None;
        self.request_mute()
    }
    /// All output/control entry points must consult this checked view. A pending
    /// healthy update can retain only the previous proven absolute deadline.
    pub fn status(&mut self, now: u64) -> Status {
        let _ = self.entry(now);
        Status {
            output_eligible: self.authorized && self.applied.is_some(),
            mute_confirmed: self.mute_confirmed,
            deadline_ns: self.applied.map(|value| value.deadline_ns),
            pending: self.pending,
            blocked_reason: self.blocked_reason,
        }
    }
}

#[cfg(test)]
mod tests;
