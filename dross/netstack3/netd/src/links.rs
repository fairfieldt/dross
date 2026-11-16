//! Links added at run time and their configuration, for unixd's /dev/net/tun and rtnetlink (LINKS.md): ONET 4
//! channels are raw-IP links that speak OIPL with unixd as the driver; ONET 5 channels change addresses, routes and
//! DNS domains, list what there is, and wait for what netd changes by itself (opcode 10).
use crate::service::Daemon;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use dross_rt::{
    Error, Handle,
    deadline::Deadline,
    owned::{self, OwnedHandle},
    sys,
};
use oscar_ip_link::{MAX_COALESCED, MAX_PACKET, Message, State, decode, encode};
use oscar_netstack3_engine::{Error as NetError, Family, IpEndpoint, LinkAddress, Output};

const MAX_CONFIGS: usize = 8;
const QUEUE: usize = 32;
const EINVAL: i64 = 22;
const ENODEV: i64 = 19;
const EEXIST: i64 = 17;
const ENOBUFS: i64 = 105;
const EADDRNOTAVAIL: i64 = 99;
const ESRCH: i64 = 3;
const EOPNOTSUPP: i64 = 95;
const ENOSYS: i64 = 38;
// Linux interface flags and types, as rtnetlink reports them.
const IFF_UP: u32 = 1;
const IFF_BROADCAST: u32 = 2;
const IFF_LOOPBACK: u32 = 8;
const IFF_POINTOPOINT: u32 = 0x10;
const IFF_RUNNING: u32 = 0x40;
const IFF_MULTICAST: u32 = 0x1000;
const ARPHRD_ETHER: u16 = 1;
const ARPHRD_LOOPBACK: u16 = 772;
const ARPHRD_NONE: u16 = 65534;

pub struct Tun {
    name: String,
    /// The engine's number for it, and so its index (4 + slot).
    slot: usize,
    mtu: u32,
    channel: OwnedHandle,
    state: State,
    /// Set up by its owner (ONET 5 opcode 7), as `ip link set up`.
    admin: bool,
    tx: VecDeque<(u8, Vec<u8>)>,
    pub dropped: u64,
    wait: Option<crate::wait::Registration>,
    /// Where messages from the driver are read: one may be a Coalesced packet of up to 64 KiB.
    rx: Vec<u8>,
}
pub struct Config {
    endpoint: OwnedHandle,
    wait: Option<crate::wait::Registration>,
    /// An opcode 10 waiting for a change: the state it has seen (`state_id`).
    waiting: Option<u64>,
}
#[derive(Default)]
pub struct Links {
    tuns: Vec<Tun>,
    configs: Vec<Config>,
}

fn errno(e: NetError) -> i64 {
    match e {
        NetError::AddressInUse => EEXIST,
        NetError::AddressUnavailable => EADDRNOTAVAIL,
        NetError::Unsupported => EOPNOTSUPP,
        NetError::NoResources => ENOBUFS,
        NetError::BadSocket => ENODEV,
        _ => EINVAL,
    }
}
fn valid_name(name: &[u8]) -> bool {
    (1..=15).contains(&name.len())
        && name.iter().all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'.' | b'-'))
}
fn name16(name: &str) -> [u8; 16] {
    let mut out = [0; 16];
    out[..name.len()].copy_from_slice(name.as_bytes());
    out
}
/// A name field: 16 bytes, NUL-padded.
fn parse_name(b: &[u8]) -> Option<&str> {
    let b = b.get(..16)?;
    let end = b.iter().position(|&c| c == 0).unwrap_or(16);
    core::str::from_utf8(&b[..end]).ok().filter(|n| valid_name(n.as_bytes()))
}
/// An address field: family, prefix length, two reserved, 16 address bytes.
fn parse_address(b: &[u8]) -> Option<LinkAddress> {
    let b = b.get(..20)?;
    if b[2..4] != [0, 0] {
        return None;
    }
    match b[0] {
        4 if b[1] <= 32 && b[8..20].iter().all(|&x| x == 0) => Some(LinkAddress::V4(b[4..8].try_into().unwrap(), b[1])),
        6 if b[1] <= 128 => Some(LinkAddress::V6(b[4..20].try_into().unwrap(), b[1])),
        _ => None,
    }
}
fn address_bytes(a: LinkAddress) -> [u8; 20] {
    let mut out = [0; 20];
    match a {
        LinkAddress::V4(x, p) => {
            out[0] = 4;
            out[1] = p;
            out[4..8].copy_from_slice(&x);
        }
        LinkAddress::V6(x, p) => {
            out[0] = 6;
            out[1] = p;
            out[4..20].copy_from_slice(&x);
        }
    }
    out
}

/// `ONET\x04\0\0\0`, MTU, name, and an endpoint: a new raw-IP link, or an errno on the endpoint.
pub fn admit_tun(d: &mut Daemon, mut m: Message0) -> Result<(), Error> {
    let Some(endpoint) = m.take_handle(0) else { return Ok(()) };
    let bytes = m.bytes();
    let answer = |code: i64| sys::channel_write(endpoint.as_handle().as_raw(), &code.to_le_bytes(), &[]);
    let (Some(mtu), Some(name)) = (bytes.get(8..12), bytes.get(12..)) else {
        let _ = answer(-EINVAL);
        return Ok(());
    };
    let mtu = u32::from_le_bytes(mtu.try_into().unwrap());
    if !valid_name(name) || name == b"lo" || name == b"eth0" || name == b"eth1" {
        let _ = answer(-EINVAL);
        return Ok(());
    }
    let name = String::from(core::str::from_utf8(name).unwrap());
    if d.links.tuns.iter().any(|t| t.name == name) {
        let _ = answer(-EEXIST);
        return Ok(());
    }
    let mut buffer = Vec::new();
    if buffer.try_reserve_exact(MAX_COALESCED).is_err() {
        let _ = answer(-12);
        return Ok(());
    }
    buffer.resize(MAX_COALESCED, 0);
    let slot = match d.engine.tun_add(mtu) {
        Ok(slot) => slot,
        Err(e) => {
            let _ = answer(-errno(e));
            return Ok(());
        }
    };
    if answer(4 + slot as i64).is_err() || d.links.tuns.try_reserve(1).is_err() {
        let _ = d.engine.tun_remove(slot);
        return Ok(());
    }
    sys::log(&alloc::format!("netd: link {name} (index {}) added, MTU {mtu}", 4 + slot));
    d.links.tuns.push(Tun {
        name,
        slot,
        mtu,
        channel: endpoint,
        state: State::default(),
        admin: false,
        tx: VecDeque::new(),
        dropped: 0,
        wait: None,
        rx: buffer,
    });
    Ok(())
}
type Message0 = owned::Message;

/// `ONET\x05\0\0\0` and an endpoint: a configuration channel.
pub fn admit_config(d: &mut Daemon, mut m: Message0) -> Result<(), Error> {
    let Some(endpoint) = m.take_handle(0) else { return Ok(()) };
    if d.links.configs.len() >= MAX_CONFIGS || d.links.configs.try_reserve(1).is_err() {
        return Ok(());
    }
    d.links.configs.push(Config { endpoint, wait: None, waiting: None });
    Ok(())
}

impl Tun {
    fn up(&self) -> bool {
        self.admin && self.state.info.is_some_and(|i| i.up)
    }
    /// Reads what the driver sent and sends what the stack has for it. Err ends the link.
    fn service(&mut self, engine: &mut oscar_netstack3_engine::Engine) -> Result<bool, Error> {
        let mut rx = core::mem::take(&mut self.rx);
        let result = self.service_with(engine, &mut rx);
        self.rx = rx;
        result
    }
    fn service_with(&mut self, engine: &mut oscar_netstack3_engine::Engine, bytes: &mut [u8]) -> Result<bool, Error> {
        let mut more = false;
        for i in 0..QUEUE {
            let mut handles = [Handle(0); 4];
            match sys::channel_read(self.channel.as_handle().as_raw(), bytes, &mut handles, 0) {
                Ok((n, nh)) => {
                    for h in &handles[..nh] {
                        let _ = sys::close(*h);
                    }
                    if nh != 0 {
                        return Err(Error::InvalidArgs);
                    }
                    let m = decode(&bytes[..n]).map_err(|_| Error::InvalidArgs)?;
                    if let Message::Info(info) = m {
                        if info.mtu != self.mtu {
                            return Err(Error::InvalidArgs);
                        }
                    }
                    let was = self.up();
                    if self.state.accept(m).map_err(|_| Error::InvalidArgs)? {
                        match m {
                            Message::Info(_) | Message::Link { .. } => {
                                self.tx.clear();
                                if was != self.up() {
                                    let _ = engine.tun_set_link(self.slot, self.up());
                                }
                            }
                            Message::Packet { family, bytes, .. } => {
                                let family = if family == 4 { Family::Ipv4 } else { Family::Ipv6 };
                                if engine.tun_receive(self.slot, family, bytes).is_err() {
                                    self.dropped += 1;
                                }
                            }
                            Message::Coalesced { family, segment, bytes, .. } => {
                                let family = if family == 4 { Family::Ipv4 } else { Family::Ipv6 };
                                if engine.tun_receive_coalesced(self.slot, family, bytes, segment).is_err() {
                                    self.dropped += 1;
                                }
                            }
                        }
                    }
                    self.dropped += core::mem::take(&mut self.state.dropped);
                    more |= i == QUEUE - 1;
                }
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(e) => return Err(e),
            }
        }
        if !self.up() {
            self.tx.clear();
            while engine.tun_take_output(self.slot).is_some() {}
            return Ok(more);
        }
        self.flush()?;
        while self.tx.len() < QUEUE {
            let Some(output) = engine.tun_take_output(self.slot) else { break };
            let Output::Ip(version, bytes) = output else { continue };
            let family = match version {
                net_types::ip::IpVersion::V4 => 4,
                net_types::ip::IpVersion::V6 => 6,
            };
            let info = self.state.info.unwrap();
            if info.supports(family) && bytes.len() <= self.mtu as usize {
                self.tx.push_back((family, bytes));
            }
        }
        let full = self.tx.len() == QUEUE;
        self.flush()?;
        Ok(more || full && self.tx.len() < QUEUE)
    }
    fn flush(&mut self) -> Result<(), Error> {
        let generation = self.state.info.map_or(0, |i| i.generation);
        while let Some((family, bytes)) = self.tx.front() {
            let mut out = [0; MAX_PACKET];
            let packet = encode(Message::Packet { generation, family: *family, bytes }, &mut out)
                .map_err(|_| Error::InvalidArgs)?;
            match sys::channel_write(self.channel.as_handle().as_raw(), packet, &[]) {
                Ok(()) => {
                    self.tx.pop_front();
                }
                Err(Error::ShouldWait) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// Frames and packets for every run-time link, and configuration requests. True if there is more to do at once.
pub fn service(d: &mut Daemon) -> bool {
    let mut more = false;
    let mut i = 0;
    while i < d.links.tuns.len() {
        match d.links.tuns[i].service(&mut d.engine) {
            Ok(m) => {
                more |= m;
                i += 1;
            }
            Err(e) => {
                let tun = d.links.tuns.remove(i);
                sys::log(&alloc::format!("netd: link {} removed: {e:?}", tun.name));
                let _ = d.engine.tun_remove(tun.slot);
                if let Some(r) = d.resolver.as_mut() {
                    let _ = r.set_domains(4 + tun.slot as u32, IpEndpoint::V4(Default::default()), &[]);
                }
            }
        }
    }
    let mut c = 0;
    while c < d.links.configs.len() {
        let mut keep = true;
        for _ in 0..8 {
            match owned::receive(d.links.configs[c].endpoint.as_handle(), Deadline::IMMEDIATE) {
                Ok(m) => {
                    // Anything sent while an opcode 10 waits ends the wait, which is answered first, unchanged.
                    if let Some(seen) = d.links.configs[c].waiting.take() {
                        if sys::channel_write(d.links.configs[c].endpoint.as_handle().as_raw(), &reply(seen as i64, &[]), &[]).is_err() {
                            keep = false;
                            break;
                        }
                    }
                    let bytes = m.bytes();
                    if bytes.get(..4) == Some(&10u32.to_le_bytes()[..]) {
                        let Some(seen) = bytes.get(4..12).map(|b| u64::from_le_bytes(b.try_into().unwrap())) else {
                            if sys::channel_write(d.links.configs[c].endpoint.as_handle().as_raw(), &reply(-EINVAL, &[]), &[]).is_err() {
                                keep = false;
                                break;
                            }
                            continue;
                        };
                        let now = state_id(d);
                        if now == seen {
                            d.links.configs[c].waiting = Some(seen);
                            continue;
                        }
                        if sys::channel_write(d.links.configs[c].endpoint.as_handle().as_raw(), &reply(now as i64, &[]), &[]).is_err() {
                            keep = false;
                            break;
                        }
                        continue;
                    }
                    let reply = handle(d, bytes);
                    if sys::channel_write(d.links.configs[c].endpoint.as_handle().as_raw(), &reply, &[]).is_err() {
                        keep = false;
                        break;
                    }
                }
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(_) => {
                    keep = false;
                    break;
                }
            }
        }
        if keep {
            c += 1;
        } else {
            d.links.configs.remove(c);
        }
    }
    answer_waiters(d);
    more
}

/// What opcode 10 compares: links, their addresses and the default routes, as one number (FNV-1a, nonzero, 63 bits so
/// that it fits a reply's i64). Changes that netd makes itself, DHCP and links going up or down among them, change it.
fn state_id(d: &Daemon) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut add = |bytes: &[u8]| {
        for &b in bytes {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    for info in d.engine.links_info() {
        add(&info.index.to_le_bytes());
        add(&[u8::from(info.up), u8::from(info.raw)]);
        add(&info.mtu.to_le_bytes());
        add(&info.mac);
        for a in &info.addresses {
            add(&address_bytes(*a));
        }
        add(&[0xff]);
    }
    for t in &d.links.tuns {
        add(&[4 + t.slot as u8, u8::from(t.admin)]);
    }
    for k in 0..d.engine.links() {
        if let Some(interface) = d.engine.interface_on(k) {
            add(&interface.gateway.unwrap_or([0; 4]));
        }
    }
    (hash & i64::MAX as u64).max(1)
}

/// Answers every opcode 10 whose state has changed. Runs at the end of each service pass and before netd waits, so a
/// change is never left unsaid while netd sleeps; with no waiter it costs nothing.
pub fn answer_waiters(d: &mut Daemon) {
    if d.links.configs.iter().all(|c| c.waiting.is_none()) {
        return;
    }
    let now = state_id(d);
    d.links.configs.retain_mut(|c| match c.waiting {
        Some(seen) if seen != now => {
            c.waiting = None;
            sys::channel_write(c.endpoint.as_handle().as_raw(), &reply(now as i64, &[]), &[]).is_ok()
        }
        _ => true,
    });
}

fn reply(code: i64, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&code.to_le_bytes());
    out.extend_from_slice(body);
    out
}
fn tun_index(d: &Daemon, name: &str) -> Option<usize> {
    d.links.tuns.iter().position(|t| t.name == name)
}
/// One configuration request (LINKS.md): the reply, an i64 and what follows it.
fn handle(d: &mut Daemon, request: &[u8]) -> Vec<u8> {
    let Some(op) = request.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap())) else {
        return reply(-EINVAL, &[]);
    };
    let arg = &request[4..];
    match op {
        // The default DNS server (a lease's or the configuration's), for Linux programs' resolv.conf: names under a
        // link's domains (opcode 8) go elsewhere, but a program asks one server for everything.
        9 => {
            let server = d.resolver.as_ref().and_then(|r| r.server());
            let address = match server {
                Some(IpEndpoint::V4(e)) if e.port == 53 => Some(LinkAddress::V4(e.address, 32)),
                Some(IpEndpoint::V6(e)) if e.port == 53 && e.scope_id == 0 => Some(LinkAddress::V6(e.address, 128)),
                _ => None,
            };
            match address {
                Some(a) => reply(1, &address_bytes(a)),
                None => reply(0, &[]),
            }
        }
        1 => {
            let mut body = Vec::new();
            let mut count = 0u64;
            let mut entry = |index: u32, flags: u32, mtu: u32, kind: u16, mac: [u8; 6], name: [u8; 16]| {
                let mut e = [0u8; 64];
                e[0..4].copy_from_slice(&index.to_le_bytes());
                e[4..8].copy_from_slice(&flags.to_le_bytes());
                e[8..12].copy_from_slice(&mtu.to_le_bytes());
                e[12..14].copy_from_slice(&kind.to_le_bytes());
                e[16..22].copy_from_slice(&mac);
                e[24..40].copy_from_slice(&name);
                body.extend_from_slice(&e);
                count += 1;
            };
            entry(1, IFF_UP | IFF_RUNNING | IFF_LOOPBACK, 65536, ARPHRD_LOOPBACK, [0; 6], name16("lo"));
            for info in d.engine.links_info() {
                let running = if info.up { IFF_RUNNING } else { 0 };
                if info.index <= 3 {
                    if info.index == 2 && !d.wired && d.engine.links() == 1 {
                        continue;
                    }
                    let (flags, kind) = if info.raw {
                        (IFF_UP | IFF_POINTOPOINT | running, ARPHRD_NONE)
                    } else {
                        (IFF_UP | IFF_BROADCAST | IFF_MULTICAST | running, ARPHRD_ETHER)
                    };
                    entry(info.index, flags, info.mtu, kind, info.mac, name16(if info.index == 2 { "eth0" } else { "eth1" }));
                } else if let Some(t) = d.links.tuns.iter().find(|t| 4 + t.slot as u32 == info.index) {
                    let flags = (if t.admin { IFF_UP } else { 0 }) | IFF_POINTOPOINT | if t.up() { IFF_RUNNING } else { 0 };
                    entry(info.index, flags, info.mtu, ARPHRD_NONE, [0; 6], name16(&t.name));
                }
            }
            reply(count as i64, &body)
        }
        2 => {
            let mut body = Vec::new();
            let mut count = 0i64;
            for (index, a) in [(1, LinkAddress::V4([127, 0, 0, 1], 8)), (1, LinkAddress::V6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1], 128))] {
                body.extend_from_slice(&(index as u32).to_le_bytes());
                body.extend_from_slice(&address_bytes(a));
                count += 1;
            }
            for info in d.engine.links_info() {
                for a in info.addresses {
                    body.extend_from_slice(&info.index.to_le_bytes());
                    body.extend_from_slice(&address_bytes(a));
                    count += 1;
                }
            }
            reply(count, &body)
        }
        3..=8 => {
            let Some(name) = parse_name(arg) else { return reply(-EINVAL, &[]) };
            let Some(t) = tun_index(d, name) else {
                let known = matches!(name, "lo" | "eth0" | "eth1");
                return reply(if known { -EOPNOTSUPP } else { -ENODEV }, &[]);
            };
            let slot = d.links.tuns[t].slot;
            let rest = &arg[16..];
            let done = match op {
                3 | 4 => match parse_address(rest) {
                    Some(a) if op == 3 => d.engine.tun_add_address(slot, a),
                    Some(a) => d.engine.tun_del_address(slot, a),
                    None => return reply(-EINVAL, &[]),
                },
                5 => match (parse_address(rest), rest.get(20..24)) {
                    (Some(a), Some(m)) => d.engine.tun_add_route(slot, a, u32::from_le_bytes(m.try_into().unwrap())),
                    _ => return reply(-EINVAL, &[]),
                },
                6 => match parse_address(rest) {
                    Some(a) => d.engine.tun_del_route(slot, a).map_err(|_| NetError::Refused),
                    None => return reply(-EINVAL, &[]),
                },
                7 => {
                    let (Some(up), Some(mtu)) = (rest.get(0..4), rest.get(4..8)) else { return reply(-EINVAL, &[]) };
                    let up = u32::from_le_bytes(up.try_into().unwrap());
                    let mtu = u32::from_le_bytes(mtu.try_into().unwrap());
                    if up > 1 || (mtu != 0 && mtu != d.links.tuns[t].mtu) {
                        return reply(-EINVAL, &[]);
                    }
                    let tun = &mut d.links.tuns[t];
                    let was = tun.up();
                    tun.admin = up == 1;
                    if was != tun.up() {
                        let now = tun.up();
                        let _ = d.engine.tun_set_link(slot, now);
                    }
                    Ok(())
                }
                _ => {
                    let (Some(server), Some(count)) = (parse_address(rest), rest.get(20..24)) else {
                        return reply(-EINVAL, &[]);
                    };
                    let server = match server {
                        LinkAddress::V4(a, _) => IpEndpoint::V4(oscar_netstack3_engine::Endpoint { address: a, port: 53 }),
                        LinkAddress::V6(a, _) => IpEndpoint::V6(oscar_netstack3_engine::Endpoint6 { address: a, port: 53, scope_id: 0 }),
                    };
                    let count = u32::from_le_bytes(count.try_into().unwrap()) as usize;
                    let mut names: Vec<&str> = Vec::new();
                    let mut text = &rest[24..];
                    for _ in 0..count.min(64) {
                        let Some(end) = text.iter().position(|&c| c == 0) else { return reply(-EINVAL, &[]) };
                        let Ok(s) = core::str::from_utf8(&text[..end]) else { return reply(-EINVAL, &[]) };
                        names.push(s);
                        text = &text[end + 1..];
                    }
                    if names.len() != count {
                        return reply(-EINVAL, &[]);
                    }
                    if let Some(r) = d.resolver.as_mut() {
                        if r.set_domains(4 + slot as u32, server, &names).is_err() {
                            return reply(-EINVAL, &[]);
                        }
                    }
                    if !names.is_empty() {
                        sys::log(&alloc::format!("netd: DNS for {} name(s) under {:?} by link {}", names.len(), names.first(), d.links.tuns[t].name));
                    }
                    Ok(())
                }
            };
            match done {
                Ok(()) => reply(0, &[]),
                Err(NetError::Refused) => reply(-ESRCH, &[]),
                Err(e) => reply(-errno(e), &[]),
            }
        }
        _ => reply(-ENOSYS, &[]),
    }
}

/// Registrations for the links' and configuration channels' events, as the service waits.
pub fn wait(d: &mut Daemon, queue: Handle, delivered: &[u64], rearm: &mut Vec<u64>) -> Result<(), Error> {
    use dross_abi::event::{PEER_CLOSED, READABLE, WRITABLE};
    answer_waiters(d);
    for t in &mut d.links.tuns {
        let signals = READABLE | PEER_CLOSED | if t.tx.is_empty() { 0 } else { WRITABLE };
        crate::wait::Registration::update(&mut t.wait, queue, t.channel.as_handle(), signals, delivered, rearm)?;
    }
    for c in &mut d.links.configs {
        crate::wait::Registration::update(&mut c.wait, queue, c.endpoint.as_handle(), READABLE | PEER_CLOSED, delivered, rearm)?;
    }
    Ok(())
}
