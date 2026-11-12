// SPDX-License-Identifier: GPL-2.0-only
//! Fixed status-only ABI122 backend. No transport/public epoch is returned.
#[path="qcom_wlfw.rs"]pub(crate) mod wlfw;
#[path="qcom_modem.rs"]pub(crate) mod modem;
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
        crate::println!("qcom-mss: proxy clocks");
        power::mss_proxy_clocks(&self.owned.process, &self.owned.power)
            .map_err(|_| mss::Error::Backend)?;
        self.valid()?;
        crate::println!("qcom-mss: reset clocks");
        power::mss_reset_clocks(&self.owned.process, &self.owned.power)
            .map_err(|_| mss::Error::Backend)?;
        let baseline = self.owned.smem.snapshot_remote(self.owned.epoch)?;
        self.owned.receiver = Some(unsafe { Receiver::before_boot(self.owned.epoch, baseline) }?);
        let mut reset = unsafe { reset::Reset::new() };
        crate::println!("qcom-mss: reset/host SMP2P428");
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
        crate::println!("qcom-mss: reset complete/active clocks");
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
        crate::println!("qcom-mss: confirm MBA HLOS->Q6");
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
        crate::println!("qcom-mss: confirm MBA Q6->HLOS");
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
        // First startup is status-only. No descriptor478/FIFO479 publication or
        // transport epoch is granted by firmware authentication. A separately
        // reviewed transport activation must establish that custody later.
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
fn validate_input_backing(input: &Memory) -> Result<(), Error> {
    // Metadata-only PFN inspection before reading immutable bytes. An input
    // module must not alias the protected output/SMEM reservations whose access
    // receipts do not exist yet. No target page is dereferenced here.
    let pages = input.size().div_ceil(4096);
    for index in 0..pages {
        let physical = input.page_phys(index as usize);
        let end = physical.checked_add(4096).ok_or(Error::OutOfRange)?;
        for (base, bytes) in [
            (mss::MBA_BASE, mss::MBA_BYTES),
            (mss::MPSS_BASE, mss::MPSS_BYTES),
            (0x86000000, 0x200000),
            (0x8df00000, 0x100000),
        ] {
            if physical < base + bytes && base < end {
                return Err(Error::AccessDenied);
            }
        }
    }
    Ok(())
}
fn stage<T>(name: &str, result: Result<T, Error>) -> Result<T, Error> {
    result.inspect_err(|error| crate::println!("qcom-mss: refused {name} {error:?}"))
}
fn convert(_: mss::Error) -> Error {
    Error::Busy
}
/// Honor the source FSM's poll interval without repeatedly allocating/reading
/// remote SMEM during the wait. No hardware access is performed here. The next
/// service_events checks the sticky IRQ plus current SMP2P before any effect.
fn wait_before_poll(
    wake_us: u64,
    deadline_ns: u64,
    mut clock: impl FnMut() -> u64,
) -> mss::Result<()> {
    let wake_ns = wake_us.checked_mul(1000).ok_or(mss::Error::Overflow)?;
    let mut previous = clock();
    for _ in 0..1_000_000 {
        let now = clock();
        if now < previous {
            return Err(mss::Error::Epoch);
        }
        if now >= deadline_ns {
            return Err(mss::Error::Deadline);
        }
        if now >= wake_ns {
            return Ok(());
        }
        previous = now;
        core::hint::spin_loop();
    }
    Err(mss::Error::Deadline)
}
/// Root dispatch must first validate the fixed MSS_START authority, process
/// WRITE rights and exactly immutable MBA/bundle handles. No PA/PAS/VMID operand.
pub(super) fn start(
    process: &Arc<Process>,
    authority: &Resource,
    mba: Arc<Memory>,
    bundle: Arc<Memory>,
) -> Result<(), Error> {
    if wlfw::rfsa::transaction_busy(){return Err(Error::Busy)}
    // The backend repeats authority validation before lease/QMP observation.
    // Rights are checked by the syscall boundary; Resource itself stores none.
    if authority.kind != crate::resource::Kind::MssStart {
        return Err(Error::WrongType);
    }
    if authority.base != 1 || authority.size != 1 {
        return Err(Error::AccessDenied);
    }
    let power = stage("power owner", power::mss_lease_for(process))?;
    stage("power recheck", power.verify_mss_owner(process))?;
    let resources = stage("power resources", power::mss_resources(process, &power))?;
    if USED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(Error::Busy);
    }
    if !mba.is_immutable()
        || mba.writable()
        || !bundle.is_immutable()
        || bundle.writable()
        || mba.size() == 0
        || mba.size() > 1 << 20
        || bundle.size() > mss::bundle::MAX_BYTES as u64
    {
        return Err(Error::InvalidArgs);
    }
    stage("MBA input backing", validate_input_backing(&mba))?;
    stage("bundle input backing", validate_input_backing(&bundle))?;
    let mut mba_bytes = vec![0; mba.size() as usize];
    stage("MBA read", mba.read(0, &mut mba_bytes))?;
    let mut bundle_bytes = vec![0; bundle.size() as usize];
    stage("bundle read", bundle.read(0, &mut bundle_bytes))?;
    let mba_image = mss::immutable::mba(&mba_bytes).map_err(convert)?;
    let firmware = mss::immutable::modem(&bundle_bytes)
        .map_err(convert)?
        .firmware(mba_image)
        .map_err(convert)?;
    drop(bundle_bytes);
    drop(mba_bytes);
    let metadata = Arc::new(stage(
        "private metadata",
        Memory::dma_noncached(firmware.metadata_allocation_bytes()),
    )?);
    let guard = stage("finite guard", qcom_watchdog_runtime::borrow_mss())?;
    let deadline = guard.deadline();
    stage(
        "finite guard deadline",
        guard.verify_deadline(crate::time::now_ns(), deadline),
    )?;
    let watchdog = stage("watchdog bind", unsafe { Watchdog::bind(&resources) })?;
    stage("watchdog quiet", watchdog.verify_quiet())?;
    // All range mappings are fixed enums. Full current FDT/exclusion/AT admission
    // must pass before this operation reaches its first reset/SMEM/secure write.
    let mba_map = stage("MBA mapping", unsafe {
        crate::paging::mss::map_mss(crate::paging::mss::MssRange::Mba, resources.reservations())
    })?;
    let mpss_map = stage("MPSS mapping", unsafe {
        crate::paging::mss::map_mss(crate::paging::mss::MssRange::Mpss, resources.reservations())
    })?;
    let smem_map = stage("SMEM mapping", unsafe {
        crate::paging::mss::map_mss(crate::paging::mss::MssRange::Smem, resources.reservations())
    })?;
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
    crate::println!("qcom-mss: admitted finite startup deadline_ns={deadline}");
    if let Err(error) = backend.prepare() {
        crate::println!("qcom-mss: preparation failed {error:?}; owners retained");
        return Err(convert(error));
    }
    let startup = unsafe { Startup::from_prepared_epoch(backend, firmware, range, epoch) }
        .map_err(convert)?;
    let mut session = Box::new(Session { startup, epoch });
    let mut reported = None;
    for _ in 0..1_000_000 {
        if let Err(error) = session.startup.service_events() {
            crate::println!(
                "qcom-mss: events failed phase={:?} {error:?}; owners retained",
                session.startup.phase()
            );
            *RETAINED.lock() = Some(session);
            return Err(Error::Busy);
        }
        let phase = session.startup.phase();
        if reported != Some(phase)
            && matches!(
                phase,
                startup::Phase::StageMba
                    | startup::Phase::ProgramMba
                    | startup::Phase::Pbl
                    | startup::Phase::MbaReady
                    | startup::Phase::MetadataAuth
                    | startup::Phase::MpssShared
                    | startup::Phase::ImageAuth
                    | startup::Phase::StartReady
                    | startup::Phase::MbaToHlos
            )
        {
            crate::println!("qcom-mss: phase {phase:?}");
            reported = Some(phase);
        }
        match session.startup.step(crate::time::now_ns() / 1000) {
            Progress::Running => {
                let completed = session.startup.complete_running().map_err(convert);
                *RETAINED.lock() = Some(session);
                completed?;
                crate::println!("qcom-mss: authentication4/fresh-ready; private session retained");
                return Ok(());
            }
            Progress::Quarantined(error) => {
                crate::println!("qcom-mss: failed phase={phase:?} {error:?}; owners retained");
                *RETAINED.lock() = Some(session);
                return Err(Error::Busy);
            }
            Progress::Waiting { wake_at_us } => {
                if let Err(error) = wait_before_poll(wake_at_us, deadline, crate::time::now_ns) {
                    crate::println!(
                        "qcom-mss: wait failed phase={phase:?} {error:?}; owners retained"
                    );
                    session.startup.quarantine_external();
                    *RETAINED.lock() = Some(session);
                    return Err(convert(error));
                }
            }
            _ => core::hint::spin_loop(),
        }
    }
    session.startup.quarantine_external();
    crate::println!("qcom-mss: step ceiling; owners retained");
    *RETAINED.lock() = Some(session);
    Err(Error::TimedOut)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn poll_wait_obeys_source_interval_absolute_deadline_and_stopped_clock_bound() {
        let mut now = 0;
        let mut samples = 0;
        assert_eq!(
            wait_before_poll(1000, 2_000_000, || {
                samples += 1;
                now += 100_000;
                now
            }),
            Ok(())
        );
        assert!(now >= 1_000_000 && samples < 20);
        assert_eq!(
            wait_before_poll(1000, 500_000, || 500_000),
            Err(mss::Error::Deadline)
        );
        assert_eq!(
            wait_before_poll(1, 2_000_000, || 0),
            Err(mss::Error::Deadline)
        );
        let mut values = [100, 99].into_iter();
        assert_eq!(
            wait_before_poll(1, 2_000_000, || values.next().unwrap()),
            Err(mss::Error::Epoch)
        );
        assert_eq!(
            wait_before_poll(u64::MAX, u64::MAX, || 0),
            Err(mss::Error::Overflow)
        );
    }
}

/// Attach the QRTR edge to a modem that is still the one we started, once.
///
/// Four facts have to hold before an edge may be reached: the actual process
/// owns the modem power, the modem's own watchdog is quiet, the SMP2P receiver
/// still reports the qualified ready modem of this epoch, and the caller's
/// finite watchdog window is still open. The Wi-Fi discovery loop was checking
/// them inline at the point it attached. They live here instead, so that the
/// next caller - a modem session that never ran Wi-Fi discovery - reaches the
/// edge on the same evidence Wi-Fi needed, and cannot pass a version of the
/// checks that has quietly lost one of them.
fn attach(owned: &mut Owned, process: &Arc<Process>, guard: &FiniteGuard) -> Result<(), Error> {
    stage(
        "attach: actual process owns modem power, modem watchdog quiet, receiver ready",
        wlfw::preflight(owned, process),
    )?;
    stage(
        "attach: no edge attached yet",
        if owned.glink.is_some() {
            Err(Error::Busy)
        } else {
            Ok(())
        },
    )?;
    stage(
        "attach: the bounded window this runs inside is still open",
        guard.verify_deadline(crate::time::now_ns(), guard.deadline()),
    )?;
    // SAFETY: four facts, all checked above. `preflight` establishes that the
    // actual process owns the modem power, that the modem's own watchdog is
    // quiet, and that the SMP2P receiver reports the qualified, ready modem this
    // epoch started. `verify_deadline` establishes the fourth: the finite
    // watchdog window this call runs inside has not passed. Nothing here renews
    // that window - it belongs to the caller's borrow, and this is where its
    // bound is checked before the edge is reached through it.
    let epoch = unsafe { wcn3990::smem_owner::Epoch::authenticated_glink(owned.epoch) }
        .map_err(wlfw::convert)?;
    owned.glink = Some(stage(
        "attach: edge on the authenticated SMEM partition",
        Glink::attach(&owned.smem, epoch).map_err(wlfw::convert),
    )?);
    Ok(())
}

/// The same receipts `attach` names, reached by a caller that has a process and
/// a bounded window instead of a running discovery: the QRTR edge of a modem a
/// locator client wants to talk to, with no Wi-Fi in sight.
///
/// Returns the epoch the edge was attached on. The link carries it because the
/// edge belongs to that epoch, not because a caller chose a number: every later
/// byte through it is presented against the same one.
pub(crate) fn glink_attach(process: &Arc<Process>, guard: &FiniteGuard) -> Result<u64, Error> {
    let mut retained = RETAINED.lock();
    let session = retained.as_mut().ok_or(Error::NotSupported)?;
    let epoch = session.epoch;
    let backend = session.startup.running_backend().map_err(convert)?;
    if !Arc::ptr_eq(process, &backend.owned.process) {
        return Err(Error::AccessDenied);
    }
    attach(&mut *backend.owned, process, guard)?;
    Ok(epoch)
}

pub(crate) fn with_glink<T>(
    process: &Arc<Process>,
    epoch: u64,
    operation: impl FnOnce(&mut Glink) -> wcn3990::Result<T>,
) -> Result<T, Error> {
    if wlfw::rfsa::transaction_busy(){return Err(Error::Busy)}
    let mut retained=RETAINED.lock();
    if wlfw::rfsa::transaction_busy(){return Err(Error::Busy)}
    let session=retained.as_mut().ok_or_else(||if wlfw::rfsa::transaction_busy(){Error::Busy}else{Error::NotSupported})?;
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
