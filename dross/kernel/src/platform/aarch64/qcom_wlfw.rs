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
use qcom_mss::assign::{Assignment, Owners as AssignOwners, Range as AssignRange, WLAN_MSA_BASE, WLAN_MSA_BYTES};
use wcn3990::{
    self as wlan,
    discovery::{Edge, firmware::FirmwareDiscovery},
    handshake::{Action, Observed as HandshakeObserved, Stage},
    qrtr::Server,
    snoc::regs,
    wlfw::MsaRange,
};
use dross_abi::io;
const SOURCE: u32 = 481;
/// Time kept after the WLFW start-up deadline for its report and completion checks.
const HANDSHAKE_MARGIN_NS: u64 = 300_000_000;
static USED: AtomicBool = AtomicBool::new(false);
/// WLAN mission mode is on: the copy engines are powered and configured, and the Wi-Fi owner (a user service,
/// user/qcom-wland) may map their registers and make the stream-0x40 SMMU domain. Never cleared: the WLAN firmware
/// runs until reset.
static MISSION: AtomicBool = AtomicBool::new(false);
static METADATA: Mutex<Option<Metadata>> = Mutex::new(None);
static LINK: Mutex<Option<Arc<Session>>> = Mutex::new(None);
#[derive(Clone, Copy)]
struct Metadata {
    rfsa: rfsa::Metadata,
    /// The stock qcom,icnss node, its supplies and the WLAN membase are admitted.
    wlan: bool,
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
    // MSA_INFO offers the one no-map wlan_msa_mem reservation (stock
    // wlan_fw_region@0x8df00000, mainline wlan-msa@8df00000), as ath10k does.
    let reserved = tree.find_node("/reserved-memory").ok_or(Error::NotSupported)?;
    let mut msa = reserved.children().filter(|n| {
        n.property("no-map").is_some()
            && n.reg().is_some_and(|mut r| {
                r.next().is_some_and(|r| {
                    r.starting_address as u64 == WLAN_MSA_BASE && r.size == Some(WLAN_MSA_BYTES as usize)
                }) && r.next().is_none()
            })
    });
    if msa.next().is_none() || msa.next().is_some() {
        return Err(Error::NotSupported);
    }
    let wlan = admit_wlan(tree)
        .inspect_err(|e| crate::println!("wlan: qcom,icnss metadata refused {e:?}"))
        .is_ok();
    Ok(Metadata {
        rfsa: rfsa::Metadata::admit(tree)?,
        wlan,
    })
}
/// The stock R11 qcom,icnss node ABL hands over: WLAN membase, the twelve CE
/// interrupts (SPI414-425), Apps SMMU stream 0x40/1 and the four supplies the
/// rail plan votes (qcom_platform::wlan). Metadata only; no MMIO.
fn admit_wlan(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let node = tree
        .find_node("/soc/qcom,icnss@18800000")
        .ok_or(Error::NotSupported)?;
    let irqs: Vec<u32> = (414..426).flat_map(|spi| [0, spi, 0]).collect();
    if !prop(&node, "compatible", b"qcom,icnss\0")
        || !cells(
            &node,
            "reg",
            &[regs::MEMBASE as u32, regs::MEMBASE_BYTES as u32, 0xa0000000, 0x10000000, 0xb0000000, 0x10000],
        )
        || !cells(&node, "interrupts", &irqs)
        || !node
            .property("iommus")
            .is_some_and(|p| p.value.len() == 12 && p.value[4..] == [0, 0, 0, 0x40, 0, 0, 0, 1])
        || !cells(&node, "qcom,wlan-msa-memory", &[0x100000])
    {
        return Err(Error::NotSupported);
    }
    for (supply, owner, rail, name) in [
        ("vdd-0.8-cx-mx-supply", "/soc/rpmh-regulator-ldoa5", "regulator-l5", "ldoa5"),
        ("vdd-1.8-xo-supply", "/soc/rpmh-regulator-ldoa7", "regulator-l7", "ldoa7"),
        ("vdd-1.3-rfa-supply", "/soc/rpmh-regulator-ldoa17", "regulator-l17", "ldoa17"),
        ("vdd-3.3-ch0-supply", "/soc/rpmh-regulator-ldoa25", "regulator-l25", "ldoa25"),
    ] {
        let id = node
            .property(supply)
            .and_then(|p| p.as_usize())
            .filter(|v| *v <= u32::MAX as usize)
            .ok_or(Error::NotSupported)? as u32;
        let owner = tree.find_node(owner).ok_or(Error::NotSupported)?;
        let mut resource = alloc::vec::Vec::from(name.as_bytes());
        resource.push(0);
        if !prop(&owner, "qcom,resource-name", &resource)
            || !prop(&owner, "qcom,regulator-type", b"pmic4-ldo\0")
            || !owner.children().any(|c| c.name == rail && cells(&c, "phandle", &[id]))
        {
            return Err(Error::NotSupported);
        }
    }
    if crate::mem::overlaps_ram(regs::MEMBASE, regs::MEMBASE_BYTES)
        || crate::mem::allocator_overlaps_releasable(regs::MEMBASE, regs::MEMBASE_BYTES)?
    {
        return Err(Error::AccessDenied);
    }
    Ok(())
}
/// The admitted WLAN membase stays kernel-only: no physical capability maps it.
pub(crate) fn kernel_mmio_owned(_base: u64, _bytes: u64) -> bool {
    // The WLAN block (MEMBASE) is the Wi-Fi owner's, mapped only once mission mode is on (`wlan_window`).
    false
}
/// Whether [base, base+bytes) touches the WLAN block, whose registers hang the bus while it is unpowered.
pub(crate) fn wlan_window(base: u64, bytes: u64) -> bool {
    let end = base.checked_add(bytes).unwrap_or(u64::MAX);
    base < regs::MEMBASE + regs::MEMBASE_BYTES && end > regs::MEMBASE
}
/// Ok once WLAN mission mode is on (the Wi-Fi owner may map the WLAN block and make its DMA domain); ShouldWait
/// before, while the modem and WLFW start, and NotSupported where the board has no admitted WLAN.
pub(crate) fn wlan_ready() -> Result<(), Error> {
    if !METADATA.lock().is_some_and(|m| m.wlan) {
        return Err(Error::NotSupported);
    }
    if MISSION.load(Ordering::Acquire) { Ok(()) } else { Err(Error::ShouldWait) }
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
    /// Whether the modem has rung since the last `rearm`: delivered (our
    /// bits, or the source still masked) or pending at the distributor.
    fn rung(&self) -> bool {
        self.notification.pending() || self.binding.pending().unwrap_or(false)
    }
    /// Wait at most `POLL_WAIT_NS` for the next poll, ending as soon as the
    /// modem rings. The FIFO stays authoritative; this only ends the wait.
    fn wait(&self, deadline: u64) -> Result<(), Error> {
        let start = crate::time::now_ns();
        let wake = start.saturating_add(POLL_WAIT_NS);
        let mut previous = start;
        for _ in 0..1_000_000 {
            let now = crate::time::now_ns();
            if now < previous || now >= deadline {
                return Err(Error::TimedOut);
            }
            if now >= wake || self.rung() {
                return Ok(());
            }
            previous = now;
            core::hint::spin_loop();
        }
        Err(Error::TimedOut)
    }
}
/// The longest wait between discovery polls when nothing has moved. A poll
/// that read or wrote a frame is followed by another at once.
const POLL_WAIT_NS: u64 = 1_000_000;
struct Runtime {
    protocol: FirmwareDiscovery<asset::Module, native_files::Files>,
    board: asset::Board,
    rfsa: Arc<rfsa::Buffer>,
    claim: Arc<Claim>,
    doorbell: Doorbell,
    guard: ManuallyDrop<FiniteGuard>,
    deadline: u64,
    discovered: Option<Server>,
    polling: Polling,
}
/// Where the discovery loop's time goes until the WLFW service appears.
#[derive(Clone, Copy, Default)]
struct Polling {
    polls: u32,
    poll_ns: u64,
    wait_ns: u64,
}
/// One line for the TFTP part of discovery: printed when the WLFW service
/// appears, or when discovery fails.
fn tftp_summary(runtime: &Runtime) {
    let f = runtime.protocol.firmware_observed();
    let q = runtime.protocol.observed();
    let (t, p) = (f.tftp, runtime.polling);
    let asked = f.last_request.unwrap_or_default();
    crate::println!(
        "qcom-wlfw: tftp requests={} refused={} finished={} sent={} bytes; last asked blksize={:?} wsize={:?} timeoutms={:?}; \
         blocks={} acks={} ack-wait={}us (max {}) answer={}us (max {}) intents={} in {}us; glink rx={} tx={}; \
         {} polls, {}us polling, {}us waiting",
        f.requests, f.rejected, f.finished, f.sent_bytes, asked.blksize, asked.wsize, asked.timeoutms,
        t.blocks, t.acks, t.ack_wait_ns / 1000, t.ack_wait_max_ns / 1000, t.answer_ns / 1000, t.answer_max_ns / 1000,
        t.intent_requests, t.intent_ns / 1000, q.rx, q.tx, p.polls, p.poll_ns / 1000, p.wait_ns / 1000
    );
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
        at("loop: process still alive", session.check_process(&session.process))?;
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
pub(super) fn at<T>(stage: &str, result: Result<T, Error>) -> Result<T, Error> {
    result.inspect_err(|e| {
        crate::println!("qcom-wlfw: refused {stage} {e:?}");
    })
}
pub(super) fn convert(e: wlan::Error) -> Error {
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
pub(super) fn preflight(owned: &Owned, process: &Arc<Process>) -> Result<(), Error> {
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
    timing: FileTiming,
    /// When ownership was last fully checked (guard, modem power and its AOP mailbox, modem watchdog, SMP2P).
    checked: core::cell::Cell<u64>,
}
/// A full ownership check cost 1.55 ms on the 6T (results/oneplus-6t/port-20261112/console-10.log), and edge and
/// file operations made one or more each: a 2 MiB read made 128. Between full checks no more than this passes; every
/// access still checks identity, epoch and its deadline, and a file request always checks fully at its begin and end.
const RECHECK_NS: u64 = 20_000_000;
/// Where one file request's time goes, measured on the phone (fajita-wifi-2 and the 6's in-dwc3d gate used 152 ms of
/// a 250 ms window on the first 2 MiB read with nothing to say where).
#[derive(Default)]
struct FileTiming {
    begun: u64,
    /// One full ownership check: the begin's, and its parts (guard, modem power, modem watchdog).
    check: u64,
    parts: [u64; 3],
    /// The service's steps, in order: (name, time since the previous mark or the begin).
    steps: [(&'static str, u64); 4],
    count: usize,
    last: u64,
    writes: (u32, u64),
    reads: (u32, u64),
}
impl Scoped<'_> {
    /// Whether the next access should check fully: none yet, or the last is RECHECK_NS old.
    fn due(&self) -> bool {
        let last = self.checked.get();
        last == 0 || crate::time::now_ns().saturating_sub(last) >= RECHECK_NS
    }
    fn check(&self) -> wlan::Result<()> {
        if !self.due() {
            return if crate::time::now_ns() < self.deadline { Ok(()) } else { Err(wlan::Error::Uncertain) };
        }
        self.check_fully()?;
        self.checked.set(crate::time::now_ns());
        Ok(())
    }
    fn check_fully(&self) -> wlan::Result<()> {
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
    fn now(&self) -> u64 {
        crate::time::now_ns()
    }
}
/// Same-process120->122->123. No source/port/epoch/range/provider parameter.
pub(crate) fn acquire(
    process: &Arc<Process>,
    authority: &Resource,
    wlan: Arc<Memory>,
    board: Arc<Memory>,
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
    let board = at("exact immutable board data", asset::verify_board(board))?;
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
                board,
                rfsa,
                claim: claim.clone(),
                doorbell,
                guard: ManuallyDrop::new(guard),
                deadline,
                discovered: None,
                polling: Polling::default(),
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
        if let Some(handshake) = runtime.protocol.handshake() {
            // Discovery passed; keep the start-up report as the last lines on screen.
            let announced = runtime.protocol.observed();
            census(&announced);
            report(&handshake.observed(), &runtime.protocol.firmware_observed(), Some(error));
            return Err(error);
        }
        let observed = runtime.protocol.observed();
        let firmware=runtime.protocol.firmware_observed();
        census(&observed);
        tftp_summary(&runtime);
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
        if let Some(packet)=firmware.last_parsed_packet{crate::println!("qcom-wlfw: qrtr{} {}:{} ->{}:{} n={} qmi={:?}",packet.kind,packet.source.node,packet.source.port,packet.destination.node,packet.destination.port,packet.bytes,packet.qmi);}
        let files=firmware.files_diagnostic;
        crate::println!("qcom-wlfw: files={} failed={} expectedR={:?} RF={:?} refused-alloc={:?} iovec={:x?}",files.stage,files.failed,files.expected_rmtfs,files.expected_rfsa,files.refused_alloc,files.iovec);
        if let Some(request)=files.request{crate::println!("qcom-wlfw: attempt{} {}:{} n={} qmi={:?}",request.local,request.peer.node,request.peer.port,request.bytes,request.header);}
        // Last, so it is still on screen when the photo is taken (from #2035's
        // d38b2ee2). `stage` and `raw` describe the protocol's last step; a
        // refusal from the kernel loop itself is named by its own "refused" line.
        crate::println!(
            "qcom-wlfw: FAIL {error:?} stage={:?} raw={:?} glink={:?}",
            firmware.failure_stage,
            firmware.raw,
            firmware.last_glink
        );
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
    // The four facts the attachment rests on - modem power, a quiet modem
    // watchdog, the ready receiver of this epoch, and this run's own bounded
    // window - are checked inside `attach`, which is now the only place that
    // attaches an edge. It names the one that failed.
    super::attach(&mut backend.owned, &session.process, &runtime.guard)?;
    crate::println!("qcom-wlfw: scoped GLINK478/479 attached; IRQ481 bound");
    runtime.protocol.begin().map_err(convert)?;
    let mut phase = runtime.protocol.state();
    let mut stage = Stage::Register;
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
            // An edge that is gone is not a busy edge; say which of the two
            // happened rather than returning the same word for both.
            let glink = at("loop: edge still held", inner.glink.as_mut().ok_or(Error::Busy))?;
            at("loop: refresh rx", glink.refresh_rx(&inner.smem).map_err(convert))?;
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
            timing: Default::default(),
            checked: Default::default(),
        };
        let polled = crate::time::now_ns();
        let moved = inner.protocol.observed();
        let found = inner.protocol.poll(&mut edge).map_err(convert)?;
        drop(edge);
        if inner.discovered.is_none() {
            inner.polling.polls += 1;
            inner.polling.poll_ns += crate::time::now_ns().saturating_sub(polled);
            if let Some(server) = found {
                tftp_summary(inner);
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
                let now = crate::time::now_ns();
                let grant = MsaRange::new(WLAN_MSA_BASE, WLAN_MSA_BYTES as u32).map_err(convert)?;
                let end = inner.deadline.saturating_sub(HANDSHAKE_MARGIN_NS);
                // Named: on phone/gps this refusal (Correlation, a run that
                // published without becoming Found) cost gates 3 to 8.
                at("begin handshake", inner.protocol.begin_handshake(grant, now, end).map_err(convert))?;
                crate::println!("wlfw-qmi: start window={}ms", (end.saturating_sub(now)) / 1_000_000);
                stage = Stage::Register;
            }
        } else {
            if inner.protocol.server() != inner.discovered {
                crate::println!("wlfw-qmi: WLFW service left during start-up");
                return Err(Error::PeerClosed);
            }
            let now = crate::time::now_ns();
            // A failure is recorded in the handshake and reported by acquire's error path.
            // Named, and with its raw value. This line was `.map_err(|_|
            // Error::Busy)`: every reason the start-up could refuse - a
            // transport fault, a bad TLV, an expired window, a QMI message the
            // modem did not like - arrived at the caller as the same bare
            // `Busy`, printed nothing, set no `raw` on either side, and left
            // `failure_stage` at whatever the last discovery step had set.
            // That is the exact shape gates 6 and 7 reported: a clean pair of
            // GLINK tables, a firmware transfer complete, and a `Busy` with
            // nothing to explain it.
            let action = at(
                "handshake/next",
                inner.protocol.handshake_next(now).map_err(convert),
            )?;
            let observed = inner.protocol.handshake().map(|h| h.observed()).unwrap_or_default();
            if observed.stage != stage {
                for done in Stage::ALL.into_iter().filter(|s| (stage..observed.stage).contains(s)) {
                    progress(done, &observed);
                }
                stage = observed.stage;
            }
            match action {
                Action::Wait | Action::Send(_) => {}
                Action::PowerUp => {
                    // ath10k_hw_power_on: rails and reference clock before WLAN_CFG.
                    if !(*METADATA.lock()).is_some_and(|m| m.wlan) {
                        crate::println!("wlan-power: no admitted qcom,icnss node");
                        return Err(Error::NotSupported);
                    }
                    at(
                        "WLAN rails",
                        super::super::qcom_power::mss_wlan_rails(&session.process, &backend.owned.power),
                    )?;
                    let now = crate::time::now_ns();
                    inner.protocol.handshake_mut().ok_or(Error::Busy)?.powered(now).map_err(convert)?;
                    continue;
                }
                Action::Ready => {
                    // Mission mode is on. Linux continues with ath10k_ce_alloc_rri and
                    // init_pipes: here the Wi-Fi owner does, a user service with the
                    // WLAN block, its interrupts and the stream-0x40 SMMU group as grants
                    // (qcom.rs), from now on. First, read-only checks of the CE block.
                    ce_report(ce_probe());
                    smmu_report();
                    // Read-only Apps namespace inventory for choosing an own bank and
                    // VMID for stream 0x40. Page holds never pass the start-up end,
                    // so the report and completion keep their margin.
                    let end = inner.deadline.saturating_sub(HANDSHAKE_MARGIN_NS);
                    let hold = || hold_page(crate::time::now_ns, end);
                    if let Err(e) = crate::iommu::apps_inventory_report(hold) {
                        crate::println!("ns: inventory refused {e:?}");
                    }
                    let announced = inner.protocol.observed();
                    census(&announced);
                    report(&observed, &inner.protocol.firmware_observed(), None);
                    MISSION.store(true, Ordering::Release);
                    return Ok(());
                }
                Action::Assign(region) => {
                    let to = if region.secure { AssignOwners::Wlan } else { AssignOwners::WlanCe };
                    let plan = AssignRange::wlan_msa(region.base, u64::from(region.size))
                        .and_then(|range| Assignment::new(range, AssignOwners::Hlos, to))
                        .map_err(mss_error)?;
                    // SAFETY-relevant order: live MSS, power, watchdog and guard were
                    // verified this iteration; MSA_READY waits for this receipt.
                    at(
                        "MSA assignment",
                        backend.owned.assign.apply_wlan_msa(&plan, inner.deadline).map_err(mss_error),
                    )?;
                    inner.protocol.handshake_mut().ok_or(Error::Busy)?.assigned(region).map_err(convert)?;
                    continue;
                }
                Action::Board(id) => {
                    let Ok(data) = inner.board.select(id) else {
                        crate::println!("wlfw-qmi: no exact board data for board_id {id:#x}");
                        return Err(Error::NotFound);
                    };
                    if let Some(name) = wlan::board_data::name(id) {
                        crate::println!("wlfw-qmi: board data {}", core::str::from_utf8(&name).unwrap_or("?"));
                    }
                    inner.protocol.handshake_mut().ok_or(Error::Busy)?.board(data).map_err(convert)?;
                    continue;
                }
            }
        }
        if inner.protocol.state() != phase {
            phase = inner.protocol.state();
            crate::println!("qcom-wlfw: {phase:?}");
        }
        let waited = crate::time::now_ns();
        let after = inner.protocol.observed();
        if (after.rx, after.tx) == (moved.rx, moved.tx) {
            at("poll wait", inner.doorbell.wait(inner.deadline))?;
        }
        if inner.discovered.is_none() {
            inner.polling.wait_ns += crate::time::now_ns().saturating_sub(waited);
        }
    }
    Err(Error::TimedOut)
}

/// One line per completed WLFW start-up step, with the values it produced.
fn progress(from: Stage, o: &HandshakeObserved) {
    let ms = crate::time::now_ns().saturating_sub(o.started) / 1_000_000;
    match from {
        Stage::Register => crate::println!("wlfw-qmi: ind ok fw_status={:?} t={ms}ms", o.fw_status),
        Stage::HostCap => crate::println!("wlfw-qmi: host-cap supported={:?}", o.host_cap_supported),
        Stage::MsaInfo => {
            for r in o.regions.iter().flatten() {
                crate::println!("wlfw-qmi: msa {:#x}+{:#x} secure={}", r.base, r.size, r.secure);
            }
        }
        Stage::MsaAssign => crate::println!("wlfw-qmi: msa assigned {}", o.assigned),
        Stage::MsaReady => crate::println!("wlfw-qmi: msa-ready error={:?}", o.msa_ready_error),
        Stage::Capabilities => {
            if let Some(i) = o.identity {
                crate::println!(
                    "wlfw-qmi: cap chip={:#x}/{:#x} board={:#x} soc={:x?} fw={:x?}",
                    i.chip_id,
                    i.chip_family,
                    i.board_id,
                    i.soc_id,
                    i.fw_version
                );
            }
        }
        Stage::MsaReadyInd => crate::println!("wlfw-qmi: msa-ready-ind t={ms}ms"),
        Stage::BoardData => crate::println!(
            "wlfw-qmi: bdf sent {}/{} tolerated={:?}",
            o.board_sent,
            o.board_segments,
            o.board_tolerated
        ),
        Stage::CalReport => crate::println!("wlfw-qmi: cal-report error={:?}", o.cal_error),
        Stage::FwReadyInd => crate::println!(
            "wlfw-qmi: PASS FW_READY t={}ms",
            o.fw_ready_at.unwrap_or(o.started).saturating_sub(o.started) / 1_000_000
        ),
        Stage::PowerUp => {
            let mut line = alloc::string::String::from("wlan-power: on");
            for (name, mv) in qcom_platform::wlan::RAILS {
                line.push_str(&alloc::format!(" {name} {mv}mV"));
            }
            crate::println!("{line} HPM, {}", qcom_platform::wlan::CLOCK);
        }
        Stage::WlanConfig => crate::println!(
            "wlan-mode: config ok ce={} svc={} shadow={} t={ms}ms",
            wlan::snoc::TARGET_CE_CONFIG.len(),
            wlan::snoc::SERVICE_TO_CE.len(),
            wlan::snoc::SHADOW.len()
        ),
        Stage::WlanMode | Stage::Ready => {}
    }
}
/// Read-only first contact with the CE block after mission mode: per CE the
/// words ath10k reads or programs next (sizes, CTRL1, read indices). No write.
fn ce_probe() -> [[u32; 5]; regs::CE_COUNT as usize] {
    let base = crate::mem::map_mmio(regs::MEMBASE + u64::from(regs::CE0), u64::from(regs::CE_COUNT) * 0x1000);
    let mut out = [[0; 5]; regs::CE_COUNT as usize];
    for (n, row) in out.iter_mut().enumerate() {
        for (word, offset) in row.iter_mut().zip(regs::PROBE) {
            *word = io::read32(base + n as u64 * 0x1000 + u64::from(offset));
        }
    }
    out
}
fn ce_report(ce: [[u32; 5]; regs::CE_COUNT as usize]) {
    let column = |i: usize, hex: bool| {
        ce.iter()
            .map(|row| if hex { alloc::format!("{:08x}", row[i]) } else { alloc::format!("{:x}", row[i]) })
            .collect::<Vec<_>>()
    };
    let ctrl1 = column(2, true);
    crate::println!("wlan-ce: ctrl1 0-5 {}", ctrl1[..6].join(" "));
    crate::println!("wlan-ce: ctrl1 6-11 {}", ctrl1[6..].join(" "));
    crate::println!("wlan-ce: size sr {} dr {}", column(0, false).join(","), column(1, false).join(","));
    crate::println!("wlan-ce: rri sr {} dr {}", column(3, false).join(","), column(4, false).join(","));
}
/// Camera hold between console pages: up to PAGE_HOLD_NS, never past `end`.
/// CPU counter only, with an iteration backstop; no device access.
const PAGE_HOLD_NS: u64 = 400_000_000;
fn hold_page(mut now: impl FnMut() -> u64, end: u64) {
    let stop = now().saturating_add(PAGE_HOLD_NS).min(end);
    for _ in 0..200_000_000u64 {
        if now() >= stop {
            return;
        }
        core::hint::spin_loop();
    }
}
/// Whether any Apps SMMU stream match exists for the WLAN CE master (SID 0x40).
fn smmu_report() {
    match crate::iommu::apps_stream_matches(0x40) {
        Ok((control, matches)) if matches.is_empty() => crate::println!(
            "wlan-ce: SID 0x40 no SMR; sCR0={control:08x} unmatched={}",
            if control & (1 << 10) != 0 { "fault" } else { "bypass" }
        ),
        Ok((control, matches)) => {
            for (index, smr, s2cr) in matches {
                crate::println!("wlan-ce: SID 0x40 SMR{index}={smr:08x} S2CR={s2cr:08x} sCR0={control:08x}");
            }
        }
        Err(e) => crate::println!("wlan-ce: SID 0x40 SMMU read refused {e:?}"),
    }
}
/// Final compact result: the last console lines the camera must read.
/// What the modem announced, printed on every path. The service census is a
/// question of its own (a later stage needs to know whether the location
/// service is there at all), and a run that ends early still has to say what
/// it saw. The bitmap covers services up to 127; the count above it is the
/// announcements that were outside that range.
fn census(o: &wlan::discovery::Observed) {
    use core::fmt::Write;
    crate::println!("qrtr-census: ads={} beyond={}", o.servers, o.higher_services);
    // What the bitmap says, as service numbers. A 32-digit hex string is the
    // least legible thing a camera can be asked to transcribe, and the numbers
    // are what anyone reading the frame is looking for; sixteen to a line stays
    // inside the console width. Services above 127 are not in the bitmap, which
    // is what `beyond` counts.
    let mut line = alloc::string::String::from("qrtr-census: bits");
    let mut shown = 0usize;
    for (word, bits) in o.services.iter().enumerate() {
        for bit in 0..64 {
            if bits & (1 << bit) == 0 {
                continue;
            }
            let _ = write!(line, " {}", word * 64 + bit);
            shown += 1;
            if shown % 16 == 0 {
                crate::println!("{line}");
                line.clear();
                line.push_str("qrtr-census: bits");
            }
        }
    }
    if shown % 16 != 0 {
        crate::println!("{line}");
    }
    for (service, seen) in wlan::discovery::NAMED_SERVICES.iter().zip(o.named) {
        match seen {
            // The word the announcement carries is called `instance` here and
            // holds the version, as `Server::is_wlfw` reads it.
            Some(server) => crate::println!(
                "qrtr-census: service {service} version {} at {}.{}",
                server.instance, server.address.node, server.address.port
            ),
            None => crate::println!("qrtr-census: service {service} not announced"),
        }
    }
}

/// The router's counts of what it left alone, and the shape of the last one.
/// A count on its own is a worry with no next step; one line about what the
/// frame was is a thing to look at on the next boot.
pub(super) fn stray_counts(at: &str, f: &wlan::discovery::firmware::FirmwareObserved) {
    crate::println!(
        "{at}: qrtr left alone stray={} refused={} mismatch={} client-gone={}",
        f.stray,
        f.refused,
        f.mismatched,
        f.del_client
    );
    if let Some(s) = f.last_stray {
        crate::println!(
            "{at}: stray-last kind={} n={} {}:{}->{}:{}",
            s.kind,
            s.body,
            s.source.node,
            s.source.port,
            s.destination.node,
            s.destination.port
        );
    }
}

fn report(o: &HandshakeObserved, f: &wlan::discovery::firmware::FirmwareObserved, error: Option<Error>) {
    let ms = crate::time::now_ns().saturating_sub(o.started) / 1_000_000;
    crate::println!(
        "wlfw-qmi: sent={} ind msa={} fw={} other={}/{:x?} tftp-bdwlan={} files R{} F{} tftp{}/{}",
        o.sent,
        o.msa_ready_ind,
        o.fw_ready_ind,
        o.other_indications,
        o.last_indication,
        f.board_requests,
        f.rmtfs_requests,
        f.rfsa_requests,
        f.requests,
        f.rejected
    );
    // The router no longer stops a run on a frame it does not recognise, so the
    // run has to say what it walked past.
    stray_counts("wlfw-qmi", f);
    let prefix = if o.stage >= Stage::PowerUp { "wlan-mode" } else { "wlfw-qmi" };
    match (error, o.failure) {
        (None, _) => crate::println!("wlan-mode: PASS MISSION t={ms}ms"),
        (Some(e), Some((stage, raw))) => crate::println!("{prefix}: FAIL stage={stage:?} raw={raw:?} t={ms}ms ({e:?})"),
        (Some(e), None) => crate::println!("{prefix}: FAIL stage={:?} {e:?} t={ms}ms", o.stage),
    }
}

#[path = "qcom_rmtfs_services.rs"]
mod native_files;
#[path = "qcom_modem_serve.rs"]
mod modem;
pub(crate) use modem::{open as qrtr_open, receive as qrtr_receive, send as qrtr_send, serve as modem_serve};
#[path = "qcom_rfsa_buffer.rs"]
pub(crate) mod rfsa;

/// One file request's window: begin, the payload copy (a read's data is written into the shared memory and read back,
/// in 64 KiB pieces with an ownership check before and after each), end. Linux rmtfs has no such window; the modem's own
/// timeout is the only one there. Here the WLFW guard bounds the whole run, and this bounds one request inside it. The
/// first 2 MiB read used 152 ms of the old 250 ms on the OnePlus 6 (and overran it once on the 6T): 1 s keeps over six
/// times that, and the per-step line below says where the time goes.
const FILE_REQUEST_NS: u64 = 1_000_000_000;
/// Requests that use at least this much of their window say how much, so the margin is measured, not guessed.
const FILE_REQUEST_REPORT_NS: u64 = 10_000_000;

/// The file service sees only Uncertain; say which shared-memory access failed, why, and how much of the request's
/// window was left.
fn shared_failure(op: &str, offset: usize, bytes: usize, deadline: u64, error: Error) -> wlan::Error {
    let left = deadline.saturating_sub(crate::time::now_ns()) / 1000;
    crate::println!("qcom-wlfw: shared {op} offset={offset:#x} bytes={bytes:#x} {error:?}; {left} us of the request left");
    wlan::Error::Uncertain
}
impl wlan::file_service::Memory for Scoped<'_> {
    fn begin(&mut self) -> wlan::Result<()> {
        self.check()?;
        let deadline = crate::time::now_ns()
            .saturating_add(FILE_REQUEST_NS)
            .min(self.deadline);
        // The parts of one full check, timed once per request for the report line: guard, modem power (with its
        // AOP mailbox), modem watchdog; the whole check below adds SMP2P and repeats the guard.
        let t0 = crate::time::now_ns();
        let _ = self.guard.verify_deadline(t0, deadline);
        let t1 = crate::time::now_ns();
        let _ = self.owned.power.verify_mss_owner(self.process);
        let t2 = crate::time::now_ns();
        let _ = self.owned.watchdog.verify_quiet();
        let t3 = crate::time::now_ns();
        let begun = crate::time::now_ns();
        self.rfsa
            .verify_owned(self.owned, self.process, self.guard, deadline)
            .map_err(|e| shared_failure("begin", 0, 0, deadline, e))?;
        let checked = crate::time::now_ns();
        self.checked.set(checked);
        self.timing = FileTiming {
            begun,
            check: checked - begun,
            parts: [t1 - t0, t2 - t1, t3 - t2],
            last: checked,
            ..Default::default()
        };
        self.file_deadline = Some(deadline);
        Ok(())
    }
    fn mark(&mut self, step: &'static str) {
        let now = crate::time::now_ns();
        let t = &mut self.timing;
        if t.count < t.steps.len() {
            t.steps[t.count] = (step, now.saturating_sub(t.last));
            t.count += 1;
        }
        t.last = now;
    }
    fn read(&mut self, offset: usize, out: &mut [u8]) -> wlan::Result<()> {
        let deadline = self.file_deadline.ok_or(wlan::Error::Uncertain)?;
        let n = out.len();
        let at = crate::time::now_ns();
        let full = self.due();
        let result = self.rfsa
            .read_owned(self.owned, self.process, self.guard, deadline, offset, out, full)
            .map_err(|e| shared_failure("read", offset, n, deadline, e));
        let now = crate::time::now_ns();
        if full && result.is_ok() {
            self.checked.set(now);
        }
        self.timing.reads = (self.timing.reads.0 + 1, self.timing.reads.1 + (now - at));
        self.timing.last = now;
        result
    }
    fn write(&mut self, offset: usize, bytes: &[u8]) -> wlan::Result<()> {
        let deadline = self.file_deadline.ok_or(wlan::Error::Uncertain)?;
        let at = crate::time::now_ns();
        let full = self.due();
        let result = self.rfsa
            .write_owned(
                self.owned,
                self.process,
                self.guard,
                deadline,
                offset,
                bytes,
                full,
            )
            .map_err(|e| shared_failure("write", offset, bytes.len(), deadline, e));
        let now = crate::time::now_ns();
        if full && result.is_ok() {
            self.checked.set(now);
        }
        self.timing.writes = (self.timing.writes.0 + 1, self.timing.writes.1 + (now - at));
        self.timing.last = now;
        result
    }
    fn end(&mut self) -> wlan::Result<()> {
        let deadline = self.file_deadline.take().ok_or(wlan::Error::Uncertain)?;
        let result = self.rfsa
            .verify_owned(self.owned, self.process, self.guard, deadline)
            .map_err(|e| shared_failure("end", 0, 0, deadline, e));
        if result.is_ok() {
            self.checked.set(crate::time::now_ns());
        }
        let t = &self.timing;
        let used = crate::time::now_ns().saturating_sub(t.begun);
        if used >= FILE_REQUEST_REPORT_NS {
            let mut steps = alloc::string::String::new();
            for (name, ns) in &t.steps[..t.count] {
                steps.push_str(&alloc::format!(" {name} {}", ns / 1000));
            }
            crate::println!(
                "qcom-wlfw: file request used {} us of {} us:{steps}; shared writes {} in {} us, readbacks {} in {} us; one check {} us (guard {} power {} modem-watchdog {})",
                used / 1000, FILE_REQUEST_NS / 1000, t.writes.0, t.writes.1 / 1000, t.reads.0, t.reads.1 / 1000, t.check / 1000,
                t.parts[0] / 1000, t.parts[1] / 1000, t.parts[2] / 1000
            );
        }
        result
    }
}
