// SPDX-License-Identifier: GPL-2.0-only
//! Fixed ABI122 backend. No registration/dispatch or physical call is wired here.
use super::{
    qcom_mss_assign::Assignments,
    qcom_mss_io::Mmio,
    qcom_mss_irq::Watchdog,
    qcom_mss_smem::{Glink, Session as Smem, Smp2p},
    qcom_mss_staging::Staging,
    qcom_power as power,
    qcom_watchdog_runtime::{self, FiniteGuard},
};
use crate::{memory::Memory, process::Process, resource::Resource};
use alloc::{boxed::Box, sync::Arc, vec};
use core::{
    mem::ManuallyDrop,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
use dross_abi::Error;
use qcom_mss::{
    self as mss,
    assign::{Assignment, Range},
    bundle::Bundle,
    reset,
    smp2p::Receiver,
    startup::{self, Power, Progress, Startup},
};
use spin::Mutex;
static USED: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicU64 = AtomicU64::new(1);
static RETAINED: Mutex<Option<Box<Session>>> = Mutex::new(None);
pub(super) struct Session {
    startup: Startup<Backend>,
    epoch: u64,
}
struct Owned {
    process: Arc<Process>,
    power: power::LeaseArc,
    guard: FiniteGuard,
    watchdog: Watchdog,
    deadline: u64,
    _mba: Arc<Memory>,
    _bundle: Arc<Memory>,
    io: Mmio,
    assign: Assignments,
    staging: Staging,
    smem: Smem,
    smp: Option<Smp2p>,
    receiver: Option<Receiver>,
    glink: Option<Glink>,
    proxy_transferred: bool,
    epoch: u64,
}
struct Backend {
    owned: ManuallyDrop<Owned>,
}
impl Backend {
    fn valid(&self) -> mss::Result<()> {
        self.owned
            .power
            .verify_mss_owner(&self.owned.process)
            .map_err(|_| mss::Error::Backend)?;
        self.owned
            .guard
            .verify_deadline(crate::time::now_ns(), self.owned.deadline)
            .map_err(|_| mss::Error::Deadline)?;
        self.owned
            .watchdog
            .verify_quiet()
            .map_err(|_| mss::Error::Remote(-1))
    }
    fn prepare(&mut self) -> mss::Result<()> {
        let result = self.prepare_steps();
        if result.is_err() {
            self.owned.assign.quarantine();
        }
        result
    }
    fn prepare_steps(&mut self) -> mss::Result<()> {
        self.valid()?;
        power::mss_proxy_clocks(&self.owned.process, &self.owned.power)
            .map_err(|_| mss::Error::Backend)?;
        self.valid()?;
        power::mss_reset_clocks(&self.owned.process, &self.owned.power)
            .map_err(|_| mss::Error::Backend)?;
        let baseline = self.owned.smem.snapshot_remote(self.owned.epoch)?;
        self.owned.receiver = Some(unsafe { Receiver::before_boot(self.owned.epoch, baseline) }?);
        let mut reset = unsafe { reset::Reset::new() };
        let mut initialized = false;
        let mut completed = false;
        for _ in 0..1_000_000 {
            self.valid()?;
            if reset.phase() == reset::Phase::RestartClear && !initialized {
                // Reset remains asserted after the actual202us settle. Previous remote is
                // now quiescent; only this fresh owner may initialize the host publication.
                let epoch =
                    unsafe { wcn3990::smem_owner::Epoch::mss_preparation(self.owned.epoch) }
                        .map_err(|_| mss::Error::Epoch)?;
                let scope = self
                    .owned
                    .smem
                    .allocate(epoch)
                    .map_err(|_| mss::Error::Backend)?;
                let mut smp =
                    Smp2p::from_scope(scope, self.owned.epoch).map_err(|_| mss::Error::Backend)?;
                smp.initialize()?;
                self.owned.smp = Some(smp);
                initialized = true;
            }
            if reset.step(&mut self.owned.io, crate::time::now_ns() / 1000)?
                == reset::Progress::Complete
            {
                completed = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !completed || !initialized {
            return Err(mss::Error::Deadline);
        }
        self.valid()?;
        unsafe { power::mss_reset_completed(&self.owned.process, &self.owned.power) }
            .map_err(|_| mss::Error::Backend)?;
        power::mss_active_clocks(&self.owned.process, &self.owned.power)
            .map_err(|_| mss::Error::Backend)?;
        // Intentional warm-handoff confirmation beyond literal Linux order.
        // No CPU touches MBA until both fixed secure ownership transfers return.
        self.valid()?;
        if self
            .owned
            .io
            .read_mss(startup::Block::Qdsp, startup::BOOT_START)?
            != 0
        {
            return Err(mss::Error::State);
        }
        let deadline = self.owned.deadline;
        unsafe { self.owned.assign.confirm_mba_to_q6(deadline) }?;
        self.valid()?;
        if self
            .owned
            .io
            .read_mss(startup::Block::Qdsp, startup::BOOT_START)?
            != 0
        {
            return Err(mss::Error::State);
        }
        unsafe { self.owned.assign.confirm_mba_to_hlos(deadline) }?;
        self.valid()?;
        Ok(())
    }
}
impl startup::Backend for Backend {
    fn quarantine(&mut self) {
        self.owned.assign.quarantine();
    }
    fn power(&mut self, operation: Power, epoch: u64) -> mss::Result<()> {
        self.valid()?;
        if epoch != self.owned.epoch {
            return Err(mss::Error::Epoch);
        }
        if operation != Power::ReleaseProxyAfterHandover {
            return Err(mss::Error::State);
        }
        unsafe { power::mss_transfer_proxy(&self.owned.process, &self.owned.power) }
            .map_err(|_| mss::Error::Backend)?;
        self.owned.proxy_transferred = true;
        Ok(())
    }
    fn read(&mut self, b: startup::Block, o: u32) -> mss::Result<u32> {
        self.valid()?;
        self.owned.io.read_mss(b, o)
    }
    fn write(&mut self, b: startup::Block, o: u32, v: u32) -> mss::Result<()> {
        self.valid()?;
        self.owned.io.write_mss(b, o, v)
    }
    fn stage_mba(&mut self, bytes: &[u8]) -> mss::Result<()> {
        self.valid()?;
        let inner = &mut *self.owned;
        inner.staging.mba(&inner.assign, bytes)
    }
    fn stage_metadata(&mut self, r: Range, bytes: &[u8]) -> mss::Result<()> {
        self.valid()?;
        self.owned.assign.stage_metadata(r, bytes)
    }
    fn stage_segment(&mut self, s: &qcom_mdt::Segment) -> mss::Result<()> {
        self.valid()?;
        let inner = &mut *self.owned;
        inner.staging.segment(&inner.assign, s)
    }
    fn assign(&mut self, p: &Assignment) -> mss::Result<()> {
        self.valid()?;
        let deadline = self.owned.deadline;
        self.owned.assign.apply(p, deadline)
    }
    fn complete_running(&mut self) -> mss::Result<()> {
        self.valid()?;
        let epoch = unsafe { wcn3990::smem_owner::Epoch::authenticated_glink(self.owned.epoch) }
            .map_err(|_| mss::Error::Epoch)?;
        let glink = Glink::attach(&self.owned.smem, epoch).map_err(|_| mss::Error::Backend)?;
        self.owned.glink = Some(glink);
        self.owned
            .guard
            .complete_after_healthy_operation()
            .map_err(|_| mss::Error::Uncertain)
    }
    fn events(&mut self, epoch: u64) -> mss::Result<[Option<startup::Event>; 5]> {
        if epoch != self.owned.epoch {
            return Err(mss::Error::Epoch);
        }
        if self.owned.watchdog.seen() {
            return Ok([Some(startup::Event::Watchdog), None, None, None, None]);
        }
        self.valid()?;
        if epoch != self.owned.epoch {
            return Err(mss::Error::Epoch);
        }
        let inner = &mut *self.owned;
        let effects = inner.smp.as_mut().ok_or(mss::Error::State)?.observe(
            &inner.smem,
            inner.receiver.as_mut().ok_or(mss::Error::State)?,
        )?;
        if effects.restart {
            return Err(mss::Error::Uncertain);
        }
        Ok(effects.events())
    }
}
fn convert(_: mss::Error) -> Error {
    Error::Busy
}
/// Root dispatch must first validate the fixed MSS_START authority, process
/// WRITE rights and exactly immutable MBA/bundle handles. No PA/PAS/VMID operand.
pub(super) fn start(
    process: &Arc<Process>,
    _authority: &Resource,
    mba: Arc<Memory>,
    bundle: Arc<Memory>,
) -> Result<u64, Error> {
    let power = power::mss_lease_for(process)?;
    power.verify_mss_owner(process)?;
    let resources = power::mss_resources(process, &power)?;
    if USED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(Error::Busy);
    }
    if !mba.is_immutable()
        || !bundle.is_immutable()
        || mba.size() == 0
        || mba.size() > 1 << 20
        || bundle.size() > mss::bundle::MAX_BYTES as u64
    {
        return Err(Error::InvalidArgs);
    }
    let mut mba_bytes = vec![0; mba.size() as usize];
    mba.read(0, &mut mba_bytes)?;
    let mut bundle_bytes = vec![0; bundle.size() as usize];
    bundle.read(0, &mut bundle_bytes)?;
    let firmware = Bundle::parse(&bundle_bytes)
        .map_err(convert)?
        .firmware(&mba_bytes)
        .map_err(convert)?;
    let metadata = Arc::new(Memory::dma_noncached(firmware.metadata_allocation_bytes())?);
    let guard = qcom_watchdog_runtime::borrow_mss()?;
    let deadline = guard.deadline();
    guard.verify_deadline(crate::time::now_ns(), deadline)?;
    let watchdog = unsafe { Watchdog::bind(&resources) }?;
    watchdog.verify_quiet()?;
    // All range mappings are fixed enums. Full current FDT/exclusion/AT admission
    // must pass before this operation reaches its first reset/SMEM/secure write.
    let mba_map = unsafe { crate::paging::mss::map_mss(crate::paging::mss::MssRange::Mba) }?;
    let mpss_map = unsafe { crate::paging::mss::map_mss(crate::paging::mss::MssRange::Mpss) }?;
    let smem_map = unsafe { crate::paging::mss::map_mss(crate::paging::mss::MssRange::Smem) }?;
    let epoch = NEXT.fetch_add(1, Ordering::AcqRel);
    if epoch == 0 {
        return Err(Error::Busy);
    }
    let assign = unsafe { Assignments::new(metadata, power.clone()) }.map_err(convert)?;
    let range = assign.metadata_range().map_err(convert)?;
    // Owned has no automatic Drop. Every actual lease/guard/privateNC/input remains
    // pinned from this point through issued failure or system reset.
    let mut backend = Backend {
        owned: ManuallyDrop::new(Owned {
            process: process.clone(),
            power,
            guard,
            watchdog,
            deadline,
            _mba: mba,
            _bundle: bundle,
            io: unsafe { Mmio::new(resources) },
            assign,
            staging: unsafe { Staging::new(mba_map, mpss_map) }.map_err(convert)?,
            smem: unsafe { Smem::new(smem_map) }.map_err(|_| Error::NotSupported)?,
            smp: None,
            receiver: None,
            glink: None,
            proxy_transferred: false,
            epoch,
        }),
    };
    backend.prepare().map_err(convert)?;
    let startup = unsafe { Startup::from_prepared_epoch(backend, firmware, range, epoch) }
        .map_err(convert)?;
    let mut session = Box::new(Session { startup, epoch });
    for _ in 0..1_000_000 {
        if session.startup.service_events().is_err() {
            *RETAINED.lock() = Some(session);
            return Err(Error::Busy);
        }
        match session.startup.step(crate::time::now_ns() / 1000) {
            Progress::Running => {
                let completed = session.startup.complete_running().map_err(convert);
                *RETAINED.lock() = Some(session);
                completed?;
                return Ok(epoch);
            }
            Progress::Quarantined(_) => {
                *RETAINED.lock() = Some(session);
                return Err(Error::Busy);
            }
            _ => core::hint::spin_loop(),
        }
    }
    session.startup.quarantine_external();
    *RETAINED.lock() = Some(session);
    Err(Error::TimedOut)
}

fn with_glink<T>(
    process: &Arc<Process>,
    epoch: u64,
    operation: impl FnOnce(&mut Glink) -> wcn3990::Result<T>,
) -> Result<T, Error> {
    let mut retained = RETAINED.lock();
    let session = retained.as_mut().ok_or(Error::NotSupported)?;
    if session.epoch != epoch {
        return Err(Error::AccessDenied);
    }
    let backend = session.startup.running_backend().map_err(convert)?;
    if !Arc::ptr_eq(process, &backend.owned.process) {
        return Err(Error::AccessDenied);
    }
    backend.owned.power.verify_mss_owner(process)?;
    if backend.owned.watchdog.seen() {
        session.startup.quarantine_external();
        return Err(Error::Busy);
    }
    // Startup guard is already complete. Runtime uses the retained actual power,
    // fixed epoch and live peer evidence; it never renews the startup WDT borrow.
    let inner = &mut *backend.owned;
    let effects = match inner
        .smp
        .as_mut()
        .ok_or(Error::Busy)?
        .observe(&inner.smem, inner.receiver.as_mut().ok_or(Error::Busy)?)
    {
        Ok(effects) => effects,
        Err(_) => {
            session.startup.quarantine_external();
            return Err(Error::Busy);
        }
    };
    if effects.restart || effects.rising & 1 != 0 {
        session.startup.quarantine_external();
        return Err(Error::Busy);
    }
    if effects.rising & 4 != 0 && !inner.proxy_transferred {
        unsafe { power::mss_transfer_proxy(process, &inner.power) }?;
        inner.proxy_transferred = true;
    }
    let glink = inner.glink.as_mut().ok_or(Error::Busy)?;
    match glink.refresh_rx(&inner.smem) {
        Ok(_) => {}
        Err(wcn3990::Error::Busy) => return Err(Error::Busy),
        Err(_) => {
            session.startup.quarantine_external();
            return Err(Error::Busy);
        }
    }
    match operation(glink) {
        Ok(value) => Ok(value),
        Err(wcn3990::Error::Busy) => Err(Error::Busy),
        Err(wcn3990::Error::Length) => Err(Error::InvalidArgs),
        Err(_) => {
            session.startup.quarantine_external();
            Err(Error::Busy)
        }
    }
}
/// These typed kernel entry points require dispatcher-owned session capability
/// rights in addition to the actual process/epoch/lease check here. None accepts
/// a physical address, descriptor offset, raw index or arbitrary IPC mask.
pub(super) fn glink_write(process: &Arc<Process>, epoch: u64, bytes: &[u8]) -> Result<(), Error> {
    with_glink(process, epoch, |edge| edge.write(bytes))
}
pub(super) fn glink_peek(
    process: &Arc<Process>,
    epoch: u64,
    offset: usize,
    bytes: usize,
) -> Result<alloc::vec::Vec<u8>, Error> {
    with_glink(process, epoch, |edge| edge.peek(offset, bytes))
}
pub(super) fn glink_consume(process: &Arc<Process>, epoch: u64, bytes: usize) -> Result<(), Error> {
    with_glink(process, epoch, |edge| edge.consume(bytes))
}
pub(super) fn glink_indices(
    process: &Arc<Process>,
    epoch: u64,
) -> Result<wcn3990::glink_edge::Indices, Error> {
    with_glink(process, epoch, |edge| edge.indices())
}
