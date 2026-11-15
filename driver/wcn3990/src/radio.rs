//! WCN3990's copy engines after mission mode, run by the Wi-Fi owner (user/qcom-wland) rather than the kernel, in
//! ath10k_core_start order (Linux v6.12): the CE rings (ath10k_ce_alloc_rri, init_pipes, enable_interrupts, rx_post),
//! HTC ready, HTT and WMI connect, WMI service ready, the host memory it asks for, init and ready; then HTT set-up and
//! the station (`station.rs`): scans, joins and Ethernet frames.
//!
//! The owner supplies the hardware as traits: the CE registers (`copy_engine::Registers`) and device-visible memory
//! (`Dma`), and calls `interrupt` for each CE interrupt and `poll` in a loop. Nothing here blocks. Everything the device
//! may reach is kept for the life of the radio: the copy engines may still own it.
use crate::{
    Error, Result,
    copy_engine::{Arena, Engine, Registers},
    htc::{self, Htc},
    htt_rx, htt_tx,
    station::{self, Action, Join, Link, Scan, Seen},
    wmi, wmi_scan, wmi_sta,
};
use alloc::{collections::VecDeque, format, string::String, vec::Vec};

/// Device-visible memory: zeroed, mapped for the CPU and at a device address, kept until the radio is dropped.
pub trait Dma {
    type Buffer: Arena;
    /// `bytes` rounded up to whole pages; `device_writes` false for memory the device only reads.
    fn alloc(&mut self, bytes: usize, device_writes: bool) -> Result<Self::Buffer>;
}

/// CE rings and their buffers.
pub const CE_BYTES: usize = 512 << 10;
/// HTT arena: alloc index at 0, 2048-entry ring at 0x1000, the frag-desc bank (1056 x 72 bytes) at 0x5000, then the
/// RX buffers (2048 bytes each) at 0x18000. ath10k posts rx_ring_fill_level = size - 1 buffers for wcn3990; with 64
/// the firmware asserted in htt_tgt_rx_host_idx_read (results/oneplus-6/port-20261111/wlan-scan-3/).
const HTT_RING: usize = 0x1000;
const HTT_FRAG_BANK: usize = 0x5000;
const HTT_BUFFERS: usize = 0x18000;
const HTT_RX_POSTED: usize = htt_rx::FILL_LEVEL;
pub const HTT_BYTES: usize = (HTT_BUFFERS + HTT_RX_POSTED * htt_rx::BUF_SIZE).next_multiple_of(4096);
/// Management frames for WMI management TX, which the firmware reads by DMA: 1 KiB slots by descriptor ID.
const MGMT_SLOT: usize = 1024;
const MGMT_SLOTS: usize = 32;
/// Data frames for HTT TX: 2 KiB slots, one per MSDU ID in flight (an Ethernet MTU frame is 1532 bytes as native wifi).
const DATA_SLOT: usize = 2048;
const DATA_SLOTS: usize = 64;
pub const TX_BYTES: usize = MGMT_SLOT * MGMT_SLOTS + DATA_SLOT * DATA_SLOTS;
/// WMI host memory the firmware may ask for, in total.
const CHUNK_LIMIT: usize = 8 << 20;
/// ath10k_htt_setup's version request is answered within this, or the set-up goes on without it.
const HTT_VERSION_NS: u64 = 500_000_000;
/// A frame netd sends while no slot is free waits at most this many deep, then is dropped.
const TX_BACKLOG: usize = 64;
const RX_BACKLOG: usize = 256;
/// `save`'s format.
const SAVE_VERSION: u64 = 1;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, PartialOrd, Ord)]
pub enum Stage {
    #[default]
    HtcReady,
    HtcConnect,
    ServiceReady,
    WmiReady,
    /// WMI ready and the start-up commands sent: scans and joins may begin.
    Ready,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Counters {
    pub interrupts: u64,
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub tx_dropped: u64,
    pub rx_dropped: u64,
    pub wmi_events: u64,
    pub htt_errors: u64,
}

pub struct Radio<R: Registers, D: Dma> {
    regs: R,
    dma: D,
    engine: Engine,
    ce: D::Buffer,
    htt: D::Buffer,
    tx: D::Buffer,
    chunks: Vec<D::Buffer>,
    htc: Htc,
    rx_ring: htt_rx::RxRing,
    fw_index: u16,
    stage: Stage,
    service: Option<wmi::ServiceReady>,
    service_seen: bool,
    ready_seen: bool,
    mac: Option<[u8; 6]>,
    freqs: Vec<u16>,
    random_mac: [u8; 6],
    random: fn(&mut [u8]) -> bool,
    wmi_queue: VecDeque<(&'static str, Vec<u8>)>,
    htt_wait_until: u64,
    htt_version: bool,
    htt_setup_sent: bool,
    next_mgmt: u32,
    data_free: Vec<u16>,
    tx_backlog: VecDeque<(&'static str, Vec<u8>)>,
    rx_out: VecDeque<Vec<u8>>,
    scan: Option<Scan>,
    last_scan: Vec<Seen>,
    scan_failed: bool,
    join: Option<Join>,
    pub counters: Counters,
    log: VecDeque<String>,
}

impl<R: Registers, D: Dma> Radio<R, D> {
    /// The rings, the HTT RX ring and the TX slots, then the copy engines started (ath10k_snoc_hif_power_up's tail
    /// and hif_start). The CE interrupts may fire from now on. `random_mac` is used if the firmware reports no address.
    pub fn start(mut regs: R, mut dma: D, random_mac: [u8; 6], random: fn(&mut [u8]) -> bool) -> Result<Self> {
        let mut ce = dma.alloc(CE_BYTES, true)?;
        let mut engine = Engine::new(CE_BYTES)?;
        engine.power_up(&mut regs, &mut ce)?;
        engine.post_receive(&mut regs, &mut ce)?;
        // ath10k_htt_rx_alloc/ring_refill: the host RX ring, before HTT set-up.
        let mut htt = dma.alloc(HTT_BYTES, true)?;
        let mut rx_ring = htt_rx::RxRing::new(0, HTT_RING, HTT_BUFFERS, HTT_RX_POSTED, HTT_BYTES)?;
        let fw_index = rx_ring.fill(&mut htt)?;
        let tx = dma.alloc(TX_BYTES, false)?;
        let mut radio = Self::with(regs, dma, engine, ce, htt, tx, Htc::new()?, rx_ring, random_mac, random);
        radio.fw_index = fw_index;
        radio.log.push_back(format!("wlan-ce: rings up; htt rx {} buffers", HTT_RX_POSTED));
        Ok(radio)
    }
    #[allow(clippy::too_many_arguments)]
    fn with(regs: R, dma: D, engine: Engine, ce: D::Buffer, htt: D::Buffer, tx: D::Buffer, htc: Htc, rx_ring: htt_rx::RxRing,
            random_mac: [u8; 6], random: fn(&mut [u8]) -> bool) -> Self {
        Self {
            regs,
            dma,
            engine,
            ce,
            htt,
            tx,
            chunks: Vec::new(),
            htc,
            rx_ring,
            fw_index: 0,
            stage: Stage::HtcReady,
            service: None,
            service_seen: false,
            ready_seen: false,
            mac: None,
            freqs: Vec::new(),
            random_mac,
            random,
            wmi_queue: VecDeque::new(),
            htt_wait_until: 0,
            htt_version: false,
            htt_setup_sent: false,
            next_mgmt: 0,
            data_free: (0..DATA_SLOTS as u16).rev().collect(),
            tx_backlog: VecDeque::new(),
            rx_out: VecDeque::new(),
            scan: None,
            last_scan: Vec::new(),
            scan_failed: false,
            join: None,
            counters: Counters::default(),
            log: VecDeque::new(),
        }
    }
    /// What a restarted owner needs to carry on with the running firmware (DRIVER-RESTART.md: the copy engines can't be
    /// stopped, so the next run takes them over): only between joins, with nothing queued (`quiet`). The buffers
    /// themselves go with the owner's handoff, in the order `Dma::alloc` made them, and `resume` asks for them again in
    /// that order.
    pub fn save(&self) -> Result<Vec<u64>> {
        if !self.quiet() || self.stage != Stage::Ready {
            return Err(Error::Busy);
        }
        let mut out = alloc::vec![SAVE_VERSION];
        self.engine.save(&mut out);
        self.htc.save(&mut out);
        let mac = self.mac.ok_or(Error::Missing)?;
        let mut m = [0u8; 8];
        m[..6].copy_from_slice(&mac);
        out.extend([u64::from(self.fw_index), u64::from_le_bytes(m), u64::from(self.next_mgmt), self.htt_version as u64]);
        out.push(self.freqs.len() as u64);
        out.extend(self.freqs.iter().map(|&f| u64::from(f)));
        out.push(self.data_free.len() as u64);
        out.extend(self.data_free.iter().map(|&i| u64::from(i)));
        out.push(self.chunks.len() as u64);
        out.extend(self.chunks.iter().map(|c| c.len() as u64));
        Ok(out)
    }
    /// Nothing joined, scanning or waiting to be sent: what `save` needs. `leave`, then poll until quiet.
    pub fn quiet(&self) -> bool {
        self.join.is_none() && self.scan.is_none() && self.wmi_queue.is_empty() && self.tx_backlog.is_empty()
    }
    /// The radio a previous run `save`d, over the buffers it handed over: `dma` returns them in the order it made them.
    pub fn resume(regs: R, mut dma: D, random: fn(&mut [u8]) -> bool, saved: &[u64]) -> Result<Self> {
        let mut words = saved.iter().copied();
        if words.next() != Some(SAVE_VERSION) {
            return Err(Error::Unsupported);
        }
        let engine = Engine::restore(CE_BYTES, &mut words).ok_or(Error::Malformed)?;
        let htc = Htc::restore(&mut words).ok_or(Error::Malformed)?;
        let ce = dma.alloc(CE_BYTES, true)?;
        let htt = dma.alloc(HTT_BYTES, true)?;
        let rx_ring = htt_rx::RxRing::adopt(0, HTT_RING, HTT_BUFFERS, HTT_RX_POSTED, HTT_BYTES, htt.iova())?;
        let tx = dma.alloc(TX_BYTES, false)?;
        let mut w = || words.next().ok_or(Error::Malformed);
        let fw_index = w()? as u16;
        let mac: [u8; 6] = w()?.to_le_bytes()[..6].try_into().map_err(|_| Error::Malformed)?;
        let next_mgmt = w()? as u32;
        let htt_version = w()? == 1;
        let freqs = (0..w()?.min(256)).map(|_| w().map(|f| f as u16)).collect::<Result<Vec<_>>>()?;
        let data_free = (0..w()?.min(DATA_SLOTS as u64)).map(|_| w().map(|i| i as u16)).collect::<Result<Vec<_>>>()?;
        let sizes = (0..w()?.min(64)).map(|_| w().map(|b| b as usize)).collect::<Result<Vec<_>>>()?;
        let mut radio = Self::with(regs, dma, engine, ce, htt, tx, htc, rx_ring, mac, random);
        for bytes in sizes {
            let chunk = radio.dma.alloc(bytes, true)?;
            radio.chunks.push(chunk);
        }
        (radio.fw_index, radio.mac, radio.next_mgmt, radio.htt_version) = (fw_index, Some(mac), next_mgmt, htt_version);
        (radio.freqs, radio.data_free) = (freqs, data_free);
        (radio.service_seen, radio.ready_seen, radio.htt_setup_sent, radio.stage) = (true, true, true, Stage::Ready);
        radio.log.push_back(format!("wlan-ce: resumed; mac {}", station::mac_text(mac)));
        Ok(radio)
    }
    pub fn stage(&self) -> Stage {
        self.stage
    }
    pub fn mac(&self) -> Option<[u8; 6]> {
        self.mac
    }
    /// The next line for the owner's log.
    pub fn take_log(&mut self) -> Option<String> {
        self.log.pop_front()
    }
    /// A CE interrupt: clear its copy-complete status.
    pub fn interrupt(&mut self, ce: usize) {
        self.counters.interrupts += 1;
        self.engine.clear_interrupt(&mut self.regs, ce);
    }

    /// Start a passive scan; false if one can't start now (not ready, scanning, or joined: the last results stay).
    pub fn scan(&mut self, now: u64) -> Result<bool> {
        if self.stage != Stage::Ready || self.scan.is_some() || self.join.is_some() {
            return Ok(false);
        }
        let (scan, command) = Scan::new(&self.freqs, now)?;
        self.wmi_queue.push_back(("start scan", command));
        self.scan = Some(scan);
        self.scan_failed = false;
        Ok(true)
    }
    pub fn scanning(&self) -> bool {
        self.scan.is_some()
    }
    pub fn scan_failed(&self) -> bool {
        self.scan_failed
    }
    /// The last completed scan's BSSes, strongest first.
    pub fn scan_results(&self) -> &[Seen] {
        &self.last_scan
    }
    /// Join `target` (from `scan_results`); `pmk` for WPA2, None for an open network.
    pub fn join(&mut self, target: Seen, pmk: Option<[u8; 32]>, now: u64) -> Result<()> {
        let mac = self.mac.ok_or(Error::Busy)?;
        if self.stage != Stage::Ready || self.scan.is_some() || self.join.is_some() {
            return Err(Error::Busy);
        }
        self.join = Some(Join::new(mac, target, pmk, self.random, now)?);
        Ok(())
    }
    /// Leave the joined BSS, if any.
    pub fn leave(&mut self, now: u64) {
        if let Some(j) = self.join.as_mut() {
            j.leave(None, now);
        }
    }
    /// The joined (or joining) BSS and where its link stands; None when no join is in progress.
    pub fn link(&self) -> Option<(&Seen, Link)> {
        self.join.as_ref().map(|j| (j.target(), j.link()))
    }
    /// An Ethernet frame from netd; dropped (and counted) unless the port is open and a TX slot is free soon.
    pub fn send(&mut self, ethernet: &[u8]) {
        match self.join.as_mut().and_then(|j| j.data_tx(ethernet)) {
            Some(frame) if self.tx_backlog.len() < TX_BACKLOG => self.tx_backlog.push_back(("data", frame)),
            _ => self.counters.tx_dropped += 1,
        }
    }
    /// The next Ethernet frame for netd.
    pub fn receive(&mut self) -> Option<Vec<u8>> {
        self.rx_out.pop_front()
    }

    /// One pass: completed sends, received frames, HTC/WMI/HTT, the station, and what is queued to send. Ok(true) if
    /// anything moved. An Err is a broken radio: the owner reports it and stops using this one.
    pub fn poll(&mut self, now: u64) -> Result<bool> {
        let mut busy = false;
        for ce in [0, 3, 4] {
            busy |= self.engine.completed_sends(&mut self.regs, &mut self.ce, ce)? != 0;
        }
        for ce in Engine::receive_pipes() {
            while let Some(bytes) = self.engine.receive(&mut self.regs, &mut self.ce, ce)? {
                busy = true;
                if bytes.is_empty() || ce == 5 {
                    continue;
                }
                // ath10k drops frames for unconnected endpoints and unsolicited control messages with a warning.
                let frame = match self.htc.receive(&bytes) {
                    Ok(Some(frame)) => frame,
                    Ok(None) | Err(Error::Correlation) => continue,
                    Err(e) => return Err(e),
                };
                if self.htc.wmi.is_some_and(|w| w.eid == frame.eid) {
                    self.wmi_event(&frame.payload, now)?;
                } else if self.htc.htt.is_some_and(|h| h.eid == frame.eid) {
                    self.htt_message(&frame.payload, now);
                }
            }
        }
        while let Some(out) = self.htc.next()? {
            self.engine.send(&mut self.regs, &mut self.ce, out.pipe as usize, out.eid, &out.bytes)?;
        }
        busy |= self.htt_setup(now)?;
        if let Some(j) = self.join.as_mut() {
            j.poll(now);
            self.log.extend(j.log.drain(..));
            while let Some(action) = j.next_action() {
                match action {
                    Action::Wmi(name, cmd) => self.wmi_queue.push_back((name, cmd)),
                    Action::Mgmt(name, frame) => {
                        if frame.len() > MGMT_SLOT {
                            return Err(Error::Length);
                        }
                        let desc = self.next_mgmt;
                        self.next_mgmt = self.next_mgmt.wrapping_add(1);
                        let slot = desc as usize % MGMT_SLOTS * MGMT_SLOT;
                        self.tx.write(slot, &frame);
                        let cmd = wmi_sta::mgmt_tx(station::VDEV, desc, self.tx.iova() + slot as u64, &frame)?;
                        self.wmi_queue.push_back((name, wmi::command(wmi_sta::cmd::MGMT_TX_SEND, &cmd)));
                    }
                    Action::Data(name, frame) => self.tx_backlog.push_front((name, frame)),
                }
            }
            if j.link() == Link::Down {
                if let Some(why) = j.failure {
                    self.log.push_back(format!("wlan-join: ended: {why}"));
                }
                self.join = None;
                self.tx_backlog.clear();
            }
        }
        if let Some(scan) = self.scan.as_ref()
            && scan.expired(now)
        {
            self.log.push_back(String::from("wlan-scan: no completion; given up"));
            self.scan = None;
            self.scan_failed = true;
        }
        busy |= self.send_data()?;
        busy |= self.send_wmi(now)?;
        self.stage = match (self.htc.stage(), self.service_seen, self.ready_seen) {
            (htc::Stage::WaitReady, ..) => Stage::HtcReady,
            (htc::Stage::Started, false, _) => Stage::ServiceReady,
            (htc::Stage::Started, true, false) => Stage::WmiReady,
            (htc::Stage::Started, true, true) if self.htt_setup_sent && self.wmi_queue.is_empty() && self.mac.is_some() => Stage::Ready,
            (htc::Stage::Started, true, true) => self.stage.max(Stage::WmiReady),
            _ => Stage::HtcConnect,
        };
        Ok(busy)
    }

    fn wmi_event(&mut self, payload: &[u8], now: u64) -> Result<()> {
        let (id, body) = wmi::event(payload)?;
        self.counters.wmi_events += 1;
        match id {
            wmi::SERVICE_READY_EVENTID if !self.service_seen => {
                let s = wmi::service_ready(body)?;
                self.log.push_back(format!("wlan-wmi: service ready fw={:#x} reqs={}", s.fw_build, s.mem_reqs.len()));
                // ath10k_wmi_event_service_ready_work host memory.
                let mut chunks = Vec::new();
                let mut total = 0;
                for r in &s.mem_reqs {
                    let bytes = r.bytes()? as usize;
                    let pages = bytes.div_ceil(4096) * 4096;
                    total += pages;
                    if pages == 0 || total > CHUNK_LIMIT {
                        return Err(Error::Range);
                    }
                    let m = self.dma.alloc(pages, true)?;
                    chunks.push(wmi::Chunk { req_id: r.req_id, address: m.iova(), bytes: bytes as u32 });
                    self.chunks.push(m);
                }
                let body = wmi::init(&s, &chunks)?;
                self.wmi_queue.push_back(("init", wmi::command(wmi::INIT_CMDID, &body)));
                self.service = Some(s);
                self.service_seen = true;
            }
            wmi::READY_EVENTID if self.service.is_some() && !self.ready_seen => {
                let ready = wmi::ready(body)?;
                self.ready_seen = true;
                let mut lines = Vec::new();
                let service = self.service.as_ref().ok_or(Error::Missing)?;
                let (mac, commands, freqs) = station::setup(&ready, service, self.random_mac, &mut lines)?;
                self.log.extend(lines);
                self.log.push_back(format!("wlan-wmi: ready mac={}", station::mac_text(mac)));
                // ath10k_htt_setup's first step: HTT version request, before ath10k_start's commands.
                let h = self.htc.htt.ok_or(Error::Missing)?;
                let out = self.htc.send(h.eid, &wmi_scan::HTT_VERSION_REQUEST)?;
                self.engine.send(&mut self.regs, &mut self.ce, out.pipe as usize, out.eid, &out.bytes)?;
                self.htt_wait_until = now + HTT_VERSION_NS;
                self.wmi_queue.extend(commands);
                self.mac = Some(mac);
                self.freqs = freqs;
            }
            _ => {
                if let Some(j) = self.join.as_mut() {
                    j.wmi_event(id, body, now);
                } else if let Some(scan) = self.scan.as_mut() {
                    match scan.event(id, body, now) {
                        Ok(true) => {
                            let scan = self.scan.take().unwrap();
                            self.log.push_back(format!("wlan-scan: complete bss={} frames={}", scan.bss.len(), scan.frames));
                            self.last_scan = scan.bss;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            self.log.push_back(format!("wlan-scan: failed {e:?}"));
                            self.scan = None;
                            self.scan_failed = true;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn htt_message(&mut self, payload: &[u8], now: u64) {
        let kind = payload.first().copied().unwrap_or(0xff);
        if !self.htt_version && wmi_scan::htt_version(payload).is_some() {
            self.htt_version = true;
        }
        if let Ok(Some(pm)) = wmi_sta::parse_peer_map(payload)
            && let Some(j) = self.join.as_mut()
        {
            j.peer_map(pm, now);
        }
        if let Ok(Some(c)) = htt_tx::parse_tx_compl(payload) {
            for id in c.msdu_ids {
                if (id as usize) < DATA_SLOTS && !self.data_free.contains(&id) {
                    self.data_free.push(id);
                }
            }
        }
        if kind != htt_rx::T2H_RX_IN_ORD_PADDR_IND {
            return;
        }
        let Ok(ind) = htt_rx::parse_in_ord(payload) else {
            self.counters.htt_errors += 1;
            return;
        };
        let offload = ind.info & htt_rx::IN_ORD_OFFLOAD != 0;
        for m in ind.msdus {
            let (frame, info) = if offload {
                // ath10k_htt_rx_h_rx_offload: a short header, then the frame.
                match self.rx_ring.pop_offload(&mut self.htt, m) {
                    Ok(o) => (o.frame, None),
                    Err(_) => {
                        self.counters.htt_errors += 1;
                        continue;
                    }
                }
            } else {
                match self.rx_ring.pop_desc(&mut self.htt, m) {
                    Ok((bytes, info)) => (bytes, Some(info)),
                    Err(_) => {
                        self.counters.htt_errors += 1;
                        continue;
                    }
                }
            };
            if let Some(j) = self.join.as_mut() {
                if let Some(ethernet) = j.data_rx(&frame, info, now) {
                    if self.rx_out.len() < RX_BACKLOG {
                        self.counters.rx_frames += 1;
                        self.rx_out.push_back(ethernet);
                    } else {
                        self.counters.rx_dropped += 1;
                    }
                }
            } else if let (Some(scan), Some(info)) = (self.scan.as_mut(), info) {
                scan.htt_frame(&frame, info.rssi_comb);
            }
        }
    }

    /// ath10k_htt_setup after the version conf (or its wait): frag-desc bank, RX ring (all flags, including MGMT_RX)
    /// and aggregation limits.
    fn htt_setup(&mut self, now: u64) -> Result<bool> {
        if self.htt_setup_sent || !self.ready_seen || !(self.htt_version || now >= self.htt_wait_until) {
            return Ok(false);
        }
        let h = self.htc.htt.ok_or(Error::Missing)?;
        let ring = self.rx_ring.config(self.fw_index)?;
        for msg in [htt_rx::frag_desc_bank(self.htt.iova() + HTT_FRAG_BANK as u64), ring, htt_rx::aggr_cfg()] {
            let out = self.htc.send(h.eid, &msg)?;
            self.engine.send(&mut self.regs, &mut self.ce, out.pipe as usize, out.eid, &out.bytes)?;
        }
        self.htt_setup_sent = true;
        self.log.push_back(String::from("wlan-htt: frag bank, rx ring, aggr sent"));
        Ok(true)
    }

    /// HTT data TX (ath10k_htt_tx_64): the frame in a TX slot, its ext descriptor in the frag-desc bank, TX_FRM on HTT.
    fn send_data(&mut self) -> Result<bool> {
        let mut busy = false;
        while self.htt_setup_sent && !self.tx_backlog.is_empty() {
            let Some(h) = self.htc.htt else { break };
            let Some(&id) = self.data_free.last() else { break };
            let (_, frame) = self.tx_backlog.front().ok_or(Error::Missing)?;
            if frame.len() > DATA_SLOT {
                self.tx_backlog.pop_front();
                self.counters.tx_dropped += 1;
                continue;
            }
            let slot = MGMT_SLOTS * MGMT_SLOT + usize::from(id) * DATA_SLOT;
            let frame_paddr = self.tx.iova() + slot as u64;
            let ext = HTT_FRAG_BANK + usize::from(id) * htt_tx::EXT_DESC_BYTES;
            // The CE ring is full: try again on the next pass.
            if !self.engine.has_room(&mut self.ce, h.ul_pipe as usize) {
                break;
            }
            let msg = htt_tx::tx_frm(station::VDEV as u8, id, htt_tx::no_encrypt(frame), self.htt.iova() + ext as u64, frame)?;
            // The frame and its descriptor are in place before the device can read TX_FRM.
            self.tx.write(slot, frame);
            self.htt.write(ext, &htt_tx::ext_desc(frame_paddr, frame.len() as u16));
            let out = self.htc.send(h.eid, &msg)?;
            self.engine.send(&mut self.regs, &mut self.ce, out.pipe as usize, out.eid, &out.bytes)?;
            self.tx_backlog.pop_front();
            self.data_free.pop();
            self.counters.tx_frames += 1;
            busy = true;
        }
        Ok(busy)
    }

    /// WMI commands in order; each waits for the one HTC credit. After WMI ready they wait for the HTT set-up.
    fn send_wmi(&mut self, now: u64) -> Result<bool> {
        let gate = !self.ready_seen || self.htt_setup_sent;
        let (true, Some(w)) = (gate, self.htc.wmi) else { return Ok(false) };
        let Some((name, cmd)) = self.wmi_queue.front() else { return Ok(false) };
        if !self.engine.has_room(&mut self.ce, w.ul_pipe as usize) {
            return Ok(false);
        }
        match self.htc.send(w.eid, cmd) {
            Ok(out) => {
                self.engine.send(&mut self.regs, &mut self.ce, out.pipe as usize, out.eid, &out.bytes)?;
                let name = *name;
                self.wmi_queue.pop_front();
                if let Some(j) = self.join.as_mut() {
                    j.wmi_sent(name, now);
                }
                Ok(true)
            }
            Err(Error::Busy) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{collections::BTreeMap, vec};

    #[derive(Default)]
    struct Regs(BTreeMap<u32, u32>);
    impl Registers for Regs {
        fn read(&mut self, offset: u32) -> u32 {
            *self.0.get(&offset).unwrap_or(&0)
        }
        fn write(&mut self, offset: u32, value: u32) {
            self.0.insert(offset, value);
        }
    }
    struct Mem {
        iova: u64,
        bytes: Vec<u8>,
    }
    impl Arena for Mem {
        fn iova(&self) -> u64 {
            self.iova
        }
        fn len(&self) -> usize {
            self.bytes.len()
        }
        fn read(&mut self, offset: usize, out: &mut [u8]) {
            out.copy_from_slice(&self.bytes[offset..offset + out.len()]);
        }
        fn write(&mut self, offset: usize, bytes: &[u8]) {
            self.bytes[offset..offset + bytes.len()].copy_from_slice(bytes);
        }
    }
    /// Device addresses from 1 MiB up, as DmaSpace gives them, and what was asked for.
    #[derive(Default)]
    struct Space {
        next: u64,
        asked: Vec<(usize, bool)>,
    }
    impl Dma for &mut Space {
        type Buffer = Mem;
        fn alloc(&mut self, bytes: usize, device_writes: bool) -> Result<Mem> {
            let bytes = bytes.next_multiple_of(4096);
            self.asked.push((bytes, device_writes));
            let iova = (1 << 20) + self.next;
            self.next += bytes as u64 + 4096;
            Ok(Mem { iova, bytes: vec![0; bytes] })
        }
    }
    fn random(out: &mut [u8]) -> bool {
        out.fill(7);
        true
    }

    #[test]
    fn start_lays_out_rings_htt_and_tx_slots_and_waits_for_htc_ready() {
        let mut space = Space::default();
        let mut radio = Radio::start(Regs::default(), &mut space, [2, 0, 0, 0, 0, 1], random).unwrap();
        assert_eq!(radio.stage(), Stage::HtcReady);
        assert!(radio.poll(1).is_ok());
        // Nothing to scan or join on, and netd's frames are dropped until a port is open.
        assert!(!radio.scan(1).unwrap());
        radio.send(&[0xff; 60]);
        assert_eq!(radio.counters.tx_dropped, 1);
        assert_eq!(radio.receive(), None);
        while radio.take_log().is_some() {}
        drop(radio);
        assert_eq!(space.asked, [(CE_BYTES, true), (HTT_BYTES, true), (TX_BYTES, false)]);
    }

    #[test]
    fn a_saved_radio_resumes_over_the_same_buffers() {
        let mut space = Space::default();
        let mut radio = Radio::start(Regs::default(), &mut space, [2, 0, 0, 0, 0, 1], random).unwrap();
        assert_eq!(radio.save(), Err(Error::Busy), "not before WMI ready");
        // As after WMI ready and the HTT set-up, with host memory for the firmware and some frames in flight.
        (radio.service_seen, radio.ready_seen, radio.htt_setup_sent, radio.stage) = (true, true, true, Stage::Ready);
        (radio.mac, radio.freqs, radio.next_mgmt, radio.fw_index) = (Some([2, 9, 8, 7, 6, 5]), vec![2412, 5180], 7, 2047);
        let chunk = (&mut *radio.dma).alloc(3 * 4096, true).unwrap();
        radio.chunks.push(chunk);
        radio.data_free.retain(|&id| id != 3);
        radio.join = Some(Join::new([2, 9, 8, 7, 6, 5], station_target(), None, random, 0).unwrap());
        assert_eq!(radio.save(), Err(Error::Busy), "not while joined");
        radio.join = None;
        let saved = radio.save().unwrap();
        drop(radio);
        // The next run's Dma hands back the same buffers in the same order.
        let asked = core::mem::take(&mut space.asked);
        let mut replay = Space::default();
        let resumed = Radio::resume(Regs::default(), &mut replay, random, &saved).unwrap();
        assert_eq!(resumed.stage(), Stage::Ready);
        assert_eq!(resumed.mac(), Some([2, 9, 8, 7, 6, 5]));
        assert_eq!((resumed.freqs.clone(), resumed.next_mgmt, resumed.fw_index), (vec![2412, 5180], 7, 2047));
        assert_eq!(resumed.data_free.len(), DATA_SLOTS - 1);
        assert!(!resumed.data_free.contains(&3));
        drop(resumed);
        assert_eq!(replay.asked, asked);
        assert!(Radio::resume(Regs::default(), &mut Space::default(), random, &saved[..saved.len() - 3]).is_err());
    }
    fn station_target() -> Seen {
        use crate::ieee80211 as f;
        let elements = f::Elements { ssid: Some(b"cafe".to_vec()), rates: Some(vec![0x82]), ..Default::default() };
        let beacon = f::Beacon { bssid: [2, 0, 0, 0, 0, 7], beacon_interval: 100, capability: 1, elements };
        Seen { bssid: [2, 0, 0, 0, 0, 7], ssid: b"cafe".to_vec(), channel: 1, rssi: -40, protection: station::Protection::Open, beacon: Some(beacon) }
    }
}
