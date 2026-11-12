// SPDX-License-Identifier: GPL-2.0-only
//! Fixed WLFW discovery under the retained qcom_mss_session owner.
//! Every protocol frame goes through the retained MSS owner's scoped GLINK edge.
use super::super::{
    qcom_mss_io,
    qcom_mss_smem::Glink,
    qcom_rmtfs::{Backing, attachment::Claim},
    qcom_watchdog_runtime::{self, FiniteGuard},
};
#[path = "qcom_wlan_asset.rs"]
mod asset;
use super::{Owned, RETAINED};
use crate::memory::Memory;
use crate::{
    ipc::Notification,
    irq::Interrupt,
    process::Process,
    resource::{Kind, Resource},
};
use alloc::{sync::Arc, vec::Vec};
use core::{
    mem::ManuallyDrop,
    sync::atomic::{AtomicBool, Ordering},
};
use dross_abi::Error;
use qcom_platform::publication::{Attempt, Owner as PublicationOwner, Publication};
use spin::Mutex;
use wcn3990::{
    self as wlan,
    discovery::{Edge, firmware::FirmwareDiscovery},
    qrtr::Server,
    smem_owner::Epoch,
};
const SOURCE: u32 = 481;
static USED: AtomicBool = AtomicBool::new(false);
static METADATA: Mutex<Option<Metadata>> = Mutex::new(None);
static LINK: Mutex<Option<Arc<Session>>> = Mutex::new(None);
#[derive(Clone, Copy)]
struct Metadata {
    rfsa: rfsa::Metadata,
}
fn prop(n: &fdt::node::FdtNode<'_, '_>, name: &str, value: &[u8]) -> bool {
    n.property(name).is_some_and(|p| p.value == value)
}
fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, value: &[u32]) -> bool {
    n.property(name).is_some_and(|p| {
        p.value.len() == value.len() * 4
            && p.value
                .chunks_exact(4)
                .zip(value)
                .all(|(a, b)| a == b.to_be_bytes())
    })
}
fn admit(tree: &fdt::Fdt<'_>) -> Result<Metadata, Error> {
    let _mss = qcom_mss_io::admit(tree)?;
    let edge = tree
        .find_node("/soc/qcom,glink-smem-native-xprt-modem@86000000")
        .ok_or(Error::NotSupported)?;
    let router = tree
        .find_node("/soc/qcom,ipc_router_modem_xprt")
        .ok_or(Error::NotSupported)?;
    if !prop(&edge, "compatible", b"qcom,glink-smem-native-xprt\0")
        || !cells(&edge, "reg", &[0x86000000, 0x200000, 0x1799000c, 4])
        || !prop(&edge, "reg-names", b"smem\0irq-reg-base\0")
        || !cells(&edge, "qcom,irq-mask", &[0x1000])
        || !cells(&edge, "interrupts", &[0, 449, 1])
        || !prop(&edge, "label", b"mpss\0")
        || !prop(&router, "compatible", b"qcom,ipc_router_glink_xprt\0")
        || !prop(&router, "qcom,ch-name", b"IPCRTR\0")
        || !prop(&router, "qcom,xprt-remote", b"mpss\0")
        || !prop(&router, "qcom,glink-xprt", b"smem\0")
        || !cells(&router, "qcom,xprt-linkid", &[1])
        || !cells(&router, "qcom,xprt-version", &[1])
        || !prop(&router, "qcom,fragmented-data", b"")
    {
        return Err(Error::NotSupported);
    }
    Ok(Metadata {
        rfsa: rfsa::Metadata::admit(tree)?,
    })
}
/// Metadata only; optional failure does not change the already admitted MSS owner.
pub(crate) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let proof = admit(tree)?;
    let mut slot = METADATA.lock();
    if slot.is_some() {
        return Err(Error::Busy);
    }
    *slot = Some(proof);
    Ok(())
}
struct Doorbell {
    binding: ManuallyDrop<Interrupt>,
    notification: ManuallyDrop<Arc<Notification>>,
}
impl Doorbell {
    fn bind(_: Metadata) -> Result<Self, Error> {
        let notification = Arc::new(Notification::new()?);
        let binding = Interrupt::bind(SOURCE, 0, notification.clone(), 1)?;
        let owner = Self {
            binding: ManuallyDrop::new(binding),
            notification: ManuallyDrop::new(notification),
        };
        crate::irq::configure(SOURCE, true);
        Ok(owner)
    }
    fn rearm(&self) {
        // Take only our private wakeup bits, then ACK only this bound source.
        // An IRQ racing IAR/mask/signal is either still latched or re-delivered.
        // FIFO polling remains authoritative even when edge notifications coalesce.
        let _ = self.notification.take_pending_bits();
        self.binding.ack();
    }
}
struct Runtime {
    protocol: FirmwareDiscovery<asset::Module, native_files::Files>,
    rfsa: Arc<rfsa::Buffer>,
    claim: Arc<Claim>,
    doorbell: Doorbell,
    guard: ManuallyDrop<FiniteGuard>,
    deadline: u64,
    discovered: Option<Server>,
}
/// Opaque current-process capability. Its epoch/address are never ABI operands.
pub(crate) struct Session {
    process: Arc<Process>,
    epoch: u64,
    publication: Publication,
    runtime: Mutex<ManuallyDrop<Runtime>>,
}
struct Published(Arc<Session>);
impl PublicationOwner for Published {
    fn publication(&self) -> &Publication {
        &self.0.publication
    }
}
pub(crate) struct Acquisition {
    attempt: Attempt<Published>,
}
impl Drop for Acquisition {
    fn drop(&mut self) {
        // Includes process-exit/stale reservation cancellation before the final
        // callback is invoked. Restored input handles cannot reopen this claim.
        if self.attempt.pending_fresh() {
            self.attempt.owner().0.runtime.lock().claim.poison();
        }
    }
}
impl Acquisition {
    pub(crate) fn session(&self) -> Arc<Session> {
        self.attempt.owner().0.clone()
    }
    /// Called only after the real process handle entry has been installed.
    pub(crate) fn complete_after_install(mut self) -> Result<(), Error> {
        let session = self.session();
        let mut runtime = session.runtime.lock();
        session.check_process(&session.process)?;
        if rfsa::transaction_busy(){return Err(Error::Busy)}
        let mut retained = RETAINED.lock();
        if rfsa::transaction_busy(){return Err(Error::Busy)}
        let mss = retained.as_mut().ok_or_else(||if rfsa::transaction_busy(){Error::Busy}else{Error::AccessDenied})?;
        if mss.epoch != session.epoch {
            return Err(Error::AccessDenied);
        }
        let backend = mss.startup.running_backend().map_err(mss_error)?;
        live(&mut backend.owned, &session.process)?;
        runtime
            .guard
            .verify_deadline(crate::time::now_ns(), runtime.deadline)?;
        if runtime.discovered.is_none() || runtime.protocol.server() != runtime.discovered {
            return Err(Error::Busy);
        }
        let receipt = runtime.rfsa.receipt_owned(
            &mut backend.owned,
            &session.process,
            &runtime.guard,
            runtime.deadline,
        )?;
        runtime.claim.complete(receipt)?;
        if let Err(e) = runtime.guard.complete_after_healthy_operation() {
            runtime.claim.poison();
            return Err(e);
        }
        // SAFETY: actual process entry is installed; exclusive retained owner
        // has real service advertisement, current MSS/power and healthy guard.
        let result = unsafe {
            self.attempt
                .finish_after_guard_and_install()
                .map_err(|_| Error::Busy)
        };
        if result.is_err() {
            runtime.claim.poison()
        }
        result
    }
}
impl Session {
    fn check_process(&self, p: &Arc<Process>) -> Result<(), Error> {
        if !Arc::ptr_eq(p, &self.process) {
            return Err(Error::AccessDenied);
        }
        if self.publication.quarantined() {
            return Err(Error::Busy);
        }
        Ok(())
    }
    pub(crate) fn verify(&self, p: &Arc<Process>) -> Result<(), Error> {
        self.check_process(p)?;
        if !self.publication.ready() {
            return Err(Error::Busy);
        }
        if rfsa::transaction_busy(){return Err(Error::Busy)}
        let mut retained = RETAINED.lock();
        if rfsa::transaction_busy(){return Err(Error::Busy)}
        let mss = retained.as_mut().ok_or_else(||if rfsa::transaction_busy(){Error::Busy}else{Error::AccessDenied})?;
        if mss.epoch != self.epoch {
            return Err(Error::AccessDenied);
        }
        let backend = mss.startup.running_backend().map_err(mss_error)?;
        preflight(&backend.owned, p)
    }
}
fn at<T>(stage: &str, result: Result<T, Error>) -> Result<T, Error> {
    result.inspect_err(|e| {
        crate::println!("qcom-wlfw: refused {stage} {e:?}");
    })
}
fn convert(e: wlan::Error) -> Error {
    crate::println!("qcom-wlfw: transport/protocol raw={e:?}");
    match e {
        wlan::Error::Busy => Error::Busy,
        wlan::Error::Length | wlan::Error::Range => Error::InvalidArgs,
        _ => Error::Busy,
    }
}
fn mss_error(e: qcom_mss::Error) -> Error {
    crate::println!("qcom-wlfw: MSS/poll raw={e:?}");
    Error::Busy
}
fn preflight(owned: &Owned, process: &Arc<Process>) -> Result<(), Error> {
    if !Arc::ptr_eq(process, &owned.process) {
        return Err(Error::AccessDenied);
    }
    owned.power.verify_mss_owner(process)?;
    owned.watchdog.verify_quiet()?;
    if !owned.receiver.as_ref().is_some_and(|r| r.qualified_ready()) {
        return Err(Error::Busy);
    }
    Ok(())
}
fn live(owned: &mut Owned, process: &Arc<Process>) -> Result<(), Error> {
    if !Arc::ptr_eq(process, &owned.process) {
        return at("live process", Err(Error::AccessDenied));
    }
    at("live power", owned.power.verify_mss_owner(process))?;
    at("live modem watchdog", owned.watchdog.verify_quiet())?;
    let smp = at("live SMP2P owner", owned.smp.as_mut().ok_or(Error::Busy))?;
    let receiver = at(
        "live receiver owner",
        owned.receiver.as_mut().ok_or(Error::Busy),
    )?;
    let effects = at(
        "live SMP2P observation",
        smp.observe(&owned.smem, receiver).map_err(mss_error),
    )?;
    if effects.restart
        || effects.rising & 1 != 0
        || !effects.qualified
        || !owned.receiver.as_ref().is_some_and(|r| r.qualified_ready())
    {
        crate::println!(
            "qcom-wlfw: live state restart={} rising={:08x} qualified={}",
            effects.restart,
            effects.rising,
            effects.qualified
        );
        if effects.rising & 1 != 0 {
            match owned.smem.crash_reason(160) {
                Ok(r) => match r.text {
                    Some(text) => crate::println!(
                        "qcom-wlfw: modem fatal ({}): {}",
                        r.place,
                        text.iter()
                            .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' })
                            .collect::<alloc::string::String>()
                    ),
                    None => {
                        for (place, ids) in &r.ids {
                            crate::println!("qcom-wlfw: modem fatal, no 421 in {place} items {ids:?}");
                        }
                    }
                },
                Err(e) => crate::println!("qcom-wlfw: modem fatal, reason unread {e:?}"),
            }
        }
        return Err(Error::Busy);
    }
    if effects.rising & 4 != 0 && !owned.proxy_transferred {
        at("live proxy transfer", unsafe {
            super::super::qcom_power::mss_transfer_proxy(process, &owned.power)
        })?;
        owned.proxy_transferred = true;
    }
    Ok(())
}
struct Scoped<'a> {
    owned: &'a mut Owned,
    guard: &'a FiniteGuard,
    deadline: u64,
    process: &'a Arc<Process>,
    rfsa: &'a rfsa::Buffer,
    file_deadline: Option<u64>,
}
impl Scoped<'_> {
    fn check(&self) -> wlan::Result<()> {
        self.guard
            .verify_deadline(crate::time::now_ns(), self.deadline)
            .map_err(|e| {
                crate::println!("qcom-wlfw: edge guard {e:?}");
                wlan::Error::Uncertain
            })?;
        self.owned
            .power
            .verify_mss_owner(self.process)
            .map_err(|e| {
                crate::println!("qcom-wlfw: edge power {e:?}");
                wlan::Error::Uncertain
            })?;
        self.owned.watchdog.verify_quiet().map_err(|e| {
            crate::println!("qcom-wlfw: edge modem watchdog {e:?}");
            wlan::Error::Uncertain
        })
    }
    fn glink(&mut self) -> wlan::Result<&mut Glink> {
        self.check()?;
        self.owned.glink.as_mut().ok_or(wlan::Error::Missing)
    }
}
impl Edge for Scoped<'_> {
    fn write(&mut self, b: &[u8]) -> wlan::Result<()> {
        self.glink()?.write(b)
    }
    fn read_notification(&mut self) -> wlan::Result<()> {
        self.glink()?.read_notification()
    }
    fn available(&mut self) -> wlan::Result<usize> {
        self.glink()?.rx_available()
    }
    fn peek(&mut self, o: usize, n: usize) -> wlan::Result<Vec<u8>> {
        self.glink()?.peek(o, n)
    }
    fn consume(&mut self, n: usize) -> wlan::Result<()> {
        self.glink()?.consume(n)
    }
    fn kick(&mut self) -> wlan::Result<()> {
        self.glink()?.kick()
    }
}
/// Same-process120->122->123. No source/port/epoch/range/provider parameter.
pub(crate) fn acquire(
    process: &Arc<Process>,
    authority: &Resource,
    wlan: Arc<Memory>,
    backing: Arc<Backing>,
) -> Result<Acquisition, Error> {
    if authority.kind != Kind::WlfwDiscovery {
        return Err(Error::WrongType);
    }
    if authority.base != 1 || authority.size != 1 {
        return Err(Error::AccessDenied);
    }
    let metadata = (*METADATA.lock()).ok_or(Error::NotSupported)?;
    let epoch = {
        if rfsa::transaction_busy(){return Err(Error::Busy)}
        let mut retained = RETAINED.lock();
        if rfsa::transaction_busy(){return Err(Error::Busy)}
        let mss = retained.as_mut().ok_or_else(||if rfsa::transaction_busy(){Error::Busy}else{Error::AccessDenied})?;
        let backend = mss.startup.running_backend().map_err(mss_error)?;
        preflight(&backend.owned, process)?;
        mss.epoch
    };
    let firmware = at("exact immutable wlanmdsp", asset::verify(wlan))?;
    if USED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(Error::Busy);
    }
    let claim = Claim::prepare(process, backing)?;
    let session_result = (|| {
        let guard = at(
            "finite6s window",
            qcom_watchdog_runtime::borrow_wlfw_discovery(),
        )?;
        let deadline = guard.deadline();
        guard.verify_deadline(crate::time::now_ns(), deadline)?;
        let doorbell = at("IRQ481 bind", Doorbell::bind(metadata))?;
        let rfsa = at(
            "fixed RFSA shared factory",
            rfsa::acquire(&metadata.rfsa, process, Arc::new(firmware.clone()), &guard),
        )?;
        claim.bind(process, rfsa.clone(), &guard)?;
        let files = native_files::Files::new(claim.clone())?;
        Ok(Arc::new(Session {
            process: process.clone(),
            epoch,
            publication: Publication::new(),
            runtime: Mutex::new(ManuallyDrop::new(Runtime {
                protocol: FirmwareDiscovery::new(firmware, files).map_err(convert)?,
                rfsa,
                claim: claim.clone(),
                doorbell,
                guard: ManuallyDrop::new(guard),
                deadline,
                discovered: None,
            })),
        }))
    })();
    let session = match session_result {
        Ok(session) => session,
        Err(e) => {
            claim.poison();
            return Err(e);
        }
    };
    *LINK.lock() = Some(session.clone());
    let attempt = Attempt::new(Published(session.clone()), true);
    // Install the permanent owner before the first allocator/index mutation.
    let result = discover(&session);
    if let Err(error) = result {
        session.publication.quarantine();
        let runtime = session.runtime.lock();
        runtime.claim.poison();
        let observed = runtime.protocol.observed();
        let firmware=runtime.protocol.firmware_observed();
        crate::println!("qcom-wlfw: firmware {:?}",firmware);
        crate::println!(
            "qcom-wlfw: discovery failed {error:?} rx={} tx={} cmd={:?} hello={} last={:?}; custody retained",
            observed.rx,
            observed.tx,
            observed.command,
            observed.hello,
            observed.last_server
        );
        crate::println!(
            "qcom-wlfw: now={} deadline={} ads={} services={:016x}:{:016x} higher={} wlfw={:?}",
            crate::time::now_ns(),
            runtime.deadline,
            observed.servers,
            observed.services[1],
            observed.services[0],
            observed.higher_services,
            observed.wlfw
        );
        // Last, compact and failure-only, so the causal metadata stays on camera.
        crate::println!("qcom-wlfw: fail-stage={} glink={:?}",firmware.failure_stage,firmware.last_glink);
        if let Some(packet)=firmware.last_parsed_packet{crate::println!("qcom-wlfw: qrtr{} {}:{} ->{}:{} n={} qmi={:?}",packet.kind,packet.source.node,packet.source.port,packet.destination.node,packet.destination.port,packet.bytes,packet.qmi);}
        let files=firmware.files_diagnostic;
        crate::println!("qcom-wlfw: files={} failed={} expectedR={:?} RF={:?} refused-alloc={:?} iovec={:x?}",files.stage,files.failed,files.expected_rmtfs,files.expected_rfsa,files.refused_alloc,files.iovec);
        if let Some(request)=files.request{crate::println!("qcom-wlfw: attempt{} {}:{} n={} qmi={:?}",request.local,request.peer.node,request.peer.port,request.bytes,request.header);}
        return Err(error);
    }
    Ok(Acquisition { attempt })
}
fn discover(session: &Arc<Session>) -> Result<(), Error> {
    let mut runtime = session.runtime.lock();
    if rfsa::transaction_busy(){return Err(Error::Busy)}
        let mut retained = RETAINED.lock();
        if rfsa::transaction_busy(){return Err(Error::Busy)}
    let mss = retained.as_mut().ok_or_else(||if rfsa::transaction_busy(){Error::Busy}else{Error::AccessDenied})?;
    if mss.epoch != session.epoch {
        return Err(Error::AccessDenied);
    }
    let backend = mss.startup.running_backend().map_err(mss_error)?;
    at(
        "initial live receipt",
        live(&mut backend.owned, &session.process),
    )?;
    runtime
        .guard
        .verify_deadline(crate::time::now_ns(), runtime.deadline)?;
    if backend.owned.glink.is_some() {
        return Err(Error::Busy);
    }
    // SAFETY: real retained auth4/fresh-ready receipt and live actual epoch,
    // power, quiet watchdog and independent finite guard checked above.
    let epoch = unsafe { Epoch::authenticated_glink(session.epoch) }.map_err(convert)?;
    backend.owned.glink = Some(at(
        "scoped478/479 allocation",
        Glink::attach(&backend.owned.smem, epoch).map_err(convert),
    )?);
    crate::println!("qcom-wlfw: scoped GLINK478/479 attached; IRQ481 bound");
    runtime.protocol.begin().map_err(convert)?;
    let mut phase = runtime.protocol.state();
    for _ in 0..1_000_000 {
        session.check_process(&session.process)?;
        at(
            "loop live receipt",
            live(&mut backend.owned, &session.process),
        )?;
        runtime
            .guard
            .verify_deadline(crate::time::now_ns(), runtime.deadline)?;
        {
            let inner = &mut *backend.owned;
            inner
                .glink
                .as_mut()
                .ok_or(Error::Busy)?
                .refresh_rx(&inner.smem)
                .map_err(convert)?;
        }
        runtime.doorbell.rearm();
        let inner = &mut **runtime;
        let mut edge = Scoped {
            owned: &mut backend.owned,
            guard: &inner.guard,
            deadline: inner.deadline,
            process: &session.process,
            rfsa: &inner.rfsa,
            file_deadline: None,
        };
        if let Some(server) = inner.protocol.poll(&mut edge).map_err(convert)? {
            crate::println!(
                "qcom-wlfw: service={:x} instance={:x} node={} port={}",
                server.service,
                server.instance,
                server.address.node,
                server.address.port
            );
            crate::println!(
                "qcom-wlfw: firmware {:?}",
                inner.protocol.firmware_observed()
            );
            inner.discovered = Some(server);
            return Ok(());
        }
        if inner.protocol.state() != phase {
            phase = inner.protocol.state();
            crate::println!("qcom-wlfw: {phase:?}");
        }
        at(
            "poll wait",
            super::wait_before_poll(
                crate::time::now_ns() / 1000 + 1000,
                inner.deadline,
                crate::time::now_ns,
            )
            .map_err(mss_error),
        )?;
    }
    Err(Error::TimedOut)
}

#[path = "qcom_rmtfs_services.rs"]
mod native_files;
#[path = "qcom_rfsa_buffer.rs"]
pub(crate) mod rfsa;

impl wlan::file_service::Memory for Scoped<'_> {
    fn begin(&mut self) -> wlan::Result<()> {
        self.check()?;
        let deadline = crate::time::now_ns()
            .saturating_add(250_000_000)
            .min(self.deadline);
        self.rfsa
            .verify_owned(self.owned, self.process, self.guard, deadline)
            .map_err(|_| wlan::Error::Uncertain)?;
        self.file_deadline = Some(deadline);
        Ok(())
    }
    fn read(&mut self, offset: usize, out: &mut [u8]) -> wlan::Result<()> {
        let deadline = self.file_deadline.ok_or(wlan::Error::Uncertain)?;
        self.rfsa
            .read_owned(self.owned, self.process, self.guard, deadline, offset, out)
            .map_err(|_| wlan::Error::Uncertain)
    }
    fn write(&mut self, offset: usize, bytes: &[u8]) -> wlan::Result<()> {
        let deadline = self.file_deadline.ok_or(wlan::Error::Uncertain)?;
        self.rfsa
            .write_owned(
                self.owned,
                self.process,
                self.guard,
                deadline,
                offset,
                bytes,
            )
            .map_err(|_| wlan::Error::Uncertain)
    }
    fn end(&mut self) -> wlan::Result<()> {
        let deadline = self.file_deadline.take().ok_or(wlan::Error::Uncertain)?;
        self.rfsa
            .verify_owned(self.owned, self.process, self.guard, deadline)
            .map_err(|_| wlan::Error::Uncertain)
    }
}
