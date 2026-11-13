// SPDX-License-Identifier: GPL-2.0-only
//! Authority the kernel binds to a process, made to follow the grant handle (DRIVER-RESTART.md section 3): a
//! driver that init runs as a `service` is a new process on every run, holding a duplicate of the same grant. What
//! the previous run held stays bound to it while it lives; once it is dying or gone, the next caller with the grant
//! takes it over, after the kernel has put the hardware back as it was before the first claim. No identity, numeric
//! profile or register read can take authority from a process that is still alive.
//!
//! The rules here are pure, for host tests (driver/qcom-spmi/tests/custody.rs); the owners apply them to their
//! hardware.

/// Who holds a piece of authority. The kernel's is the owning process, weakly.
pub trait Holder {
    /// The same process.
    fn same(&self, other: &Self) -> bool;
    /// It can no longer use the authority: its last thread is leaving or it has gone.
    fn gone(&self) -> bool;
}

/// What a caller may do with authority someone may already hold.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Claim {
    /// Nobody holds it.
    Free,
    /// The caller already holds it.
    Own,
    /// A process that has stopped holds it: the caller takes it over once the hardware is put back.
    TakeOver,
    /// A live process holds it.
    Held,
}

pub fn claim<H: Holder>(current: Option<&H>, caller: &H) -> Claim {
    match current {
        None => Claim::Free,
        Some(holder) if holder.same(caller) => Claim::Own,
        Some(holder) if holder.gone() => Claim::TakeOver,
        Some(_) => Claim::Held,
    }
}

/// Why an interrupt source could not be armed or disarmed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// No such source.
    Invalid,
    /// Armed already, by the caller or by a live process.
    Busy,
    /// Armed by a live process other than the caller.
    NotOwner,
}

/// What the owner must do to the hardware for an arm the table admitted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Arm {
    /// Arm it.
    Fresh,
    /// A stopped process armed it: disarm it first (clearing anything latched), then arm it.
    Again,
}

/// Interrupt sources the kernel arms at a process's request, each bound to the process that armed it (the phone's
/// key and slider sources, `pmic::control::PROFILE_KEYS_IRQ`). Arming takes a source; disarming, or the owner
/// stopping and another process arming it, gives it back. Hardware steps happen between `arm` and `armed`, and
/// before `disarmed`; a step that fails leaves the table as it was, so the next call tries again.
pub struct Sources<H, const N: usize> {
    holders: [Option<H>; N],
}

impl<H: Holder, const N: usize> Sources<H, N> {
    pub const fn new() -> Self {
        Self { holders: [const { None }; N] }
    }

    pub fn is_armed(&self, i: usize) -> bool {
        self.holders.get(i).is_some_and(Option::is_some)
    }

    /// Whether the caller may arm source `i`, and how.
    pub fn arm(&self, i: usize, caller: &H) -> Result<Arm, Refusal> {
        let slot = self.holders.get(i).ok_or(Refusal::Invalid)?;
        match claim(slot.as_ref(), caller) {
            Claim::Free => Ok(Arm::Fresh),
            Claim::TakeOver => Ok(Arm::Again),
            Claim::Own | Claim::Held => Err(Refusal::Busy),
        }
    }

    /// The hardware is armed for `caller`.
    pub fn armed(&mut self, i: usize, caller: H) {
        self.holders[i] = Some(caller);
    }

    /// Whether the caller may disarm source `i`: `Ok(false)` when it is not armed, `Ok(true)` when the hardware must
    /// be disarmed. A stopped process's arm may be disarmed by anyone holding the grant.
    pub fn disarm(&self, i: usize, caller: &H) -> Result<bool, Refusal> {
        let slot = self.holders.get(i).ok_or(Refusal::Invalid)?;
        match claim(slot.as_ref(), caller) {
            Claim::Free => Ok(false),
            Claim::Own | Claim::TakeOver => Ok(true),
            Claim::Held => Err(Refusal::NotOwner),
        }
    }

    /// The hardware is disarmed.
    pub fn disarmed(&mut self, i: usize) {
        self.holders[i] = None;
    }
}
