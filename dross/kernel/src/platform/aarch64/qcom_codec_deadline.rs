// SPDX-License-Identifier: GPL-2.0-only
//! A6003 finite silent qualification: independent, once-only reset assertion.
//! The acquisition path cannot extend the deadline or supply a physical address.
//! No PCM/clock/bus access, allocation, locks, logging or user callback in IRQ.
use core::sync::atomic::{AtomicU64, Ordering::*};
use dross_abi::{Error, io};
static PAGE: AtomicU64 = AtomicU64::new(0);
static DUE: AtomicU64 = AtomicU64::new(0);
static ARMED: AtomicU64 = AtomicU64::new(0);
static FIRED: AtomicU64 = AtomicU64::new(0);
const FIRING: u64 = u64::MAX;
pub(crate) fn service() {
    let due = DUE.load(Acquire);
    if due == 0 || due == FIRING {
        return;
    }
    let now = crate::platform::ticks();
    if now < due {
        crate::generic_timer::arm_by(due);
        let (ctl, cval): (u64, u64);
        unsafe {
            core::arch::asm!("isb","mrs {a},cntv_ctl_el0","mrs {b},cntv_cval_el0",a=out(reg)ctl,b=out(reg)cval,options(nostack,preserves_flags))
        };
        if ctl & 3 == 1 && cval <= due {
            ARMED.fetch_or(1 << crate::cpu::index(), Release);
        }
        return;
    }
    if DUE.compare_exchange(due, FIRING, AcqRel, Acquire).is_err() {
        return;
    }
    let p = PAGE.load(Acquire);
    io::write32(p + 4, 0);
    io::device_fence();
    let ctl = io::read32(p);
    let v = io::read32(p + 4);
    if qcom_audio::enchilada_off::reset_observed_low(ctl, v) {
        FIRED.store(crate::platform::ticks(), Release)
    }
}
/// For this silent *test*, begin with the powered WCD and both confirmed off checks.
/// The observer deliberately does not call `service()` while waiting. GPIO low
/// must be verified by a GIC handler, not inferred from a scheduled deadline.
pub(super) fn test(pin: u64) -> Result<(), Error> {
    if io::read32(pin) != 0x201
        || io::read32(pin + 4) & 3 != 3
        || PAGE.compare_exchange(0, pin, AcqRel, Acquire).is_err()
    {
        return Err(Error::Busy);
    }
    let now = crate::platform::ticks();
    let due = now + crate::time::ns_to_ticks(250_000_000);
    DUE.store(due, Release);
    let me = crate::cpu::index();
    for cpu in 0..crate::smp::online() {
        if cpu != me {
            crate::platform::ipi::reschedule(cpu)
        }
    }
    crate::generic_timer::arm_by(due);
    let until = due + crate::time::ns_to_ticks(5_000_000);
    while FIRED.load(Acquire) == 0 && crate::platform::ticks() < until {
        core::hint::spin_loop()
    }
    let fired = FIRED.load(Acquire);
    let armed = ARMED.load(Acquire);
    if fired < due || fired > until || armed & !(1 << me) == 0 {
        crate::println!(
            "qcom-cutoff: deadline not qualified, remote comparator mask={armed:#x} fired={fired} due={due}"
        );
        return Err(Error::TimedOut);
    }
    crate::println!(
        "qcom-cutoff: PASS GIC asserted codec reset {} us after deadline, comparator mask={armed:#x}, owner CPU {me}; no input enabled",
        crate::time::ticks_to_ns(fired - due) / 1000
    );
    Ok(())
}

/// One acquisition per finite boot. No producer can renew or release the
/// comparator. A remote CPU must have read back its comparator before this
/// returns, and reset is independently asserted even if the owner stalls.
#[cfg(feature = "enchilada-bottom-meter")]
pub(crate) struct Lease {
    pin: u64,
    due: u64,
}
#[cfg(feature = "enchilada-bottom-meter")]
impl Lease {
    pub(crate) fn arm(pin: u64) -> Result<Self, Error> {
        if !crate::log::banner_on()
            || io::read32(pin) != 0x201
            || io::read32(pin + 4) & 3 != 3
            || PAGE.compare_exchange(0, pin, AcqRel, Acquire).is_err()
        {
            return Err(Error::Busy);
        }
        let now = crate::platform::ticks();
        let due = now
            + crate::time::ns_to_ticks(if cfg!(feature = "enchilada-wake-browser") {
                4_000_000_000
            } else {
                1_800_000_000
            });
        let lease = Self { pin, due };
        DUE.store(due, Release);
        let me = crate::cpu::index();
        for cpu in 0..crate::smp::online() {
            if cpu != me {
                crate::platform::ipi::reschedule(cpu)
            }
        }
        crate::generic_timer::arm_by(due);
        let stop = now + crate::time::ns_to_ticks(5_000_000);
        while ARMED.load(Acquire) & !(1 << me) == 0 {
            if crate::platform::ticks() >= stop {
                return Err(Error::TimedOut);
            }
            core::hint::spin_loop()
        }
        lease.check()?;
        Ok(lease)
    }
    pub(crate) fn check(&self) -> Result<(), Error> {
        if !crate::log::banner_on()
            || DUE.load(Acquire) != self.due
            || crate::platform::ticks() >= self.due
            || io::read32(self.pin) != 0x201
            || io::read32(self.pin + 4) & 3 != 3
        {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
    pub(crate) fn cutoff(&self) {
        io::write32(self.pin + 4, 0);
        io::device_fence()
    }
}
#[cfg(feature = "enchilada-bottom-meter")]
impl Drop for Lease {
    fn drop(&mut self) {
        self.cutoff()
    }
}
