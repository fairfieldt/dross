//! Links, addresses and routes as netd keeps them, through its configuration channel (ONET 5, netd/LINKS.md), and the
//! interface ioctls that read and set them. Before a netd with ONET 5, links and addresses come from the interface
//! request (ONET op 14): loopback and the Ethernet link, which nothing here can change.
use super::*;
use crate::compat::linux::fs::{File, Kind};

pub const ARPHRD_ETHER: u16 = 1;
pub const ARPHRD_LOOPBACK: u16 = 772;
pub const ARPHRD_NONE: u16 = 65534;
pub const IFF_UP: u32 = 1;
pub const IFF_BROADCAST: u32 = 2;
pub const IFF_LOOPBACK: u32 = 8;
pub const IFF_POINTOPOINT: u32 = 0x10;
pub const IFF_RUNNING: u32 = 0x40;
pub const IFF_NOARP: u32 = 0x80;
pub const IFF_MULTICAST: u32 = 0x1000;
pub const IFF_LOWER_UP: u32 = 0x10000;
pub const ENODEV: Errno = 19;
pub const ENOSPC: Errno = 28;
pub const EOPNOTSUPP: Errno = 95;
pub const EBUSY: Errno = 16;
pub const ESRCH: Errno = 3;
pub const EADDRNOTAVAIL: Errno = 99;
/// What an IP link's MTU may be, as OIPL bounds it.
pub const MTU_RANGE: core::ops::RangeInclusive<u32> = 576..=2000;
const LOOPBACK_MTU: u32 = 65536;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub index: u32,
    /// IFF_UP, IFF_RUNNING, IFF_LOOPBACK and IFF_POINTOPOINT, as netd says.
    pub flags: u32,
    pub mtu: u32,
    /// Linux ARPHRD.
    pub kind: u16,
    pub mac: [u8; 6],
    /// NUL-padded.
    pub name: [u8; 16],
}
impl Link {
    pub fn name(&self) -> &[u8] {
        let end = self.name.iter().position(|&b| b == 0).unwrap_or(16);
        &self.name[..end]
    }
    /// A link added at run time (ONET 4, indexes 4 to 7): only these may be changed.
    pub fn added(&self) -> bool {
        self.kind == ARPHRD_NONE && self.index > 3
    }
    pub fn up(&self) -> bool {
        self.flags & IFF_UP != 0
    }
    /// Its flags as Linux would show them.
    pub fn linux_flags(&self) -> u32 {
        let flags = self.flags | if self.flags & IFF_RUNNING != 0 { IFF_LOWER_UP } else { 0 };
        match self.kind {
            ARPHRD_ETHER => flags | IFF_BROADCAST | IFF_MULTICAST,
            ARPHRD_NONE => flags | IFF_POINTOPOINT | IFF_NOARP | IFF_MULTICAST,
            _ => flags,
        }
    }
}

/// An address, or a route's destination: family 4 or 6 and a prefix length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address {
    pub family: u8,
    pub prefix: u8,
    pub bytes: [u8; 16],
}
impl Address {
    pub fn v4(bytes: [u8; 4], prefix: u8) -> Self {
        let mut all = [0; 16];
        all[..4].copy_from_slice(&bytes);
        Self { family: 4, prefix, bytes: all }
    }
    pub fn len(&self) -> usize {
        if self.family == 4 { 4 } else { 16 }
    }
    /// As resolv.conf and the like write it: dotted IPv4, IPv6 as eight hex groups.
    pub fn text(&self) -> alloc::string::String {
        if self.family == 4 {
            let b = &self.bytes;
            alloc::format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
        } else {
            let groups: Vec<alloc::string::String> =
                self.bytes.chunks(2).map(|g| alloc::format!("{:x}", u16::from_be_bytes([g[0], g[1]]))).collect();
            groups.join(":")
        }
    }
    pub fn octets(&self) -> &[u8] {
        &self.bytes[..self.len()]
    }
    /// The ONET 5 form: family, prefix length, two reserved bytes, 16 address bytes.
    pub fn wire(&self) -> [u8; 20] {
        let mut out = [0; 20];
        out[0] = self.family;
        out[1] = self.prefix;
        out[4..].copy_from_slice(&self.bytes);
        out
    }
    fn parse(b: &[u8]) -> Option<Self> {
        let b: &[u8; 20] = b.get(..20)?.try_into().ok()?;
        let family = b[0];
        if !matches!(family, 4 | 6) || b[1] > if family == 4 { 32 } else { 128 } {
            return None;
        }
        Some(Self { family, prefix: b[1], bytes: b[4..].try_into().ok()? })
    }
    /// Only the prefix's bits are set.
    pub fn masked(&self) -> bool {
        self.bytes.iter().enumerate().all(|(i, &byte)| {
            let kept = (self.prefix as usize).saturating_sub(i * 8).min(8);
            byte & !(0xffu8.checked_shl(8 - kept as u32).unwrap_or(0)) == 0
        })
    }
    /// Whether `other` is inside this prefix.
    pub fn contains(&self, other: &[u8; 16], family: u8) -> bool {
        family == self.family
            && (0..self.prefix as usize).all(|bit| {
                let mask = 0x80 >> (bit % 8);
                self.bytes[bit / 8] & mask == other[bit / 8] & mask
            })
    }
}

/// A link's address, as netd lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Assigned {
    pub index: u32,
    pub address: Address,
}

/// A route as rtnetlink dumps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub index: u32,
    pub name: [u8; 16],
    pub destination: Address,
    pub metric: u32,
    pub gateway: Option<[u8; 4]>,
    /// The source address of an on-link prefix route, as the kernel's own routes have.
    pub source: Option<[u8; 4]>,
    /// Added through rtnetlink (and so can be removed), not one of the Ethernet link's.
    pub added: bool,
}

/// What netd knows and does. `Netd` is the real one; tests have their own.
pub trait Backend {
    fn links(&self) -> Result<Vec<Link>, Errno>;
    fn addresses(&self) -> Result<Vec<Assigned>, Errno>;
    /// The Ethernet link's own routes: its prefix and the default route through its gateway.
    fn system_routes(&self) -> Vec<Route>;
    fn add_address(&self, name: &[u8; 16], address: &Address) -> Result<(), Errno>;
    fn delete_address(&self, name: &[u8; 16], address: &Address) -> Result<(), Errno>;
    fn add_route(&self, name: &[u8; 16], destination: &Address, metric: u32) -> Result<(), Errno>;
    fn delete_route(&self, name: &[u8; 16], destination: &Address) -> Result<(), Errno>;
    fn set_link(&self, name: &[u8; 16], up: bool, mtu: u32) -> Result<(), Errno>;
}

/// The routes added through rtnetlink, which netd doesn't list. A link's go with it.
pub static ROUTES: Mutex<Vec<Route>> = Mutex::new(Vec::new());

pub fn padded(name: &[u8]) -> [u8; 16] {
    let mut out = [0; 16];
    let n = name.len().min(15);
    out[..n].copy_from_slice(&name[..n]);
    out
}

/// netd's configuration channel, opened when first needed and again after netd ends it.
static CONFIG: Mutex<Option<Arc<super::net::Socket>>> = Mutex::new(None);

/// One ONET 5 request. ENOSYS when netd has no ONET 5: it closes such a channel unanswered.
fn request(op: u32, payload: &[u8]) -> Result<crate::ipc::Message, Errno> {
    let socket = {
        let mut config = CONFIG.lock();
        match config.as_ref() {
            Some(socket) if !socket.dead() && socket.endpoint().readiness() & 16 == 0 => socket.clone(),
            _ => {
                let endpoint = super::net::open(5, &[])?;
                let socket = Arc::new(super::net::Socket::with_endpoint(endpoint, super::net::Kind::Udp));
                *config = Some(socket.clone());
                socket
            }
        }
    };
    match socket.rpc(op, payload) {
        Err(_) if socket.endpoint().readiness() & 16 != 0 => {
            *CONFIG.lock() = None;
            Err(ENOSYS)
        }
        result => result,
    }
}

/// /proc/net/resolv.conf: netd's default DNS server now (a lease's or the configuration's), for Linux programs. Images
/// link /etc/resolv.conf to it, as Linux's systemd-resolved links it to a file it keeps current; a program that takes
/// /etc/resolv.conf over (tailscaled) renames its own file over the link.
pub fn resolv_conf_text() -> alloc::string::String {
    let mut text = alloc::string::String::from("# netd's DNS server now, from a DHCP lease or the configuration.\n");
    match request(9, &[]).and_then(|reply| {
        records(&reply.bytes, 20, 20)?.into_iter().map(|r| Address::parse(r).ok_or(EIO)).collect::<Result<Vec<_>, _>>()
    }) {
        Ok(servers) => {
            for server in servers {
                text.push_str(&alloc::format!("nameserver {}\n", server.text()));
            }
        }
        Err(_) => text.push_str("# netd doesn't say (no ONET 5).\n"),
    }
    text
}

/// netd's half of the network, through ONET 5 where it has that.
pub struct Netd;
impl Netd {
    fn status(&self, op: u32, payload: &[u8]) -> Result<(), Errno> {
        // Without ONET 5 nothing can be changed.
        request(op, payload).map(|_| ()).map_err(|e| if e == ENOSYS { EOPNOTSUPP } else { e })
    }
    /// The links before ONET 5: loopback and, if netd has one, the Ethernet link.
    fn fallback_links() -> Vec<Link> {
        let mut links = alloc::vec![Link {
            index: 1,
            flags: IFF_UP | IFF_RUNNING | IFF_LOOPBACK,
            mtu: LOOPBACK_MTU,
            kind: ARPHRD_LOOPBACK,
            mac: [0; 6],
            name: padded(b"lo"),
        }];
        if let Some(ethernet) = super::net::interface() {
            links.push(Link {
                index: 2,
                flags: if ethernet.up { IFF_UP | IFF_RUNNING } else { 0 },
                mtu: ethernet.mtu,
                kind: ARPHRD_ETHER,
                mac: ethernet.mac,
                name: padded(b"eth0"),
            });
        }
        links
    }
}
/// What an ONET 5 list reply holds: the count, then that many records of `size` bytes (or of what the reply's length
/// says, if netd's records are another size).
fn records(reply: &[u8], size: usize, fields: usize) -> Result<Vec<&[u8]>, Errno> {
    let count = i64::from_le_bytes(reply.get(..8).ok_or(EIO)?.try_into().unwrap());
    let body = &reply[8..];
    if !(0..=4096).contains(&count) {
        return Err(EIO);
    }
    let count = count as usize;
    if count == 0 {
        return Ok(Vec::new());
    }
    let size = if body.len() == count * size { size } else { body.len() / count };
    if size < fields || body.len() != count * size {
        return Err(EIO);
    }
    Ok(body.chunks_exact(size).collect())
}
fn parse_link(r: &[u8]) -> Option<Link> {
    Some(Link {
        index: u32::from_le_bytes(r[..4].try_into().ok()?),
        flags: u32::from_le_bytes(r[4..8].try_into().ok()?),
        mtu: u32::from_le_bytes(r[8..12].try_into().ok()?),
        kind: u16::from_le_bytes(r[12..14].try_into().ok()?),
        mac: r[16..22].try_into().ok()?,
        name: r.get(24..40)?.try_into().ok()?,
    })
}
impl Backend for Netd {
    fn links(&self) -> Result<Vec<Link>, Errno> {
        match links_from_netd() {
            Err(ENODEV) => Ok(Self::fallback_links()),
            result => result,
        }
    }
    fn addresses(&self) -> Result<Vec<Assigned>, Errno> {
        match request(2, &[]) {
            Ok(reply) => records(&reply.bytes, 24, 24)?
                .into_iter()
                .map(|r| {
                    Ok(Assigned {
                        index: u32::from_le_bytes(r[..4].try_into().unwrap()),
                        address: Address::parse(&r[4..]).ok_or(EIO)?,
                    })
                })
                .collect(),
            Err(ENOSYS | EINVAL) => {
                let mut addresses = alloc::vec![Assigned { index: 1, address: Address::v4([127, 0, 0, 1], 8) }];
                if let Some(ethernet) = super::net::interface().filter(|e| e.address != [0; 4]) {
                    addresses.push(Assigned { index: 2, address: Address::v4(ethernet.address, ethernet.prefix) });
                }
                Ok(addresses)
            }
            Err(e) => Err(e),
        }
    }
    fn system_routes(&self) -> Vec<Route> {
        let Some(ethernet) = super::net::interface().filter(|e| e.address != [0; 4]) else {
            return Vec::new();
        };
        let mut routes = Vec::new();
        if ethernet.gateway != [0; 4] {
            routes.push(Route {
                index: 2,
                name: padded(b"eth0"),
                destination: Address::v4([0; 4], 0),
                metric: 0,
                gateway: Some(ethernet.gateway),
                source: None,
                added: false,
            });
        }
        let mask = u32::MAX.checked_shl(32 - u32::from(ethernet.prefix.min(32))).unwrap_or(0);
        let network = (u32::from_be_bytes(ethernet.address) & mask).to_be_bytes();
        routes.push(Route {
            index: 2,
            name: padded(b"eth0"),
            destination: Address::v4(network, ethernet.prefix),
            metric: 0,
            gateway: None,
            source: Some(ethernet.address),
            added: false,
        });
        routes
    }
    fn add_address(&self, name: &[u8; 16], address: &Address) -> Result<(), Errno> {
        let mut payload = name.to_vec();
        payload.extend_from_slice(&address.wire());
        self.status(3, &payload)
    }
    fn delete_address(&self, name: &[u8; 16], address: &Address) -> Result<(), Errno> {
        let mut payload = name.to_vec();
        payload.extend_from_slice(&address.wire());
        self.status(4, &payload)
    }
    fn add_route(&self, name: &[u8; 16], destination: &Address, metric: u32) -> Result<(), Errno> {
        let mut payload = name.to_vec();
        payload.extend_from_slice(&destination.wire());
        payload.extend_from_slice(&metric.to_le_bytes());
        self.status(5, &payload)
    }
    fn delete_route(&self, name: &[u8; 16], destination: &Address) -> Result<(), Errno> {
        let mut payload = name.to_vec();
        payload.extend_from_slice(&destination.wire());
        self.status(6, &payload)
    }
    fn set_link(&self, name: &[u8; 16], up: bool, mtu: u32) -> Result<(), Errno> {
        let mut payload = name.to_vec();
        payload.extend_from_slice(&u32::from(up).to_le_bytes());
        payload.extend_from_slice(&mtu.to_le_bytes());
        self.status(7, &payload)?;
        super::tun::changed(name, up, mtu);
        Ok(())
    }
}

/// Netd's links, which must come from ONET 5: ENODEV without it.
pub fn links_from_netd() -> Result<Vec<Link>, Errno> {
    match request(1, &[]) {
        Ok(reply) => records(&reply.bytes, 64, 40)?.into_iter().map(|r| parse_link(r).ok_or(EIO)).collect(),
        Err(ENOSYS | EINVAL) => Err(ENODEV),
        Err(e) => Err(e),
    }
}

/// Forgets the routes of a link that has gone, as the kernel does.
pub fn link_gone(name: &[u8; 16]) {
    ROUTES.lock().retain(|route| route.name != *name);
    RESOLVING.lock().retain(|link| link != name);
}

/// The added links netd has been told to resolve names through (ONET 5 opcode 8).
static RESOLVING: Mutex<Vec<[u8; 16]>> = Mutex::new(Vec::new());

/// What `/etc/resolv.conf` says: its IPv4 name servers and its search domains.
pub fn resolv_conf(text: &str) -> (Vec<[u8; 4]>, Vec<&str>) {
    let mut servers = Vec::new();
    let mut domains = Vec::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("nameserver") => {
                let parts: Vec<u8> = words.next().unwrap_or("").split('.').filter_map(|p| p.parse().ok()).collect();
                if let Ok(address) = <[u8; 4]>::try_from(parts.as_slice()) {
                    servers.push(address);
                }
            }
            // The last search line counts, as for the C library.
            Some("search" | "domain") => domains = words.map(|d| d.trim_end_matches('.')).filter(|d| !d.is_empty()).collect(),
            _ => {}
        }
    }
    (servers, domains)
}

/// `/etc/resolv.conf` was replaced. When a program such as tailscaled points it at a name server routed through a link it
/// added (MagicDNS at 100.100.100.100 through tailscale0), netd's resolver sends names there too, so native programs find
/// the same names (opcode 8). The first name server, which the C library asks first, gets every name (the root, "."):
/// tailscaled names it alone when it also serves split DNS routes, such as a company domain, that a search list can't
/// say. A later one gets the search domains. A link that no longer has one is cleared, and names go back to the default.
pub fn resolver_changed(p: &Arc<Process>) {
    let text = super::files::open(p, "/etc/resolv.conf", 0, 0)
        .and_then(|file| file.read(p, 16 * 1024, Some(0)))
        .unwrap_or_default();
    let text = core::str::from_utf8(&text).unwrap_or("");
    let (servers, domains) = resolv_conf(text);
    let routes = ROUTES.lock().clone();
    let mut wanted: Vec<([u8; 16], [u8; 4], bool)> = Vec::new();
    for (n, server) in servers.into_iter().enumerate() {
        let mut bytes = [0; 16];
        bytes[..4].copy_from_slice(&server);
        let best = routes
            .iter()
            .filter(|r| r.destination.contains(&bytes, 4))
            .max_by_key(|r| r.destination.prefix);
        if let Some(route) = best {
            if !wanted.iter().any(|(name, _, _)| *name == route.name) {
                wanted.push((route.name, server, n == 0));
            }
        }
    }
    let before = core::mem::take(&mut *RESOLVING.lock());
    for name in before.iter().filter(|name| !wanted.iter().any(|(w, _, _)| w == *name)) {
        let mut payload = name.to_vec();
        payload.extend_from_slice(&Address::v4([0; 4], 32).wire());
        payload.extend_from_slice(&0u32.to_le_bytes());
        let _ = Netd.status(8, &payload);
    }
    for (name, server, first) in wanted {
        let mut payload = name.to_vec();
        payload.extend_from_slice(&Address::v4(server, 32).wire());
        let suffixes: Vec<&str> = if first { alloc::vec!["."] } else { domains.clone() };
        payload.extend_from_slice(&(suffixes.len() as u32).to_le_bytes());
        for domain in &suffixes {
            payload.extend_from_slice(domain.as_bytes());
            payload.push(0);
        }
        match Netd.status(8, &payload) {
            Ok(()) => RESOLVING.lock().push(name),
            Err(e) => {
                let end = name.iter().position(|&b| b == 0).unwrap_or(16);
                crate::println!("unixd: resolver for {}: errno {}", core::str::from_utf8(&name[..end]).unwrap_or("?"), e)
            }
        }
    }
}

fn root(p: &Process) -> bool {
    state(p).credentials.lock().uid[1] == 0
}

const SIOCGIFNAME: u64 = 0x8910;
const SIOCGIFFLAGS: u64 = 0x8913;
const SIOCSIFFLAGS: u64 = 0x8914;
const SIOCGIFMTU: u64 = 0x8921;
const SIOCSIFMTU: u64 = 0x8922;
const SIOCGIFHWADDR: u64 = 0x8927;
const SIOCGIFINDEX: u64 = 0x8933;

/// Whether `request` is an interface ioctl this answers, on any socket.
pub fn interface_request(request: u64) -> bool {
    matches!(
        request,
        SIOCGIFNAME | SIOCGIFFLAGS | SIOCSIFFLAGS | SIOCGIFMTU | SIOCSIFMTU | SIOCGIFHWADDR | SIOCGIFINDEX
    )
}

/// The interface ioctls on a socket, with `struct ifreq` at `arg`: the name, then an int, short or address.
pub fn interface_ioctl(p: &Arc<Process>, request: u64, arg: u64) -> R {
    let mut ifreq: [u8; 40] = read_user(p, arg, 40)?.try_into().map_err(|_| EFAULT)?;
    let links = Netd.links()?;
    let link = if request == SIOCGIFNAME {
        let index = u32::from_le_bytes(ifreq[16..20].try_into().unwrap());
        links.iter().find(|l| l.index == index).ok_or(ENODEV)?
    } else {
        let end = ifreq[..16].iter().position(|&b| b == 0).unwrap_or(16);
        let name = &ifreq[..end];
        links.iter().find(|l| l.name() == name).ok_or(ENODEV)?
    };
    match request {
        SIOCGIFNAME => ifreq[..16].copy_from_slice(&link.name),
        SIOCGIFINDEX => ifreq[16..20].copy_from_slice(&link.index.to_le_bytes()),
        SIOCGIFFLAGS => ifreq[16..18].copy_from_slice(&(link.linux_flags() as u16).to_le_bytes()),
        SIOCGIFMTU => ifreq[16..20].copy_from_slice(&link.mtu.to_le_bytes()),
        SIOCGIFHWADDR => {
            ifreq[16..18].copy_from_slice(&link.kind.to_le_bytes());
            ifreq[18..24].copy_from_slice(&link.mac);
        }
        SIOCSIFFLAGS | SIOCSIFMTU => {
            if !root(p) {
                return Err(EPERM);
            }
            if !link.added() {
                return Err(EOPNOTSUPP);
            }
            let (up, mtu) = if request == SIOCSIFFLAGS {
                (u16::from_le_bytes([ifreq[16], ifreq[17]]) as u32 & IFF_UP != 0, 0)
            } else {
                let mtu = u32::from_le_bytes(ifreq[16..20].try_into().unwrap());
                if !MTU_RANGE.contains(&mtu) {
                    return Err(EINVAL);
                }
                (link.up(), mtu)
            };
            Netd.set_link(&link.name, up, mtu)?;
            super::netlink::link_changed(&Netd, link.index);
            return Ok(0);
        }
        _ => return Err(ENOTTY),
    }
    write_user(p, arg, &ifreq)?;
    Ok(0)
}

/// Whether a file is a socket the interface ioctls work on.
pub fn takes_interface_ioctls(file: &File) -> bool {
    matches!(file.kind, Kind::Net(_) | Kind::Netlink(_))
}
