// SPDX-License-Identifier: GPL-2.0-or-later
//! Wi-Fi mode: after the retained mapping, map one more DMA region, enable bus
//! mastering and run the BCM4387 bring-up from `apple-wifi` over BAR0/BAR2.
use super::*;
use apple_wifi::pcie::{self, Bus};

/// DMA region for rings and buffers, mapped at this device address.
const DMA_IOVA: u64 = 0x100000;
const DMA_BYTES: u64 = 1 << 20;
/// Start chip operations no earlier than this uptime, so a wired log reader can
/// attach first and a stall still leaves a trail.
const START_NS: u64 = 12_000_000_000;
/// Pause after announcing each early step (see `Bus::step`).
const STEP_PAUSE_MS: u64 = 1000;

pub(super) struct Window {
    view: Mapping,
    _memory: Memory,
    _resource: OwnedHandle,
}
impl Window {
    pub(super) fn map(resource: OwnedHandle, base: u64, size: u64) -> Result<Self, Error> {
        let r = info(resource.as_handle().as_raw())?;
        if r[0] != 8 || r[2] != size || r[5] != base {
            println!("apple-pcie-link: Wi-Fi window {base:#x} rejected kind={} size={} base={:#x}", r[0], r[2], r[5]);
            return Err(Error::AccessDenied);
        }
        let raw = sys::mem_physical(resource.as_handle().as_raw(), base, size)?;
        // SAFETY: successful MEM_PHYSICAL creates a unique Memory slot.
        let memory = unsafe { Memory::from_raw(raw) };
        let view = memory.map(0, size, vm::READ | vm::WRITE)?;
        Ok(Self { view, _memory: memory, _resource: resource })
    }
    fn at(&self, offset: u32, bytes: u32) -> u64 {
        assert!(offset as u64 + bytes as u64 <= self.view.len(), "Wi-Fi window access out of range");
        self.view.address() + offset as u64
    }
}

/// Firmware module: `DWIFI001`, entry count, then (kind, offset, length)
/// triples and data. Built on the host by `dross/aarch64/apple/wifi-module.py`.
struct Module {
    _map: Mapping,
    _memory: Memory,
    base: usize,
    len: usize,
}
impl Module {
    fn open(handle: OwnedHandle) -> Result<Self, Error> {
        // SAFETY: init passes the module as a Memory handle we now own.
        let memory = unsafe { Memory::from_raw(handle.into_raw()) };
        let size = sys::mem_size(memory.as_handle().as_raw())?;
        let map = memory.map(0, size, vm::READ)?;
        let base = map.address() as usize;
        Ok(Self { _map: map, _memory: memory, base, len: size as usize })
    }
    fn bytes(&self) -> &[u8] {
        // SAFETY: the read-only mapping lives as long as self.
        unsafe { core::slice::from_raw_parts(self.base as *const u8, self.len) }
    }
    fn part(&self, kind: u32) -> Option<&[u8]> {
        let b = self.bytes();
        if b.len() < 12 || &b[..8] != b"DWIFI001" {
            return None;
        }
        let count = u32::from_le_bytes(b[8..12].try_into().ok()?) as usize;
        for i in 0..count.min(16) {
            let at = 12 + i * 12;
            let word = |o: usize| u32::from_le_bytes(b[at + o..at + o + 4].try_into().unwrap());
            if b.len() < at + 12 {
                return None;
            }
            if word(0) == kind {
                let (off, len) = (word(4) as usize, word(8) as usize);
                return b.get(off..off.checked_add(len)?);
            }
        }
        None
    }
}

struct WifiBus<'a> {
    config: u64,
    regs: &'a Window,
    tcm: &'a Window,
}
impl Bus for WifiBus<'_> {
    fn cfg_read32(&mut self, offset: u16) -> u32 {
        io::device_fence();
        let v = io::read32(self.config + offset as u64);
        io::device_fence();
        v
    }
    fn cfg_write32(&mut self, offset: u16, value: u32) {
        io::device_fence();
        io::write32(self.config + offset as u64, value);
        io::device_fence();
    }
    fn reg_read32(&mut self, offset: u32) -> u32 {
        io::read32(self.regs.at(offset, 4))
    }
    fn reg_write32(&mut self, offset: u32, value: u32) {
        io::write32(self.regs.at(offset, 4), value);
        io::device_fence();
    }
    fn tcm_read32(&mut self, offset: u32) -> u32 {
        io::read32(self.tcm.at(offset, 4))
    }
    fn tcm_write32(&mut self, offset: u32, value: u32) {
        io::write32(self.tcm.at(offset, 4), value);
    }
    fn tcm_read16(&mut self, offset: u32) -> u16 {
        let address = self.tcm.at(offset, 2);
        let value: u32;
        // SAFETY: an aligned halfword inside the owned BAR2 mapping.
        unsafe { core::arch::asm!("ldrh {v:w}, [{a}]", v = out(reg) value, a = in(reg) address, options(nostack)) };
        value as u16
    }
    fn tcm_write16(&mut self, offset: u32, value: u16) {
        let address = self.tcm.at(offset, 2);
        // SAFETY: an aligned halfword inside the owned BAR2 mapping.
        unsafe { core::arch::asm!("strh {v:w}, [{a}]", v = in(reg) value as u32, a = in(reg) address, options(nostack)) };
    }
    fn tcm_read8(&mut self, offset: u32) -> u8 {
        io::read8(self.tcm.at(offset, 1))
    }
    fn now_ns(&mut self) -> u64 {
        sys::clock()
    }
    fn sleep_us(&mut self, us: u64) {
        if us < 1000 {
            let until = sys::clock() + us * 1000;
            while sys::clock() < until {
                core::hint::spin_loop();
            }
        } else {
            dross_rt::thread::sleep(Duration::from_nanos(us * 1000));
        }
    }
    fn random(&mut self, out: &mut [u8]) {
        if sys::random(out).is_err() {
            let mut x = sys::clock() | 1;
            for b in out {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                *b = x as u8;
            }
        }
    }
    fn dma_release(&mut self) {
        io::dma_release();
        io::device_fence();
    }
    fn dma_acquire(&mut self) {
        io::dma_acquire();
    }
    fn log(&mut self, args: core::fmt::Arguments<'_>) {
        println!("{args}");
    }
    fn step(&mut self, what: &str) {
        println!("wifi: step {what}");
        dross_rt::thread::sleep(Duration::from_millis(STEP_PAUSE_MS));
    }
}

/// Halfword COMMAND store; `value` keeps memory decoding on.
unsafe fn command_store(address: u64, value: u16) {
    // SAFETY: caller passes the mapped COMMAND halfword of an owned function.
    unsafe {
        core::arch::asm!("strh {v:w}, [{a}]", v = in(reg) value as u32, a = in(reg) address, options(nostack, preserves_flags));
    }
    io::device_fence();
}

impl<P: PinCtrl> Native<P> {
    pub fn wifi(&mut self) {
        if let Err(error) = self.wifi_inner() {
            println!("apple-pcie-link: Wi-Fi STOP {error:?}");
        }
    }
    fn wifi_inner(&mut self) -> Result<(), Error> {
        let firmware = self.firmware.take().ok_or(Error::NotFound)?;
        let module = Module::open(firmware)?;
        // OETH starts with Info and a down link, before netd's first read.
        if let Some(channel) = &self.ethernet {
            let info = oscar_ethernet::encode(oscar_ethernet::Packet::Info(oscar_ethernet::Info {
                mac: self.wifi_mac.or_else(|| module.part(6).and_then(|m| m.try_into().ok())).unwrap_or([0; 6]),
                mtu: 1500,
                link: oscar_ethernet::Link { up: false, mbps: 0 },
            }))
            .map_err(|_| Error::InvalidArgs)?;
            sys::channel_write(channel.as_handle().as_raw(), &info, &[])?;
        }
        let now = sys::clock();
        if now < START_NS {
            println!("apple-pcie-link: Wi-Fi waiting {} ms for the log reader", (START_NS - now) / 1_000_000);
            dross_rt::thread::sleep_until(Deadline::at_monotonic_ns(START_NS));
        }
        let parts = [1, 2, 3, 4, 5, 6].map(|k| module.part(k));
        let [Some(code), Some(nvram), Some(clm), txcap, calibration, mac] = parts else {
            println!("apple-pcie-link: Wi-Fi firmware module incomplete");
            return Err(Error::InvalidArgs);
        };
        // The device tree's loader data wins over any bundled copy.
        let cal_dt = self.wifi_cal.take();
        let calibration = cal_dt.as_deref().or(calibration);
        let mac: [u8; 6] = match (self.wifi_mac, mac) {
            (Some(m), _) => m,
            (None, Some(m)) => m.try_into().map_err(|_| Error::InvalidArgs)?,
            (None, None) => {
                println!("apple-pcie-link: Wi-Fi has no MAC address");
                return Err(Error::InvalidArgs);
            }
        };
        println!("apple-pcie-link: Wi-Fi loader data from device tree: mac={} calibration={}",
            self.wifi_mac.is_some(), cal_dt.is_some());
        let fw = pcie::Firmware {
            code,
            nvram,
            clm,
            txcap: txcap.unwrap_or(&[]),
            calibration: calibration.unwrap_or(&[]),
            mac,
        };
        println!(
            "apple-pcie-link: Wi-Fi firmware code={} nvram={} clm={} txcap={} cal={}",
            fw.code.len(), fw.nvram.len(), fw.clm.len(), fw.txcap.len(), fw.calibration.len()
        );
        let mut windows = core::mem::take(&mut self.wifi_windows);
        if windows.len() != 2 {
            return Err(Error::NotFound);
        }
        let tcm = Window::map(windows.pop().unwrap(), 0x6c0000000, 0x1000000)?;
        let regs = Window::map(windows.pop().unwrap(), 0x6c1000000, 0x10000)?;
        // All DART mappings precede bus mastering; MAP compares the whole
        // config inventory with its creation baseline.
        let memory = Memory::create(DMA_BYTES, vm::CONTIGUOUS)?;
        let view = memory.map(0, DMA_BYTES, vm::READ | vm::WRITE)?;
        self.dma.as_mut().ok_or(Error::NotFound)?.map_extra(&memory, DMA_BYTES, DMA_IOVA)?;
        println!("apple-pcie-link: Wi-Fi DMA {DMA_BYTES:#x} bytes at IOVA {DMA_IOVA:#x}");
        // apple_pcie_add_device: route the Wi-Fi requester (bus 1, 00.0) to
        // DART stream 0 (iommu-map <0x100 &pcie0_dart 0 1>) in a free slot.
        let port = self.pages[0].view.address();
        let slot = (0..apple::RID2SID_ENTRIES as u64)
            .find(|i| io::read32(port + apple::RID2SID as u64 + 4 * i) & (1 << 31) == 0)
            .ok_or(Error::NoResources)?;
        io::write32(port + apple::RID2SID as u64 + 4 * slot, (1 << 31) | 0x100);
        io::device_fence();
        let route = io::read32(port + apple::RID2SID as u64 + 4 * slot);
        println!("apple-pcie-link: Wi-Fi RID2SID[{slot}] = {route:#x}");
        if route != (1 << 31) | 0x100 {
            return Err(Error::Busy);
        }
        let root = self.pages[2].view.address();
        let wifi = self.pages[3].view.address();
        // SAFETY: owned root and Wi-Fi ECAM pages; keep MSE, add BME.
        unsafe {
            command_store(root + 4, 6);
            command_store(wifi + 4, 6);
        }
        println!(
            "apple-pcie-link: Wi-Fi BME on; root command={:#x} wifi command={:#x}",
            io::read32(root + 4) & 0xffff,
            io::read32(wifi + 4) & 0xffff
        );
        let bus = WifiBus { config: wifi, regs: &regs, tcm: &tcm };
        // SAFETY: `view` and `memory` stay alive below, and the device sees
        // the region at DMA_IOVA through the retained DART domain.
        let dma = unsafe { pcie::Dma::new(view.address() as usize, DMA_IOVA, DMA_BYTES as usize) };
        let mut device = match pcie::start(bus, dma, &fw) {
            Ok(device) => device,
            Err(error) => {
                println!("apple-pcie-link: Wi-Fi start failed {error:?}");
                core::mem::forget((view, memory, regs, tcm, module));
                return Ok(());
            }
        };
        let result = (|| -> apple_wifi::Result<Vec<pcie::Seen>> {
            device.console();
            device.preinit(&fw)?;
            device.console();
            device.enable_events(&[0, 3, 5, 6, 7, 11, 12, 16, 46, 54, 69])?;
            device.set_int(pcie::C_SET_INFRA, 1)?;
            device.set_int(pcie::C_UP, 1)?;
            println!("apple-pcie-link: Wi-Fi interface up");
            let seen = pcie::escan(&mut device, 15_000_000_000)?;
            let wanted = module.part(7).and_then(|c| c.split(|&b| b == b'\n').next());
            let _ = &wanted;
            for s in &seen {
                let configured = wanted.is_some_and(|w| w == &s.ssid[..]);
                println!("apple-pcie-link: Wi-Fi scan {} configured={configured}", pcie::describe(s));
            }
            Ok(seen)
        })();
        let seen = result.as_ref().map(|s| s.as_slice()).unwrap_or(&[]);
        let mut store = self.store.take().map(dross_rt::protocol::directory::Client::new);
        let networks = saved_networks(module.part(7), store.as_mut());
        let mut joined = match &result {
            Ok(_) => join_best(&mut device, &networks, seen),
            Err(_) => false,
        };
        // Not connected: look for newly saved networks every 10 s.
        while result.is_ok() && !joined && store.is_some() {
            for _ in 0..50 {
                let _ = device.poll();
                device.console();
                dross_rt::thread::sleep(Duration::from_millis(200));
            }
            let networks = saved_networks(None, store.as_mut());
            if networks.is_empty() {
                continue;
            }
            match pcie::escan(&mut device, 15_000_000_000) {
                Ok(seen) => joined = join_best(&mut device, &networks, &seen),
                Err(e) => println!("apple-pcie-link: Wi-Fi rescan {e:?}"),
            }
        }
        device.console();
        // A one-line summary: a large log write can stall behind the console.
        println!("apple-pcie-link: Wi-Fi scan {:?} BSS, joined {joined}, events {}",
            result.as_ref().map(|s| s.len()), device.events.len());
        for e in device.events.iter().filter(|e| e.kind != 69).take(32) {
            println!("apple-pcie-link: Wi-Fi event kind={} status={} reason={} flags={:#x} len={}", e.kind, e.status, e.reason, e.flags, e.data.len());
        }
        // Keep the device, its DMA region and windows until watchdog reset.
        if joined {
            if let Some(channel) = self.ethernet.take() {
                bridge(&mut device, channel);
            }
        }
        loop {
            let _ = device.poll();
            device.console();
            dross_rt::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// Credentials part: `SSID\nPASSWORD\nwpa2|wpa3|open\n`.
/// Saved networks: a test packet's bundled part, else the device's private
/// Wi-Fi store (fsd `wifi` service through the broker view).
fn saved_networks(part: Option<&[u8]>, store: Option<&mut dross_rt::protocol::directory::Client>) -> Vec<oscar_wifi_control::store::Network> {
    use oscar_wifi_control::store::{self, Kind, Network};
    if let Some(credentials) = part {
        let mut lines = credentials.split(|&b| b == b'\n');
        if let (Some(ssid), Some(secret), Some(kind)) = (lines.next(), lines.next(), lines.next()) {
            let kind = match kind { b"open" => Kind::Open, b"wpa3" => Kind::Wpa3, _ => Kind::Wpa2 };
            return alloc::vec![Network { kind, ssid: ssid.to_vec(), secret: secret.to_vec() }];
        }
    }
    let Some(broker) = store else { return Vec::new() };
    use dross_rt::protocol::{directory, filesystem::{Directory, open_flags}, schema::PROTOCOL_FILES};
    let deadline = Deadline::from_now(Duration::from_secs(10));
    let result = broker
        .connect("wifi", PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, deadline)
        .map_err(|e| alloc::format!("broker {e:?}"))
        .and_then(|c| Directory::new(c.endpoint).map_err(|e| alloc::format!("directory {e:?}")))
        .and_then(|mut d| d.open(store::FILE, open_flags::READ, deadline).map_err(|e| alloc::format!("open {e:?}")))
        .and_then(|mut f| f.read_to_end(store::MAX_BYTES, deadline).map_err(|e| alloc::format!("read {e:?}")))
        .and_then(|bytes| store::decode(&bytes).map_err(|e| alloc::format!("decode {e:?}")));
    match result {
        Ok(networks) => {
            println!("apple-pcie-link: Wi-Fi {} saved networks", networks.len());
            networks
        }
        Err(e) => {
            println!("apple-pcie-link: Wi-Fi saved networks unavailable: {e}");
            Vec::new()
        }
    }
}

/// Join the strongest visible saved network, trying the others in turn.
fn join_best<B: Bus>(device: &mut pcie::Device<B>, networks: &[oscar_wifi_control::store::Network], seen: &[pcie::Seen]) -> bool {
    let mut visible: Vec<(i16, usize)> = networks.iter().enumerate()
        .filter_map(|(i, n)| seen.iter().filter(|s| s.ssid == n.ssid).map(|s| s.rssi).max().map(|r| (r, i)))
        .collect();
    visible.sort_by(|a, b| b.0.cmp(&a.0));
    println!("apple-pcie-link: Wi-Fi {} of {} saved networks visible", visible.len(), networks.len());
    for (_, i) in visible {
        let n = &networks[i];
        let ap = seen.iter().filter(|s| s.ssid == n.ssid).max_by_key(|s| s.rssi).and_then(|s| pcie::parse_rsn(&s.ies));
        let kind: &[u8] = match n.kind {
            oscar_wifi_control::store::Kind::Open => b"open",
            oscar_wifi_control::store::Kind::Wpa2 => b"wpa2",
            oscar_wifi_control::store::Kind::Wpa3 => b"wpa3",
        };
        if join_network(device, &n.ssid, &n.secret, kind, ap.as_ref()) {
            return true;
        }
    }
    false
}

fn join_network<B: Bus>(device: &mut pcie::Device<B>, ssid: &[u8], secret: &[u8], kind: &[u8], ap: Option<&pcie::Rsn>) -> bool {
    let security = match kind {
        b"open" => pcie::Security::Open,
        b"wpa3" => pcie::Security::Wpa3Sae(secret),
        _ => pcie::Security::Wpa2Psk(secret),
    };
    let label = core::str::from_utf8(kind).unwrap_or("?");
    println!("apple-pcie-link: Wi-Fi joining ({label}, SSID {} bytes)", ssid.len());
    let mut attempts = alloc::vec![(label, security)];
    // Further WPA2 variants in the same boot: the passphrase handed to the
    // firmware, then SAE when the AP offers it.
    if kind == b"wpa2" {
        attempts.push(("wpa2 passphrase", pcie::Security::Wpa2Passphrase(secret)));
        if ap.is_none_or(|r| r.akm.contains(&pcie::AKM_SAE)) {
            attempts.push(("wpa3 sae", pcie::Security::Wpa3Sae(secret)));
        }
    }
    for (label, security) in attempts {
        println!("apple-pcie-link: Wi-Fi join attempt ({label})");
        match pcie::join(device, ssid, security, ap, 20_000_000_000) {
            Ok(pcie::Joined::Authorized) => {
                println!("apple-pcie-link: Wi-Fi join authorized ({label})");
                return true;
            }
            other => {
                device.console();
                println!("apple-pcie-link: Wi-Fi join result ({label}) {other:?}");
                let _ = device.ioctl(0, 52, &[], 0); // BRCMF_C_DISASSOC before another attempt
            }
        }
    }
    // Check the key itself: the PMKID in the AP's message 1 is
    // HMAC-SHA1(PMK, "PMK Name" | AA | SPA). Only the comparison is logged.
    if kind == b"wpa2" {
        match pcie::eapol_probe(device, ssid, ap, 5_000_000_000) {
            Ok(Some(m1)) => {
                let mut aa = [0u8; 6];
                aa.copy_from_slice(&m1[6..12]);
                let spa = device.mac;
                let info = m1.get(19..21).map(|b| u16::from_be_bytes([b[0], b[1]])).unwrap_or(0);
                match apple_wifi::pmk::eapol_m1_pmkid(&m1) {
                    Some(theirs) => {
                        let mut pmk = apple_wifi::pmk::wpa2_pmk(secret, ssid);
                        let ours = apple_wifi::pmk::pmkid(&pmk, &aa, &spa);
                        pmk.fill(0);
                        println!("apple-pcie-link: Wi-Fi M1 key info {info:#06x}; PMKID matches our PMK: {}", ours == theirs);
                    }
                    None => println!("apple-pcie-link: Wi-Fi M1 key info {info:#06x} ({} bytes) has no PMKID", m1.len()),
                }
            }
            Ok(None) => println!("apple-pcie-link: Wi-Fi EAPOL probe saw no message 1"),
            Err(e) => println!("apple-pcie-link: Wi-Fi EAPOL probe {e:?}"),
        }
    }
    false
}

/// OETH bridge: received frames to netd, netd frames to the flow ring.
fn bridge<B: Bus>(device: &mut pcie::Device<B>, channel: OwnedHandle) -> ! {
    use oscar_ethernet::{Link, Packet, decode, encode};
    let raw = channel.as_handle().as_raw();
    let up = encode(Packet::Link(Link { up: true, mbps: 0 })).unwrap();
    if let Err(e) = sys::channel_write(raw, &up, &[]) {
        println!("apple-pcie-link: Wi-Fi OETH link-up write {e:?}");
    }
    println!("apple-pcie-link: Wi-Fi OETH link up");
    let mut bytes = alloc::vec![0u8; oscar_ethernet::MAX_PACKET];
    let mut handles = [Handle(0); 4];
    let (mut rx, mut tx, mut dropped) = (0u64, 0u64, 0u64);
    let mut report = sys::clock();
    loop {
        let _ = device.poll();
        for frame in core::mem::take(&mut device.rx_frames) {
            match sys::channel_write(raw, &encode(Packet::Frame(&frame)).unwrap(), &[]) {
                Ok(()) => rx += 1,
                Err(_) => dropped += 1,
            }
        }
        let mut moved = false;
        for _ in 0..32 {
            match sys::channel_read(raw, &mut bytes, &mut handles, 0) {
                Ok((n, 0)) => {
                    if let Ok(Packet::Frame(frame)) = decode(&bytes[..n]) {
                        match device.send(frame) {
                            Ok(()) => tx += 1,
                            Err(e) => {
                                dropped += 1;
                                println!("apple-pcie-link: Wi-Fi send {e:?}");
                            }
                        }
                        moved = true;
                    }
                }
                Ok((_, n)) => {
                    for h in &handles[..n] {
                        let _ = sys::close(*h);
                    }
                }
                Err(_) => break,
            }
        }
        if sys::clock() - report > 5_000_000_000 {
            report = sys::clock();
            device.console();
            println!("apple-pcie-link: Wi-Fi OETH rx={rx} tx={tx} dropped={dropped} tx_errors={}", device.tx_status_errors);
            for e in core::mem::take(&mut device.events).iter().filter(|e| e.kind != 69) {
                println!("apple-pcie-link: Wi-Fi event kind={} status={} reason={}", e.kind, e.status, e.reason);
            }
        }
        if !moved {
            dross_rt::thread::sleep(Duration::from_millis(1));
        }
    }
}
