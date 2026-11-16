// SPDX-License-Identifier: GPL-2.0-only
//! SECURE_FIRMWARE and QCOM_IPC (abi 160, 161; `dross_abi::secure_firmware`): the kernel's part of the SDM845 modem
//! when a service boots and serves it (unified-architecture §2.1; PHONE-KERNEL-DRIVERS.md 5.3b).
//!
//! What stays here needs EL1 or is shared with the kernel's own users: TrustZone's MP/ASSIGN calls (the MBA and
//! MPSS regions, the metadata buffer, the remote file service's buffer), the modem's clocks and reset under the
//! MSS power lease (the PDC register is shared), the APCS IPC doorbell (the kernel's AOP votes ring it too) and
//! the SMEM hardware lock. The boot handshake (`qcom_mss::startup`), SMP2P, GLINK and everything above them run in
//! the service, which reaches the modem's own register pages and interrupts through what the session hands out.
//!
//! The session is the authority and is what a service hands to its next run, with the MSS lease's handle: the clock
//! and reset steps are checked against the lease's current holder (qcom_power: a run that presents the handle holds
//! it), never the process that opened the session, so a resumed service's steps work and its stopped predecessor's
//! don't. The opener is kept only as the account the session's memory is charged to. Once a reset
//! or an assignment happened the session is never dropped: TrustZone's ownership changes can't be undone, so the
//! regions stay pinned until the device restarts. The SMC itself is the same fixed descriptor `qcom_mss_assign`
//! has always issued, under the SCM serialization lane.
use super::{
    qcom_mss_assign::Assignments,
    qcom_mss_io::Mmio,
    qcom_mss_smem,
    qcom_mss_staging::Staging,
    qcom_power::{self as power, LeaseArc},
    qcom_scm::Serialization,
};
use crate::{
    memory::Memory,
    process::Process,
    resource::{Kind, Resource},
};
use alloc::sync::{Arc, Weak};
use core::{
    mem::ManuallyDrop,
    sync::atomic::{AtomicBool, Ordering},
};
use dross_abi::{Error, secure_firmware as sf};
use qcom_mss::{
    self as mss,
    assign::{Assignment, Kind as Region, Owners, Range},
    reset, startup,
};
use spin::Mutex;

#[path = "../../../../../driver/qcom-rmtfs/src/shared.rs"]
mod share_plan;

/// One session per boot unless it was let go untouched.
static OPENED: AtomicBool = AtomicBool::new(false);
/// The modem's session, for WLAN's two operations (qcom_wlan), whose firmware runs inside the modem's.
static MSS_SESSION: Mutex<Option<Weak<Session>>> = Mutex::new(None);
/// The kernel's mapping of SMEM for allocation, made once.
static SMEM: Mutex<Option<qcom_mss_smem::Session>> = Mutex::new(None);
/// QDSP6 and RMB pages delegated for user mapping, once.
static DELEGATED: AtomicBool = AtomicBool::new(false);

const STAGE_MAX: u64 = 1 << 20;
const ZERO_MAX: u64 = 16 << 20;
const ASSIGN_NS: u64 = 500_000_000;
/// The reset's two settles are 202 us each; nothing in it should take a millisecond.
const RESET_NS: u64 = 10_000_000;
const QDSP6_PAGE: u64 = 0x0408_0000;
const RMB_PAGE: u64 = 0x0418_0000;
const GLINK_INTID: u32 = 449 + 32;

struct Share {
    memory: Arc<Memory>,
    _descriptor: Arc<Memory>,
    interior: u64,
}

struct Inner {
    process: Arc<Process>,
    power: LeaseArc,
    io: Mmio,
    assign: Assignments,
    staging: Staging,
    reset: Option<reset::Reset>,
    reset_done: bool,
    confirmed: bool,
    share: Option<Share>,
    /// A share that failed: its memory stays here, pinned, never used.
    _lost: Option<(Arc<Memory>, Arc<Memory>)>,
}

pub(crate) struct Session {
    inner: ManuallyDrop<Mutex<Inner>>,
    touched: AtomicBool,
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.touched.load(Ordering::Acquire) {
            // Retained until reset: the remote may own any of these regions.
            return;
        }
        // SAFETY: dropped once, here; nothing was assigned, staged or reset.
        unsafe { ManuallyDrop::drop(&mut self.inner) };
        OPENED.store(false, Ordering::Release);
    }
}

fn region(value: u64) -> Result<Region, Error> {
    match value {
        sf::REGION_MBA => Ok(Region::Mba),
        sf::REGION_MPSS => Ok(Region::Mpss),
        sf::REGION_METADATA => Ok(Region::Metadata),
        _ => Err(Error::InvalidArgs),
    }
}
fn owner_code(o: Owners) -> u64 {
    match o {
        Owners::Hlos => sf::OWNER_HLOS,
        Owners::Q6 => sf::OWNER_REMOTE,
        Owners::Shared => sf::OWNER_SHARED,
        _ => sf::OWNER_UNKNOWN,
    }
}
fn mss_error(stage: &str, e: mss::Error) -> Error {
    crate::println!("secure-firmware: {stage} refused {e:?}");
    match e {
        mss::Error::Range | mss::Error::Format | mss::Error::Overflow => Error::InvalidArgs,
        mss::Error::State | mss::Error::Epoch => Error::Busy,
        mss::Error::Deadline => Error::TimedOut,
        _ => Error::Busy,
    }
}
fn at<T>(stage: &str, r: Result<T, Error>) -> Result<T, Error> {
    r.inspect_err(|e| crate::println!("secure-firmware: {stage} refused {e:?}"))
}

/// OPEN: the caller holds the MSS lease; the session takes it, the modem's register owner and the kernel's
/// MBA/MPSS aliases, and a private metadata buffer of `metadata` bytes.
pub(crate) fn open(process: &Arc<Process>, authority: &Resource, metadata: u64) -> Result<Arc<Session>, Error> {
    if authority.kind != Kind::SecureFirmware {
        return Err(Error::WrongType);
    }
    if authority.base != sf::MSS || authority.size != 1 {
        return Err(Error::AccessDenied);
    }
    if metadata == 0 || metadata % 4096 != 0 || metadata > 65536 {
        return Err(Error::InvalidArgs);
    }
    let power = at("MSS lease", power::mss_lease_for(process))?;
    let resources = at("MSS resources", power::mss_resources(process, &power))?;
    if OPENED.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return Err(Error::Busy);
    }
    let result = (|| {
        let buffer = Arc::new(at("metadata buffer", Memory::dma_noncached_in(metadata, process.account.clone()))?);
        // SAFETY: the reservations come from the admitted stock tree (`qcom_mss_io::admit`); the aliases are the
        // kernel's own, used only for staging under the assignment ledger below.
        let mba = at("MBA alias", unsafe {
            crate::paging::mss::map_mss(crate::paging::mss::MssRange::Mba, resources.reservations())
        })?;
        let mpss = at("MPSS alias", unsafe {
            crate::paging::mss::map_mss(crate::paging::mss::MssRange::Mpss, resources.reservations())
        })?;
        // SAFETY: the actual lease is held and retained by the ledger; nothing was issued yet.
        let assign = unsafe { Assignments::new(buffer, power.clone()) }.map_err(|e| mss_error("ledger", e))?;
        // SAFETY: the exact fixed aliases mapped above.
        let staging = unsafe { Staging::new(mba, mpss) }.map_err(|e| mss_error("staging", e))?;
        Ok(Inner {
            process: process.clone(),
            power,
            // SAFETY: admitted resources under the actual lease.
            io: unsafe { Mmio::new(resources) },
            assign,
            staging,
            reset: None,
            reset_done: false,
            confirmed: false,
            share: None,
            _lost: None,
        })
    })();
    match result {
        Ok(inner) => {
            crate::println!("secure-firmware: MSS session opened");
            let session = Arc::new(Session { inner: ManuallyDrop::new(Mutex::new(inner)), touched: AtomicBool::new(false) });
            *MSS_SESSION.lock() = Some(Arc::downgrade(&session));
            Ok(session)
        }
        Err(e) => {
            OPENED.store(false, Ordering::Release);
            Err(e)
        }
    }
}

/// The modem's session once its boot is confirmed (MBA's round trip done): WLAN's operations run under it.
fn running_mss() -> Result<Arc<Session>, Error> {
    let session = MSS_SESSION.lock().as_ref().and_then(Weak::upgrade).ok_or(Error::ShouldWait)?;
    if !session.inner.lock().confirmed {
        return Err(Error::ShouldWait);
    }
    Ok(session)
}
/// WLAN's rails and reference clock (ath10k_hw_power_on), voted under the modem's lease. Once per boot; the caller
/// (qcom_wlan) remembers that it was done.
pub(super) fn wlan_rails() -> Result<(), Error> {
    let session = running_mss()?;
    let inner = session.inner.lock();
    // On behalf of whoever holds the modem's lease now; with none (between two runs) the caller asks again.
    let holder = inner.power.holder().ok_or(Error::ShouldWait)?;
    at("WLAN rails", power::mss_wlan_rails(&holder, &inner.power))
}
/// One WLFW MSA subregion from HLOS to MSS_MSA+WLAN (secure) or also WLAN_CE, as ath10k_qmi_map_msa_permission.
pub(super) fn wlan_assign(base: u64, bytes: u64, secure: bool) -> Result<(), Error> {
    let session = running_mss()?;
    let mut inner = session.inner.lock();
    if inner.assign.wlan_msa_given(base, bytes) {
        return Ok(());
    }
    let to = if secure { Owners::Wlan } else { Owners::WlanCe };
    let plan = Range::wlan_msa(base, bytes).and_then(|range| Assignment::new(range, Owners::Hlos, to)).map_err(|e| mss_error("MSA range", e))?;
    session.touch();
    let deadline = crate::time::now_ns().saturating_add(ASSIGN_NS);
    inner.assign.apply_wlan_msa(&plan, deadline).map_err(|e| mss_error("MSA assignment", e))?;
    crate::println!("secure-firmware: WLAN MSA {base:#x}+{bytes:#x} assigned (secure {secure})");
    Ok(())
}

fn spin_until(deadline: u64) {
    while crate::time::now_ns() < deadline {
        core::hint::spin_loop();
    }
}

impl Session {
    fn touch(&self) {
        self.touched.store(true, Ordering::Release);
    }

    /// One clock step, for `caller`, who must hold the MSS lease now.
    pub(crate) fn power(&self, caller: &Arc<Process>, step: u64) -> Result<u64, Error> {
        let inner = self.inner.lock();
        let (process, lease) = (caller, &inner.power);
        match step {
            sf::PROXY_CLOCKS => at("proxy clocks", power::mss_proxy_clocks(process, lease)),
            sf::RESET_CLOCKS => at("reset clocks", power::mss_reset_clocks(process, lease)),
            sf::ACTIVE_CLOCKS => {
                if !inner.reset_done {
                    return Err(Error::Busy);
                }
                at("active clocks", power::mss_active_clocks(process, lease))
            }
            sf::RELEASE_PROXY => {
                if !inner.confirmed {
                    return Err(Error::Busy);
                }
                // SAFETY: the service saw this run's fresh ready and handover (SMP2P bits 1 and 2) after the
                // authentication that only a running boot reaches; the kernel's own path took the same word.
                at("proxy release", unsafe { power::mss_transfer_proxy(process, lease) })
            }
            _ => return Err(Error::InvalidArgs),
        }?;
        Ok(0)
    }

    fn reset_to(inner: &mut Inner, stop: reset::Phase) -> Result<(), Error> {
        let end = crate::time::now_ns().saturating_add(RESET_NS);
        let reset = inner.reset.as_mut().ok_or(Error::Busy)?;
        for _ in 0..1_000_000 {
            if reset.phase() == stop {
                return Ok(());
            }
            let now = crate::time::now_ns();
            if now >= end {
                return Err(Error::TimedOut);
            }
            match reset.step(&mut inner.io, now / 1000).map_err(|e| mss_error("reset step", e))? {
                reset::Progress::Waiting(until_us) => spin_until((until_us * 1000).min(end)),
                reset::Progress::Advanced(_) | reset::Progress::Complete => {}
            }
        }
        Err(Error::TimedOut)
    }

    /// A reset phase, for `caller`, who must hold the MSS lease now.
    pub(crate) fn reset(&self, caller: &Arc<Process>, phase: u64) -> Result<u64, Error> {
        let mut inner = self.inner.lock();
        let inner = &mut *inner;
        match phase {
            sf::ASSERT => {
                if inner.reset.is_some() {
                    return Err(Error::Busy);
                }
                at("MSS owner", inner.power.verify_mss_owner(caller))?;
                // SAFETY: the actual lease holds the rails, proxy and reset clocks (MssHeld refuses the receipt
                // below otherwise); the registers are the admitted stock ones.
                inner.reset = Some(unsafe { reset::Reset::new() });
                self.touch();
                crate::println!("secure-firmware: MSS reset asserted");
                at("reset assert", Self::reset_to(inner, reset::Phase::RestartClear))?;
            }
            sf::RELEASE => {
                if inner.reset.as_ref().is_none_or(|r| r.phase() != reset::Phase::RestartClear) {
                    return Err(Error::Busy);
                }
                at("reset release", Self::reset_to(inner, reset::Phase::Complete))?;
                // SAFETY: the stock PDC/ALT/MSS reset sequence above completed under this session's lease.
                at("reset receipt", unsafe { power::mss_reset_completed(caller, &inner.power) })?;
                inner.reset_done = true;
                crate::println!("secure-firmware: MSS reset complete");
            }
            _ => return Err(Error::InvalidArgs),
        }
        Ok(0)
    }

    pub(crate) fn confirm(&self) -> Result<u64, Error> {
        let mut inner = self.inner.lock();
        let inner = &mut *inner;
        if !inner.reset_done || inner.confirmed {
            return Err(Error::Busy);
        }
        let quiet = |io: &mut Mmio| -> Result<(), Error> {
            match io.read_mss(startup::Block::Qdsp, startup::BOOT_START).map_err(|e| mss_error("boot register", e))? {
                0 => Ok(()),
                _ => Err(Error::Busy),
            }
        };
        quiet(&mut inner.io)?;
        let deadline = crate::time::now_ns().saturating_add(ASSIGN_NS);
        self.touch();
        // SAFETY: reset completed under this lease and the remote's boot register reads 0 (not started).
        unsafe { inner.assign.confirm_mba_to_q6(deadline) }.map_err(|e| mss_error("MBA to remote", e))?;
        quiet(&mut inner.io)?;
        let deadline = crate::time::now_ns().saturating_add(ASSIGN_NS);
        // SAFETY: as above, checked again between the two.
        unsafe { inner.assign.confirm_mba_to_hlos(deadline) }.map_err(|e| mss_error("MBA back", e))?;
        inner.confirmed = true;
        crate::println!("secure-firmware: MBA confirmed");
        Ok(0)
    }

    pub(crate) fn assign(&self, which: u64, to: u64) -> Result<u64, Error> {
        let kind = region(which)?;
        let to = match to {
            sf::OWNER_HLOS => Owners::Hlos,
            sf::OWNER_REMOTE => Owners::Q6,
            sf::OWNER_SHARED => Owners::Shared,
            _ => return Err(Error::InvalidArgs),
        };
        let mut inner = self.inner.lock();
        if !inner.confirmed {
            return Err(Error::Busy);
        }
        let range = match kind {
            Region::Mba => Range::MBA,
            Region::Mpss => Range::MPSS,
            _ => inner.assign.metadata_range().map_err(|e| mss_error("metadata range", e))?,
        };
        let from = inner.assign.owners(kind);
        if from == Owners::Quarantined {
            return Err(Error::Busy);
        }
        let plan = Assignment::new(range, from, to).map_err(|e| mss_error("plan", e))?;
        self.touch();
        let deadline = crate::time::now_ns().saturating_add(ASSIGN_NS);
        inner.assign.apply(&plan, deadline).map_err(|e| mss_error("assign", e))?;
        Ok(0)
    }

    /// `bytes` were copied from the caller.
    pub(crate) fn stage(&self, which: u64, offset: u64, bytes: &[u8]) -> Result<u64, Error> {
        if bytes.is_empty() || bytes.len() as u64 > STAGE_MAX {
            return Err(Error::InvalidArgs);
        }
        let mut inner = self.inner.lock();
        let inner = &mut *inner;
        if !inner.confirmed {
            return Err(Error::Busy);
        }
        match region(which)? {
            Region::Mba if offset == 0 => inner.staging.mba(&inner.assign, bytes).map_err(|e| mss_error("MBA copy", e))?,
            Region::Metadata if offset == 0 => {
                let range = inner.assign.metadata_range().map_err(|e| mss_error("metadata range", e))?;
                inner.assign.stage_metadata(range, bytes).map_err(|e| mss_error("metadata copy", e))?
            }
            Region::Mpss => {
                let segment = qcom_mdt::Segment {
                    index: 0,
                    destination: mss::MPSS_BASE.checked_add(offset).ok_or(Error::InvalidArgs)?,
                    memory_size: bytes.len() as u64,
                    data: bytes.to_vec(),
                };
                inner.staging.segment(&inner.assign, &segment).map_err(|e| mss_error("MPSS copy", e))?
            }
            _ => return Err(Error::InvalidArgs),
        }
        Ok(0)
    }

    pub(crate) fn zero(&self, which: u64, length: u64, offset: u64) -> Result<u64, Error> {
        if region(which)? != Region::Mpss || length == 0 || length > ZERO_MAX {
            return Err(Error::InvalidArgs);
        }
        let mut inner = self.inner.lock();
        let inner = &mut *inner;
        if !inner.confirmed {
            return Err(Error::Busy);
        }
        let segment = qcom_mdt::Segment {
            index: 0,
            destination: mss::MPSS_BASE.checked_add(offset).ok_or(Error::InvalidArgs)?,
            memory_size: length,
            data: alloc::vec::Vec::new(),
        };
        inner.staging.segment(&inner.assign, &segment).map_err(|e| mss_error("MPSS zero", e))?;
        Ok(0)
    }

    pub(crate) fn address(&self, which: u64) -> Result<u64, Error> {
        let inner = self.inner.lock();
        match which {
            sf::REGION_MBA => Ok(mss::MBA_BASE),
            sf::REGION_MPSS => Ok(mss::MPSS_BASE),
            sf::REGION_METADATA => {
                inner.assign.metadata_range().map(Range::base).map_err(|e| mss_error("metadata range", e))
            }
            sf::REGION_SHARE => inner.share.as_ref().map(|s| s.interior).ok_or(Error::NotFound),
            _ => Err(Error::InvalidArgs),
        }
    }

    /// The remote file service's buffer: fresh private uncached memory, its interior shared HLOS+MSS_MSA RW
    /// (R11 msm_sharedmem with qcom,guard-memory), as the kernel's RFSA buffer was.
    pub(crate) fn share(&self) -> Result<Arc<Memory>, Error> {
        let mut inner = self.inner.lock();
        let inner = &mut *inner;
        if let Some(share) = &inner.share {
            return Ok(share.memory.clone());
        }
        if inner._lost.is_some() {
            return Err(Error::Busy);
        }
        let account = inner.process.account.clone();
        let memory = Arc::new(at("share buffer", Memory::dma_noncached_in(share_plan::OWNED_BYTES, account.clone()))?);
        let descriptor = Arc::new(at("share descriptor", Memory::dma_noncached_in(4096, account))?);
        let plan = share_plan::Plan::new(
            memory.dma_noncached_physical().ok_or(Error::AccessDenied)?,
            memory.size(),
            descriptor.dma_noncached_physical().ok_or(Error::AccessDenied)?,
        )
        .map_err(|_| Error::InvalidArgs)?;
        at("share descriptor", descriptor.write(0, plan.bytes()))?;
        let interior = plan.interior();
        let now = crate::time::now_ns();
        let mut call = share_plan::Call::new(plan, now, now.saturating_add(share_plan::CALL_NS)).map_err(|_| Error::TimedOut)?;
        let lane = Serialization::acquire().map_err(|_| Error::Busy)?;
        self.touch();
        let result = (|| {
            while let Some(mut frame) = call.next(crate::time::now_ns()).map_err(|_| Error::TimedOut)? {
                // SAFETY: the fixed MP/ASSIGN frame for this exact plan; the descriptor and buffer are pinned here.
                unsafe { invoke(&mut frame) };
                call.returned(frame, crate::time::now_ns()).map_err(|e| match e {
                    share_plan::Error::Rejected => Error::AccessDenied,
                    share_plan::Error::Deadline => Error::TimedOut,
                    _ => Error::Busy,
                })?;
            }
            if call.shared() { Ok(()) } else { Err(Error::Busy) }
        })();
        if call.lane_releasable() {
            // SAFETY: the call ended definitively (or never issued).
            unsafe { lane.release_definitive() };
        }
        if let Err(e) = result {
            let r = call.last_response();
            crate::println!(
                "secure-firmware: share {e:?} frames={} a0={:016x} a1={:016x}",
                call.frames(),
                r.map_or(0, |r| r[0]),
                r.map_or(0, |r| r[1])
            );
            inner._lost = Some((memory, descriptor));
            return Err(e);
        }
        crate::println!("secure-firmware: file-service buffer shared");
        inner.share = Some(Share { memory: memory.clone(), _descriptor: descriptor, interior });
        Ok(memory)
    }

    pub(crate) fn registers(&self, block: u64) -> Result<Memory, Error> {
        let page = match block {
            sf::QDSP6 => QDSP6_PAGE,
            sf::RMB => RMB_PAGE,
            _ => return Err(Error::InvalidArgs),
        };
        if !DELEGATED.swap(true, Ordering::AcqRel) {
            super::devices::delegate_mmio_window(QDSP6_PAGE, 4096);
            super::devices::delegate_mmio_window(RMB_PAGE, 4096);
        }
        Ok(Memory::device(page, 4096))
    }

    pub(crate) fn interrupt(&self) -> Resource {
        // Rising edge, as the stock tree's tuple says and R11 requests it.
        crate::irq::configure(mss::WATCHDOG_INTID, true);
        Resource { kind: Kind::Irq, base: mss::WATCHDOG_INTID as u64, size: 1 }
    }

    pub(crate) fn state(&self) -> u64 {
        let inner = self.inner.lock();
        let live = (inner.process.live_threads() > 0) as u64;
        let owners = [Region::Mba, Region::Mpss, Region::Metadata].map(|k| owner_code(inner.assign.owners(k)));
        let quarantined = owners.contains(&sf::OWNER_UNKNOWN) as u64;
        live | (inner.reset_done as u64) << 1
            | (inner.confirmed as u64) << 2
            | quarantined << 3
            | owners[0] << 8
            | owners[1] << 16
            | owners[2] << 24
    }
}

#[cfg(not(test))]
unsafe fn invoke(frame: &mut [u64; 8]) {
    let saved: u64;
    // As the kernel's RFSA buffer issued it: R11 scm_call2 runs preemptible; restore the caller's flags exactly.
    unsafe {
        core::arch::asm!("mrs {saved}, daif","msr daifclr, #3","isb",saved=out(reg)saved,options(nostack));
        core::arch::asm!("smc #0",inlateout("x0")frame[0],inlateout("x1")frame[1],inlateout("x2")frame[2],inlateout("x3")frame[3],inlateout("x4")frame[4],inlateout("x5")frame[5],inlateout("x6")frame[6],inlateout("x7")frame[7],clobber_abi("C"),options(nostack));
        core::arch::asm!("msr daif, {saved}","isb",saved=in(reg)saved,options(nostack));
    }
}
#[cfg(test)]
unsafe fn invoke(frame: &mut [u64; 8]) {
    crate::fixture::invoke(frame)
}

/// QCOM_IPC on a QcomIpc resource for the modem (host 1).
pub(crate) fn ipc_check(authority: &Resource) -> Result<(), Error> {
    if authority.kind != Kind::QcomIpc {
        return Err(Error::WrongType);
    }
    if authority.base != 1 || authority.size != 1 {
        return Err(Error::AccessDenied);
    }
    if super::qcom_mss_power::resources().is_none() {
        return Err(Error::NotSupported);
    }
    Ok(())
}

pub(crate) fn ring(bit: u64) -> Result<u64, Error> {
    if !matches!(bit, 12 | 14) {
        return Err(Error::AccessDenied);
    }
    qcom_mss_smem::ring(1 << bit);
    Ok(0)
}

pub(crate) fn allocate(item: u64) -> Result<u64, Error> {
    use wcn3990::smem_owner::HostItem;
    let kind = match item {
        428 => HostItem::Smp2p428,
        478 => HostItem::GlinkDescriptor478,
        479 => HostItem::GlinkTx479,
        _ => return Err(Error::AccessDenied),
    };
    let mut smem = SMEM.lock();
    if smem.is_none() {
        let resources = super::qcom_mss_power::resources().ok_or(Error::NotSupported)?;
        // SAFETY: the admitted no-map SMEM reservation; the kernel's only alias of it (idempotent with MSS_START's).
        let base = unsafe {
            crate::paging::mss::map_mss(crate::paging::mss::MssRange::Smem, resources.reservations())
        }?;
        // SAFETY: the exact fixed alias just mapped.
        *smem = Some(unsafe { qcom_mss_smem::Session::new(base) }.map_err(|_| Error::NotSupported)?);
    }
    let offset = smem.as_ref().ok_or(Error::NotSupported)?.ensure(kind).map_err(|e| {
        crate::println!("qcom-ipc: SMEM item {item} refused {e:?}");
        match e {
            wcn3990::Error::Busy => Error::Busy,
            _ => Error::Busy,
        }
    })?;
    Ok(offset as u64)
}

pub(crate) fn window(part: u64) -> Result<(Memory, bool), Error> {
    use sf::ipc;
    let (offset, bytes, writable) = match part {
        ipc::HEADER => (ipc::HEADER_OFFSET, 4096, false),
        ipc::TABLE => (ipc::TABLE_OFFSET, 4096, false),
        ipc::PAIR => (ipc::PAIR_OFFSET, ipc::PAIR_BYTES, true),
        _ => return Err(Error::InvalidArgs),
    };
    // SAFETY: inside the admitted no-map SMEM reservation (ipc_check), page aligned; the kernel's aliases of it
    // are uncached too, so no cacheable alias exists.
    let memory = unsafe { Memory::firmware_noncached_with(0x8600_0000 + offset, bytes, writable) }?;
    Ok((memory, writable))
}

pub(crate) fn ipc_interrupt() -> Resource {
    // Rising edge, as the stock glink-smem-native-xprt-modem node's tuple says.
    crate::irq::configure(GLINK_INTID, true);
    Resource { kind: Kind::Irq, base: GLINK_INTID as u64, size: 1 }
}
