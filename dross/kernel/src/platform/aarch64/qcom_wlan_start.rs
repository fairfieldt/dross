// SPDX-License-Identifier: GPL-2.0-only
//! WLAN start-up after mission mode, in ath10k_core_start order (Linux v6.12):
//! private Apps-SMMU bank for stream 0x40, copy-engine rings (ath10k_ce_alloc_rri,
//! init_pipes, enable_interrupts, rx_post), the twelve CE interrupts, HTC ready,
//! HTT and WMI connect, SETUP_COMPLETE_EX, WMI service ready, init and ready.
//! Runs in its own watchdog window (borrow_wlan_start) and keeps serving the
//! modem's file requests through the WLFW session each iteration.
//!
//! Everything the device may reach (domain, arena, chunks, interrupt bindings)
//! is retained until reset on every path: the copy engines may still own it.
#[path = "qcom_wlan_scan.rs"]
mod scan;
#[path = "qcom_wlan_assoc.rs"]
mod assoc;
#[path = "qcom_wlan_net.rs"]
mod net;
use super::{RETAINED, Scoped, Session, convert, live, mss_error};
use crate::{iommu, ipc::Notification, irq::Interrupt, memory::Memory, process::Process};
use alloc::{collections::VecDeque, format, string::String, sync::Arc, vec::Vec};
use core::mem::ManuallyDrop;
use dross_abi::{Error, dma, io};
use wcn3990::{
    copy_engine::{self, Arena, Engine},
    htc::{self, Htc},
    snoc::regs,
    wmi,
};

/// Device address of the CE arena; host memory chunks follow it.
const ARENA_IOVA: u64 = 0x1000_0000;
const ARENA_BYTES: u64 = 512 << 10;
const CHUNK_IOVA: u64 = 0x1100_0000;
const CHUNK_LIMIT: u64 = 8 << 20;
/// HTT arena: alloc index at 0, 2048-entry ring at 0x1000, the frag-desc bank
/// (1056 x 72 bytes) at 0x5000, then the RX buffers (2048 bytes each) at 0x18000.
/// ath10k posts rx_ring_fill_level = size - 1 buffers for wcn3990; with 64 the
/// firmware asserted in htt_tgt_rx_host_idx_read (results/oneplus-6/port-20261111/wlan-scan-3/).
const HTT_IOVA: u64 = 0x1200_0000;
/// Management frames for WMI management TX, which the firmware reads by DMA:
/// 1 KiB slots by descriptor ID, device read-only.
const MGMT_IOVA: u64 = 0x1300_0000;
const MGMT_BYTES: u64 = 64 << 10;
const MGMT_SLOT: usize = 1024;
/// Management frames use the first half of the slots, HTT data frames the second.
const MGMT_SLOTS_EACH: usize = MGMT_BYTES as usize / MGMT_SLOT / 2;
const HTT_RING: usize = 0x1000;
const HTT_FRAG_BANK: u64 = 0x5000;
const HTT_BUFFERS: usize = 0x18000;
const HTT_RX_POSTED: usize = wcn3990::htt_rx::FILL_LEVEL;
const HTT_BYTES: u64 = ((HTT_BUFFERS + HTT_RX_POSTED * wcn3990::htt_rx::BUF_SIZE) as u64).next_multiple_of(4096);
const _: () = assert!(HTT_IOVA >= CHUNK_IOVA + CHUNK_LIMIT && HTT_IOVA + HTT_BYTES <= 1 << 32);
/// GIC INTIDs of SPI 414-425 (stock qcom,icnss interrupts, mainline LEVEL_HIGH).
const CE_IRQ_BASE: u32 = 414 + 32;
/// Time kept after the start-up deadline for the report and guard completion.
const MARGIN_NS: u64 = 300_000_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, PartialOrd, Ord)]
enum Stage {
    #[default]
    Smmu,
    Rings,
    HtcReady,
    HtcConnect,
    ServiceReady,
    HostMemory,
    WmiReady,
    Scan,
    Associate,
    Network,
}

struct Mmio {
    ce: u64,
    shadow: u64,
    stray: bool,
}
impl Mmio {
    fn map() -> Self {
        Self {
            ce: crate::mem::map_mmio(regs::MEMBASE + u64::from(regs::CE0), 0xd000),
            shadow: crate::mem::map_mmio(regs::MEMBASE + 0x32000, 0x1000),
            stray: false,
        }
    }
    fn address(&mut self, offset: u32) -> Option<u64> {
        if (regs::CE0..regs::CE0 + 0xd000).contains(&offset) && offset & 3 == 0 {
            Some(self.ce + u64::from(offset - regs::CE0))
        } else if (0x32000..0x32040).contains(&offset) && offset & 3 == 0 {
            Some(self.shadow + u64::from(offset - 0x32000))
        } else {
            self.stray = true;
            None
        }
    }
}
impl copy_engine::Registers for Mmio {
    fn read(&mut self, offset: u32) -> u32 {
        self.address(offset).map_or(0xffff_ffff, io::read32)
    }
    fn write(&mut self, offset: u32, value: u32) {
        if let Some(at) = self.address(offset) {
            // Descriptors and buffers in the NC arena are visible before the index.
            crate::dma_noncached::barrier();
            io::write32(at, value);
        }
    }
}
/// A kernel NC allocation and the device address it is mapped at.
struct NcArena {
    memory: Arc<Memory>,
    iova: u64,
    fault: bool,
}
impl Arena for NcArena {
    fn iova(&self) -> u64 {
        self.iova
    }
    fn len(&self) -> usize {
        self.memory.size() as usize
    }
    fn read(&mut self, offset: usize, out: &mut [u8]) {
        if self.memory.read(offset as u64, out).is_err() {
            self.fault = true;
            out.fill(0);
        }
    }
    fn write(&mut self, offset: usize, bytes: &[u8]) {
        if self.memory.write(offset as u64, bytes).is_err() {
            self.fault = true;
        }
    }
}
#[derive(Default)]
struct Seen {
    irqs: [u32; 12],
    rx: [u32; 12],
    htt: u32,
    wmi_events: u32,
    dropped: u32,
    last_event: u32,
    /// Every WMI event id received, with its count (at most 24 distinct).
    events: Vec<(u32, u32)>,
    htt_version: Option<(u8, u8)>,
    /// HTT target-to-host message types received, with counts.
    t2h: Vec<(u8, u32)>,
    htt_errors: u32,
    htt_offload: u32,
}
fn report_fail(stage: Stage, e: Error, started: u64, seen: &Seen, engine: Option<&Engine>) -> Error {
    let c = engine.map(|e| e.counters).unwrap_or_default();
    crate::println!(
        "wlan-start: rx={} tx={}/{} irqs={} htt={} wmi={} last={:#x} dropped={}",
        c.received,
        c.send_done,
        c.sent,
        seen.irqs.iter().sum::<u32>(),
        seen.htt,
        seen.wmi_events,
        seen.last_event,
        seen.dropped
    );
    crate::println!("wlan-start: FAIL stage={stage:?} {e:?} t={}ms", crate::time::now_ns().saturating_sub(started) / 1_000_000);
    e
}
/// The discovery failure path's compact FirmwareObserved lines, for a modem-side
/// refusal during WLAN start.
fn modem_lines(f: &wcn3990::discovery::firmware::FirmwareObserved) {
    crate::println!("qcom-wlfw: fail-stage={} glink={:?}", f.failure_stage, f.last_glink);
    super::stray_counts("qcom-wlfw", f);
    if let Some(p) = f.last_parsed_packet {
        crate::println!(
            "qcom-wlfw: qrtr{} {}:{} ->{}:{} n={} qmi={:?}",
            p.kind,
            p.source.node,
            p.source.port,
            p.destination.node,
            p.destination.port,
            p.bytes,
            p.qmi
        );
    }
    let files = f.files_diagnostic;
    crate::println!(
        "qcom-wlfw: files={} failed={} expectedR={:?} RF={:?} refused-alloc={:?} iovec={:x?}",
        files.stage,
        files.failed,
        files.expected_rmtfs,
        files.expected_rfsa,
        files.refused_alloc,
        files.iovec
    );
    if let Some(r) = files.request {
        crate::println!("qcom-wlfw: attempt{} {}:{} n={} qmi={:?}", r.local, r.peer.node, r.peer.port, r.bytes, r.header);
    }
    crate::println!("qcom-wlfw: tftp req={} rej={} done={} last={:?}", f.requests, f.rejected, f.finished, f.last_request);
}
/// Receive descriptors whose address word changed, and oversize drops.
fn ce_lines(engine: &Engine) {
    let c = engine.counters;
    if c.address_rewritten != 0 || c.oversize != 0 {
        crate::println!(
            "wlan-ce: rewritten={} first={:02x?} oversize={}",
            c.address_rewritten,
            c.first_rewritten.unwrap_or_default(),
            c.oversize
        );
    }
}
/// After a failure that follows the HTT set-up: could the device not read the
/// host RX index (SMMU fault, bank or global), or did it read and reject it?
/// Read-only: fault registers, the bytes at each address the RX ring config
/// named, and the config message as sent.
fn htt_fault_lines(domain: &iommu::SmmuDomain, arenas: [&mut NcArena; 2], alloc: u64, cfg: &[u8]) {
    match domain.wlan_fault_registers() {
        Ok(f) => crate::println!(
            "wlan-smmu: CB{} FSR={:#x} FAR={:#x} FSYNR0={:#x} FSYNR1={:#x} GFSR={:#x} GFAR={:#x} GFSYNR0={:#x} GFSYNR1={:#x}",
            f.bank,
            f.fsr,
            f.far,
            f.fsynr0,
            f.fsynr1,
            f.gfsr,
            f.gfar,
            f.gfsynr0,
            f.gfsynr1
        ),
        Err(e) => crate::println!("wlan-smmu: fault registers unreadable {e:?}"),
    }
    // Read through whichever mapped arena (HTT area or CE arena) holds the address.
    let mut arenas = arenas;
    let mut peek = |address: u64| -> String {
        for a in arenas.iter_mut() {
            let (base, len) = (a.iova(), a.len() as u64);
            if address >= base && address + 8 <= base + len {
                let mut b = [0u8; 8];
                a.read((address - base) as usize, &mut b);
                return hex(&b);
            }
        }
        String::from("unmapped")
    };
    let word = |at: usize| cfg.get(at..at + 8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()));
    let (index_ptr, ring_base) = (word(4), word(12));
    crate::println!(
        "wlan-htt: alloc-idx {alloc:#x}={} index-ptr {index_ptr:#x}={} ring {ring_base:#x}={}",
        peek(alloc),
        peek(index_ptr),
        peek(ring_base)
    );
    for (n, chunk) in cfg.chunks(24).enumerate() {
        crate::println!("wlan-htt: rx-ring-cfg[{}] {}", n * 24, hex(chunk));
    }
}
fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}
fn mac(m: [u8; 6]) -> String {
    m.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}

/// WLAN_START on a ready WLFW session: one bounded attempt per boot.
pub(crate) fn start(session: &Arc<Session>, process: &Arc<Process>, key_module: Option<Arc<Memory>>) -> Result<u64, Error> {
    session.verify(process)?;
    // The network key module (tools/wifi-key-image.py): SSID and PMK only.
    let mut network_key = key_module.and_then(|m| {
        let mut bytes = alloc::vec![0u8; (m.size() as usize).min(4096)];
        let parsed = m.read(0, &mut bytes).map_err(|_| wcn3990::Error::Length).and_then(|_| wcn3990::wifi_key::parse(&bytes));
        bytes.iter_mut().for_each(|b| unsafe { core::ptr::write_volatile(b, 0) });
        match parsed {
            Ok(k) => {
                crate::println!("wlan-key: module present, SSID {} bytes", k.ssid.len());
                Some(k)
            }
            Err(e) => {
                crate::println!("wlan-key: module unreadable {e:?}; no handshake");
                None
            }
        }
    });
    let target_ssid = network_key.as_ref().map(|k| k.ssid.clone()).or_else(|| assoc::TARGET_SSID.map(|s| s.as_bytes().to_vec()));
    let mut guard = super::qcom_watchdog_runtime::borrow_wlan_start().inspect_err(|e| {
        crate::println!("wlan-start: no watchdog window {e:?}");
    })?;
    let started = crate::time::now_ns();
    let end = guard.deadline().saturating_sub(MARGIN_NS);
    crate::println!("wlan-start: window {}ms", end.saturating_sub(started) / 1_000_000);
    let mut seen = Seen::default();
    let mut stage = Stage::Smmu;
    let mut runtime = session.runtime.lock();
    if super::rfsa::transaction_busy() {
        return Err(Error::Busy);
    }
    let mut retained = RETAINED.lock();
    let mss = retained.as_mut().ok_or(Error::AccessDenied)?;
    if mss.epoch != session.epoch {
        return Err(Error::AccessDenied);
    }
    let backend = mss.startup.running_backend().map_err(mss_error)?;
    live(&mut backend.owned, process)?;

    // Stage 1: own Apps-SMMU bank for stream 0x40 (smmu_wlan.rs).
    match iommu::register_wlan() {
        Ok(_) | Err(Error::Busy) => {}
        Err(e) => return Err(report_fail(stage, e, started, &seen, None)),
    }
    let domain = ManuallyDrop::new(iommu::SmmuDomain::new_wlan().map_err(|e| report_fail(stage, e, started, &seen, None))?);
    let memory = Arc::new(Memory::dma_noncached(ARENA_BYTES).map_err(|e| report_fail(stage, e, started, &seen, None))?);
    let _pinned = ManuallyDrop::new(memory.clone());
    domain
        .map(memory.clone(), 0, ARENA_BYTES, ARENA_IOVA, dma::READ | dma::WRITE)
        .map_err(|e| report_fail(stage, e, started, &seen, None))?;

    // Stage 2: rings and interrupts (hif_power_up tail, then hif_start).
    stage = Stage::Rings;
    let mut engine = Engine::new(ARENA_BYTES as usize).map_err(|e| report_fail(stage, convert(e), started, &seen, None))?;
    let mut mmio = Mmio::map();
    let mut arena = NcArena { memory, iova: ARENA_IOVA, fault: false };
    engine.power_up(&mut mmio, &mut arena).map_err(|e| report_fail(stage, convert(e), started, &seen, None))?;
    let notification = Arc::new(Notification::new()?);
    let mut bindings = ManuallyDrop::new(Vec::new());
    for ce in 0..12u32 {
        crate::irq::configure(CE_IRQ_BASE + ce, false);
        match Interrupt::bind(CE_IRQ_BASE + ce, 0, notification.clone(), 1 << ce) {
            Ok(b) => bindings.push(b),
            Err(e) => return Err(report_fail(stage, e, started, &seen, Some(&engine))),
        }
    }
    let posted = engine.post_receive(&mut mmio, &mut arena).map_err(|e| report_fail(stage, convert(e), started, &seen, Some(&engine)))?;
    if mmio.stray || arena.fault {
        return Err(report_fail(stage, Error::OutOfRange, started, &seen, Some(&engine)));
    }
    crate::println!("wlan-ce: rings up arena={ARENA_IOVA:#x}+{ARENA_BYTES:#x} posted={posted}");

    stage = Stage::HtcReady;
    let mut htc = Htc::new().map_err(convert)?;
    let mut service: Option<wmi::ServiceReady> = None;
    let mut chunks: Vec<wmi::Chunk> = Vec::new();
    let mut chunk_memory = ManuallyDrop::new(Vec::new());
    // WMI commands in order; each waits for the one HTC credit.
    let mut wmi_queue: VecDeque<(&'static str, Vec<u8>)> = VecDeque::new();
    let mut ready_event: Option<wmi::Ready> = None;
    let mut scan_state: Option<scan::Scan> = None;
    let mut htt_wait_until = 0u64;
    let mut htt_setup_sent = false;
    let mut ring_cfg_sent: Vec<u8> = Vec::new();
    // ath10k_htt_rx_alloc/ring_refill: the host RX ring, before HTT set-up.
    let htt_memory = Arc::new(Memory::dma_noncached(HTT_BYTES).map_err(|e| report_fail(stage, e, started, &seen, Some(&engine)))?);
    let _htt_pinned = ManuallyDrop::new(htt_memory.clone());
    domain
        .map(htt_memory.clone(), 0, HTT_BYTES, HTT_IOVA, dma::READ | dma::WRITE)
        .map_err(|e| report_fail(stage, e, started, &seen, Some(&engine)))?;
    let mut htt_arena = NcArena { memory: htt_memory, iova: HTT_IOVA, fault: false };
    let mut rx_ring = wcn3990::htt_rx::RxRing::new(0, HTT_RING, HTT_BUFFERS, HTT_RX_POSTED, HTT_BYTES as usize)
        .map_err(|e| report_fail(stage, convert(e), started, &seen, Some(&engine)))?;
    let fw_index = rx_ring.fill(&mut htt_arena).map_err(|e| report_fail(stage, convert(e), started, &seen, Some(&engine)))?;
    crate::println!(
        "wlan-htt: rx ring {HTT_IOVA:#x}+{HTT_BYTES:#x} len={} posted={HTT_RX_POSTED} alloc-idx={fw_index}",
        wcn3990::htt_rx::RING_SIZE
    );
    let mgmt_memory = Arc::new(Memory::dma_noncached(MGMT_BYTES).map_err(|e| report_fail(stage, e, started, &seen, Some(&engine)))?);
    let _mgmt_pinned = ManuallyDrop::new(mgmt_memory.clone());
    domain
        .map(mgmt_memory.clone(), 0, MGMT_BYTES, MGMT_IOVA, dma::READ)
        .map_err(|e| report_fail(stage, e, started, &seen, Some(&engine)))?;
    let mut mgmt_arena = NcArena { memory: mgmt_memory, iova: MGMT_IOVA, fault: false };
    let mut assoc_state: Option<assoc::Assoc> = None;
    let mut assoc_aid: Option<u16> = None;
    let mut assoc_authorized = false;
    let mut assoc_pinged = false;
    let mut target_ssid = target_ssid;
    let mut params_sent = 0u32;
    // The step in flight, named on failure; set before each fallible call.
    let mut at: &'static str = "start";
    let result = (|| -> Result<wmi::Ready, Error> {
        for _ in 0..1_000_000 {
            let now = crate::time::now_ns();
            if now >= end {
                return Err(Error::TimedOut);
            }
            at = "guard";
            guard.verify_deadline(now, guard.deadline())?;
            at = "modem-live";
            live(&mut backend.owned, process)?;
            // Keep the modem's RMTFS/RFSA/TFTP service going.
            {
                let inner = &mut *backend.owned;
                at = "glink-refresh";
                inner.glink.as_mut().ok_or(Error::Busy)?.refresh_rx(&inner.smem).map_err(convert)?;
            }
            runtime.doorbell.rearm();
            let inner = &mut **runtime;
            let mut edge = Scoped {
                owned: &mut backend.owned,
                guard: &guard,
                deadline: end,
                process,
                rfsa: &inner.rfsa,
                file_deadline: None,
                timing: Default::default(),
                checked: Default::default(),
            };
            at = "modem-serve";
            inner.protocol.poll(&mut edge).map_err(convert)?;
            drop(edge);
            // CE interrupts: count, clear copy-complete status, re-enable.
            let bits = notification.take_pending_bits();
            for ce in 0..12 {
                if bits & (1 << ce) != 0 {
                    seen.irqs[ce] += 1;
                    engine.clear_interrupt(&mut mmio, ce);
                    bindings[ce].ack();
                }
            }
            for ce in [0, 3, 4] {
                at = "ce-send-done";
                engine.completed_sends(&mut mmio, &mut arena, ce).map_err(convert)?;
            }
            for ce in Engine::receive_pipes() {
                at = "ce-receive";
                while let Some(bytes) = engine.receive(&mut mmio, &mut arena, ce).map_err(convert)? {
                    seen.rx[ce] += 1;
                    if bytes.is_empty() {
                        continue;
                    }
                    at = "htc-receive";
                    if ce == 5 {
                        seen.htt += 1;
                        continue;
                    }
                    // ath10k drops frames for unconnected endpoints and unsolicited
                    // control messages with a warning; so do we, counted.
                    let frame = match htc.receive(&bytes) {
                        Ok(Some(frame)) => frame,
                        Ok(None) => continue,
                        Err(wcn3990::Error::Correlation) => {
                            seen.dropped += 1;
                            continue;
                        }
                        Err(e) => return Err(convert(e)),
                    };
                    if htc.wmi.is_some_and(|w| w.eid == frame.eid) {
                        at = "wmi-event";
                        let (id, body) = wmi::event(&frame.payload).map_err(convert)?;
                        seen.wmi_events += 1;
                        seen.last_event = id;
                        if let Some(e) = seen.events.iter_mut().find(|e| e.0 == id) {
                            e.1 += 1;
                        } else if seen.events.len() < 24 {
                            seen.events.push((id, 1));
                        }
                        match id {
                            wmi::SERVICE_READY_EVENTID if service.is_none() => {
                                let s = wmi::service_ready(body).map_err(convert)?;
                                crate::println!(
                                    "wlan-wmi: service ready fw={:#x} abi={:#x}/{} rf={} phy={:#x} reqs={} chans={}",
                                    s.fw_build,
                                    s.abi[0],
                                    s.abi[1],
                                    s.num_rf_chains,
                                    s.phy_capability,
                                    s.mem_reqs.len(),
                                    s.max_num_scan_chans
                                );
                                // ath10k_wmi_event_service_ready_work host memory.
                                let mut iova = CHUNK_IOVA;
                                for r in &s.mem_reqs {
                                    let bytes = u64::from(r.bytes().map_err(convert)?);
                                    crate::println!("wlan-wmi: mem req id={} units={} size={}", r.req_id, r.units(), r.unit_size);
                                    let pages = bytes.div_ceil(4096) * 4096;
                                    if pages == 0 || iova + pages > CHUNK_IOVA + CHUNK_LIMIT {
                                        return Err(Error::NoResources);
                                    }
                                    let m = Arc::new(Memory::dma_noncached(pages)?);
                                    chunk_memory.push(m.clone());
                                    domain.map(m, 0, pages, iova, dma::READ | dma::WRITE)?;
                                    chunks.push(wmi::Chunk { req_id: r.req_id, address: iova, bytes: bytes as u32 });
                                    iova += pages;
                                }
                                let body = wmi::init(&s, &chunks).map_err(convert)?;
                                wmi_queue.push_back(("init", wmi::command(wmi::INIT_CMDID, &body)));
                                service = Some(s);
                            }
                            wmi::READY_EVENTID if service.is_some() && wmi_queue.is_empty() && ready_event.is_none() => {
                                let ready = wmi::ready(body).map_err(convert)?;
                                crate::println!(
                                    "wlan-wmi: ready mac={} status={} sw={:#x} abi={} t={}ms",
                                    mac(ready.mac),
                                    ready.status,
                                    ready.sw_version,
                                    ready.abi_version,
                                    crate::time::now_ns().saturating_sub(started) / 1_000_000
                                );
                                at = "scan-setup";
                                let mut sc = scan::Scan::new(&ready, service.as_ref().ok_or(Error::Busy)?, target_ssid.take())?;
                                // ath10k_htt_setup's first step: HTT version request and conf,
                                // before ath10k_start's commands (bounded to 500 ms here).
                                at = "htt-version";
                                let h = htc.htt.ok_or(Error::Busy)?;
                                let out = htc.send(h.eid, &wcn3990::wmi_scan::HTT_VERSION_REQUEST).map_err(convert)?;
                                engine.send(&mut mmio, &mut arena, out.pipe as usize, out.eid, &out.bytes).map_err(convert)?;
                                htt_wait_until = crate::time::now_ns() + 500_000_000;
                                wmi_queue.extend(sc.commands.drain(..));
                                scan_state = Some(sc);
                                ready_event = Some(ready);
                            }
                            _ => {
                                if let Some(a) = assoc_state.as_mut() {
                                    at = "assoc-event";
                                    a.wmi_event(id, body, crate::time::now_ns().saturating_sub(started));
                                } else if let Some(sc) = scan_state.as_mut() {
                                    at = "scan-event";
                                    let t = crate::time::now_ns().saturating_sub(started) / 1_000_000;
                                    if sc.event(id, body, t)? {
                                        if sc.found() == 0 {
                                            // A scan that heard nothing is not a pass.
                                            at = "scan-empty";
                                            return Err(Error::NotFound);
                                        }
                                        if !sc.has_target_ssid() {
                                            return ready_event.ok_or(Error::Busy);
                                        }
                                        at = "assoc-target";
                                        let Some(target) = sc.target.take() else {
                                            crate::println!("wlan-assoc: target network not seen ({} BSS)", sc.found());
                                            return Err(Error::NotFound);
                                        };
                                        assoc_state = Some(assoc::Assoc::new(
                                            sc.mac,
                                            target,
                                            network_key.take(),
                                            crate::time::now_ns().saturating_sub(started),
                                        )?);
                                    }
                                }
                            }
                        }
                    } else if htc.htt.is_some_and(|h| h.eid == frame.eid) {
                        seen.htt += 1;
                        let kind = frame.payload.first().copied().unwrap_or(0xff);
                        if let Some(e) = seen.t2h.iter_mut().find(|e| e.0 == kind) {
                            e.1 += 1;
                        } else if seen.t2h.len() < 16 {
                            seen.t2h.push((kind, 1));
                        }
                        if let Ok(Some(pm)) = wcn3990::wmi_sta::parse_peer_map(&frame.payload)
                            && let Some(a) = assoc_state.as_mut()
                        {
                            a.peer_map(pm, crate::time::now_ns().saturating_sub(started));
                        }
                        if let Ok(Some(c)) = wcn3990::htt_tx::parse_tx_compl(&frame.payload)
                            && let Some(a) = assoc_state.as_mut()
                        {
                            a.tx_done(&c, crate::time::now_ns().saturating_sub(started));
                        }
                        if kind == wcn3990::htt_rx::T2H_RX_IN_ORD_PADDR_IND {
                            at = "htt-rx";
                            match wcn3990::htt_rx::parse_in_ord(&frame.payload) {
                                Ok(ind) if ind.info & wcn3990::htt_rx::IN_ORD_OFFLOAD != 0 => {
                                    seen.htt_offload += ind.msdus.len() as u32;
                                    for m in ind.msdus {
                                        // ath10k_htt_rx_h_rx_offload: a short header, then the frame.
                                        match rx_ring.pop_offload(&mut htt_arena, m) {
                                            Ok(o) => {
                                                if let Some(a) = assoc_state.as_mut() {
                                                    a.data_rx(&o.frame, None, crate::time::now_ns().saturating_sub(started));
                                                }
                                            }
                                            Err(_) => seen.htt_errors += 1,
                                        }
                                    }
                                }
                                Ok(ind) => {
                                    for m in ind.msdus {
                                        match rx_ring.pop_desc(&mut htt_arena, m) {
                                            Ok((bytes, info)) => {
                                                if let Some(a) = assoc_state.as_mut() {
                                                    a.data_rx(&bytes, Some(info), crate::time::now_ns().saturating_sub(started));
                                                } else if let Some(sc) = scan_state.as_mut() {
                                                    sc.htt_frame(&bytes, info.rssi_comb);
                                                }
                                            }
                                            Err(_) => seen.htt_errors += 1,
                                        }
                                    }
                                }
                                Err(_) => seen.htt_errors += 1,
                            }
                        }
                        if seen.htt_version.is_none()
                            && let Some(v) = wcn3990::wmi_scan::htt_version(&frame.payload)
                        {
                            seen.htt_version = Some(v);
                            crate::println!(
                                "wlan-htt: version {}.{} t={}ms",
                                v.0,
                                v.1,
                                crate::time::now_ns().saturating_sub(started) / 1_000_000
                            );
                        }
                    }
                }
            }
            at = "htc-send";
            while let Some(out) = htc.next().map_err(convert)? {
                engine.send(&mut mmio, &mut arena, out.pipe as usize, out.eid, &out.bytes).map_err(convert)?;
            }
            // ath10k_htt_setup after the version conf: frag-desc bank, RX ring
            // (all flags, including MGMT_RX) and aggregation limits.
            if seen.htt_version.is_some() && !htt_setup_sent {
                at = "htt-setup";
                let h = htc.htt.ok_or(Error::Busy)?;
                ring_cfg_sent = rx_ring.config(fw_index).map_err(convert)?;
                for msg in [
                    wcn3990::htt_rx::frag_desc_bank(HTT_IOVA + HTT_FRAG_BANK),
                    ring_cfg_sent.clone(),
                    wcn3990::htt_rx::aggr_cfg(),
                ] {
                    let out = htc.send(h.eid, &msg).map_err(convert)?;
                    engine.send(&mut mmio, &mut arena, out.pipe as usize, out.eid, &out.bytes).map_err(convert)?;
                }
                htt_setup_sent = true;
                crate::println!(
                    "wlan-htt: frag bank, rx ring, aggr sent t={}ms",
                    crate::time::now_ns().saturating_sub(started) / 1_000_000
                );
            }
            // Association: timeouts, then the commands and frames it asks for.
            if let Some(a) = assoc_state.as_mut() {
                a.poll(crate::time::now_ns().saturating_sub(started));
                while let Some(action) = a.next_action() {
                    match action {
                        assoc::Action::Wmi(name, cmd) => wmi_queue.push_back((name, cmd)),
                        assoc::Action::Mgmt(name, desc, frame) => {
                            at = "assoc-mgmt";
                            if frame.len() > MGMT_SLOT {
                                return Err(Error::InvalidArgs);
                            }
                            let slot = desc as usize % MGMT_SLOTS_EACH * MGMT_SLOT;
                            mgmt_arena.write(slot, &frame);
                            let cmd = wcn3990::wmi_sta::mgmt_tx(0, desc, MGMT_IOVA + slot as u64, &frame).map_err(convert)?;
                            wmi_queue.push_back((name, wmi::command(wcn3990::wmi_sta::cmd::MGMT_TX_SEND, &cmd)));
                        }
                        assoc::Action::Data(name, id, frame) => {
                            let no_encrypt = wcn3990::htt_tx::no_encrypt(&frame);
                            // ath10k_htt_tx_64: frame in device-readable memory, its
                            // ext descriptor in the frag-desc bank, TX_FRM on HTT.
                            at = "htt-tx";
                            if frame.len() > MGMT_SLOT || usize::from(id) >= wcn3990::htt_rx::MAX_PENDING_TX as usize {
                                return Err(Error::InvalidArgs);
                            }
                            let slot = (MGMT_SLOTS_EACH + usize::from(id) % MGMT_SLOTS_EACH) * MGMT_SLOT;
                            mgmt_arena.write(slot, &frame);
                            let frame_paddr = MGMT_IOVA + slot as u64;
                            let ext = HTT_FRAG_BANK as usize + usize::from(id) * wcn3990::htt_tx::EXT_DESC_BYTES;
                            htt_arena.write(ext, &wcn3990::htt_tx::ext_desc(frame_paddr, frame.len() as u16));
                            let msg = wcn3990::htt_tx::tx_frm(0, id, no_encrypt, HTT_IOVA + ext as u64, &frame).map_err(convert)?;
                            let h = htc.htt.ok_or(Error::Busy)?;
                            let out = htc.send(h.eid, &msg).map_err(convert)?;
                            engine.send(&mut mmio, &mut arena, out.pipe as usize, out.eid, &out.bytes).map_err(convert)?;
                            crate::println!(
                                "wlan-htt: tx {name} msdu={id} bytes={} t={}ms",
                                frame.len(),
                                crate::time::now_ns().saturating_sub(started) / 1_000_000
                            );
                        }
                    }
                }
                match a.outcome() {
                    Some(Ok(aid)) => {
                        assoc_aid = Some(aid);
                        assoc_authorized = a.authorized();
                        assoc_pinged = a.pinged();
                        return ready_event.ok_or(Error::Busy);
                    }
                    Some(Err(e)) => {
                        at = a.failed_step();
                        return Err(e);
                    }
                    None => {}
                }
                if mgmt_arena.fault {
                    at = "mgmt-arena";
                    return Err(Error::OutOfRange);
                }
            }
            let htt_gate = ready_event.is_none() || htt_setup_sent || crate::time::now_ns() >= htt_wait_until;
            if let (true, Some((name, cmd)), Some(w)) = (htt_gate, wmi_queue.front(), htc.wmi) {
                match htc.send(w.eid, cmd) {
                    Ok(out) => {
                        engine.send(&mut mmio, &mut arena, out.pipe as usize, out.eid, &out.bytes).map_err(convert)?;
                        if name.starts_with("param") {
                            params_sent += 1;
                        } else if *name == "init" {
                            crate::println!("wlan-wmi: init sent chunks={} bytes={}", chunks.len(), cmd.len());
                        } else {
                            if *name == "channel list" {
                                crate::println!("wlan-wmi: {params_sent} pdev params sent");
                            }
                            crate::println!(
                                "wlan-wmi: {name} sent bytes={} t={}ms",
                                cmd.len(),
                                crate::time::now_ns().saturating_sub(started) / 1_000_000
                            );
                        }
                        let sent = *name;
                        wmi_queue.pop_front();
                        if let Some(a) = assoc_state.as_mut() {
                            a.wmi_sent(sent, crate::time::now_ns().saturating_sub(started));
                        }
                    }
                    Err(wcn3990::Error::Busy) => {}
                    Err(e) => return Err(convert(e)),
                }
            }
            if mmio.stray || arena.fault {
                at = if mmio.stray { "mmio-scope" } else { "arena" };
                return Err(Error::OutOfRange);
            }
            let next = match (htc.stage(), service.is_some(), ready_event.is_some(), wmi_queue.is_empty()) {
                (htc::Stage::WaitReady, ..) => Stage::HtcReady,
                (htc::Stage::Started, false, ..) => Stage::ServiceReady,
                (htc::Stage::Started, true, true, _) => Stage::Scan,
                (htc::Stage::Started, true, false, false) => Stage::HostMemory,
                (htc::Stage::Started, true, false, true) => Stage::WmiReady,
                _ => Stage::HtcConnect,
            };
            let next = match assoc_state.as_ref() {
                Some(a) if a.authorized() => Stage::Network,
                Some(_) => Stage::Associate,
                None => next,
            };
            if next != stage {
                if stage == Stage::HtcReady {
                    let r = htc.ready.unwrap_or_default();
                    crate::println!(
                        "wlan-htc: ready credits={} size={} eps={} v={:?} t={}ms",
                        r.credit_count,
                        r.credit_size,
                        r.max_endpoints,
                        r.version,
                        crate::time::now_ns().saturating_sub(started) / 1_000_000
                    );
                }
                if next == Stage::ServiceReady {
                    crate::println!(
                        "wlan-htc: htt eid={} wmi eid={} started",
                        htc.htt.map_or(0, |c| c.eid),
                        htc.wmi.map_or(0, |c| c.eid)
                    );
                }
                stage = next;
            }
            at = "wait";
            super::super::wait_before_poll(crate::time::now_ns() / 1000 + 1000, end, crate::time::now_ns).map_err(mss_error)?;
        }
        Err(Error::TimedOut)
    })();
    let c = engine.counters;
    let irqs: u32 = seen.irqs.iter().sum();
    if !seen.events.is_empty() {
        let mut line = String::from("wlan-wmi: events");
        for (id, n) in &seen.events {
            line.push_str(&format!(" {id:x}x{n}"));
        }
        crate::println!("{line}");
    }
    if seen.htt_version.is_none() && ready_event.is_some() {
        crate::println!("wlan-htt: no version conf");
    }
    if !seen.t2h.is_empty() || seen.htt_errors != 0 {
        let mut line = String::from("wlan-htt: t2h");
        for (kind, n) in &seen.t2h {
            line.push_str(&format!(" {kind:x}x{n}"));
        }
        crate::println!("{line} errors={} offload={}", seen.htt_errors, seen.htt_offload);
    }
    if let Some(a) = assoc_state.as_ref() {
        a.rx_report();
    }
    match result {
        Ok(ready) => {
            crate::println!(
                "wlan-start: rx={} tx={}/{} irqs={} htt={} wmi={}",
                c.received,
                c.send_done,
                c.sent,
                irqs,
                seen.htt,
                seen.wmi_events
            );
            // The router carries on past frames it does not recognise now, so the
            // summary of a successful start says what it carried past. A clean
            // start says 0 0 0 and prints no second line.
            super::stray_counts("wlan-start", &runtime.protocol.firmware_observed());
            ce_lines(&engine);
            guard.complete_after_healthy_operation()?;
            let t = crate::time::now_ns().saturating_sub(started) / 1_000_000;
            match assoc_aid {
                Some(aid) if assoc_pinged => crate::println!("wlan-start: PASS PING aid={aid} t={t}ms"),
                Some(aid) if assoc_authorized => crate::println!("wlan-start: PASS 4WAY aid={aid} t={t}ms"),
                Some(aid) => crate::println!("wlan-start: PASS ASSOC aid={aid} t={t}ms"),
                None => crate::println!("wlan-start: PASS SCAN t={t}ms"),
            }
            Ok(u64::from(ready.status))
        }
        Err(e) => {
            if let Some(sc) = scan_state.as_mut()
                && !sc.reported()
            {
                // Whatever the scan saw before the failure, then the failure.
                sc.report(false, 0, crate::time::now_ns().saturating_sub(started) / 1_000_000);
            }
            crate::println!("wlan-start: failed at {at}");
            if htt_setup_sent {
                let alloc = rx_ring.alloc_index_address().unwrap_or(0);
                htt_fault_lines(&domain, [&mut htt_arena, &mut arena], alloc, &ring_cfg_sent);
            }
            ce_lines(&engine);
            if matches!(at, "modem-serve" | "glink-refresh") {
                modem_lines(&runtime.protocol.firmware_observed());
            }
            if seen.rx.iter().any(|n| *n != 0) {
                let per: Vec<String> = seen.rx.iter().map(|n| format!("{n}")).collect();
                crate::println!("wlan-start: rx per CE {}", per.join(","));
            }
            Err(report_fail(stage, e, started, &seen, Some(&engine)))
        }
    }
}
