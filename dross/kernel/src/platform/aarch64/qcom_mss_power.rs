// SPDX-License-Identifier: GPL-2.0-only
//! MSS receipt for the kernel's sole APSS RSC/ledger owner. Unwired.
use super::{qcom_mss_io::{self, Resources}, qcom_aop, qcom_power::OperationGuard};
use dross_abi::Error;
use qcom_mss::qmp::Load;
use qcom_platform::{
    Registers,
    cmd_db::Database,
    mss::{MssPower, State},
    rpmh::Rsc,
};
use spin::Mutex;
static RESOURCES: Mutex<Option<Resources>> = Mutex::new(None);
fn common(e: qcom_platform::Error) -> Error {
    match e {
        qcom_platform::Error::Timeout(..) | qcom_platform::Error::ControllerTimeout(..) => {
            Error::TimedOut
        }
        qcom_platform::Error::Busy | qcom_platform::Error::Poisoned => Error::Busy,
        _ => Error::NotSupported,
    }
}
/// Pure source/FDT admission, no MMIO. Called before any profile can write.
pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    // The 6T's ABL writes board-id 8/0/18801/41 (results/oneplus-6t/port-20261112/console-1.log). The tested 6T runs
    // OxygenOS 10.3.12, whose stock tree puts the MBA at 0x96500000; this owner's fixed MBA is 11.1.2.2's 0x96600000
    // (results/oneplus-6t/port-20261112/firmware-diff/). No MSS power or start there until that is settled.
    let board = tree.find_node("/").and_then(|n| n.property("qcom,board-id")).map(|p| p.value);
    if board == Some(&[0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0x49, 0x71, 0, 0, 0, 0x29][..]) {
        crate::println!("qcom-mss-power: refused: OnePlus 6T board-id 8/0/18801/41; its 10.3.12 MBA layout is not this owner's");
        return Err(Error::NotSupported);
    }
    let resources = qcom_mss_io::admit(tree)?;
    let mut slot = RESOURCES.lock();
    if slot.is_some() {
        return Err(Error::Busy);
    }
    qcom_aop::register(tree,Load::ModemLoadOn)?;
    *slot = Some(resources);
    Ok(())
}
/// Actual acknowledged QMP/ARC state retained by the opaque kernel lease.
pub(super) struct MssHeld {
    aop: qcom_aop::Receipt,
    power: MssPower,
    resources: Resources,
    reset_completed: bool,
    proxy_transferred: bool,
    /// WCN3990 rails/clock were attempted once; never repeated or undone.
    wlan_rails: bool,
}
pub(super) fn acquire<R: Registers>(
    io: &mut R,
    rsc: &mut Rsc,
    db: &Database<'_>,
    guard: &dyn OperationGuard,
) -> Result<MssHeld, Error> {
    guard.verify_deadline(crate::time::now_ns(),guard.deadline())?;
    let resources = (*RESOURCES.lock()).ok_or(Error::NotSupported)?;
    let mut power = MssPower::prepare(db).map_err(common)?;
    // Source prepare notifies AOP before proxy resource/clock/reset bring-up.
    let aop=qcom_aop::load_on(io,Load::ModemLoadOn,guard)?;
    crate::println!("qcom-mss-power: ARC begin mx/cx/mss/xo");
    let mut checked=qcom_aop::GuardedRegisters::new(io,guard);
    if let Err(error) = power.hold_domains(&mut checked, rsc) {
        qcom_aop::poison();
        crate::println!("qcom-mss-power: ARC failed {error:?}");
        return Err(checked.guard_error().unwrap_or_else(||common(error)));
    }
    if let Err(error)=qcom_aop::verify_guarded(&aop,guard){qcom_aop::poison();return Err(error);}
    crate::println!("qcom-mss-power: ARC acknowledged");
    Ok(MssHeld {
        aop,
        power,
        resources,
        reset_completed: false,
        proxy_transferred: false,
        wlan_rails: false,
    })
}
impl MssHeld {
    pub(super) fn verify_held(&self) -> Result<(), Error> {
        if matches!(self.power.state(), State::Uncertain | State::Prepared)
            || self.aop.client()!=Load::ModemLoadOn || qcom_aop::verify(&self.aop).is_err()
        {
            Err(Error::Busy)
        } else {
            Ok(())
        }
    }
    /// One-shot custody for the WLAN rail votes; only after the modem is active.
    pub(super) fn claim_wlan_rails(&mut self) -> Result<(), Error> {
        if self.power.state() != State::Active || self.wlan_rails {
            return Err(Error::Busy);
        }
        self.wlan_rails = true;
        Ok(())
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
