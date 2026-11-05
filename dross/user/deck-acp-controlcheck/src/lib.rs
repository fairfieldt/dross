//! Closed conditional read-only snapshot. No idle, reset or clock authority.
#![no_std]
use deck_acpcheck::{Error, Result};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    /// Intent, not proof of an actual completed load.
    pub attempted: bool,
    pub raw: Option<u32>,
    pub before_ns: Option<u64>,
    pub after_ns: Option<u64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Partial {
    Pgfsm(u32),
    Control(u32),
    Clockmux(u32),
    SoftReset(u32),
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Outcome {
    #[default]
    NotStarted,
    Stopped,
    Partial(Partial),
    LegacyContext,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trace {
    pub started: bool,
    pub outcome: Outcome,
    pub pgfsm: Sample,
    pub control: Sample,
    pub clkmux: Sample,
    pub soft_reset: Sample,
}
impl Trace {
    /// Protocol completion of135's composed guard alone is never qualification.
    pub fn legacy_context_qualified(&self, post_guards_complete: bool) -> bool {
        self.started
            && post_guards_complete
            && self.outcome == Outcome::LegacyContext
            && self.pgfsm.raw == Some(0)
            && self.control.raw == Some(1)
            && self.clkmux.raw == Some(3)
            && self.soft_reset.raw == Some(0)
            && [&self.pgfsm, &self.control, &self.clkmux, &self.soft_reset]
                .iter()
                .all(|s| s.attempted && s.before_ns.is_some() && s.after_ns.is_some())
    }
}
/// No arbitrary offset/address, write, reset, clock, firmware or engine method.
/// Native checks mapping/one-shot/predecessor and deadline after intent logging.
pub trait Registers {
    fn now_ns(&mut self) -> u64;
    fn pgfsm_once(&mut self, not_before: u64, deadline: u64) -> Result<u32>;
    fn control_once(&mut self, not_before: u64, deadline: u64) -> Result<u32>;
    fn clkmux_once(&mut self, not_before: u64, deadline: u64) -> Result<u32>;
    fn soft_reset_once(&mut self, not_before: u64, deadline: u64) -> Result<u32>;
}
#[derive(Clone, Copy)]
enum Register {
    Pgfsm,
    Control,
    Clockmux,
    SoftReset,
}
fn read(
    io: &mut impl Registers,
    s: &mut Sample,
    which: Register,
    last: &mut u64,
    deadline: u64,
) -> Result<u32> {
    let before = io.now_ns();
    if before < *last {
        return Err(Error::Clock);
    }
    if before >= deadline {
        return Err(Error::Timeout);
    }
    *last = before;
    s.attempted = true;
    s.before_ns = Some(before);
    let raw = match which {
        Register::Pgfsm => io.pgfsm_once(before, deadline)?,
        Register::Control => io.control_once(before, deadline)?,
        Register::Clockmux => io.clkmux_once(before, deadline)?,
        Register::SoftReset => io.soft_reset_once(before, deadline)?,
    };
    s.raw = Some(raw);
    let after = io.now_ns();
    s.after_ns = Some(after);
    if after < *last {
        return Err(Error::Clock);
    }
    if after >= deadline {
        return Err(Error::Timeout);
    }
    *last = after;
    Ok(raw)
}
/// Runs inside135's unchanged Probe Io callback, after the three actual APR/
/// leaf guards and exact VM_READ mapping. Expected value mismatches stop further
/// BAR loads but return the PGFSM sample so config/APR4 post-guards can finish.
/// Any error is terminal for the composed Probe and never causes another load.
pub fn capture(io: &mut impl Registers, t: &mut Trace, deadline: u64) -> Result<u32> {
    if t.started {
        return Err(Error::Stopped);
    }
    t.started = true;
    t.outcome = Outcome::Stopped;
    let mut last = io.now_ns();
    if deadline == u64::MAX || last >= deadline {
        return Err(Error::Timeout);
    }
    let pg = read(io, &mut t.pgfsm, Register::Pgfsm, &mut last, deadline)?;
    if pg != 0 {
        t.outcome = Outcome::Partial(Partial::Pgfsm(pg));
        return Ok(pg);
    }
    let control = read(io, &mut t.control, Register::Control, &mut last, deadline)?;
    if control != 1 {
        t.outcome = Outcome::Partial(Partial::Control(control));
        return Ok(pg);
    }
    let clock = read(io, &mut t.clkmux, Register::Clockmux, &mut last, deadline)?;
    if clock != 3 {
        t.outcome = Outcome::Partial(Partial::Clockmux(clock));
        return Ok(pg);
    }
    let reset = read(
        io,
        &mut t.soft_reset,
        Register::SoftReset,
        &mut last,
        deadline,
    )?;
    if reset != 0 {
        t.outcome = Outcome::Partial(Partial::SoftReset(reset));
        return Ok(pg);
    }
    t.outcome = Outcome::LegacyContext;
    Ok(pg)
}
#[cfg(test)]
mod tests;
