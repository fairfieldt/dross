//! Ethernet adapters on the OHCI engine, each served on one of the run's Ethernet channels (`crate::nic`: `ethernet`
//! and `ethernet2`, netd's two links) with the OETH protocol, as the xHCI engine serves CDC-ECM (`crate::driver`'s
//! ethernet.rs): Info when the adapter is set up, Link on each change, frames both ways, and Link down when it leaves
//! (the client keeps the channel; the next adapter on it sends Info). Two kinds:
//! - the AX88179 (`crate::ax88179`: its registers and its framing), unproven: QEMU has no model of the chip;
//! - CDC-ECM (`crate::ecm`), such as Linux's f_ecm gadget (a Raspberry Pi as a bridge) or QEMU's usb-net: one frame
//!   a transfer each way, a zero-length packet after a frame that ends on a packet boundary, and its link from its
//!   notifications, or up shortly after its data interface is switched on if it sends none.
//!
//! Memory, from the device's DMA group (given back with it): an AX88179 has 2 receive buffers of
//! `ax88179::RX_MAX` (52 KiB) and 4 send slots of 2 KiB with its status report (12 KiB); a CDC-ECM adapter has
//! `ECM_RX` receive slots and `ECM_TX` send slots of `ECM_SLOT` bytes with its notification (12 KiB each way).
use super::*;
use crate::ax88179::{self, Adapter, Registers};
use crate::ecm::{self, Notice};
use crate::nic::{self, Accepts, Kind as NicKind};
use crate::usb_config::EndpointDescriptor;
use oscar_ethernet::{Info, Link, MAX_PACKET, Packet, decode, encode};

/// The client's requests, on the controller's notification.
pub const ETHERNET_EVENT: u64 = 1 << 61;
/// AX88179: bulk IN transfers kept queued, each big enough for a whole batch of frames (`ax88179::RX_MAX`), so the
/// adapter can fill one while the last is read.
const AX_RX: usize = 2;
const AX_TX: usize = 4;
const AX_SLOT: usize = 2048;
/// CDC-ECM: one frame a transfer, so more of them queued: at full speed a 1514-byte frame takes about 1.3 ms of the
/// bus, and 8 queued cover 10 ms of this run being busy elsewhere before the device has to hold frames back. A slot
/// is 24 packets of 64 bytes: a whole frame (at most 1514 bytes) always ends short or with a zero-length packet
/// inside it.
const ECM_RX: usize = 8;
const ECM_TX: usize = 7;
const ECM_SLOT: usize = 1536;
/// Frames and records held for the client: no more is asked of the adapter meanwhile.
const HELD: usize = 32;
/// The interrupt endpoint's report, after the send slots: the AX88179's 8 bytes, a CDC notification's 8 or 16.
const STATUS_BYTES: usize = 64;
/// More failed transfers in a row than this on one pipe: the adapter is leaving or broken; that pipe stops.
const ERRORS: u32 = 16;
const REPORT_NS: u64 = 5_000_000_000;
/// A CDC-ECM adapter that has said nothing of its link this long after its data interface was switched on is taken
/// to be connected, as Linux's cdc_ether leaves the carrier on until told otherwise (QEMU's usb-net never says).
const ECM_DEFAULT_LINK_NS: u64 = 500_000_000;
/// The rate a CDC-ECM adapter's link is reported at until it says: full speed's.
const ECM_DEFAULT_MBPS: u32 = 12;

/// One of the run's Ethernet channels and the adapter it serves, if any.
pub(super) struct Channel {
    pub(super) name: &'static str,
    handle: Handle,
    accepts: Accepts,
    /// The client's channel failed: nothing more is served on it.
    dead: bool,
    nic: Option<Network>,
}

impl Channel {
    /// The channels the bootstrap gives, in `nic::CHANNELS`' order, with what each takes (`%NAME-adapters`).
    pub(super) fn from_bootstrap(b: &Bootstrap) -> Vec<Channel> {
        let mut channels = Vec::new();
        for name in nic::CHANNELS {
            let Some(handle) = b.handle(name) else { continue };
            let (accepts, unknown) = Accepts::parse(b.value(&format!("{name}-adapters")));
            if let Some(unknown) = unknown {
                println!("usbd: %{name}-adapters names {unknown:?}, which is no adapter here (known: {})",
                    NicKind::ALL.map(NicKind::name).join(", "));
            }
            channels.push(Channel { name, handle, accepts, dead: false, nic: None });
        }
        channels
    }

    pub(super) fn handle(&self) -> Handle {
        self.handle
    }

    /// netd is gated and can't send more. Never replay pre-sleep frames to a new USB session.
    pub(super) fn discard_tx(&self, deadline: u64) -> bool {
        let mut b = [0; MAX_PACKET];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        while sys::clock() < deadline {
            match sys::channel_read(self.handle, &mut b, &mut handles, 0) {
                Ok((_, 0)) => {}
                Ok((_, count)) => {
                    for h in &handles[..count] { let _ = sys::close(*h); }
                    return false;
                }
                Err(Error::ShouldWait | Error::TimedOut) => return true,
                Err(_) => break,
            }
        }
        false
    }

    pub(super) fn identity(&self) -> Option<nic::Session> {
        self.nic.as_ref().map(|n| nic::Session { mac: n.mac, carrier: n.link.up })
    }

    pub(super) fn describe(&self) -> String {
        format!("{} ({})", self.name, self.accepts.names().collect::<Vec<_>>().join(", "))
    }
}

/// What drives the adapter.
#[derive(Clone, Copy)]
enum Driver {
    Ax88179(Adapter),
    Ecm(ecm::Config),
}

pub struct Network {
    address: u8,
    mac: [u8; 6],
    driver: Driver,
    inp: EdId,
    out: EdId,
    status: EdId,
    out_packet: u16,
    status_len: usize,
    /// `rx_depth` slots of `rx_slot` bytes.
    rx: DmaBuffer,
    rx_slot: usize,
    rx_depth: usize,
    rx_queued: VecDeque<(u32, usize)>,
    rx_next: usize,
    /// `tx_depth` slots of `tx_slot` bytes, then the interrupt endpoint's report at `status_at`.
    tx: DmaBuffer,
    tx_slot: usize,
    tx_depth: usize,
    /// Each send's transfer and its slot; a zero-length packet's transfer has none.
    tx_queued: VecDeque<(u32, Option<usize>)>,
    tx_next: usize,
    status_at: usize,
    status_xfer: Option<u32>,
    /// AX88179: the link state the interrupt endpoint last reported, not yet acted on.
    link_pending: Option<bool>,
    /// CDC-ECM: when the link is taken as up if the adapter hasn't said.
    default_link_at: Option<u64>,
    link: Link,
    received: VecDeque<Vec<u8>>,
    sending: VecDeque<Vec<u8>>,
    errors: (u32, u32, u32),
    stats: Stats,
}

#[derive(Default)]
struct Stats {
    since: u64,
    rx: u64,
    tx: u64,
    /// Frames the adapter sent that weren't frames (a bad AX88179 header, a CDC-ECM transfer of no frame's length).
    bad: u64,
    dropped: u64,
    /// Sends that needed a zero-length packet after them.
    zlp: u64,
    /// The largest frames each way.
    rx_max: usize,
    tx_max: usize,
}

impl Stats {
    /// What moved since `since`, for the log; None if nothing did.
    fn line(&self, now: u64) -> Option<alloc::string::String> {
        (self.rx + self.tx + self.bad + self.dropped != 0).then(|| alloc::format!(
            "{} ms: rx {} tx {} bad {} dropped {} zlp {} largest {} in / {} out", (now - self.since) / 1_000_000,
            self.rx, self.tx, self.bad, self.dropped, self.zlp, self.rx_max, self.tx_max))
    }
}

impl Network {
    pub(super) fn owns(&self, ed: EdId) -> bool {
        [self.inp, self.out, self.status].contains(&ed)
    }

    fn endpoints(&self) -> [EdId; 3] {
        [self.inp, self.out, self.status]
    }

    fn label(&self) -> &'static str {
        match self.driver {
            Driver::Ax88179(_) => "ax88179",
            Driver::Ecm(_) => "cdc-ecm",
        }
    }
}

/// The adapter's registers, through vendor requests on its default pipe.
struct Vendor<'a> {
    usb: &'a mut Usb,
    address: u8,
}

impl Registers for Vendor<'_> {
    fn read(&mut self, request: u8, value: u16, index: u16, into: &mut [u8]) -> bool {
        let setup = ax88179::setup(true, request, value, index, into.len() as u16);
        match self.usb.control(self.address, setup, CONTROL_MS) {
            Ok(n) if n == into.len() => {
                into.copy_from_slice(&self.usb.data(self.address, n));
                true
            }
            _ => false,
        }
    }

    fn write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> bool {
        let Some(d) = self.usb.device(self.address) else { return false };
        if data.len() > DATA_MAX {
            return false;
        }
        d.page.slice()[DATA..DATA + data.len()].copy_from_slice(data);
        self.usb.control(self.address, ax88179::setup(false, request, value, index, data.len() as u16), CONTROL_MS)
            .is_ok()
    }

    fn sleep_ms(&mut self, ms: u64) {
        self.usb.delay_ms(ms);
    }

    fn now_ms(&mut self) -> u64 {
        sys::clock() / 1_000_000
    }
}

fn mac_text(m: [u8; 6]) -> String {
    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

impl Usb {
    /// The channel a new adapter of `kind` would be served on (`nic::choose`), if one takes it and is free.
    pub(super) fn free_channel(&self, kind: NicKind) -> Option<usize> {
        nic::choose(self.channels.iter().map(|c| (c.accepts, c.nic.is_some() || c.dead)), kind)
    }

    /// The channel whose adapter owns endpoint `ed`.
    pub(super) fn network_of(&self, ed: EdId) -> Option<usize> {
        self.channels.iter().position(|c| c.nic.as_ref().is_some_and(|n| n.owns(ed)))
    }

    /// The channel whose adapter is the device at `address`.
    pub(super) fn network_at(&self, address: u8) -> Option<usize> {
        self.channels.iter().position(|c| c.nic.as_ref().is_some_and(|n| n.address == address))
    }

    /// Opens an adapter's three pipes and its two buffers (in the device's DMA group), or says why not.
    fn network_pipes(&mut self, address: u8, place: &str, what: &str, pipes: [(EndpointDescriptor, Kind); 3],
        rx_bytes: usize, tx_bytes: usize) -> Option<([EdId; 3], DmaBuffer, DmaBuffer)> {
        let low_speed = self.device(address)?.low_speed;
        let mut opened = Vec::new();
        for (d, kind) in pipes {
            match self.e.open(Endpoint { address, number: d.number(), kind, input: d.input(), low_speed,
                max_packet: d.max_packet, interval: d.interval }) {
                Ok(ed) => opened.push(ed),
                Err(e) => {
                    println!("{place}: {what} endpoint {:#x} not opened: {e:?}", d.address);
                    for ed in opened {
                        self.e.close(ed);
                    }
                    return None;
                }
            }
        }
        let group = self.e.space.set_group(GROUP + address as u32);
        let rx = self.e.space.alloc(rx_bytes);
        let tx = self.e.space.alloc(tx_bytes);
        self.e.space.set_group(group);
        let (Ok(rx), Ok(tx)) = (rx, tx) else {
            println!("{place}: {what}: no memory for its buffers");
            for ed in opened {
                self.e.close(ed);
            }
            return None;
        };
        Some(([opened[0], opened[1], opened[2]], rx, tx))
    }

    /// An AX88179's vendor interface on channel `ch`: its pipes opened, the chip set up (`ax88179::bind`), Info sent,
    /// and its pipes read. False if it could not be set up.
    pub(super) fn network_start(&mut self, ch: usize, address: u8, place: &str, bulk_in: EndpointDescriptor,
        bulk_out: EndpointDescriptor, status: EndpointDescriptor) -> bool {
        let pipes = [(bulk_in, Kind::Bulk), (bulk_out, Kind::Bulk), (status, Kind::Interrupt)];
        let Some((eds, rx, tx)) = self.network_pipes(address, place, "AX88179", pipes, AX_RX * ax88179::RX_MAX,
            AX_TX * AX_SLOT + STATUS_BYTES) else { return false };
        let seed = sys::clock() ^ (address as u64) << 56;
        let started = sys::clock();
        let adapter = match ax88179::bind(&mut Vendor { usb: self, address }, seed) {
            Ok(a) => a,
            Err(ax88179::Failed(what)) => {
                println!("{place}: AX88179 setup failed at: {what}");
                for ed in eds {
                    self.e.close(ed);
                }
                return false;
            }
        };
        println!("{place}: AX88179 Ethernet (unproven driver) on {}, MAC {}{}, set up in {} ms, bulk packets {} in / {} \
            out", self.channels[ch].name, mac_text(adapter.mac),
            if adapter.made_up { " (made up: the adapter's was not valid)" } else { "" },
            (sys::clock() - started) / 1_000_000, bulk_in.max_packet, bulk_out.max_packet);
        let network = Network {
            address, mac: adapter.mac, driver: Driver::Ax88179(adapter), inp: eds[0], out: eds[1], status: eds[2],
            out_packet: bulk_out.max_packet.max(8), status_len: (status.max_packet as usize).clamp(8, STATUS_BYTES),
            rx, rx_slot: ax88179::RX_MAX, rx_depth: AX_RX, rx_queued: VecDeque::new(), rx_next: 0,
            tx, tx_slot: AX_SLOT, tx_depth: AX_TX, tx_queued: VecDeque::new(), tx_next: 0,
            status_at: AX_TX * AX_SLOT, status_xfer: None, link_pending: None, default_link_at: None,
            link: Link { up: false, mbps: 0 }, received: VecDeque::new(), sending: VecDeque::new(), errors: (0, 0, 0),
            stats: Stats { since: sys::clock(), ..Stats::default() },
        };
        self.network_begin(ch, network, adapter.mac);
        true
    }

    /// A CDC-ECM function, its configuration already set: its MAC address read, its data interface switched to the
    /// setting with the bulk pipes (through the empty one, as Linux's usbnet does, so the function starts afresh), its
    /// packet filter set, Info sent and its pipes read. False if it could not be set up.
    pub(super) fn ecm_start(&mut self, ch: usize, address: u8, place: &str, c: ecm::Config) -> bool {
        let started = sys::clock();
        // The MAC address string in the first language the device lists (US English if it lists none).
        let mut language = [0x09, 0x04];
        if let Ok(n) = self.control(address, [0x80, 6, 0, 3, 0, 0, 4, 0], CONTROL_MS)
            && n >= 4 && let [_, _, lo, hi] = self.data(address, 4)[..] {
            language = [lo, hi];
        }
        let mac = match self.control(address, [0x80, 6, c.mac_string, 3, language[0], language[1], 26, 0], CONTROL_MS) {
            Ok(n) => ecm::mac_string(&self.data(address, n)),
            Err(code) => {
                println!("{place}: CDC-ECM MAC address string {} unreadable: {}", c.mac_string,
                    crate::ohci_hw::cc_name(code));
                return false;
            }
        };
        let Some(mac) = mac else {
            println!("{place}: CDC-ECM MAC address string {} is no unicast address", c.mac_string);
            return false;
        };
        for alternate in [0, c.alternate] {
            if let Err(code) = self.control(address, [1, 11, alternate, 0, c.data, 0, 0, 0], CONTROL_MS) {
                println!("{place}: CDC-ECM SET_INTERFACE {} alternate {alternate} failed: {}", c.data,
                    crate::ohci_hw::cc_name(code));
                return false;
            }
        }
        let endpoint = |e: ecm::Endpoint, input: bool, attributes: u8| EndpointDescriptor {
            address: e.number | if input { 0x80 } else { 0 }, attributes, max_packet: e.mps, interval: e.interval };
        let pipes = [(endpoint(c.input, true, 2), Kind::Bulk), (endpoint(c.output, false, 2), Kind::Bulk),
            (endpoint(c.notify, true, 3), Kind::Interrupt)];
        let Some((eds, rx, tx)) = self.network_pipes(address, place, "CDC-ECM", pipes, ECM_RX * ECM_SLOT,
            ECM_TX * ECM_SLOT + STATUS_BYTES) else { return false };
        // Linux sends it and ignores a refusal, as does this: f_ecm takes it, and starts with every frame let through.
        if let Err(code) = self.control(address, ecm::packet_filter(c.control), CONTROL_MS) {
            println!("{place}: CDC-ECM packet filter refused ({}); going on", crate::ohci_hw::cc_name(code));
        }
        println!("{place}: CDC-ECM Ethernet on {}, MAC {}, configuration {}, data interface {} alternate {}, bulk \
            packets {} in / {} out, notifications {} bytes every {} ms, set up in {} ms", self.channels[ch].name,
            mac_text(mac), c.value, c.data, c.alternate, c.input.mps, c.output.mps, c.notify.mps, c.notify.interval,
            (sys::clock() - started) / 1_000_000);
        let network = Network {
            address, mac, driver: Driver::Ecm(c), inp: eds[0], out: eds[1], status: eds[2],
            out_packet: c.output.mps.max(8),
            // One packet a transfer, as Linux's usbnet reads its status endpoint: each notification ends its own.
            status_len: (c.notify.mps as usize).clamp(8, STATUS_BYTES),
            rx, rx_slot: ECM_SLOT, rx_depth: ECM_RX, rx_queued: VecDeque::new(), rx_next: 0,
            tx, tx_slot: ECM_SLOT, tx_depth: ECM_TX, tx_queued: VecDeque::new(), tx_next: 0,
            status_at: ECM_TX * ECM_SLOT, status_xfer: None, link_pending: None,
            default_link_at: Some(sys::clock() + ECM_DEFAULT_LINK_NS),
            link: Link { up: false, mbps: 0 }, received: VecDeque::new(), sending: VecDeque::new(), errors: (0, 0, 0),
            stats: Stats { since: sys::clock(), ..Stats::default() },
        };
        self.network_begin(ch, network, mac);
        true
    }

    /// The adapter is set up: Info to the client (link down until the adapter says), and its pipes read.
    fn network_begin(&mut self, ch: usize, mut network: Network, mac: [u8; 6]) {
        network.received.push_back(encode(Packet::Info(Info { mac, mtu: 1500, link: network.link })).unwrap());
        self.channels[ch].nic = Some(network);
        self.network_pump(ch);
    }

    /// A finished transfer on one of an adapter's pipes, wherever it is noticed (inside a wait too, as input reports
    /// are): its bytes moved on, and the pipes kept busy. The AX88179's link changes wait for the main loop, which can
    /// make control transfers.
    pub(super) fn network_done(&mut self, ch: usize, d: Done) {
        self.network_take(ch, d);
        self.network_pump(ch);
    }

    fn network_take(&mut self, ch: usize, d: Done) {
        let name = self.channels[ch].name;
        let Some(n) = self.channels[ch].nic.as_mut() else { return };
        let label = n.label();
        if d.ed == n.inp {
            let Some(i) = n.rx_queued.iter().position(|&(x, _)| x == d.xfer) else { return };
            let (_, slot) = n.rx_queued.remove(i).unwrap();
            if d.cc != 0 {
                n.errors.0 += 1;
                if n.errors.0 <= 3 {
                    println!("{label} on {name}: receive ended with {} ({})", crate::ohci_hw::cc_name(d.cc), d.cc);
                }
                return;
            }
            n.errors.0 = 0;
            dma_acquire();
            let batch = &n.rx.slice()[slot * n.rx_slot..][..d.actual.min(n.rx_slot)];
            match n.driver {
                Driver::Ax88179(_) => {
                    let got = ax88179::rx_frames(batch);
                    n.stats.bad += got.errors as u64;
                    for frame in got.frames {
                        let frame = &batch[frame];
                        n.stats.rx_max = n.stats.rx_max.max(frame.len());
                        match encode(Packet::Frame(frame)) {
                            Ok(packet) if n.received.len() < HELD => {
                                n.received.push_back(packet);
                                n.stats.rx += 1;
                            }
                            _ => n.stats.dropped += 1,
                        }
                    }
                }
                // One frame, ended by a short packet or a zero-length one. A transfer of nothing is the zero-length
                // packet after a frame that filled whole packets when the controller ended the transfer before it
                // (QEMU's OHCI does): not a frame, and not an error.
                Driver::Ecm(_) if batch.is_empty() => {}
                Driver::Ecm(_) if !(14..=ecm::MAX_FRAME).contains(&batch.len()) => n.stats.bad += 1,
                Driver::Ecm(_) => {
                    n.stats.rx_max = n.stats.rx_max.max(batch.len());
                    match encode(Packet::Frame(batch)) {
                        Ok(packet) if n.received.len() < HELD => {
                            n.received.push_back(packet);
                            n.stats.rx += 1;
                        }
                        _ => n.stats.dropped += 1,
                    }
                }
            }
        } else if d.ed == n.out {
            let Some(i) = n.tx_queued.iter().position(|&(x, _)| x == d.xfer) else { return };
            let (_, slot) = n.tx_queued.remove(i).unwrap();
            if d.cc != 0 {
                n.errors.1 += 1;
                if n.errors.1 <= 3 {
                    println!("{label} on {name}: send ended with {} ({})", crate::ohci_hw::cc_name(d.cc), d.cc);
                }
            } else {
                n.errors.1 = 0;
                if slot.is_some() {
                    n.stats.tx += 1;
                }
            }
        } else if d.ed == n.status && n.status_xfer == Some(d.xfer) {
            n.status_xfer = None;
            if d.cc != 0 {
                n.errors.2 += 1;
                if n.errors.2 <= 3 {
                    println!("{label} on {name}: status report ended with {} ({})", crate::ohci_hw::cc_name(d.cc), d.cc);
                }
                return;
            }
            n.errors.2 = 0;
            dma_acquire();
            let report = &n.tx.slice()[n.status_at..][..d.actual.min(n.status_len)];
            match n.driver {
                // As ax88179_status: only a report that differs from the carrier is acted on.
                Driver::Ax88179(_) => {
                    if let Some(up) = ax88179::link_change(report) && up != n.link.up {
                        n.link_pending = Some(up);
                    }
                }
                Driver::Ecm(c) => {
                    let Some(notice) = ecm::notice(report, c.control, c.data) else { return };
                    // Whatever it says, it says something: no link is taken for granted after this.
                    n.default_link_at = None;
                    let link = match notice {
                        Notice::Connection(up) => Link { up, mbps: if up { n.link.mbps.max(ECM_DEFAULT_MBPS) } else { 0 } },
                        Notice::Speed { down, up } => {
                            println!("cdc-ecm on {name}: speed {down} b/s down, {up} b/s up");
                            Link { up: n.link.up, mbps: if n.link.up { (down / 1_000_000).max(1) } else { 0 } }
                        }
                    };
                    if link != n.link {
                        println!("cdc-ecm on {name}: link {} (the adapter's notification)", if link.up {
                            format!("up, {} Mb/s", link.mbps) } else { String::from("down") });
                        n.link = link;
                        n.received.push_back(encode(Packet::Link(link)).unwrap());
                    }
                }
            }
        }
    }

    /// The main loop's turn for every adapter: an AX88179's link change acted on, a CDC-ECM adapter's link taken as
    /// up if it hasn't said, then `network_pump`, and the traffic counted.
    pub(super) fn network_poll(&mut self) {
        for ch in 0..self.channels.len() {
            if let Some(up) = self.channels[ch].nic.as_mut().and_then(|n| n.link_pending.take()) {
                self.network_link(ch, up);
            }
            let now = sys::clock();
            let name = self.channels[ch].name;
            if let Some(n) = self.channels[ch].nic.as_mut() && n.default_link_at.is_some_and(|at| now >= at) {
                n.default_link_at = None;
                let link = Link { up: true, mbps: ECM_DEFAULT_MBPS };
                println!("cdc-ecm on {name}: link up, {} Mb/s (no notification from the adapter in {} ms)", link.mbps,
                    ECM_DEFAULT_LINK_NS / 1_000_000);
                n.link = link;
                n.received.push_back(encode(Packet::Link(link)).unwrap());
            }
            self.network_pump(ch);
            let Some(n) = self.channels[ch].nic.as_mut() else { continue };
            let label = n.label();
            let s = &mut n.stats;
            if now - s.since >= REPORT_NS {
                if let Some(line) = s.line(now) {
                    println!("{label} on {name}: {line}");
                }
                *s = Stats { since: now, ..Stats::default() };
            }
        }
    }

    /// Records to the client, frames from it to the adapter, and every pipe kept reading. Nothing here waits, so it
    /// runs wherever a transfer ends.
    fn network_pump(&mut self, ch: usize) {
        let Channel { name, handle: channel, dead, nic, .. } = &mut self.channels[ch];
        if *dead {
            return;
        }
        let Some(n) = nic.as_mut() else { return };
        let label = n.label();
        while let Some(packet) = n.received.front() {
            match sys::channel_write(*channel, packet, &[]) {
                Ok(()) => {
                    n.received.pop_front();
                }
                Err(Error::ShouldWait) => break,
                Err(e) => {
                    println!("{label} on {name}: the client's channel failed ({e:?}); not serving it");
                    *dead = true;
                    return;
                }
            }
        }
        let mut bytes = [0u8; MAX_PACKET];
        let mut handles = [Handle(0); 4];
        while n.sending.len() < HELD {
            match sys::channel_read(*channel, &mut bytes, &mut handles, 0) {
                Ok((len, 0)) => match decode(&bytes[..len]) {
                    Ok(Packet::Frame(frame)) => n.sending.push_back(frame.to_vec()),
                    _ => n.stats.dropped += 1,
                },
                Ok((_, count)) => {
                    for h in &handles[..count] {
                        let _ = sys::close(*h);
                    }
                    n.stats.dropped += 1;
                }
                Err(_) => break,
            }
        }
        // Frames wait for the link, as a NIC without carrier holds none.
        while n.link.up && n.tx_queued.iter().filter(|q| q.1.is_some()).count() < n.tx_depth && n.errors.1 <= ERRORS
            // Room for a frame and its zero-length packet, so that a frame never goes without the packet that ends it.
            && self.e.room_for(2) {
            let Some(front) = n.sending.front() else { break };
            // The most the frame can take on the wire: the AX88179's 8-byte header or ECM's padding, and a
            // zero-length packet after it.
            if !self.e.out_fits(n.out, front.len().max(ecm::MIN_FRAME) + 8 + n.out_packet as usize) {
                break;
            }
            let Some(frame) = n.sending.pop_front() else { break };
            let framed = match n.driver {
                Driver::Ax88179(_) => ax88179::tx_frame(&frame, n.out_packet),
                Driver::Ecm(_) if frame.len() > ecm::MAX_FRAME => {
                    n.stats.dropped += 1;
                    continue;
                }
                Driver::Ecm(_) => {
                    let mut f = frame;
                    f.resize(f.len().max(ecm::MIN_FRAME), 0);
                    f
                }
            };
            let zlp = matches!(n.driver, Driver::Ecm(_)) && ecm::needs_zlp(framed.len(), n.out_packet);
            let slot = n.tx_next;
            n.tx_next = (n.tx_next + 1) % n.tx_depth;
            n.tx.slice()[slot * n.tx_slot..][..framed.len()].copy_from_slice(&framed);
            dma_release();
            match self.e.transfer(n.out, n.tx.iova as u32 + (slot * n.tx_slot) as u32, framed.len()) {
                Ok(x) => n.tx_queued.push_back((x, Some(slot))),
                Err(e) => {
                    println!("{label} on {name}: send not queued: {e:?}");
                    break;
                }
            }
            n.stats.tx_max = n.stats.tx_max.max(framed.len());
            if zlp {
                n.stats.zlp += 1;
                match self.e.transfer(n.out, 0, 0) {
                    Ok(x) => n.tx_queued.push_back((x, None)),
                    Err(e) => println!("{label} on {name}: zero-length packet not queued: {e:?}"),
                }
            }
        }
        if !n.link.up {
            n.sending.clear();
        }
        while n.rx_queued.len() < n.rx_depth && n.received.len() + n.rx_queued.len() < HELD && n.errors.0 <= ERRORS {
            let slot = n.rx_next;
            n.rx_next = (n.rx_next + 1) % n.rx_depth;
            match self.e.transfer(n.inp, n.rx.iova as u32 + (slot * n.rx_slot) as u32, n.rx_slot) {
                Ok(x) => n.rx_queued.push_back((x, slot)),
                Err(e) => {
                    println!("{label} on {name}: receive not queued: {e:?}");
                    break;
                }
            }
        }
        if n.status_xfer.is_none() && n.errors.2 <= ERRORS {
            match self.e.transfer(n.status, n.tx.iova as u32 + n.status_at as u32, n.status_len) {
                Ok(x) => n.status_xfer = Some(x),
                Err(e) => println!("{label} on {name}: status report not queued: {e:?}"),
            }
        }
    }

    /// An AX88179's interrupt endpoint said the link changed: set the adapter up for it (`ax88179::link_reset`), and
    /// tell the client.
    fn network_link(&mut self, ch: usize, up: bool) {
        let Some((address, driver, was)) = self.channels[ch].nic.as_ref().map(|n| (n.address, n.driver, n.link))
        else { return };
        let Driver::Ax88179(adapter) = driver else { return };
        let link = if up {
            match ax88179::link_reset(&mut Vendor { usb: self, address }, &adapter) {
                Ok(Some(mbps)) => Link { up: true, mbps },
                Ok(None) => Link { up: false, mbps: 0 },
                Err(ax88179::Failed(what)) => {
                    println!("ax88179: link setup failed at: {what}");
                    Link { up: false, mbps: 0 }
                }
            }
        } else {
            Link { up: false, mbps: 0 }
        };
        let name = self.channels[ch].name;
        let Some(n) = self.channels[ch].nic.as_mut() else { return };
        if link != was {
            println!("ax88179 on {name}: link {}{}", if link.up { "up" } else { "down" },
                if link.up { format!(", {} Mb/s", link.mbps) } else { String::new() });
            n.link = link;
            n.received.push_back(encode(Packet::Link(link)).unwrap());
        }
    }

    /// An adapter left: its pipes closed, and its client told the link is gone. The channel waits for the next one.
    pub(super) fn network_removed(&mut self, ch: usize) {
        let Some(n) = self.channels[ch].nic.take() else { return };
        for ed in n.endpoints() {
            self.e.close(ed);
        }
        let c = &self.channels[ch];
        if !c.dead {
            let _ = sys::channel_write(c.handle, &encode(Packet::Link(Link { up: false, mbps: 0 })).unwrap(), &[]);
        }
        let last = n.stats.line(sys::clock()).map(|l| alloc::format!(" (its last {l})")).unwrap_or_default();
        println!("{} on {}: removed{last}; {} waits for the next adapter", n.label(), c.name, c.name);
    }

    /// Before the run stops with adapters still there: an AX88179's receive off and its PHY down, as Linux's unbind
    /// leaves it; a CDC-ECM function's data interface back to its empty setting, which tells it the host has gone.
    pub(super) fn network_stop(&mut self) -> bool {
        let mut ok = true;
        for ch in 0..self.channels.len() {
            let Some((address, driver, endpoints)) = self.channels[ch].nic.as_ref()
                .map(|n| (n.address, n.driver, n.endpoints())) else { continue };
            for ed in endpoints {
                self.abandon(ed);
            }
            let name = self.channels[ch].name;
            match driver {
                Driver::Ax88179(_) => {
                    let stopped = ax88179::stop(&mut Vendor { usb: self, address });
                    ok &= stopped.is_ok();
                    println!("ax88179 on {name}: stopped for the run's end: {}", if stopped.is_ok() { "ok" } else { "failed" });
                }
                Driver::Ecm(c) => {
                    let stopped = self.control(address, [1, 11, 0, 0, c.data, 0, 0, 0], CONTROL_MS);
                    ok &= stopped.is_ok();
                    println!("cdc-ecm on {name}: stopped for the run's end: {}", if stopped.is_ok() { "ok" } else { "failed" });
                }
            }
        }
        ok
    }
}
