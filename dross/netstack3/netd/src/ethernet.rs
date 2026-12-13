//! Bounded OETH transport. Driver link events are propagated even when TCP
//! admission is full. No incoming attachments are retained or ignored.
use alloc::{collections::VecDeque, vec::Vec};
use dross_rt::{Error, Handle, owned::OwnedHandle, sys};
use oscar_ethernet::{Info, MAX_PACKET, Packet, decode};
use oscar_netstack3_engine::Engine;
const MAX_TX: usize = 32;
pub struct Ethernet {
    channel: OwnedHandle,
    /// Which of the engine's links: 0 for the first, 1 for the second.
    link: usize,
    pub info: Info,
    tx: VecDeque<Vec<u8>>,
    pub dropped_rx: u64,
    arp: crate::ethernet_diag::Witness,
    stats: Stats,
    announce: crate::announce::Announcer,
    /// This link's IPv4 address, as of its last service, for the foreign-address counters.
    own: [u8; 4],
}
/// Five-second traffic counters, logged while there is traffic or a stall.
#[derive(Default)]
struct Stats {
    since: u64,
    rx: u64,
    tx: u64,
    dropped: u64,
    blocked: u64,
    /// IPv4 or ARP sent from an address that isn't this link's, as when replies leave by the wrong link.
    foreign_tx: u64,
    /// IPv4 sent to this link's MAC for an address that isn't this link's: a peer has the wrong MAC for it.
    foreign_rx: u64,
}
/// The sender address of an IPv4 or ARP frame, and its destination address for IPv4.
fn addresses(frame: &[u8]) -> Option<([u8; 4], Option<[u8; 4]>)> {
    match frame.get(12..14)? {
        [8, 0] => Some((frame.get(26..30)?.try_into().ok()?, Some(frame.get(30..34)?.try_into().ok()?))),
        [8, 6] => Some((frame.get(28..32)?.try_into().ok()?, None)),
        _ => None,
    }
}
const REPORT_NS: u64 = 5_000_000_000;
impl Ethernet {
    /// The driver's first message, if it has sent it: ShouldWait until then.
    pub fn info(channel: &OwnedHandle) -> Result<Info, Error> {
        let mut bytes = [0u8; MAX_PACKET];
        let n = receive(channel, &mut bytes, 0)?;
        match decode(&bytes[..n]).map_err(|_| Error::InvalidArgs)? {
            Packet::Info(info) => Ok(info),
            _ => Err(Error::InvalidArgs),
        }
    }
    pub fn with_info(channel: OwnedHandle, info: Info, link: usize) -> Result<Self, Error> {
        let mut tx = VecDeque::new();
        tx.try_reserve_exact(MAX_TX).map_err(|_| Error::NoMemory)?;
        Ok(Self {
            channel,
            link,
            info,
            tx,
            dropped_rx: 0,
            arp: crate::ethernet_diag::Witness::default(),
            stats: Stats::default(),
            announce: crate::announce::Announcer::default(),
            own: [0; 4],
        })
    }
    /// Keep sockets, addressing and the private channel, not old frames. Keep `info` for CANCEL
    /// where the controller may not have parked at all.
    pub fn park(&mut self, engine: &mut Engine) {
        self.announce.observe(false, self.own, sys::clock());
        self.tx.clear();
        // Do not fabricate a carrier loss: that disconnects the SSH/TCP sockets even on a CANCEL
        // where the controller never stopped. No stack or OETH producer runs while parked.
        while engine.take_ethernet_on(self.link).is_some() {}
    }

    /// After a real sleep require the enumerated adapter's OETH Info. Discard pre-sleep frames.
    pub fn reconnect(&mut self, engine: &mut Engine, wake: bool, deadline: u64) -> Result<(), Error> {
        if wake && self.info.link.up {
            let mut hello = false;
            let mut bytes = [0u8; MAX_PACKET];
            loop {
                if sys::clock() >= deadline { return Err(Error::TimedOut); }
                let n = receive(&self.channel, &mut bytes, deadline)?;
                match decode(&bytes[..n]).map_err(|_| Error::InvalidArgs)? {
                    Packet::Info(info) if info.mac == self.info.mac && info.mtu == self.info.mtu => {
                        self.info = info;
                        hello = true;
                    }
                    Packet::Link(link) if hello => self.info.link = link,
                    Packet::Link(_) | Packet::Frame(_) => {}
                    _ => return Err(Error::Io),
                }
                if hello && self.info.link.up { break; }
            }
        }
        engine.set_link_on(self.link, self.info.link.up);
        Ok(())
    }

    /// Sends a frame that isn't the stack's. Dropped if the queue is full: its sender retransmits.
    pub fn send(&mut self, frame: Vec<u8>) -> Result<(), Error> {
        if self.tx.len() < MAX_TX {
            self.tx.push_back(frame);
        }
        self.flush()
    }
    pub fn service(
        &mut self,
        engine: &mut Engine,
        mut manager: Option<&mut crate::address::Manager>,
    ) -> Result<bool, Error> {
        let mut more = false;
        let mut bytes = [0u8; MAX_PACKET];
        let now = sys::clock();
        self.report(now);
        for i in 0..32 {
            match receive(&self.channel, &mut bytes, 0) {
                Ok(n) => {
                    match decode(&bytes[..n]).map_err(|_| Error::InvalidArgs)? {
                        Packet::Frame(frame) => {
                            if let Some(manager) = &mut manager {
                                let dhcp = crate::address::Manager::takes(frame);
                                if dhcp || frame.get(12..14) == Some(&[8, 6]) {
                                    if let Some(reply) = manager.receive(frame, engine) {
                                        self.send(reply)?;
                                    }
                                }
                                if dhcp {
                                    continue;
                                }
                            }
                            self.stats.rx += 1;
                            if self.own != [0; 4]
                                && frame[..6] == self.info.mac
                                && addresses(frame).is_some_and(|(_, to)| to.is_some_and(|t| t != self.own))
                            {
                                self.stats.foreign_rx += 1;
                            }
                            self.arp.request(frame, now);
                            if let Some(arp) = self.arp.rx(frame) {
                                sys::log(&alloc::format!(
                                    "netd: NIC {:02x?} first OETH ARP RX observed {arp:?}",
                                    self.info.mac
                                ));
                            }
                            match engine.receive_ethernet_on(self.link, frame) {
                                Ok(()) => {}
                                Err(
                                    oscar_netstack3_engine::Error::Invalid
                                    | oscar_netstack3_engine::Error::NoResources,
                                ) => {
                                    self.dropped_rx = self.dropped_rx.saturating_add(1);
                                    self.stats.dropped += 1;
                                }
                                Err(_) => return Err(Error::InvalidArgs),
                            }
                        }
                        Packet::Link(link) => {
                            if self.info.link != link {
                                sys::log(&alloc::format!(
                                    "netd: NIC {:02x?} link {:?} -> {link:?}",
                                    self.info.mac,
                                    self.info.link
                                ));
                            }
                            self.info.link = link;
                            engine.set_link_on(self.link, link.up);
                        }
                        Packet::Info(info)
                            if info.mac == self.info.mac && info.mtu == self.info.mtu =>
                        {
                            if self.info.link != info.link {
                                sys::log(&alloc::format!(
                                    "netd: NIC {:02x?} info link {:?} -> {:?}",
                                    self.info.mac,
                                    self.info.link,
                                    info.link
                                ));
                            }
                            self.info.link = info.link;
                            engine.set_link_on(self.link, info.link.up);
                        }
                        _ => return Err(Error::InvalidArgs),
                    }
                    if i == 31 {
                        more = true;
                    }
                }
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(e) => return Err(e),
            }
        }
        self.flush()?;
        while self.tx.len() < MAX_TX {
            let Some(frame) = engine.take_ethernet_on(self.link) else {
                break;
            };
            if !(14..=oscar_ethernet::MAX_FRAME).contains(&frame.len()) {
                return Err(Error::InvalidArgs);
            }
            self.tx.push_back(frame);
        }
        let filled = self.tx.len() == MAX_TX;
        self.flush()?;
        more |= filled && self.tx.len() < MAX_TX;
        let interface = engine.interface_on(self.link);
        self.own = interface.map_or([0; 4], |i| i.address);
        self.announce.observe(
            self.info.link.up && interface.is_some_and(|i| i.up),
            interface.map_or([0; 4], |i| i.address),
            now,
        );
        if let Some(address) = self.announce.due(sys::clock()) {
            sys::log(&alloc::format!(
                "netd: NIC {:02x?} announced {address:?} ({} of {})",
                self.info.mac,
                self.announce.sent(),
                crate::announce::COUNT
            ));
            self.send(crate::announce::frame(self.info.mac, address))?;
        }
        Ok(more)
    }
    /// When this link next needs service without traffic: a scheduled address announcement.
    pub fn deadline(&self) -> u64 {
        self.announce.deadline().unwrap_or(u64::MAX)
    }
    fn flush(&mut self) -> Result<(), Error> {
        if !self.info.link.up {
            self.tx.clear();
            return Ok(());
        }
        while let Some(frame) = self.tx.front() {
            let mut packet = [0u8; MAX_PACKET];
            packet[..8].copy_from_slice(b"OETH\x01\0\x02\0");
            packet[8..8 + frame.len()].copy_from_slice(frame);
            match sys::channel_write(
                self.channel.as_handle().as_raw(),
                &packet[..8 + frame.len()],
                &[],
            ) {
                Ok(()) => {
                    self.stats.tx += 1;
                    if self.own != [0; 4]
                        && addresses(frame).is_some_and(|(from, _)| from != self.own && from != [0; 4])
                    {
                        self.stats.foreign_tx += 1;
                    }
                    if let Some(reply) = self.arp.reply(frame, sys::clock())
                        && (reply.first || reply.latency_ns > 100_000_000)
                    {
                        sys::log(&alloc::format!(
                            "netd: NIC ARP reply to {:?} {} ms after its request",
                            reply.to,
                            reply.latency_ns / 1_000_000
                        ));
                    }
                    if let Some(arp) = self.arp.tx(frame) {
                        sys::log(&alloc::format!(
                            "netd: NIC {:02x?} first OETH ARP TX delivered to driver {arp:?}",
                            self.info.mac
                        ));
                    }
                    self.tx.pop_front();
                }
                Err(Error::ShouldWait) => {
                    self.stats.blocked += 1;
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    /// Logs the last interval's counters when anything moved.
    fn report(&mut self, now: u64) {
        let s = &mut self.stats;
        if s.since == 0 {
            s.since = now;
        }
        if now.saturating_sub(s.since) >= REPORT_NS {
            if s.rx + s.tx + s.dropped + s.blocked != 0 {
                sys::log(&alloc::format!(
                    "netd: NIC {:02x?} {} ms: rx {} tx {} dropped {} blocked {} foreign tx {} rx {}",
                    self.info.mac, now.saturating_sub(s.since) / 1_000_000, s.rx, s.tx, s.dropped, s.blocked,
                    s.foreign_tx, s.foreign_rx
                ));
            }
            *s = Stats { since: now, ..Stats::default() };
        }
    }
    pub fn wait(
        &self,
        slot: &mut Option<crate::wait::Registration>,
        queue: Handle,
        delivered: &[u64],
        rearm: &mut Vec<u64>,
    ) -> Result<(), Error> {
        use dross_abi::event::{PEER_CLOSED, READABLE, WRITABLE};
        let signals = READABLE | PEER_CLOSED | if self.tx.is_empty() { 0 } else { WRITABLE };
        crate::wait::Registration::update(slot, queue, self.channel.as_handle(), signals, delivered, rearm)
    }
}
fn receive(ch: &OwnedHandle, bytes: &mut [u8], deadline: u64) -> Result<usize, Error> {
    let mut handles = [Handle(0); 64];
    let (n, nh) = sys::channel_read(ch.as_handle().as_raw(), bytes, &mut handles, deadline)?;
    if nh != 0 {
        for h in &handles[..nh] {
            let _ = sys::close(*h);
        }
        return Err(Error::InvalidArgs);
    }
    Ok(n)
}
