//! The AX88179 USB Ethernet adapter on the OHCI engine, served on the `ethernet` channel's OETH protocol as usbd's
//! CDC-ECM serves it (`crate::driver`'s ethernet.rs): Info when the adapter is set up, Link on each change, frames both
//! ways, and Link down when it leaves (the client keeps the channel; the next adapter sends Info). What goes in the
//! chip's registers and how its frames are framed is `crate::ax88179`'s; this file moves the bytes.
//!
//! Unproven: QEMU has no model of the chip, and no run on the VAIO has happened yet.
use super::*;
use crate::ax88179::{self, Adapter, Registers};
use crate::usb_config::EndpointDescriptor;
use oscar_ethernet::{Info, Link, MAX_PACKET, Packet, decode, encode};

/// The client's requests, on the controller's notification.
pub const ETHERNET_EVENT: u64 = 1 << 61;
/// Bulk IN transfers kept queued, each big enough for a whole batch of frames (`ax88179::RX_MAX`), so the adapter can
/// fill one while the last is read.
const RX_DEPTH: usize = 2;
const TX_DEPTH: usize = 4;
const TX_SLOT: usize = 2048;
/// Frames and records held for the client, as CDC-ECM holds them: no more is asked of the adapter meanwhile.
const HELD: usize = 32;
/// The interrupt endpoint's report: 8 bytes (ax88179_status), in a buffer room for a bigger packet.
const STATUS_AT: usize = TX_DEPTH * TX_SLOT;
const STATUS_BYTES: usize = 64;
/// More failed transfers in a row than this on one pipe: the adapter is leaving or broken; that pipe stops.
const ERRORS: u32 = 16;
const REPORT_NS: u64 = 5_000_000_000;

pub struct Network {
    address: u8,
    inp: EdId,
    out: EdId,
    status: EdId,
    out_packet: u16,
    status_len: usize,
    adapter: Adapter,
    /// RX_DEPTH slots of `ax88179::RX_MAX` bytes.
    rx: DmaBuffer,
    rx_queued: VecDeque<(u32, usize)>,
    rx_next: usize,
    /// TX_DEPTH slots of TX_SLOT bytes, then the interrupt endpoint's report.
    tx: DmaBuffer,
    tx_queued: VecDeque<(u32, usize)>,
    tx_next: usize,
    status_xfer: Option<u32>,
    /// The link state the interrupt endpoint last reported, not yet acted on.
    link_pending: Option<bool>,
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
    bad: u64,
    dropped: u64,
}

impl Network {
    pub(super) fn address(&self) -> u8 {
        self.address
    }

    pub(super) fn owns(&self, ed: EdId) -> bool {
        [self.inp, self.out, self.status].contains(&ed)
    }

    fn endpoints(&self) -> [EdId; 3] {
        [self.inp, self.out, self.status]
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

impl Usb {
    /// An AX88179's vendor interface: its pipes opened, the chip set up (`ax88179::bind`), Info sent, and its pipes
    /// read. False if it could not be set up.
    pub(super) fn network_start(&mut self, address: u8, place: &str, bulk_in: EndpointDescriptor,
        bulk_out: EndpointDescriptor, status: EndpointDescriptor) -> bool {
        let Some(low_speed) = self.device(address).map(|d| d.low_speed) else { return false };
        let mut opened = Vec::new();
        for (d, kind) in [(bulk_in, Kind::Bulk), (bulk_out, Kind::Bulk), (status, Kind::Interrupt)] {
            match self.e.open(Endpoint { address, number: d.number(), kind, input: d.input(), low_speed,
                max_packet: d.max_packet, interval: d.interval }) {
                Ok(ed) => opened.push(ed),
                Err(e) => {
                    println!("{place}: AX88179 endpoint {:#x} not opened: {e:?}", d.address);
                    for ed in opened {
                        self.e.close(ed);
                    }
                    return false;
                }
            }
        }
        // Both buffers are the device's, given back with it.
        let group = self.e.space.set_group(GROUP + address as u32);
        let rx = self.e.space.alloc(RX_DEPTH * ax88179::RX_MAX);
        let tx = self.e.space.alloc(TX_DEPTH * TX_SLOT + STATUS_BYTES);
        self.e.space.set_group(group);
        let (Ok(rx), Ok(tx)) = (rx, tx) else {
            println!("{place}: AX88179: no memory for its buffers");
            for ed in opened {
                self.e.close(ed);
            }
            return false;
        };
        let seed = sys::clock() ^ (address as u64) << 56;
        let started = sys::clock();
        let adapter = match ax88179::bind(&mut Vendor { usb: self, address }, seed) {
            Ok(a) => a,
            Err(ax88179::Failed(what)) => {
                println!("{place}: AX88179 setup failed at: {what}");
                for ed in opened {
                    self.e.close(ed);
                }
                return false;
            }
        };
        let m = adapter.mac;
        println!("{place}: AX88179 Ethernet (unproven driver), MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}{}, \
            set up in {} ms, bulk packets {} in / {} out", m[0], m[1], m[2], m[3], m[4], m[5],
            if adapter.made_up { " (made up: the adapter's was not valid)" } else { "" },
            (sys::clock() - started) / 1_000_000, bulk_in.max_packet, bulk_out.max_packet);
        let link = Link { up: false, mbps: 0 };
        let mut received = VecDeque::new();
        received.push_back(encode(Packet::Info(Info { mac: adapter.mac, mtu: 1500, link })).unwrap());
        self.network = Some(Network {
            address,
            inp: opened[0],
            out: opened[1],
            status: opened[2],
            out_packet: bulk_out.max_packet.max(8),
            status_len: (status.max_packet as usize).clamp(8, STATUS_BYTES),
            adapter,
            rx,
            rx_queued: VecDeque::new(),
            rx_next: 0,
            tx,
            tx_queued: VecDeque::new(),
            tx_next: 0,
            status_xfer: None,
            link_pending: None,
            link,
            received,
            sending: VecDeque::new(),
            errors: (0, 0, 0),
            stats: Stats { since: sys::clock(), ..Stats::default() },
        });
        self.network_poll();
        true
    }

    /// A finished transfer on one of the adapter's pipes, wherever it is noticed (inside a wait too, as input
    /// reports are): its bytes moved on, and the pipes kept busy. Link changes wait for the main loop, which can make
    /// control transfers.
    pub(super) fn network_done(&mut self, d: Done) {
        self.network_take(d);
        self.network_pump();
    }

    fn network_take(&mut self, d: Done) {
        let Some(n) = self.network.as_mut() else { return };
        if d.ed == n.inp {
            let Some(i) = n.rx_queued.iter().position(|&(x, _)| x == d.xfer) else { return };
            let (_, slot) = n.rx_queued.remove(i).unwrap();
            if d.cc != 0 {
                n.errors.0 += 1;
                if n.errors.0 <= 3 {
                    println!("ax88179: receive ended with {} ({})", crate::ohci_hw::cc_name(d.cc), d.cc);
                }
                return;
            }
            n.errors.0 = 0;
            dma_acquire();
            let batch = &n.rx.slice()[slot * ax88179::RX_MAX..][..d.actual.min(ax88179::RX_MAX)];
            let got = ax88179::rx_frames(batch);
            n.stats.bad += got.errors as u64;
            for frame in got.frames {
                match encode(Packet::Frame(&batch[frame])) {
                    Ok(packet) if n.received.len() < HELD => {
                        n.received.push_back(packet);
                        n.stats.rx += 1;
                    }
                    _ => n.stats.dropped += 1,
                }
            }
        } else if d.ed == n.out {
            let Some(i) = n.tx_queued.iter().position(|&(x, _)| x == d.xfer) else { return };
            n.tx_queued.remove(i);
            if d.cc != 0 {
                n.errors.1 += 1;
                if n.errors.1 <= 3 {
                    println!("ax88179: send ended with {} ({})", crate::ohci_hw::cc_name(d.cc), d.cc);
                }
            } else {
                n.errors.1 = 0;
                n.stats.tx += 1;
            }
        } else if d.ed == n.status && n.status_xfer == Some(d.xfer) {
            n.status_xfer = None;
            if d.cc != 0 {
                n.errors.2 += 1;
                if n.errors.2 <= 3 {
                    println!("ax88179: status report ended with {} ({})", crate::ohci_hw::cc_name(d.cc), d.cc);
                }
                return;
            }
            n.errors.2 = 0;
            dma_acquire();
            let report = &n.tx.slice()[STATUS_AT..][..d.actual.min(n.status_len)];
            // As ax88179_status: only a report that differs from the carrier is acted on.
            if let Some(up) = ax88179::link_change(report) && up != n.link.up {
                n.link_pending = Some(up);
            }
        }
    }

    /// The main loop's turn: a link change acted on, then `network_pump`, and the traffic counted.
    pub(super) fn network_poll(&mut self) {
        if let Some(up) = self.network.as_mut().and_then(|n| n.link_pending.take()) {
            self.network_link(up);
        }
        self.network_pump();
        let Some(n) = self.network.as_mut() else { return };
        let now = sys::clock();
        let s = &mut n.stats;
        if now - s.since >= REPORT_NS {
            if s.rx + s.tx + s.bad + s.dropped != 0 {
                println!("ax88179: {} ms: rx {} tx {} bad {} dropped {}", (now - s.since) / 1_000_000, s.rx, s.tx, s.bad,
                    s.dropped);
            }
            *s = Stats { since: now, ..Stats::default() };
        }
    }

    /// Records to the client, frames from it to the adapter, and every pipe kept reading. Nothing here waits, so it
    /// runs wherever a transfer ends.
    fn network_pump(&mut self) {
        let Some(channel) = self.ethernet else { return };
        let Some(n) = self.network.as_mut() else { return };
        while let Some(packet) = n.received.front() {
            match sys::channel_write(channel, packet, &[]) {
                Ok(()) => {
                    n.received.pop_front();
                }
                Err(Error::ShouldWait) => break,
                Err(e) => {
                    println!("ax88179: the client's channel failed ({e:?}); not serving it");
                    self.ethernet = None;
                    return;
                }
            }
        }
        let mut bytes = [0u8; MAX_PACKET];
        let mut handles = [Handle(0); 4];
        while n.sending.len() < HELD {
            match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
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
        while n.link.up && n.tx_queued.len() < TX_DEPTH && n.errors.1 <= ERRORS {
            let Some(frame) = n.sending.pop_front() else { break };
            let framed = ax88179::tx_frame(&frame, n.out_packet);
            let slot = n.tx_next;
            n.tx_next = (n.tx_next + 1) % TX_DEPTH;
            n.tx.slice()[slot * TX_SLOT..][..framed.len()].copy_from_slice(&framed);
            dma_release();
            match self.e.transfer(n.out, n.tx.iova as u32 + (slot * TX_SLOT) as u32, framed.len()) {
                Ok(x) => n.tx_queued.push_back((x, slot)),
                Err(e) => {
                    println!("ax88179: send not queued: {e:?}");
                    break;
                }
            }
        }
        if !n.link.up {
            n.sending.clear();
        }
        while n.rx_queued.len() < RX_DEPTH && n.received.len() + n.rx_queued.len() < HELD && n.errors.0 <= ERRORS {
            let slot = n.rx_next;
            n.rx_next = (n.rx_next + 1) % RX_DEPTH;
            match self.e.transfer(n.inp, n.rx.iova as u32 + (slot * ax88179::RX_MAX) as u32, ax88179::RX_MAX) {
                Ok(x) => n.rx_queued.push_back((x, slot)),
                Err(e) => {
                    println!("ax88179: receive not queued: {e:?}");
                    break;
                }
            }
        }
        if n.status_xfer.is_none() && n.errors.2 <= ERRORS {
            match self.e.transfer(n.status, n.tx.iova as u32 + STATUS_AT as u32, n.status_len) {
                Ok(x) => n.status_xfer = Some(x),
                Err(e) => println!("ax88179: status report not queued: {e:?}"),
            }
        }
    }

    /// The interrupt endpoint said the link changed: set the adapter up for it (`ax88179::link_reset`), and tell the
    /// client.
    fn network_link(&mut self, up: bool) {
        let Some((address, adapter, was)) = self.network.as_ref().map(|n| (n.address, n.adapter, n.link)) else { return };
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
        let Some(n) = self.network.as_mut() else { return };
        if link != was {
            println!("ax88179: link {}{}", if link.up { "up" } else { "down" },
                if link.up { format!(", {} Mb/s", link.mbps) } else { String::new() });
            n.link = link;
            n.received.push_back(encode(Packet::Link(link)).unwrap());
        }
    }

    /// The adapter left: its pipes closed, and the client told the link is gone.
    pub(super) fn network_removed(&mut self) {
        let Some(n) = self.network.take() else { return };
        for ed in n.endpoints() {
            self.e.close(ed);
        }
        if let Some(channel) = self.ethernet {
            let _ = sys::channel_write(channel, &encode(Packet::Link(Link { up: false, mbps: 0 })).unwrap(), &[]);
        }
        println!("ax88179: removed");
    }

    /// Before the run stops with the adapter still there: receive off and its PHY down, as Linux's unbind leaves it.
    pub(super) fn network_stop(&mut self) {
        let Some(address) = self.network.as_ref().map(|n| n.address) else { return };
        let endpoints = self.network.as_ref().unwrap().endpoints();
        for ed in endpoints {
            self.abandon(ed);
        }
        let stopped = ax88179::stop(&mut Vendor { usb: self, address });
        println!("ax88179: stopped for the run's end: {}", if stopped.is_ok() { "ok" } else { "failed" });
    }
}
