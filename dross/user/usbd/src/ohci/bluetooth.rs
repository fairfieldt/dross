//! A USB Bluetooth controller on the OHCI engine (`crate::btusb`), served to btd on the run's `hci` channel with HCI
//! link v1 (`user/hci-link/PROTOCOL.md`): Info when the controller is set up, whole HCI packets both ways, Gone when it
//! leaves (the client keeps the channel; the next controller on it sends Info), and Info or Gone for a Query. The
//! shape is the Ethernet adapters' (`network.rs`): transfers kept queued on the controller's pipes, each one's end
//! acted on wherever it is noticed, and nothing here waits but for the two frames taking back the ACL reads when the
//! last link closes. The bulk IN endpoint is read only while an ACL link is open (`btusb::Links`).
//!
//! Memory, from the device's DMA group (given back with it), about 5 KiB: `EVENTS` interrupt and `ACL_IN` bulk
//! transfers of one packet each, `COMMANDS` command slots (setup packet and command), `ACL_OUT` ACL slots of a whole
//! HCI ACL packet. Packets held for btd are bounded by `HELD`; more are dropped and counted, and HCI's own flow control
//! (command credits, ACL buffers) keeps a working host far below it.
use super::*;
use crate::btusb::{self, Function};
use oscar_hci_link::{self as link, Kind as PacketKind, Message, Reassembler};

/// The client's messages, on the controller's notification.
pub const BLUETOOTH_EVENT: u64 = 1 << 60;
/// Interrupt IN transfers kept queued for events, one packet each, as Linux's btusb reads them.
const EVENTS: usize = 4;
/// Bulk IN transfers kept queued for ACL data, one packet each: a transfer never waits for a packet that may not come.
const ACL_IN: usize = 8;
/// Commands on the default pipe at once; more wait here (the host's command credits keep it to one or two).
const COMMANDS: usize = 2;
const ACL_OUT: usize = 4;
/// One IN packet: a full-speed endpoint's largest.
const PIECE: usize = 64;
/// A setup packet and the largest command, rounded to 16 bytes.
const COMMAND_SLOT: usize = 272;
const ACL_SLOT: usize = 4 + link::MAX_ACL_DATA;
const EVENTS_AT: usize = 0;
const ACL_IN_AT: usize = EVENTS_AT + EVENTS * PIECE;
const COMMANDS_AT: usize = ACL_IN_AT + ACL_IN * PIECE;
const ACL_OUT_AT: usize = COMMANDS_AT + COMMANDS * COMMAND_SLOT;
const BUFFER: usize = ACL_OUT_AT + ACL_OUT * ACL_SLOT;
/// Packets held each way: for btd, and from it for the controller.
const HELD: usize = 64;
/// More failed transfers in a row than this on one pipe: the controller is leaving or broken; that pipe stops.
const ERRORS: u32 = 16;
const REPORT_NS: u64 = 5_000_000_000;

/// The run's `hci` channel and the controller it serves, if any.
pub(super) struct Bluetooth {
    handle: Handle,
    /// The client's channel failed: nothing more is served on it.
    dead: bool,
    hci: Option<Hci>,
    /// Packets from the client with no controller to take them.
    unserved: u64,
}

impl Bluetooth {
    pub(super) fn from_bootstrap(b: &Bootstrap) -> Option<Bluetooth> {
        Some(Bluetooth { handle: b.handle("hci")?, dead: false, hci: None, unserved: 0 })
    }

    pub(super) fn handle(&self) -> Handle {
        self.handle
    }
}

pub(super) struct Hci {
    address: u8,
    ep0: EdId,
    events: EdId,
    acl_in: EdId,
    acl_out: EdId,
    info: link::Info,
    buffer: DmaBuffer,
    event_len: usize,
    acl_len: usize,
    out_packet: usize,
    /// Each queued transfer and its slot.
    events_queued: VecDeque<(u32, usize)>,
    acl_in_queued: VecDeque<(u32, usize)>,
    commands_queued: VecDeque<(u32, usize)>,
    acl_out_queued: VecDeque<(u32, usize)>,
    next: [usize; 4],
    event_rx: Reassembler,
    acl_rx: Reassembler,
    /// Encoded messages for the client.
    to_host: VecDeque<Vec<u8>>,
    commands: VecDeque<Vec<u8>>,
    acl: VecDeque<Vec<u8>>,
    /// Failed transfers in a row: events, ACL in, commands, ACL out.
    errors: [u32; 4],
    stats: Stats,
    /// The controller's open ACL links: the bulk IN endpoint is read only while there is one.
    links: btusb::Links,
}

#[derive(Default)]
struct Stats {
    since: u64,
    events: u64,
    acl_in: u64,
    commands: u64,
    acl_out: u64,
    dropped: u64,
}

impl Stats {
    fn line(&self, now: u64, rx: (u32, u32)) -> Option<String> {
        let dropped = self.dropped + rx.0 as u64 + rx.1 as u64;
        (self.events + self.acl_in + self.commands + self.acl_out + dropped != 0).then(|| format!(
            "{} ms: events {} ACL in {} commands {} ACL out {} dropped {dropped}", (now - self.since) / 1_000_000,
            self.events, self.acl_in, self.commands, self.acl_out))
    }
}

impl Hci {
    fn owns(&self, d: &Done) -> bool {
        [self.events, self.acl_in, self.acl_out].contains(&d.ed)
            || (d.ed == self.ep0 && self.commands_queued.iter().any(|&(x, _)| x == d.xfer))
    }

    fn endpoints(&self) -> [EdId; 3] {
        [self.events, self.acl_in, self.acl_out]
    }

    fn deliver(to_host: &mut VecDeque<Vec<u8>>, stats: &mut Stats, kind: PacketKind, packet: &[u8]) {
        match link::encode(Message::Packet(kind, packet)) {
            Ok(m) if to_host.len() < HELD => {
                to_host.push_back(m);
                match kind {
                    PacketKind::Event => stats.events += 1,
                    _ => stats.acl_in += 1,
                }
            }
            _ => stats.dropped += 1,
        }
    }
}

impl Usb {
    /// Whether a new Bluetooth controller would be served: the run has an `hci` channel, alive and free.
    pub(super) fn bluetooth_free(&self) -> bool {
        self.bluetooth.as_ref().is_some_and(|b| !b.dead && b.hci.is_none())
    }

    pub(super) fn bluetooth_takes(&self, d: &Done) -> bool {
        self.bluetooth.as_ref().and_then(|b| b.hci.as_ref()).is_some_and(|h| h.owns(d))
    }

    pub(super) fn bluetooth_at(&self, address: u8) -> bool {
        self.bluetooth.as_ref().and_then(|b| b.hci.as_ref()).is_some_and(|h| h.address == address)
    }

    /// The controller's function, its configuration already set: its pipes opened, its buffer taken, Info sent and its
    /// pipes read. False if it could not be set up.
    pub(super) fn bluetooth_start(&mut self, address: u8, place: &str, f: Function) -> bool {
        let Some(d) = self.device(address) else { return false };
        let (low_speed, ep0, descriptor) = (d.low_speed, d.ep0, d.descriptor);
        let mut opened = Vec::new();
        for (e, kind) in [(f.events, Kind::Interrupt), (f.acl_in, Kind::Bulk), (f.acl_out, Kind::Bulk)] {
            match self.e.open(Endpoint { address, number: e.number(), kind, input: e.input(), low_speed,
                max_packet: e.max_packet, interval: e.interval }) {
                Ok(ed) => opened.push(ed),
                Err(error) => {
                    println!("{place}: Bluetooth endpoint {:#x} not opened: {error:?}", e.address);
                    for ed in opened {
                        self.e.close(ed);
                    }
                    return false;
                }
            }
        }
        let group = self.e.space.set_group(GROUP + address as u32);
        let buffer = self.e.space.alloc(BUFFER);
        self.e.space.set_group(group);
        let Ok(buffer) = buffer else {
            println!("{place}: Bluetooth: no memory for its buffers");
            for ed in opened {
                self.e.close(ed);
            }
            return false;
        };
        let info = link::Info {
            vendor: u16::from_le_bytes([descriptor[8], descriptor[9]]),
            product: u16::from_le_bytes([descriptor[10], descriptor[11]]),
            release: u16::from_le_bytes([descriptor[12], descriptor[13]]),
            bus: link::Bus::Usb,
            speed: if low_speed { 1 } else { 2 },
        };
        let mut hci = Hci {
            address, ep0, events: opened[0], acl_in: opened[1], acl_out: opened[2], info, buffer,
            event_len: (f.events.max_packet as usize).clamp(8, PIECE),
            acl_len: (f.acl_in.max_packet as usize).clamp(8, PIECE),
            out_packet: (f.acl_out.max_packet as usize).max(8),
            events_queued: VecDeque::new(), acl_in_queued: VecDeque::new(), commands_queued: VecDeque::new(),
            acl_out_queued: VecDeque::new(), next: [0; 4],
            event_rx: Reassembler::new(PacketKind::Event, 2 + 255),
            acl_rx: Reassembler::new(PacketKind::Acl, ACL_SLOT),
            to_host: VecDeque::new(), commands: VecDeque::new(), acl: VecDeque::new(), errors: [0; 4],
            stats: Stats { since: sys::clock(), ..Stats::default() }, links: btusb::Links::default(),
        };
        hci.to_host.push_back(link::encode(Message::Info(info)).unwrap());
        let Some(b) = self.bluetooth.as_mut() else { return false };
        let unserved = core::mem::take(&mut b.unserved);
        println!("{place}: Bluetooth HCI on hci: {:04x}:{:04x} release {:x}.{:02x}, interface {}, events {:#x} ({} bytes \
            every {} ms), ACL {:#x} in / {:#x} out ({} bytes), DMA {BUFFER} bytes{}", info.vendor, info.product,
            info.release >> 8, info.release & 0xff, f.interface, f.events.address, f.events.max_packet, f.events.interval,
            f.acl_in.address, f.acl_out.address, f.acl_in.max_packet,
            if unserved > 0 { format!("; {unserved} packets from btd before it had no controller") } else { String::new() });
        b.hci = Some(hci);
        self.bluetooth_pump();
        true
    }

    /// A finished transfer on one of the controller's pipes, wherever it is noticed.
    pub(super) fn bluetooth_done(&mut self, d: Done) {
        self.bluetooth_take(d);
        self.bluetooth_pump();
    }

    fn bluetooth_take(&mut self, d: Done) {
        let Some(h) = self.bluetooth.as_mut().and_then(|b| b.hci.as_mut()) else { return };
        let Hci { buffer, to_host, stats, event_rx, acl_rx, errors, links, .. } = h;
        if d.ed == h.events || d.ed == h.acl_in {
            let events = d.ed == h.events;
            let (queued, at, i) = if events { (&mut h.events_queued, EVENTS_AT, 0) } else { (&mut h.acl_in_queued, ACL_IN_AT, 1) };
            let Some(n) = queued.iter().position(|&(x, _)| x == d.xfer) else { return };
            let (_, slot) = queued.remove(n).unwrap();
            let rx = if events { event_rx } else { acl_rx };
            if d.cc != 0 {
                errors[i] += 1;
                if errors[i] <= 3 {
                    println!("bluetooth on hci: {} transfer ended with {} ({})", if events { "event" } else { "ACL in" },
                        crate::ohci_hw::cc_name(d.cc), d.cc);
                }
                // A piece is lost: what was being joined can't be trusted.
                rx.clear();
                return;
            }
            errors[i] = 0;
            dma_acquire();
            let piece = &buffer.slice()[at + slot * PIECE..][..d.actual.min(PIECE)];
            let kind = if events { PacketKind::Event } else { PacketKind::Acl };
            rx.push(piece, |p| {
                if events {
                    links.event(p);
                }
                Hci::deliver(to_host, stats, kind, p)
            });
        } else if d.ed == h.acl_out {
            let Some(n) = h.acl_out_queued.iter().position(|&(x, _)| x == d.xfer) else { return };
            h.acl_out_queued.remove(n);
            if d.cc != 0 {
                errors[3] += 1;
                if errors[3] <= 3 {
                    println!("bluetooth on hci: ACL send ended with {} ({})", crate::ohci_hw::cc_name(d.cc), d.cc);
                }
            } else {
                errors[3] = 0;
                stats.acl_out += 1;
            }
        } else if d.ed == h.ep0 {
            let Some(n) = h.commands_queued.iter().position(|&(x, _)| x == d.xfer) else { return };
            h.commands_queued.remove(n);
            if d.cc != 0 {
                errors[2] += 1;
                if errors[2] <= 3 {
                    println!("bluetooth on hci: command not taken: {} ({})", crate::ohci_hw::cc_name(d.cc), d.cc);
                }
            } else {
                errors[2] = 0;
                stats.commands += 1;
            }
        }
    }

    /// Messages to the client, packets from it to the controller, and every IN pipe kept reading. Nothing here waits.
    pub(super) fn bluetooth_pump(&mut self) {
        let Some(b) = self.bluetooth.as_mut() else { return };
        if b.dead {
            return;
        }
        let channel = b.handle;
        // The client first: what it sent decides what goes to the controller.
        let mut bytes = [0u8; link::MAX_MESSAGE];
        let mut handles = [Handle(0); 4];
        loop {
            if b.hci.as_ref().is_some_and(|h| h.commands.len() + h.acl.len() >= HELD) {
                break;
            }
            let (len, count) = match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                Ok(got) => got,
                // Nothing there: a read that may not wait ends at once with TimedOut.
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(e) => {
                    println!("bluetooth on hci: the client's channel failed ({e:?}); not serving it");
                    b.dead = true;
                    return;
                }
            };
            for h in &handles[..count] {
                let _ = sys::close(*h);
            }
            match (link::decode(&bytes[..len]), b.hci.as_mut()) {
                (Ok(Message::Query), hci) => {
                    let answer = match hci.as_ref() {
                        Some(h) => link::encode(Message::Info(h.info)),
                        None => link::encode(Message::Gone),
                    };
                    match hci {
                        Some(h) => h.to_host.push_back(answer.unwrap()),
                        None => {
                            let _ = sys::channel_write(channel, &answer.unwrap(), &[]);
                        }
                    }
                }
                (Ok(Message::Packet(PacketKind::Command, p)), Some(h)) if (btusb::MIN_COMMAND..=btusb::MAX_COMMAND)
                    .contains(&p.len()) => h.commands.push_back(p.to_vec()),
                (Ok(Message::Packet(PacketKind::Acl, p)), Some(h)) if p.len() <= ACL_SLOT => h.acl.push_back(p.to_vec()),
                (_, Some(h)) => h.stats.dropped += 1,
                (_, None) => b.unserved += 1,
            }
        }
        let Some(h) = b.hci.as_mut() else { return };
        while let Some(m) = h.to_host.front() {
            match sys::channel_write(channel, m, &[]) {
                Ok(()) => {
                    h.to_host.pop_front();
                }
                Err(Error::ShouldWait) => break,
                Err(e) => {
                    println!("bluetooth on hci: the client's channel failed ({e:?}); not serving it");
                    b.dead = true;
                    return;
                }
            }
        }
        let iova = h.buffer.iova as u32;
        // Commands: the setup packet and the command in one slot, a control transfer on the default pipe.
        while h.commands_queued.len() < COMMANDS && h.errors[2] <= ERRORS && self.e.room_for(2) {
            let Some(command) = h.commands.pop_front() else { break };
            h.links.command(&command);
            let slot = h.next[2];
            h.next[2] = (slot + 1) % COMMANDS;
            let at = COMMANDS_AT + slot * COMMAND_SLOT;
            let s = h.buffer.slice();
            s[at..at + 8].copy_from_slice(&btusb::command_setup(command.len()));
            s[at + 8..at + 8 + command.len()].copy_from_slice(&command);
            dma_release();
            match self.e.control(h.ep0, iova + at as u32, Some((iova + at as u32 + 8, command.len(), false))) {
                Ok(x) => h.commands_queued.push_back((x, slot)),
                Err(e) => {
                    println!("bluetooth on hci: command not queued: {e:?}");
                    h.stats.dropped += 1;
                    break;
                }
            }
        }
        // ACL data: one HCI packet a transfer; its header carries its length, so no zero-length packet follows.
        while h.acl_out_queued.len() < ACL_OUT && h.errors[3] <= ERRORS && self.e.room_for(2) {
            let Some(front) = h.acl.front() else { break };
            if !self.e.out_fits(h.acl_out, front.len().max(h.out_packet)) {
                break;
            }
            let packet = h.acl.pop_front().unwrap();
            let slot = h.next[3];
            h.next[3] = (slot + 1) % ACL_OUT;
            let at = ACL_OUT_AT + slot * ACL_SLOT;
            h.buffer.slice()[at..at + packet.len()].copy_from_slice(&packet);
            dma_release();
            match self.e.transfer(h.acl_out, iova + at as u32, packet.len()) {
                Ok(x) => h.acl_out_queued.push_back((x, slot)),
                Err(e) => {
                    println!("bluetooth on hci: ACL send not queued: {e:?}");
                    h.stats.dropped += 1;
                    break;
                }
            }
        }
        let room = |h: &Hci| h.to_host.len() + h.events_queued.len() + h.acl_in_queued.len() < HELD;
        while h.events_queued.len() < EVENTS && h.errors[0] <= ERRORS && room(h) {
            let slot = h.next[0];
            h.next[0] = (slot + 1) % EVENTS;
            match self.e.transfer(h.events, iova + (EVENTS_AT + slot * PIECE) as u32, h.event_len) {
                Ok(x) => h.events_queued.push_back((x, slot)),
                Err(e) => {
                    println!("bluetooth on hci: event transfer not queued: {e:?}");
                    break;
                }
            }
        }
        // ACL data only while a link is open (`btusb::Links`): the last one closed, the reads waiting are taken back.
        if !h.links.open() && !h.acl_in_queued.is_empty() {
            let _ = self.e.cancel(h.acl_in, false);
            h.acl_in_queued.clear();
            h.acl_rx.clear();
        }
        while h.links.open() && h.acl_in_queued.len() < ACL_IN && h.errors[1] <= ERRORS && room(h) {
            let slot = h.next[1];
            h.next[1] = (slot + 1) % ACL_IN;
            match self.e.transfer(h.acl_in, iova + (ACL_IN_AT + slot * PIECE) as u32, h.acl_len) {
                Ok(x) => h.acl_in_queued.push_back((x, slot)),
                Err(e) => {
                    println!("bluetooth on hci: ACL receive not queued: {e:?}");
                    break;
                }
            }
        }
    }

    /// The main loop's turn: `bluetooth_pump`, and the traffic counted.
    pub(super) fn bluetooth_poll(&mut self) {
        self.bluetooth_pump();
        let now = sys::clock();
        let Some(h) = self.bluetooth.as_mut().and_then(|b| b.hci.as_mut()) else { return };
        if now - h.stats.since >= REPORT_NS {
            if let Some(line) = h.stats.line(now, (h.event_rx.dropped, h.acl_rx.dropped)) {
                println!("bluetooth on hci: {line}");
            }
            h.stats = Stats { since: now, ..Stats::default() };
            h.event_rx.dropped = 0;
            h.acl_rx.dropped = 0;
        }
    }

    /// The controller left: its pipes closed (its default pipe goes with the device), and its client told. The channel
    /// waits for the next one.
    pub(super) fn bluetooth_removed(&mut self) {
        let Some(b) = self.bluetooth.as_mut() else { return };
        let Some(h) = b.hci.take() else { return };
        let (handle, dead) = (b.handle, b.dead);
        for ed in h.endpoints() {
            self.e.close(ed);
        }
        if !dead {
            let _ = sys::channel_write(handle, &link::encode(Message::Gone).unwrap(), &[]);
        }
        let last = h.stats.line(sys::clock(), (h.event_rx.dropped, h.acl_rx.dropped))
            .map(|l| format!(" (its last {l})")).unwrap_or_default();
        println!("bluetooth on hci: {:04x}:{:04x} removed{last}; Gone sent; hci waits for the next controller",
            h.info.vendor, h.info.product);
    }

    /// Before the run stops with a controller still there: its pipes stopped and its client told it is gone.
    pub(super) fn bluetooth_stop(&mut self) {
        let Some(eds) = self.bluetooth.as_ref().and_then(|b| b.hci.as_ref()).map(|h| (h.endpoints(), h.ep0)) else {
            return;
        };
        for ed in eds.0 {
            self.abandon(ed);
        }
        self.abandon(eds.1);
        if let Some(b) = self.bluetooth.as_mut() && !b.dead {
            let _ = sys::channel_write(b.handle, &link::encode(Message::Gone).unwrap(), &[]);
            println!("bluetooth on hci: stopped for the run's end; Gone sent");
        }
    }
}
