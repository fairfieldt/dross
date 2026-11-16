//! rtnetlink over netd's links (links.rs): dumps of links, addresses and routes, and root's changes to the links added at
//! run time (TUN devices) as netd/LINKS.md describes. Changes made here are announced to sockets bound to their groups,
//! and so is what netd changes by itself (a DHCP lease, a link going up or down), which `watch` waits for.
use super::links::{
    self, ARPHRD_NONE, Address, Assigned, Backend, EOPNOTSUPP, ENODEV, ESRCH, IFF_UP, Link, MTU_RANGE, Netd, Route,
};
use super::net::address_out;
use super::*;
use crate::compat::linux::fs::{File, Kind};
use alloc::collections::VecDeque;

const AF_NETLINK: u64 = 16;
const AF_INET: u8 = 2;
const AF_INET6: u8 = 10;
const SOL_SOCKET: u64 = 1;
const SOL_NETLINK: u64 = 270;
const NETLINK_ADD_MEMBERSHIP: u64 = 1;
const NETLINK_DROP_MEMBERSHIP: u64 = 2;
const MSG_PEEK: u64 = 2;
const MSG_TRUNC: u64 = 0x20;
const MSG_DONTWAIT: u64 = 0x40;
const SOCK_NONBLOCK: u64 = 0o4000;
const SOCK_CLOEXEC: u64 = 0o2000000;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const RTM_NEWLINK: u16 = 16;
const RTM_DELLINK: u16 = 17;
const RTM_GETLINK: u16 = 18;
const RTM_NEWADDR: u16 = 20;
const RTM_DELADDR: u16 = 21;
const RTM_GETADDR: u16 = 22;
const RTM_NEWROUTE: u16 = 24;
const RTM_DELROUTE: u16 = 25;
const RTM_GETROUTE: u16 = 26;
const NLM_F_REQUEST: u16 = 1;
const NLM_F_MULTI: u16 = 2;
const NLM_F_ACK: u16 = 4;
const NLM_F_DUMP: u16 = 0x300;
const NLM_F_REPLACE: u16 = 0x100;
const NLM_F_EXCL: u16 = 0x200;
const NLM_F_CREATE: u16 = 0x400;
const IFLA_ADDRESS: u16 = 1;
const IFLA_IFNAME: u16 = 3;
const IFLA_MTU: u16 = 4;
const IFLA_OPERSTATE: u16 = 16;
const IFLA_LINKINFO: u16 = 18;
const IFLA_ALT_IFNAME: u16 = 53;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const IFA_LABEL: u16 = 3;
const IFA_F_PERMANENT: u8 = 0x80;
const RTA_DST: u16 = 1;
const RTA_OIF: u16 = 4;
const RTA_GATEWAY: u16 = 5;
const RTA_PRIORITY: u16 = 6;
const RTA_PREFSRC: u16 = 7;
const RTA_TABLE: u16 = 15;
const RT_TABLE_MAIN: u8 = 254;
const RTN_UNICAST: u8 = 1;
const RTPROT_KERNEL: u8 = 2;
const RTPROT_BOOT: u8 = 3;
const RT_SCOPE_UNIVERSE: u8 = 0;
const RT_SCOPE_LINK: u8 = 253;
const RT_SCOPE_HOST: u8 = 254;
/// Groups, as `nl_groups` bits are numbered from 1.
pub const RTNLGRP_LINK: u32 = 1;
const RTNLGRP_IPV4_IFADDR: u32 = 5;
const RTNLGRP_IPV4_ROUTE: u32 = 7;
const RTNLGRP_IPV6_IFADDR: u32 = 9;
const RTNLGRP_IPV6_ROUTE: u32 = 11;
/// How many answers and notices a socket holds unread. Past that a request gets ENOBUFS, and a notice is lost and the
/// next read says ENOBUFS, as Linux does when a listener falls behind.
const QUEUE_LIMIT: usize = 1024;
/// What `SO_RCVBUF` and `SO_SNDBUF` say. Nothing acts on it: answers are made as they're asked for.
const BUFFER_BYTES: u32 = 212992;
const ENOBUFS: Errno = 105;
const ENOPROTOOPT: Errno = 92;
const EPROTONOSUPPORT: Errno = 93;
const ESOCKTNOSUPPORT: Errno = 94;
const EAFNOSUPPORT_: Errno = 97;

#[derive(Default)]
struct Queue {
    messages: VecDeque<Vec<u8>>,
    /// A notice was lost: the next read says ENOBUFS.
    overrun: bool,
}

pub struct Netlink {
    queue: WaitCell<Queue>,
    /// The number Linux would call this socket's port, which answers carry.
    port: u32,
    kind: u32,
    /// The groups it listens to, bit `group - 1`.
    groups: AtomicU32,
    /// `SO_RCVTIMEO` in nanoseconds, zero for none.
    read_timeout: AtomicU64,
}

/// Sockets that listen to a group.
static LISTENERS: Mutex<Vec<Weak<Netlink>>> = Mutex::new(Vec::new());

/// Sends `message` to every socket listening to `group`.
pub fn announce(group: u32, message: &[u8]) {
    let listeners: Vec<Arc<Netlink>> = {
        let mut all = LISTENERS.lock();
        all.retain(|weak| weak.strong_count() != 0);
        all.iter().filter_map(Weak::upgrade).collect()
    };
    for netlink in listeners {
        if netlink.groups.load(Ordering::Relaxed) & (1 << (group - 1)) != 0 {
            netlink.queue.update(|queue| {
                if queue.messages.len() >= QUEUE_LIMIT {
                    queue.overrun = true;
                } else {
                    queue.messages.push_back(message.to_vec());
                }
            });
        }
    }
}

impl Drop for Netlink {
    fn drop(&mut self) {
        // Gone from the listeners already (they hold it weakly): the watcher looks again, and ends if it was the last.
        if self.groups.load(Ordering::Relaxed) & WATCHED != 0 {
            poke_watcher();
        }
    }
}

/// The groups whose notices `watch` makes: links, IPv4 and IPv6 addresses and routes.
const WATCHED: u32 = 1 << (RTNLGRP_LINK - 1)
    | 1 << (RTNLGRP_IPV4_IFADDR - 1)
    | 1 << (RTNLGRP_IPV4_ROUTE - 1)
    | 1 << (RTNLGRP_IPV6_IFADDR - 1)
    | 1 << (RTNLGRP_IPV6_ROUTE - 1);

/// Whether any socket listens to a group `watch` serves.
fn watched() -> bool {
    let listeners: Vec<Arc<Netlink>> = LISTENERS.lock().iter().filter_map(Weak::upgrade).collect();
    listeners.iter().any(|n| n.groups.load(Ordering::Relaxed) & WATCHED != 0)
}

/// Whether the watcher of netd's own changes runs. Held while it decides to stop, so a socket that starts listening
/// then finds it either still running or stopped.
static WATCHER: Mutex<bool> = Mutex::new(false);
/// The watcher's event queue, for a poke. Its own lock, taken where no socket can be dropped: a socket's `Drop` pokes,
/// and may run where `WATCHER` is held (`watched` upgrades sockets under it).
static WATCHER_QUEUE: Mutex<Option<dross_rt::Handle>> = Mutex::new(None);
/// The watcher's event keys: a poke (a listener left), and its ONET 5 channel.
const POKE: u64 = 1;
const REPLY: u64 = 2;

fn poke_watcher() {
    if let Some(queue) = *WATCHER_QUEUE.lock() {
        let _ = dross_rt::sys::event_post(queue, POKE, 0);
    }
}
/// Closes the watcher's event queue once no poke can reach it.
fn close_watcher_queue(queue: dross_rt::Handle) {
    *WATCHER_QUEUE.lock() = None;
    let _ = dross_rt::sys::close(queue);
}

/// What netd has that a listener hears about from `watch`: the external links (lo, eth0, eth1; links added at run time
/// are announced as they are changed here), their addresses, and the system routes dumps show.
#[derive(Default)]
struct Seen {
    links: Vec<Link>,
    addresses: Vec<Assigned>,
    routes: Vec<Route>,
}
fn seen() -> Option<Seen> {
    let links: Vec<Link> = Netd.links().ok()?.into_iter().filter(|l| l.index <= 3).collect();
    let addresses = Netd.addresses().ok()?.into_iter().filter(|a| a.index <= 3).collect();
    Some(Seen { links, addresses, routes: Netd.system_routes() })
}
/// Notices for what is different in `after`, as Linux sends them when its own state changes.
fn announce_changes(before: &Seen, after: &Seen) {
    for link in &after.links {
        if before.links.iter().find(|l| l.index == link.index) != Some(link) {
            announce(RTNLGRP_LINK, &message(RTM_NEWLINK, 0, 0, 0, &link_body(link)));
        }
    }
    for link in before.links.iter().filter(|l| !after.links.iter().any(|a| a.index == l.index)) {
        link_removed(link);
    }
    let group = |family: u8| if family == 4 { RTNLGRP_IPV4_IFADDR } else { RTNLGRP_IPV6_IFADDR };
    for gone in before.addresses.iter().filter(|a| !after.addresses.contains(a)) {
        announce(group(gone.address.family), &message(RTM_DELADDR, 0, 0, 0, &address_body(gone, &before.links)));
    }
    for new in after.addresses.iter().filter(|a| !before.addresses.contains(a)) {
        announce(group(new.address.family), &message(RTM_NEWADDR, 0, 0, 0, &address_body(new, &after.links)));
    }
    let group = |family: u8| if family == 4 { RTNLGRP_IPV4_ROUTE } else { RTNLGRP_IPV6_ROUTE };
    for gone in before.routes.iter().filter(|r| !after.routes.contains(r)) {
        announce(group(gone.destination.family), &message(RTM_DELROUTE, 0, 0, 0, &route_body(gone)));
    }
    for new in after.routes.iter().filter(|r| !before.routes.contains(r)) {
        announce(group(new.destination.family), &message(RTM_NEWROUTE, 0, 0, 0, &route_body(new)));
    }
}

/// Starts the watcher of netd's own changes if it isn't running. While any socket listens to a group it serves, it
/// keeps one ONET 5 opcode 10 out on its own channel (the shared configuration channel takes one request at a time,
/// and this one may wait for hours), and when netd answers it announces what changed. Nothing runs on a timer: a
/// laptop sleeps through it. What netd has now is noted before the caller goes on, so a change after a program
/// subscribes and before the watcher asks is announced too.
fn watch() {
    {
        let mut running = WATCHER.lock();
        if *running {
            return;
        }
        *running = true;
    }
    let Some(before) = seen() else {
        *WATCHER.lock() = false;
        return;
    };
    match dross_rt::thread::spawn(u64::MAX, move || watcher(before)) {
        Ok(thread) => {
            let _ = dross_rt::sys::close(thread);
        }
        Err(_) => *WATCHER.lock() = false,
    }
}
fn watcher(mut before: Seen) {
    use dross_abi::event::{Event, PEER_CLOSED, READABLE};
    use dross_rt::sys;
    let started = (|| {
        let queue = sys::event_queue_create(4).ok()?;
        let Some(endpoint) = super::net::open(5, &[]).ok() else {
            let _ = sys::close(queue);
            return None;
        };
        let Some(subscription) = endpoint.handle().ok().and_then(|h| sys::object_subscribe(queue, h, READABLE | PEER_CLOSED, REPLY).ok()) else {
            let _ = sys::close(queue);
            return None;
        };
        Some((queue, endpoint, subscription))
    })();
    let Some((queue, endpoint, subscription)) = started else {
        *WATCHER.lock() = false;
        return;
    };
    *WATCHER_QUEUE.lock() = Some(queue);
    let mut seen_id = 0u64;
    let mut events = [Event::default(); 4];
    let mut rearm: Vec<u64> = Vec::new();
    let mut bytes = [0u8; 64];
    'requests: loop {
        let mut request = 10u32.to_le_bytes().to_vec();
        request.extend_from_slice(&seen_id.to_le_bytes());
        if endpoint.write(crate::ipc::Message::new(request, Vec::new())).is_err() {
            break;
        }
        // The answer, or a poke to look at the listeners again.
        let answer = loop {
            match endpoint.handle().map(|h| sys::channel_read(h, &mut bytes, &mut [], 0)) {
                Ok(Ok((n, _))) if n >= 8 => break i64::from_le_bytes(bytes[..8].try_into().unwrap()),
                Ok(Ok(_)) => break 'requests,
                Ok(Err(dross_abi::Error::ShouldWait | dross_abi::Error::TimedOut)) => {}
                _ => break 'requests,
            }
            {
                // Under the watcher's lock, so a listener that comes now finds it either running or stopped.
                let mut running = WATCHER.lock();
                if !watched() {
                    *running = false;
                    drop(running);
                    close_watcher_queue(queue);
                    // Closing the channel, as this returns, ends netd's wait.
                    return;
                }
            }
            match sys::event_wait(queue, &rearm, &mut events, dross_rt::FOREVER) {
                Ok(count) => {
                    rearm.clear();
                    if events[..count].iter().any(|e| e.subscription == subscription) {
                        rearm.push(subscription);
                    }
                }
                Err(_) => break 'requests,
            }
        };
        if answer <= 0 {
            break;
        }
        seen_id = answer as u64;
        if let Some(after) = seen() {
            announce_changes(&before, &after);
            before = after;
        }
    }
    *WATCHER.lock() = false;
    close_watcher_queue(queue);
}

/// Announces a link's present state, by its index.
pub fn link_changed(backend: &dyn Backend, index: u32) {
    if let Some(link) = backend.links().ok().and_then(|links| links.into_iter().find(|l| l.index == index)) {
        announce(RTNLGRP_LINK, &message(RTM_NEWLINK, 0, 0, 0, &link_body(&link)));
    }
}
/// Announces a link that has gone.
pub fn link_removed(link: &Link) {
    announce(RTNLGRP_LINK, &message(RTM_DELLINK, 0, 0, 0, &link_body(link)));
}

impl Netlink {
    fn listen(self: &Arc<Self>, groups: u32) {
        let before = self.groups.swap(groups, Ordering::Relaxed);
        if before == 0 && groups != 0 {
            LISTENERS.lock().push(Arc::downgrade(self));
        }
        if groups & WATCHED != 0 {
            watch();
        } else if before & WATCHED != 0 {
            poke_watcher();
        }
    }
    pub fn poll(&self, me: &Arc<dyn sched::Waiter>, events: u16) -> u16 {
        const POLLIN: u16 = super::super::fs::POLLIN;
        const POLLOUT: u16 = super::super::fs::POLLOUT;
        self.queue.poll(me, |queue| {
            (if queue.messages.is_empty() && !queue.overrun { 0 } else { POLLIN } | POLLOUT) & events
        })
    }
    pub fn unpoll(&self, me: &Arc<dyn sched::Waiter>) {
        self.queue.unregister(me);
    }
    /// Answers every request in `bytes`, whole answers or none, then announces what changed.
    pub fn write(&self, bytes: &[u8]) -> Result<usize, Errno> {
        let root = state(&sched::current_process()).credentials.lock().uid[1] == 0;
        let mut answers = Vec::new();
        let mut notices = Vec::new();
        let mut rest = bytes;
        while rest.len() >= 16 {
            let length = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            if !(16..=rest.len()).contains(&length) {
                return Err(EINVAL);
            }
            answer(&Netd, &links::ROUTES, self.port, root, &rest[..length], &mut answers, &mut notices);
            rest = &rest[length.next_multiple_of(4).min(rest.len())..];
        }
        self.queue.update(|queue| {
            if queue.messages.len() + answers.len() > QUEUE_LIMIT {
                return Err(ENOBUFS);
            }
            queue.messages.extend(answers);
            Ok(())
        })?;
        for (group, notice) in notices {
            announce(group, &notice);
        }
        Ok(bytes.len())
    }
    pub fn read(&self, nonblocking: bool, peek: bool) -> Result<Vec<u8>, Errno> {
        let next = |queue: &mut Queue| {
            if queue.overrun {
                queue.overrun = peek;
                return Some(Err(ENOBUFS));
            }
            if peek { queue.messages.front().cloned() } else { queue.messages.pop_front() }.map(Ok)
        };
        if nonblocking {
            return self.queue.with(next).ok_or(EAGAIN)?;
        }
        let timeout = self.read_timeout.load(Ordering::Relaxed);
        let deadline = if timeout == 0 { u64::MAX } else { time::now_ns().saturating_add(timeout) };
        match self.queue.wait(deadline, next) {
            Ok(result) => result,
            Err(WaitError::TimedOut) => Err(EAGAIN),
            Err(_) => Err(EINTR),
        }
    }
    /// `struct sockaddr_nl` with `port`.
    fn name(port: u32, groups: u32) -> [u8; 12] {
        let mut name = [0; 12];
        name[..2].copy_from_slice(&(AF_NETLINK as u16).to_le_bytes());
        name[4..8].copy_from_slice(&port.to_le_bytes());
        name[8..12].copy_from_slice(&groups.to_le_bytes());
        name
    }
}

fn message(kind: u16, flags: u16, seq: u32, port: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + body.len());
    out.extend_from_slice(&((16 + body.len()) as u32).to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&port.to_le_bytes());
    out.extend_from_slice(body);
    out
}
fn attribute(out: &mut Vec<u8>, kind: u16, value: &[u8]) {
    out.extend_from_slice(&((4 + value.len()) as u16).to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(value);
    out.resize(out.len().next_multiple_of(4), 0);
}
/// The attributes after a request's fixed header, each type (without the nested and byte-order bits) and value.
fn attributes(mut b: &[u8]) -> Vec<(u16, &[u8])> {
    let mut out = Vec::new();
    while b.len() >= 4 {
        let length = u16::from_le_bytes([b[0], b[1]]) as usize;
        if length < 4 || length > b.len() {
            break;
        }
        out.push((u16::from_le_bytes([b[2], b[3]]) & 0x3fff, &b[4..length]));
        b = &b[length.next_multiple_of(4).min(b.len())..];
    }
    out
}
fn find<'a>(attrs: &[(u16, &'a [u8])], kind: u16) -> Option<&'a [u8]> {
    attrs.iter().find(|(k, _)| *k == kind).map(|(_, v)| *v)
}
fn u32_attr(attrs: &[(u16, &[u8])], kind: u16) -> Option<u32> {
    find(attrs, kind).and_then(|v| Some(u32::from_le_bytes(v.get(..4)?.try_into().ok()?)))
}
fn string(value: &[u8]) -> &[u8] {
    &value[..value.iter().position(|&b| b == 0).unwrap_or(value.len())]
}
fn family_of(af: u8) -> Option<u8> {
    match af {
        AF_INET => Some(4),
        AF_INET6 => Some(6),
        _ => None,
    }
}
fn af(family: u8) -> u8 {
    if family == 4 { AF_INET } else { AF_INET6 }
}

fn link_body(link: &Link) -> Vec<u8> {
    // struct ifinfomsg
    let mut body = alloc::vec![0u8, 0];
    body.extend_from_slice(&link.kind.to_le_bytes());
    body.extend_from_slice(&link.index.to_le_bytes());
    body.extend_from_slice(&link.linux_flags().to_le_bytes());
    body.extend_from_slice(&u32::MAX.to_le_bytes());
    let mut name = link.name().to_vec();
    name.push(0);
    attribute(&mut body, IFLA_IFNAME, &name);
    attribute(&mut body, IFLA_MTU, &link.mtu.to_le_bytes());
    if link.kind != ARPHRD_NONE {
        attribute(&mut body, IFLA_ADDRESS, &link.mac);
    }
    // IF_OPER_UP or IF_OPER_DOWN
    attribute(&mut body, IFLA_OPERSTATE, &[if link.flags & links::IFF_RUNNING != 0 { 6 } else { 2 }]);
    body
}
fn address_body(assigned: &Assigned, links: &[Link]) -> Vec<u8> {
    let a = &assigned.address;
    let loopback = (a.family == 4 && a.bytes[0] == 127) || (a.family == 6 && a.bytes == Ipv6Loopback::BYTES);
    let scope = if loopback {
        RT_SCOPE_HOST
    } else if a.family == 6 && a.bytes[0] == 0xfe && a.bytes[1] & 0xc0 == 0x80 {
        RT_SCOPE_LINK
    } else {
        RT_SCOPE_UNIVERSE
    };
    // struct ifaddrmsg
    let mut body = alloc::vec![af(a.family), a.prefix, IFA_F_PERMANENT, scope];
    body.extend_from_slice(&assigned.index.to_le_bytes());
    attribute(&mut body, IFA_ADDRESS, a.octets());
    if a.family == 4 {
        attribute(&mut body, IFA_LOCAL, a.octets());
        if let Some(link) = links.iter().find(|l| l.index == assigned.index) {
            let mut name = link.name().to_vec();
            name.push(0);
            attribute(&mut body, IFA_LABEL, &name);
        }
    }
    body
}
struct Ipv6Loopback;
impl Ipv6Loopback {
    const BYTES: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
}
fn route_body(route: &Route) -> Vec<u8> {
    let d = &route.destination;
    let (protocol, scope) = if route.source.is_some() { (RTPROT_KERNEL, RT_SCOPE_LINK) } else { (RTPROT_BOOT, RT_SCOPE_UNIVERSE) };
    // struct rtmsg
    let mut body = alloc::vec![af(d.family), d.prefix, 0, 0, RT_TABLE_MAIN, protocol, scope, RTN_UNICAST, 0, 0, 0, 0];
    attribute(&mut body, RTA_TABLE, &u32::from(RT_TABLE_MAIN).to_le_bytes());
    if d.prefix > 0 {
        attribute(&mut body, RTA_DST, d.octets());
    }
    if route.metric != 0 {
        attribute(&mut body, RTA_PRIORITY, &route.metric.to_le_bytes());
    }
    if let Some(source) = route.source {
        attribute(&mut body, RTA_PREFSRC, &source);
    }
    if let Some(gateway) = route.gateway {
        attribute(&mut body, RTA_GATEWAY, &gateway);
    }
    attribute(&mut body, RTA_OIF, &route.index.to_le_bytes());
    body
}

/// What a request that went well needs after it: the end of a dump, or an acknowledgement if asked for.
enum Done {
    Dump,
    Ack,
}

/// Answers one request, adding its replies to `answers` and the group notices its changes make to `notices`.
pub fn answer(
    backend: &dyn Backend,
    routes: &Mutex<Vec<Route>>,
    port: u32,
    root: bool,
    request: &[u8],
    answers: &mut Vec<Vec<u8>>,
    notices: &mut Vec<(u32, Vec<u8>)>,
) {
    let kind = u16::from_le_bytes([request[4], request[5]]);
    let flags = u16::from_le_bytes([request[6], request[7]]);
    let seq = u32::from_le_bytes(request[8..12].try_into().unwrap());
    if flags & NLM_F_REQUEST == 0 || kind < RTM_NEWLINK {
        return;
    }
    let body = &request[16..];
    let start = answers.len();
    let request_ = Request { backend, routes, port, root, seq, flags, body, answers, notices };
    match request_.handle(kind) {
        Ok(Done::Dump) => answers.push(message(NLMSG_DONE, NLM_F_MULTI, seq, port, &[0; 4])),
        Ok(Done::Ack) if flags & NLM_F_ACK != 0 => answers.push(error(0, request, port)),
        Ok(Done::Ack) => {}
        Err(e) => {
            // A failed dump says only that.
            answers.truncate(start);
            answers.push(error(e, request, port));
        }
    }
}
/// NLMSG_ERROR with `-errno` (zero to acknowledge) and the request's header.
fn error(errno: Errno, request: &[u8], port: u32) -> Vec<u8> {
    let mut body = (-(errno as i32)).to_le_bytes().to_vec();
    body.extend_from_slice(&request[..16]);
    message(NLMSG_ERROR, 0, u32::from_le_bytes(request[8..12].try_into().unwrap()), port, &body)
}

struct Request<'a> {
    backend: &'a dyn Backend,
    routes: &'a Mutex<Vec<Route>>,
    port: u32,
    root: bool,
    seq: u32,
    flags: u16,
    body: &'a [u8],
    answers: &'a mut Vec<Vec<u8>>,
    notices: &'a mut Vec<(u32, Vec<u8>)>,
}
impl Request<'_> {
    fn handle(self, kind: u16) -> Result<Done, Errno> {
        let dump = self.flags & NLM_F_DUMP == NLM_F_DUMP;
        match kind {
            RTM_GETLINK => self.get_link(dump),
            RTM_GETADDR if dump => self.dump_addresses(),
            RTM_GETROUTE if dump => self.dump_routes(),
            RTM_NEWLINK => self.set_link(),
            RTM_NEWADDR | RTM_DELADDR => self.change_address(kind == RTM_NEWADDR),
            RTM_NEWROUTE | RTM_DELROUTE => self.change_route(kind == RTM_NEWROUTE),
            _ => Err(EOPNOTSUPP),
        }
    }
    fn reply(&mut self, kind: u16, flags: u16, body: &[u8]) {
        self.answers.push(message(kind, flags, self.seq, self.port, body));
    }
    fn notice(&mut self, group: u32, kind: u16, body: &[u8]) {
        self.notices.push((group, message(kind, 0, self.seq, self.port, body)));
    }
    /// The family a dump asks for, which both rtgenmsg and the fuller headers keep first; None for all.
    fn family(&self) -> Option<u8> {
        family_of(self.body.first().copied().unwrap_or(0))
    }
    fn get_link(mut self, dump: bool) -> Result<Done, Errno> {
        let links = self.backend.links()?;
        if dump {
            for link in &links {
                self.reply(RTM_NEWLINK, NLM_F_MULTI, &link_body(link));
            }
            return Ok(Done::Dump);
        }
        let link = self.named_link(&links)?.ok_or(ENODEV)?;
        self.reply(RTM_NEWLINK, 0, &link_body(link));
        Ok(Done::Ack)
    }
    /// The link an ifinfomsg names by index or IFLA_IFNAME, if any.
    fn named_link<'l>(&self, links: &'l [Link]) -> Result<Option<&'l Link>, Errno> {
        let index = i32::from_le_bytes(self.body.get(4..8).ok_or(EINVAL)?.try_into().unwrap());
        let attrs = attributes(self.body.get(16..).unwrap_or(&[]));
        let name = find(&attrs, IFLA_IFNAME).or_else(|| find(&attrs, IFLA_ALT_IFNAME)).map(string);
        let link = if index > 0 {
            let link = links.iter().find(|l| l.index == index as u32).ok_or(ENODEV)?;
            if name.is_some_and(|name| name != link.name()) {
                // A rename.
                return Err(EOPNOTSUPP);
            }
            Some(link)
        } else if let Some(name) = name {
            links.iter().find(|l| l.name() == name)
        } else {
            None
        };
        Ok(link)
    }
    fn dump_addresses(mut self) -> Result<Done, Errno> {
        let family = self.family();
        // A strict dump's ifaddrmsg may name one link.
        let index = self.body.get(4..8).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
        let links = self.backend.links()?;
        for assigned in self.backend.addresses()? {
            if family.is_some_and(|f| f != assigned.address.family) || (index != 0 && index != assigned.index) {
                continue;
            }
            self.reply(RTM_NEWADDR, NLM_F_MULTI, &address_body(&assigned, &links));
        }
        Ok(Done::Dump)
    }
    fn dump_routes(mut self) -> Result<Done, Errno> {
        let family = self.family();
        let mut all = self.backend.system_routes();
        all.extend(self.routes.lock().iter().cloned());
        for route in all.iter().filter(|r| family.is_none_or(|f| f == r.destination.family)) {
            self.reply(RTM_NEWROUTE, NLM_F_MULTI, &route_body(route));
        }
        Ok(Done::Dump)
    }
    fn set_link(mut self) -> Result<Done, Errno> {
        if !self.root {
            return Err(EPERM);
        }
        if self.body.len() < 16 {
            return Err(EINVAL);
        }
        let flags = u32::from_le_bytes(self.body[8..12].try_into().unwrap());
        let change = u32::from_le_bytes(self.body[12..16].try_into().unwrap());
        let attrs = attributes(&self.body[16..]);
        let links = self.backend.links()?;
        let Some(link) = self.named_link(&links)? else {
            // Making a link (`ip link add`) isn't something netd does.
            return Err(if self.flags & NLM_F_CREATE != 0 || find(&attrs, IFLA_LINKINFO).is_some() { EOPNOTSUPP } else { ENODEV });
        };
        if self.flags & NLM_F_CREATE != 0 && self.flags & NLM_F_EXCL != 0 {
            return Err(EEXIST);
        }
        // As dev_change_flags: only the changed bits, or all of them if no mask is given and some flag is.
        let up = if change & IFF_UP != 0 || (change == 0 && flags != 0) { flags & IFF_UP != 0 } else { link.up() };
        let mtu = match u32_attr(&attrs, IFLA_MTU) {
            Some(mtu) if !MTU_RANGE.contains(&mtu) => return Err(EINVAL),
            Some(mtu) if mtu != link.mtu => mtu,
            _ => 0,
        };
        if up == link.up() && mtu == 0 {
            return Ok(Done::Ack);
        }
        if !link.added() {
            return Err(EOPNOTSUPP);
        }
        self.backend.set_link(&link.name, up, mtu)?;
        let index = link.index;
        let now = self.backend.links().ok().and_then(|links| links.into_iter().find(|l| l.index == index));
        let now = now.unwrap_or_else(|| {
            let mut link = link.clone();
            link.flags = if up { link.flags | IFF_UP } else { link.flags & !(IFF_UP | links::IFF_RUNNING) };
            if mtu != 0 {
                link.mtu = mtu;
            }
            link
        });
        self.notice(RTNLGRP_LINK, RTM_NEWLINK, &link_body(&now));
        Ok(Done::Ack)
    }
    fn change_address(mut self, add: bool) -> Result<Done, Errno> {
        if !self.root {
            return Err(EPERM);
        }
        if self.body.len() < 8 {
            return Err(EINVAL);
        }
        let family = family_of(self.body[0]).ok_or(EAFNOSUPPORT_)?;
        let prefix = self.body[1];
        let index = u32::from_le_bytes(self.body[4..8].try_into().unwrap());
        let attrs = attributes(&self.body[8..]);
        let bytes = find(&attrs, IFA_LOCAL).or_else(|| find(&attrs, IFA_ADDRESS)).ok_or(EINVAL)?;
        let length = if family == 4 { 4 } else { 16 };
        if bytes.len() != length || prefix as usize > length * 8 {
            return Err(EINVAL);
        }
        let mut address = Address { family, prefix, bytes: [0; 16] };
        address.bytes[..length].copy_from_slice(bytes);
        let links = self.backend.links()?;
        let link = links.iter().find(|l| l.index == index).ok_or(ENODEV)?;
        if !link.added() {
            return Err(EOPNOTSUPP);
        }
        if add {
            match self.backend.add_address(&link.name, &address) {
                // AddrReplace: what's there is what was asked for.
                Err(EEXIST) if self.flags & NLM_F_REPLACE != 0 => return Ok(Done::Ack),
                result => result?,
            }
        } else {
            self.backend.delete_address(&link.name, &address)?;
        }
        let group = if family == 4 { RTNLGRP_IPV4_IFADDR } else { RTNLGRP_IPV6_IFADDR };
        let body = address_body(&Assigned { index, address }, &links);
        self.notice(group, if add { RTM_NEWADDR } else { RTM_DELADDR }, &body);
        Ok(Done::Ack)
    }
    fn change_route(mut self, add: bool) -> Result<Done, Errno> {
        if !self.root {
            return Err(EPERM);
        }
        if self.body.len() < 12 {
            return Err(EINVAL);
        }
        let family = family_of(self.body[0]).ok_or(EAFNOSUPPORT_)?;
        let (prefix, source_prefix, table, kind) = (self.body[1], self.body[2], self.body[4], self.body[7]);
        let attrs = attributes(&self.body[12..]);
        // Main table only: netd has one.
        let table = u32_attr(&attrs, RTA_TABLE).unwrap_or(u32::from(table));
        if table != 0 && table != u32::from(RT_TABLE_MAIN) {
            return Err(EOPNOTSUPP);
        }
        let length = if family == 4 { 4 } else { 16 };
        let mut destination = Address { family, prefix, bytes: [0; 16] };
        if let Some(bytes) = find(&attrs, RTA_DST) {
            if bytes.len() != length {
                return Err(EINVAL);
            }
            destination.bytes[..length].copy_from_slice(bytes);
        }
        if prefix as usize > length * 8 {
            return Err(EINVAL);
        }
        // Not the default route (tailscaled's exit nodes want policy routing, which netd doesn't have), no source
        // routing, no gateways: a route here only says which added link a prefix goes out of.
        if prefix == 0 || source_prefix != 0 || (add && find(&attrs, RTA_GATEWAY).is_some()) {
            return Err(EOPNOTSUPP);
        }
        let oif = u32_attr(&attrs, RTA_OIF);
        let metric = u32_attr(&attrs, RTA_PRIORITY).unwrap_or(0);
        let same = |r: &Route| r.destination == destination;
        if !add {
            let found = self
                .routes
                .lock()
                .iter()
                .find(|r| same(r) && oif.is_none_or(|oif| oif == r.index))
                .cloned()
                .ok_or(ESRCH)?;
            match self.backend.delete_route(&found.name, &destination) {
                Ok(()) | Err(ESRCH) => {}
                Err(e) => return Err(e),
            }
            self.routes.lock().retain(|r| !same(r));
            let group = if family == 4 { RTNLGRP_IPV4_ROUTE } else { RTNLGRP_IPV6_ROUTE };
            self.notice(group, RTM_DELROUTE, &route_body(&found));
            return Ok(Done::Ack);
        }
        if kind != RTN_UNICAST {
            return Err(EOPNOTSUPP);
        }
        if !destination.masked() {
            return Err(EINVAL);
        }
        let links = self.backend.links()?;
        let link = links.iter().find(|l| Some(l.index) == oif).ok_or(ENODEV)?;
        if !link.added() {
            return Err(EOPNOTSUPP);
        }
        let existing = self.routes.lock().iter().find(|r| same(r)).cloned();
        if let Some(existing) = existing {
            if self.flags & NLM_F_REPLACE == 0 || self.flags & NLM_F_EXCL != 0 {
                return Err(EEXIST);
            }
            if existing.index == link.index && existing.metric == metric {
                return Ok(Done::Ack);
            }
            match self.backend.delete_route(&existing.name, &destination) {
                Ok(()) | Err(ESRCH) => {}
                Err(e) => return Err(e),
            }
            self.routes.lock().retain(|r| !same(r));
        } else if self.flags & NLM_F_CREATE == 0 {
            return Err(ENOENT);
        }
        self.backend.add_route(&link.name, &destination, metric)?;
        let route = Route {
            index: link.index,
            name: link.name,
            destination,
            metric,
            gateway: None,
            source: None,
            added: true,
        };
        self.routes.lock().push(route.clone());
        let group = if family == 4 { RTNLGRP_IPV4_ROUTE } else { RTNLGRP_IPV6_ROUTE };
        self.notice(group, RTM_NEWROUTE, &route_body(&route));
        Ok(Done::Ack)
    }
}

pub fn dispatch(p: &Arc<Process>, n: u64, a: [u64; 6]) -> Option<R> {
    if n == 41 && a[0] == AF_NETLINK {
        return Some(socket(p, a));
    }
    if !matches!(n, 42 | 44..=47 | 49 | 51 | 52 | 54 | 55) {
        return None;
    }
    let file = linux(p).files.get(a[0] as i32).ok()?;
    let Kind::Netlink(netlink) = &file.kind else {
        return None;
    };
    Some(call(p, netlink, file.nonblocking(), n, a))
}
fn socket(p: &Arc<Process>, a: [u64; 6]) -> R {
    let kind = (a[1] & 0xf) as u32;
    if kind != 2 && kind != 3 {
        return Err(ESOCKTNOSUPPORT);
    }
    // NETLINK_ROUTE only.
    if a[2] != 0 {
        return Err(EPROTONOSUPPORT);
    }
    let netlink = Arc::new(Netlink {
        queue: WaitCell::new(Queue::default()),
        port: p.pid() as u32,
        kind,
        groups: AtomicU32::new(0),
        read_timeout: AtomicU64::new(0),
    });
    linux(p).files.insert(File::new(Kind::Netlink(netlink), (a[1] & SOCK_NONBLOCK) as u32), a[1] & SOCK_CLOEXEC != 0)
}
fn call(p: &Arc<Process>, netlink: &Arc<Netlink>, nonblocking: bool, n: u64, a: [u64; 6]) -> R {
    match n {
        49 => {
            let name = read_user(p, a[1], a[2].min(12))?;
            if name.len() < 12 || u16::from_le_bytes([name[0], name[1]]) != AF_NETLINK as u16 {
                return Err(EINVAL);
            }
            let port = u32::from_le_bytes(name[4..8].try_into().unwrap());
            if port != 0 && port != netlink.port {
                return Err(EADDRINUSE);
            }
            netlink.listen(u32::from_le_bytes(name[8..12].try_into().unwrap()));
            Ok(0)
        }
        // Only the kernel can be connected to here, which is where everything goes already.
        42 => Ok(0),
        51 => address_out(p, a[1], a[2], &Netlink::name(netlink.port, netlink.groups.load(Ordering::Relaxed))),
        52 => address_out(p, a[1], a[2], &Netlink::name(0, 0)),
        54 => match (a[1], a[2]) {
            (SOL_SOCKET, 20 | 66) => {
                netlink.read_timeout.store(super::super::sock::read_timeval(p, a[3], a[4])?, Ordering::Relaxed);
                Ok(0)
            }
            (SOL_NETLINK, NETLINK_ADD_MEMBERSHIP | NETLINK_DROP_MEMBERSHIP) => {
                if a[4] < 4 {
                    return Err(EINVAL);
                }
                let group = read_u32(p, a[3])?;
                // Groups past 32 exist on Linux; none of them is one this sends.
                if group == 0 || group > 32 {
                    return if group == 0 { Err(EINVAL) } else { Ok(0) };
                }
                let groups = netlink.groups.load(Ordering::Relaxed);
                let bit = 1 << (group - 1);
                netlink.listen(if a[2] == NETLINK_ADD_MEMBERSHIP { groups | bit } else { groups & !bit });
                Ok(0)
            }
            (SOL_SOCKET, 7 | 8 | 21 | 32 | 33 | 67) | (SOL_NETLINK, 3..=5 | 8 | 10..=12) => Ok(0),
            _ => Err(ENOPROTOOPT),
        },
        55 => {
            if a[1] == SOL_SOCKET && matches!(a[2], 20 | 66) {
                return super::super::sock::write_timeval(p, a[3], a[4], netlink.read_timeout.load(Ordering::Relaxed));
            }
            let value = match (a[1], a[2]) {
                (SOL_SOCKET, 3) => netlink.kind,
                (SOL_SOCKET, 4) => 0,
                (SOL_SOCKET, 7 | 8) => BUFFER_BYTES,
                (SOL_SOCKET, 38) => 0,
                (SOL_SOCKET, 39) => AF_NETLINK as u32,
                _ => return Err(ENOPROTOOPT),
            };
            if read_u32(p, a[4])? < 4 {
                return Err(EINVAL);
            }
            write_u32(p, a[3], value)?;
            write_u32(p, a[4], 4)?;
            Ok(0)
        }
        44 => {
            let request = read_user(p, a[1], a[2].min(64 * 1024))?;
            netlink.write(&request).map(|sent| sent as u64)
        }
        46 => {
            let bytes = read_user(p, a[1], super::super::abi::MSGHDR_BYTES as u64)?;
            let header = super::super::abi::MessageHeader::decode(&bytes).ok_or(EINVAL)?;
            let request = gather_at_most(p, &read_iov(p, header.iov, header.iov_len)?, 64 * 1024)?;
            netlink.write(&request).map(|sent| sent as u64)
        }
        45 => {
            let message = netlink.read(nonblocking || a[3] & MSG_DONTWAIT != 0, a[3] & MSG_PEEK != 0)?;
            let taken = message.len().min(a[2] as usize);
            write_user(p, a[1], &message[..taken])?;
            address_out(p, a[4], a[5], &Netlink::name(0, 0))?;
            Ok(if a[3] & MSG_TRUNC != 0 { message.len() } else { taken } as u64)
        }
        47 => {
            let bytes = read_user(p, a[1], super::super::abi::MSGHDR_BYTES as u64)?;
            let header = super::super::abi::MessageHeader::decode(&bytes).ok_or(EINVAL)?;
            let iov = read_iov(p, header.iov, header.iov_len)?;
            let capacity = iov.iter().try_fold(0u64, |sum, &(_, len)| sum.checked_add(len)).ok_or(EINVAL)?;
            let message = netlink.read(nonblocking || a[2] & MSG_DONTWAIT != 0, a[2] & MSG_PEEK != 0)?;
            address_out(p, header.name, a[1] + 8, &Netlink::name(0, 0))?;
            write_user(p, a[1] + 40, &0u64.to_le_bytes())?;
            let truncated = message.len() as u64 > capacity;
            write_user(p, a[1] + 48, &(if truncated { MSG_TRUNC as u32 } else { 0 }).to_le_bytes())?;
            let taken = scatter(p, &iov, &message)?;
            Ok(if a[2] & MSG_TRUNC != 0 { message.len() } else { taken } as u64)
        }
        _ => Err(ENOSYS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use links::{ARPHRD_ETHER, ARPHRD_LOOPBACK, IFF_LOOPBACK, IFF_RUNNING, padded};

    /// netd as LINKS.md describes it, in memory: loopback, eth0, and one ONET 4 link, tailscale0.
    struct Fake {
        links: Mutex<Vec<Link>>,
        addresses: Mutex<Vec<Assigned>>,
        routes: Mutex<Vec<(Vec<u8>, Address, u32)>>,
    }
    impl Fake {
        fn new() -> Self {
            let link = |index, flags, mtu, kind, name: &[u8]| Link { index, flags, mtu, kind, mac: [0; 6], name: padded(name) };
            Self {
                links: Mutex::new(alloc::vec![
                    link(1, IFF_UP | IFF_RUNNING | IFF_LOOPBACK, 65536, ARPHRD_LOOPBACK, b"lo"),
                    link(2, IFF_UP | IFF_RUNNING, 1500, ARPHRD_ETHER, b"eth0"),
                    link(4, 0, 1280, ARPHRD_NONE, b"tailscale0"),
                ]),
                addresses: Mutex::new(alloc::vec![Assigned { index: 1, address: Address::v4([127, 0, 0, 1], 8) }]),
                routes: Mutex::new(Vec::new()),
            }
        }
        fn link(&self, name: &[u8; 16]) -> Result<u32, Errno> {
            self.links.lock().iter().find(|l| l.name == *name).map(|l| l.index).ok_or(ENODEV)
        }
    }
    impl Backend for Fake {
        fn links(&self) -> Result<Vec<Link>, Errno> {
            Ok(self.links.lock().clone())
        }
        fn addresses(&self) -> Result<Vec<Assigned>, Errno> {
            Ok(self.addresses.lock().clone())
        }
        fn system_routes(&self) -> Vec<Route> {
            alloc::vec![Route {
                index: 2,
                name: padded(b"eth0"),
                destination: Address::v4([0; 4], 0),
                metric: 0,
                gateway: Some([10, 0, 2, 2]),
                source: None,
                added: false,
            }]
        }
        fn add_address(&self, name: &[u8; 16], address: &Address) -> Result<(), Errno> {
            let index = self.link(name)?;
            let mut all = self.addresses.lock();
            if all.iter().any(|a| a.index == index && a.address == *address) {
                return Err(EEXIST);
            }
            all.push(Assigned { index, address: *address });
            Ok(())
        }
        fn delete_address(&self, name: &[u8; 16], address: &Address) -> Result<(), Errno> {
            let index = self.link(name)?;
            let mut all = self.addresses.lock();
            let before = all.len();
            all.retain(|a| !(a.index == index && a.address == *address));
            if all.len() == before { Err(links::EADDRNOTAVAIL) } else { Ok(()) }
        }
        fn add_route(&self, name: &[u8; 16], destination: &Address, metric: u32) -> Result<(), Errno> {
            self.routes.lock().push((name.to_vec(), *destination, metric));
            Ok(())
        }
        fn delete_route(&self, name: &[u8; 16], destination: &Address) -> Result<(), Errno> {
            let mut all = self.routes.lock();
            let before = all.len();
            all.retain(|(n, d, _)| !(n == name && d == destination));
            if all.len() == before { Err(ESRCH) } else { Ok(()) }
        }
        fn set_link(&self, name: &[u8; 16], up: bool, mtu: u32) -> Result<(), Errno> {
            let mut all = self.links.lock();
            let link = all.iter_mut().find(|l| l.name == *name).ok_or(ENODEV)?;
            if !link.added() || (mtu != 0 && mtu != link.mtu) {
                return Err(EINVAL);
            }
            link.flags = if up { IFF_UP | IFF_RUNNING } else { 0 };
            Ok(())
        }
    }

    struct Session {
        fake: Fake,
        routes: Mutex<Vec<Route>>,
        root: bool,
    }
    struct Outcome {
        answers: Vec<Vec<u8>>,
        notices: Vec<(u32, Vec<u8>)>,
    }
    impl Outcome {
        fn kinds(&self) -> Vec<u16> {
            self.answers.iter().map(|m| u16::from_le_bytes([m[4], m[5]])).collect()
        }
        /// The errno of its last answer if that is NLMSG_ERROR.
        fn errno(&self) -> Option<i32> {
            let last = self.answers.last()?;
            (u16::from_le_bytes([last[4], last[5]]) == NLMSG_ERROR).then(|| -i32::from_le_bytes(last[16..20].try_into().unwrap()))
        }
    }
    impl Session {
        fn new() -> Self {
            Self { fake: Fake::new(), routes: Mutex::new(Vec::new()), root: true }
        }
        fn send(&self, kind: u16, flags: u16, body: &[u8]) -> Outcome {
            let request = message(kind, flags | NLM_F_REQUEST, 9, 77, body);
            let mut out = Outcome { answers: Vec::new(), notices: Vec::new() };
            answer(&self.fake, &self.routes, 77, self.root, &request, &mut out.answers, &mut out.notices);
            out
        }
    }
    fn ifinfo(index: u32, flags: u32, change: u32, attrs: &[(u16, &[u8])]) -> Vec<u8> {
        let mut body = alloc::vec![0u8; 4];
        body.extend_from_slice(&index.to_le_bytes());
        body.extend_from_slice(&flags.to_le_bytes());
        body.extend_from_slice(&change.to_le_bytes());
        for (kind, value) in attrs {
            attribute(&mut body, *kind, value);
        }
        body
    }
    fn ifaddr(family: u8, prefix: u8, index: u32, address: &[u8]) -> Vec<u8> {
        let mut body = alloc::vec![family, prefix, 0, 0];
        body.extend_from_slice(&index.to_le_bytes());
        attribute(&mut body, IFA_LOCAL, address);
        attribute(&mut body, IFA_ADDRESS, address);
        body
    }
    fn rtmsg(family: u8, prefix: u8, table: u8, kind: u8, attrs: &[(u16, &[u8])]) -> Vec<u8> {
        let mut body = alloc::vec![family, prefix, 0, 0, table, RTPROT_BOOT, 0, kind, 0, 0, 0, 0];
        for (k, value) in attrs {
            attribute(&mut body, *k, value);
        }
        body
    }
    const E: fn(Errno) -> Option<i32> = |e| Some(e as i32);

    #[test]
    fn dumps_say_what_netd_has() {
        let s = Session::new();
        let links = s.send(RTM_GETLINK, NLM_F_DUMP, &[0; 16]);
        assert_eq!(links.kinds(), [RTM_NEWLINK, RTM_NEWLINK, RTM_NEWLINK, NLMSG_DONE]);
        let tun = &links.answers[2];
        let attrs = attributes(&tun[32..]);
        assert_eq!(find(&attrs, IFLA_IFNAME), Some(&b"tailscale0\0"[..]));
        assert!(find(&attrs, IFLA_ADDRESS).is_none(), "a raw-IP link has no hardware address");
        let flags = u32::from_le_bytes(tun[24..28].try_into().unwrap());
        assert_eq!(flags & (links::IFF_POINTOPOINT | IFF_UP), links::IFF_POINTOPOINT);
        let addresses = s.send(RTM_GETADDR, NLM_F_DUMP, &[AF_INET6]);
        assert_eq!(addresses.kinds(), [NLMSG_DONE], "no IPv6 addresses");
        let routes = s.send(RTM_GETROUTE, NLM_F_DUMP, &[AF_INET, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(routes.kinds(), [RTM_NEWROUTE, NLMSG_DONE]);
        // One by name, acknowledged as asked.
        let one = s.send(RTM_GETLINK, NLM_F_ACK, &ifinfo(0, 0, 0, &[(IFLA_IFNAME, b"eth0\0")]));
        assert_eq!(one.kinds(), [RTM_NEWLINK, NLMSG_ERROR]);
        assert_eq!(one.errno(), Some(0));
        assert_eq!(s.send(RTM_GETLINK, 0, &ifinfo(9, 0, 0, &[])).errno(), E(ENODEV));
    }

    #[test]
    fn links_go_up_and_down_and_say_so() {
        let mut s = Session::new();
        let up = s.send(RTM_NEWLINK, NLM_F_ACK, &ifinfo(4, IFF_UP, IFF_UP, &[]));
        assert_eq!(up.errno(), Some(0));
        assert!(s.fake.links.lock()[2].up());
        assert_eq!(up.notices.len(), 1);
        assert_eq!(up.notices[0].0, RTNLGRP_LINK);
        let notice = &up.notices[0].1;
        assert_eq!(u32::from_le_bytes(notice[24..28].try_into().unwrap()) & IFF_RUNNING, IFF_RUNNING);
        // The same MTU is no change; another is netd's EINVAL; out of range is refused here.
        let same = s.send(RTM_NEWLINK, NLM_F_ACK, &ifinfo(4, 0, 0, &[(IFLA_MTU, &1280u32.to_le_bytes())]));
        assert_eq!((same.errno(), same.notices.len()), (Some(0), 0));
        assert_eq!(s.send(RTM_NEWLINK, 0, &ifinfo(4, 0, 0, &[(IFLA_MTU, &1400u32.to_le_bytes())])).errno(), E(EINVAL));
        assert_eq!(s.send(RTM_NEWLINK, 0, &ifinfo(4, 0, 0, &[(IFLA_MTU, &9000u32.to_le_bytes())])).errno(), E(EINVAL));
        let down = s.send(RTM_NEWLINK, NLM_F_ACK, &ifinfo(0, 0, IFF_UP, &[(IFLA_IFNAME, b"tailscale0\0")]));
        assert_eq!(down.errno(), Some(0));
        assert!(!s.fake.links.lock()[2].up());
        // Only added links change; nothing is made or renamed; only root.
        assert_eq!(s.send(RTM_NEWLINK, 0, &ifinfo(2, 0, IFF_UP, &[])).errno(), E(EOPNOTSUPP));
        assert_eq!(s.send(RTM_NEWLINK, NLM_F_CREATE, &ifinfo(0, 0, 0, &[(IFLA_IFNAME, b"dummy0\0")])).errno(), E(EOPNOTSUPP));
        assert_eq!(s.send(RTM_NEWLINK, 0, &ifinfo(0, 0, 0, &[])).errno(), E(ENODEV));
        assert_eq!(s.send(RTM_NEWLINK, 0, &ifinfo(4, 0, 0, &[(IFLA_IFNAME, b"other\0")])).errno(), E(EOPNOTSUPP));
        s.root = false;
        assert_eq!(s.send(RTM_NEWLINK, 0, &ifinfo(4, IFF_UP, IFF_UP, &[])).errno(), E(EPERM));
    }

    #[test]
    fn addresses_are_added_replaced_and_removed() {
        let s = Session::new();
        let body = ifaddr(AF_INET, 32, 4, &[100, 64, 0, 7]);
        let added = s.send(RTM_NEWADDR, NLM_F_CREATE | NLM_F_REPLACE | NLM_F_ACK, &body);
        assert_eq!(added.errno(), Some(0));
        assert_eq!(added.notices[0].0, RTNLGRP_IPV4_IFADDR);
        // AddrReplace of what's there succeeds; AddrAdd of it doesn't.
        assert_eq!(s.send(RTM_NEWADDR, NLM_F_CREATE | NLM_F_REPLACE | NLM_F_ACK, &body).errno(), Some(0));
        assert_eq!(s.send(RTM_NEWADDR, NLM_F_CREATE | NLM_F_EXCL, &body).errno(), E(EEXIST));
        let dump = s.send(RTM_GETADDR, NLM_F_DUMP, &[AF_INET]);
        assert_eq!(dump.kinds(), [RTM_NEWADDR, RTM_NEWADDR, NLMSG_DONE]);
        let attrs = attributes(&dump.answers[1][24..]);
        assert_eq!(find(&attrs, IFA_LOCAL), Some(&[100, 64, 0, 7][..]));
        assert_eq!(find(&attrs, IFA_LABEL), Some(&b"tailscale0\0"[..]));
        let v6 = ifaddr(AF_INET6, 128, 4, &[0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7]);
        let added = s.send(RTM_NEWADDR, NLM_F_CREATE | NLM_F_REPLACE, &v6);
        assert_eq!((added.errno(), added.notices[0].0), (None, RTNLGRP_IPV6_IFADDR));
        assert_eq!(s.send(RTM_DELADDR, NLM_F_ACK, &body).errno(), Some(0));
        assert_eq!(s.send(RTM_DELADDR, NLM_F_ACK, &body).errno(), E(links::EADDRNOTAVAIL));
        assert_eq!(s.send(RTM_NEWADDR, 0, &ifaddr(AF_INET, 8, 2, &[10, 0, 0, 9])).errno(), E(EOPNOTSUPP));
        assert_eq!(s.send(RTM_NEWADDR, 0, &ifaddr(AF_INET, 33, 4, &[10, 0, 0, 9])).errno(), E(EINVAL));
        assert_eq!(s.send(RTM_NEWADDR, 0, &ifaddr(AF_INET, 8, 9, &[10, 0, 0, 9])).errno(), E(ENODEV));
    }

    #[test]
    fn routes_through_added_links_in_the_main_table_only() {
        let s = Session::new();
        let oif = 4u32.to_le_bytes();
        let cgnat = [100, 64, 0, 0];
        let route = rtmsg(AF_INET, 10, RT_TABLE_MAIN, RTN_UNICAST, &[(RTA_DST, &cgnat), (RTA_OIF, &oif)]);
        // RouteReplace, as tailscaled sends it with no policy routing (table 0, so main).
        let replace = rtmsg(AF_INET, 10, 0, RTN_UNICAST, &[(RTA_DST, &cgnat), (RTA_OIF, &oif)]);
        let added = s.send(RTM_NEWROUTE, NLM_F_CREATE | NLM_F_REPLACE | NLM_F_ACK, &replace);
        assert_eq!(added.errno(), Some(0));
        assert_eq!(added.notices[0].0, RTNLGRP_IPV4_ROUTE);
        assert_eq!(s.fake.routes.lock().len(), 1);
        assert_eq!(s.send(RTM_NEWROUTE, NLM_F_CREATE | NLM_F_REPLACE | NLM_F_ACK, &replace).errno(), Some(0));
        assert_eq!(s.fake.routes.lock().len(), 1, "replacing a route with itself asks netd nothing");
        assert_eq!(s.send(RTM_NEWROUTE, NLM_F_CREATE | NLM_F_EXCL, &route).errno(), E(EEXIST));
        let dump = s.send(RTM_GETROUTE, NLM_F_DUMP, &[0; 12]);
        assert_eq!(dump.kinds(), [RTM_NEWROUTE, RTM_NEWROUTE, NLMSG_DONE]);
        let attrs = attributes(&dump.answers[1][28..]);
        assert_eq!((find(&attrs, RTA_DST), u32_attr(&attrs, RTA_OIF)), (Some(&cgnat[..]), Some(4)));
        // What netd can't do: a default route (exit nodes), another table (policy routing), a route through eth0, a gateway.
        let refused = |body: &[u8]| s.send(RTM_NEWROUTE, NLM_F_CREATE | NLM_F_REPLACE, body).errno();
        assert_eq!(refused(&rtmsg(AF_INET, 0, 0, RTN_UNICAST, &[(RTA_OIF, &oif)])), E(EOPNOTSUPP));
        assert_eq!(refused(&rtmsg(AF_INET, 10, 52, RTN_UNICAST, &[(RTA_DST, &cgnat), (RTA_OIF, &oif)])), E(EOPNOTSUPP));
        assert_eq!(refused(&rtmsg(AF_INET, 10, 0, 9, &[(RTA_DST, &cgnat)])), E(EOPNOTSUPP), "throw");
        assert_eq!(refused(&rtmsg(AF_INET, 8, 0, RTN_UNICAST, &[(RTA_DST, &[10, 0, 0, 0]), (RTA_OIF, &2u32.to_le_bytes())])), E(EOPNOTSUPP));
        assert_eq!(refused(&rtmsg(AF_INET, 8, 0, RTN_UNICAST, &[(RTA_DST, &[10, 0, 0, 0]), (RTA_OIF, &oif), (RTA_GATEWAY, &[1, 2, 3, 4])])), E(EOPNOTSUPP));
        assert_eq!(refused(&rtmsg(AF_INET, 8, 0, RTN_UNICAST, &[(RTA_DST, &[10, 0, 0, 1]), (RTA_OIF, &oif)])), E(EINVAL));
        let deleted = s.send(RTM_DELROUTE, NLM_F_ACK, &route);
        assert_eq!((deleted.errno(), deleted.notices.len()), (Some(0), 1));
        assert!(s.fake.routes.lock().is_empty());
        assert_eq!(s.send(RTM_DELROUTE, NLM_F_ACK, &route).errno(), E(ESRCH));
    }

    #[test]
    fn rules_are_not_supported() {
        let s = Session::new();
        // RTM_GETRULE dump: tailscaled then runs without policy routing.
        let rules = s.send(34, NLM_F_DUMP, &[AF_INET, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!((rules.kinds(), rules.errno()), (alloc::vec![NLMSG_ERROR], E(EOPNOTSUPP)));
        assert_eq!(s.send(32, NLM_F_ACK, &[AF_INET, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).errno(), E(EOPNOTSUPP));
        // Not a request: nothing.
        let request = message(RTM_GETLINK, NLM_F_DUMP, 1, 77, &[0; 16]);
        let (mut answers, mut notices) = (Vec::new(), Vec::new());
        answer(&s.fake, &s.routes, 77, true, &request, &mut answers, &mut notices);
        assert!(answers.is_empty());
    }

    #[test]
    fn addresses_as_resolv_conf_writes_them() {
        assert_eq!(links::Address::v4([192, 168, 0, 1], 32).text(), "192.168.0.1");
        let mut v6 = [0u8; 16];
        v6[0] = 0xfd;
        v6[1] = 0x7a;
        v6[15] = 0x53;
        let a = links::Address { family: 6, prefix: 128, bytes: v6 };
        assert_eq!(a.text(), "fd7a:0:0:0:0:0:0:53");
    }
    #[test]
    fn resolv_conf_as_tailscaled_writes_it() {
        let text = "# resolv.conf(5) file generated by tailscale\n# DO NOT EDIT THIS FILE BY HAND\n\nnameserver 100.100.100.100\nnameserver fd7a:115c:a1e0::53\nsearch sandbox.ts.net. example.com\n";
        let (servers, domains) = links::resolv_conf(text);
        assert_eq!(servers, [[100, 100, 100, 100]]);
        assert_eq!(domains, ["sandbox.ts.net", "example.com"]);
        assert_eq!(links::resolv_conf("nameserver 10.0.2.3\n"), (alloc::vec![[10, 0, 2, 3]], Vec::new()));
    }

    #[test]
    fn prefix_arithmetic() {
        assert!(Address::v4([100, 64, 0, 0], 10).masked());
        assert!(!Address::v4([100, 65, 0, 0], 9).masked());
        assert!(Address::v4([0; 4], 0).masked());
        let mut inside = [0; 16];
        inside[..4].copy_from_slice(&[100, 100, 100, 100]);
        assert!(Address::v4([100, 64, 0, 0], 10).contains(&inside, 4));
        assert!(!Address::v4([100, 64, 0, 0], 10).contains(&inside, 6));
    }
}
