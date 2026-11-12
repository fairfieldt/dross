// SPDX-License-Identifier: GPL-2.0-only
//! MSS receipt for the kernel's sole APSS RSC/ledger owner. Unwired.
use super::qcom_mss_io::{self, Mmio, Resources};
use dross_abi::Error;
use qcom_mss::qmp::{Mailbox, Phase};
use qcom_platform::{
    Registers,
    cmd_db::Database,
    mss::{MssPower, State},
    rpmh::Rsc,
};
use spin::Mutex;
static RESOURCES: Mutex<Option<Resources>> = Mutex::new(None);
// Sole AOP mailbox owner. Future fixed ADSP clients must use this same broker;
// they may not create another QMP mapping/reset the link independently.
static AOP: Mutex<Option<Mailbox<Mmio>>> = Mutex::new(None);
fn common(e: qcom_platform::Error) -> Error {
    match e {
        qcom_platform::Error::Timeout(..) | qcom_platform::Error::ControllerTimeout(..) => {
            Error::TimedOut
        }
        qcom_platform::Error::Busy | qcom_platform::Error::Poisoned => Error::Busy,
        _ => Error::NotSupported,
    }
}
fn modem_on<R: Registers>(resources: Resources, io: &mut R) -> Result<(), Error> {
    let mut owner = AOP.lock();
    let start = io.now_us();
    let deadline = start.checked_add(2_000_000).ok_or(Error::TimedOut)?;
    if owner.is_none() {
        let mut aop = unsafe { Mmio::new(resources) };
        let mut words = [0u32; 16];
        for (index, word) in words.iter_mut().enumerate() {
            *word = qcom_mss::qmp::Registers::read32(&mut aop, index as u32 * 4)
                .map_err(|_| Error::NotSupported)?;
        }
        crate::println!(
            "qcom-mss-qmp: magic={:08x} v={} features={:08x}",
            words[0],
            words[1],
            words[2]
        );
        crate::println!(
            "qcom-mss-qmp: tx offset={:x} bytes={} rx offset={:x} bytes={}",
            words[14],
            words[13],
            words[8],
            words[7]
        );
        *owner = Some(unsafe { Mailbox::new(aop) })
    }
    let mailbox = owner.as_mut().ok_or(Error::NotSupported)?;
    // Qualification is stricter than the source phase limits: the complete
    // QMP transaction must fit 2s inside the real 5s power operation guard. No
    // timeout erases/replays a published message, resets AOP or sends an off-vote.
    let mut previous = mailbox.phase();
    for _ in 0..1_000_000 {
        if io.now_us() >= deadline {
            break;
        }
        if mailbox.phase() == Phase::On {
            return Ok(());
        }
        if let Err(error) = mailbox.step(io.now_us()) {
            crate::println!(
                "qcom-mss-qmp: failed {:?} {error:?} elapsed_us={}",
                previous,
                io.now_us().saturating_sub(start)
            );
            return Err(Error::Busy);
        }
        if mailbox.phase() != previous {
            previous = mailbox.phase();
            crate::println!(
                "qcom-mss-qmp: {previous:?} elapsed_us={}",
                io.now_us().saturating_sub(start)
            );
        }
        io.pause();
    }
    crate::println!("qcom-mss-qmp: bounded timeout {:?}", mailbox.phase());
    Err(Error::TimedOut)
}
/// Pure source/FDT admission, no MMIO. Called before any profile can write.
pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let resources = qcom_mss_io::admit(tree)?;
    let mut slot = RESOURCES.lock();
    if slot.is_some() {
        return Err(Error::Busy);
    }
    *slot = Some(resources);
    Ok(())
}
/// Actual acknowledged QMP/ARC state retained by the opaque kernel lease.
pub(super) struct MssHeld {
    power: MssPower,
    resources: Resources,
    reset_completed: bool,
    proxy_transferred: bool,
}
pub(super) fn acquire<R: Registers>(
    io: &mut R,
    rsc: &mut Rsc,
    db: &Database<'_>,
) -> Result<MssHeld, Error> {
    let resources = (*RESOURCES.lock()).ok_or(Error::NotSupported)?;
    let mut power = MssPower::prepare(db).map_err(common)?;
    // Source prepare notifies AOP before proxy resource/clock/reset bring-up.
    modem_on(resources, io)?;
    crate::println!("qcom-mss-power: ARC begin mx/cx/mss/xo");
    if let Err(error) = power.hold_domains(io, rsc) {
        crate::println!("qcom-mss-power: ARC failed {error:?}");
        return Err(common(error));
    }
    crate::println!("qcom-mss-power: ARC acknowledged");
    Ok(MssHeld {
        power,
        resources,
        reset_completed: false,
        proxy_transferred: false,
    })
}
impl MssHeld {
    pub(super) fn verify_held(&self) -> Result<(), Error> {
        if matches!(self.power.state(), State::Uncertain | State::Prepared)
            || AOP.lock().as_mut().is_none_or(|m| m.verify_on().is_err())
        {
            Err(Error::Busy)
        } else {
            Ok(())
        }
    }
    pub(super) fn resources(&self) -> Resources {
        self.resources
    }
    pub(super) fn proxy_clocks<R: Registers>(&mut self, io: &mut R) -> Result<(), Error> {
        self.verify_held()?;
        self.power.hold_proxy(io).map_err(common)
    }
    pub(super) fn reset_clocks<R: Registers>(&mut self, io: &mut R) -> Result<(), Error> {
        self.verify_held()?;
        self.power.hold_reset_clocks(io).map_err(common)
    }
    /// # Safety
    /// Trusted MSS session completed the exact stock PDC/ALT/MSS reset FSM under
    /// this actual lease and guard. Not a user bool or reset-register observation.
    pub(super) unsafe fn reset_completed(&mut self) -> Result<(), Error> {
        if self.power.state() != State::ResetClocks || self.reset_completed {
            return Err(Error::Busy);
        }
        self.reset_completed = true;
        Ok(())
    }
    pub(super) fn active_clocks<R: Registers>(&mut self, io: &mut R) -> Result<(), Error> {
        self.verify_held()?;
        if !self.reset_completed {
            return Err(Error::Busy);
        }
        unsafe { self.power.hold_active_after_reset(io) }.map_err(common)
    }
    /// Transfer proxy custody to retained boot floors only after actual auth4,
    /// fresh ready and handover. No shared XO/ARC floor or PRNG vote is lowered.
    pub(super) unsafe fn transfer_proxy_after_handover(&mut self) -> Result<(), Error> {
        if self.power.state() != State::Active || self.proxy_transferred {
            return Err(Error::Busy);
        }
        self.proxy_transferred = true;
        Ok(())
    }
}

/// Optional metadata admission reserves these kernel-owned write scopes before
/// any generic physical capability can be derived. Shared IPC/QMP must remain
/// behind this one broker for future fixed ADSP clients as well.
pub(super) fn kernel_mmio_owned(base: u64, bytes: u64) -> bool {
    if RESOURCES.lock().is_none() {
        return false;
    }
    let Some(end) = base.checked_add(bytes) else {
        return true;
    };
    [
        (0x0c300000u64, 0x100000u64),
        (0x17990000, 0x1000),
        (0x1f43000, 0x1000),
        (0x4080000, 0x1000),
        (0x4180000, 0x1000),
        (0xc2b0000, 0x1000),
        (0xb2e0000, 0x1000),
        (0x1f63000, 0x3000),
        (0x86000000, 0x200000),
        (0x96600000, 0x200000),
        (0x8e000000, 0x7800000),
    ]
    .into_iter()
    .any(|(start, len)| base < start + len && start < end)
}
