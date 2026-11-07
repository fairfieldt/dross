//! The part of rtnetlink programs read to learn about the network: dumps of links and of IPv4 addresses, as Go's
//! `net.Interfaces` and `getifaddrs` ask for them. netd holds the facts. Nothing here changes anything. A socket can't listen
//! for changes: binding to a group fails, which tells such a program to look again now and then, as `tailscaled` does.
use super::net::{Interface, address_out, interface};
use super::*;
use crate::compat::linux::fs::{File, Kind};
use alloc::collections::VecDeque;

const AF_NETLINK: u64 = 16;
const AF_INET: u8 = 2;
const SOL_SOCKET: u64 = 1;
const SOL_NETLINK: u64 = 270;
const MSG_PEEK: u64 = 2;
const MSG_TRUNC: u64 = 0x20;
const MSG_DONTWAIT: u64 = 0x40;
const SOCK_NONBLOCK: u64 = 0o4000;
const SOCK_CLOEXEC: u64 = 0o2000000;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const RTM_NEWLINK: u16 = 16;
const RTM_GETLINK: u16 = 18;
const RTM_NEWADDR: u16 = 20;
const RTM_GETADDR: u16 = 22;
const NLM_F_MULTI: u16 = 2;
const NLM_F_DUMP: u16 = 0x300;
const IFLA_ADDRESS: u16 = 1;
const IFLA_IFNAME: u16 = 3;
const IFLA_MTU: u16 = 4;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const ARPHRD_ETHER: u16 = 1;
const ARPHRD_LOOPBACK: u16 = 772;
const IFF_UP: u32 = 1;
const IFF_BROADCAST: u32 = 2;
const IFF_LOOPBACK: u32 = 8;
const IFF_RUNNING: u32 = 0x40;
const IFF_MULTICAST: u32 = 0x1000;
const RT_SCOPE_UNIVERSE: u8 = 0;
const RT_SCOPE_HOST: u8 = 254;
const LOOPBACK_INDEX: u32 = 1;
const ETHERNET_INDEX: u32 = 2;
const LOOPBACK_MTU: u32 = 65536;
const NO_ADDRESS: [u8; 4] = [0; 4];
/// The most a dump is: two links or two addresses and the end. A client that never reads gets ENOBUFS, not more of them.
const QUEUE_LIMIT: usize = 64;
/// What `SO_RCVBUF` and `SO_SNDBUF` say. Nothing acts on it: answers are made as they're asked for.
const BUFFER_BYTES: u32 = 212992;
const ENOBUFS: Errno = 105;
const ENOPROTOOPT: Errno = 92;
const EPROTONOSUPPORT: Errno = 93;
const ESOCKTNOSUPPORT: Errno = 94;
const EOPNOTSUPP: Errno = 95;

pub struct Netlink {
    queue: WaitCell<VecDeque<Vec<u8>>>,
    /// The number Linux would call this socket's port, which answers carry.
    port: u32,
    kind: u32,
}
impl Netlink {
    pub fn poll(&self, me: &Arc<dyn sched::Waiter>, events: u16) -> u16 {
        const POLLIN: u16 = super::super::fs::POLLIN;
        const POLLOUT: u16 = super::super::fs::POLLOUT;
        self.queue
            .poll(me, |queue| (if queue.is_empty() { 0 } else { POLLIN } | POLLOUT) & events)
    }
    pub fn unpoll(&self, me: &Arc<dyn sched::Waiter>) {
        self.queue.unregister(me);
    }
    /// Answers every request in `bytes`, whole answers or none.
    pub fn write(&self, bytes: &[u8]) -> Result<usize, Errno> {
        let mut answers = Vec::new();
        let mut rest = bytes;
        while rest.len() >= 16 {
            let length = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            if !(16..=rest.len()).contains(&length) {
                return Err(EINVAL);
            }
            self.answer(&rest[..length], &mut answers);
            rest = &rest[length.next_multiple_of(4).min(rest.len())..];
        }
        self.queue.update(|queue| {
            if queue.len() + answers.len() > QUEUE_LIMIT {
                return Err(ENOBUFS);
            }
            queue.extend(answers);
            Ok(())
        })?;
        Ok(bytes.len())
    }
    pub fn read(&self, nonblocking: bool, peek: bool) -> Result<Vec<u8>, Errno> {
        let next = |queue: &mut VecDeque<Vec<u8>>| if peek { queue.front().cloned() } else { queue.pop_front() };
        if nonblocking {
            return self.queue.with(next).ok_or(EAGAIN);
        }
        self.queue.wait(u64::MAX, next).map_err(|_| EINTR)
    }
    fn answer(&self, request: &[u8], answers: &mut Vec<Vec<u8>>) {
        let kind = u16::from_le_bytes([request[4], request[5]]);
        let flags = u16::from_le_bytes([request[6], request[7]]);
        let seq = u32::from_le_bytes(request[8..12].try_into().unwrap());
        // The family a dump is for, where both headers keep it.
        let family = request.get(16).copied().unwrap_or(0);
        let ethernet = interface();
        let dumped = flags & NLM_F_DUMP == NLM_F_DUMP;
        match kind {
            RTM_GETLINK if dumped => {
                answers.push(self.link(LOOPBACK_INDEX, ARPHRD_LOOPBACK, IFF_UP | IFF_LOOPBACK | IFF_RUNNING, b"lo\0", &[0; 6], LOOPBACK_MTU, seq));
                if let Some(ethernet) = ethernet {
                    answers.push(self.ethernet(&ethernet, seq));
                }
            }
            RTM_GETADDR if dumped => {
                if family == 0 || family == AF_INET {
                    answers.push(self.address(LOOPBACK_INDEX, 8, RT_SCOPE_HOST, [127, 0, 0, 1], seq));
                    if let Some(ethernet) = ethernet.filter(|ethernet| ethernet.address != NO_ADDRESS) {
                        answers.push(self.address(ETHERNET_INDEX, ethernet.prefix, RT_SCOPE_UNIVERSE, ethernet.address, seq));
                    }
                }
            }
            _ => {
                let mut body = (-(EOPNOTSUPP as i32)).to_le_bytes().to_vec();
                body.extend_from_slice(&request[..16]);
                answers.push(self.message(NLMSG_ERROR, 0, seq, &body));
                return;
            }
        }
        answers.push(self.message(NLMSG_DONE, NLM_F_MULTI, seq, &[0; 4]));
    }
    fn ethernet(&self, ethernet: &Interface, seq: u32) -> Vec<u8> {
        let up = if ethernet.up { IFF_UP | IFF_RUNNING } else { 0 };
        self.link(ETHERNET_INDEX, ARPHRD_ETHER, up | IFF_BROADCAST | IFF_MULTICAST, b"eth0\0", &ethernet.mac, ethernet.mtu, seq)
    }
    fn link(&self, index: u32, kind: u16, flags: u32, name: &[u8], mac: &[u8; 6], mtu: u32, seq: u32) -> Vec<u8> {
        // struct ifinfomsg
        let mut body = alloc::vec![0u8, 0];
        body.extend_from_slice(&kind.to_le_bytes());
        body.extend_from_slice(&index.to_le_bytes());
        body.extend_from_slice(&flags.to_le_bytes());
        body.extend_from_slice(&u32::MAX.to_le_bytes());
        attribute(&mut body, IFLA_IFNAME, name);
        attribute(&mut body, IFLA_MTU, &mtu.to_le_bytes());
        attribute(&mut body, IFLA_ADDRESS, mac);
        self.message(RTM_NEWLINK, NLM_F_MULTI, seq, &body)
    }
    fn address(&self, index: u32, prefix: u8, scope: u8, address: [u8; 4], seq: u32) -> Vec<u8> {
        // struct ifaddrmsg
        let mut body = alloc::vec![AF_INET, prefix, 0, scope];
        body.extend_from_slice(&index.to_le_bytes());
        attribute(&mut body, IFA_ADDRESS, &address);
        attribute(&mut body, IFA_LOCAL, &address);
        self.message(RTM_NEWADDR, NLM_F_MULTI, seq, &body)
    }
    fn message(&self, kind: u16, flags: u16, seq: u32, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + body.len());
        out.extend_from_slice(&((16 + body.len()) as u32).to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&self.port.to_le_bytes());
        out.extend_from_slice(body);
        out
    }
    /// `struct sockaddr_nl` with `port`.
    fn name(port: u32) -> [u8; 12] {
        let mut name = [0; 12];
        name[..2].copy_from_slice(&(AF_NETLINK as u16).to_le_bytes());
        name[4..8].copy_from_slice(&port.to_le_bytes());
        name
    }
}
fn attribute(out: &mut Vec<u8>, kind: u16, value: &[u8]) {
    out.extend_from_slice(&((4 + value.len()) as u16).to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(value);
    out.resize(out.len().next_multiple_of(4), 0);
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
    let netlink = Arc::new(Netlink { queue: WaitCell::new(VecDeque::new()), port: p.pid() as u32, kind });
    linux(p).files.insert(File::new(Kind::Netlink(netlink), (a[1] & SOCK_NONBLOCK) as u32), a[1] & SOCK_CLOEXEC != 0)
}
fn call(p: &Arc<Process>, netlink: &Netlink, nonblocking: bool, n: u64, a: [u64; 6]) -> R {
    match n {
        49 => {
            let name = read_user(p, a[1], a[2].min(12))?;
            if name.len() < 12 || u16::from_le_bytes([name[0], name[1]]) != AF_NETLINK as u16 {
                return Err(EINVAL);
            }
            if name[8..12] != [0; 4] {
                return Err(EOPNOTSUPP);
            }
            Ok(0)
        }
        // Only the kernel can be connected to here, which is where everything goes already.
        42 => Ok(0),
        51 => address_out(p, a[1], a[2], &Netlink::name(netlink.port)),
        52 => address_out(p, a[1], a[2], &Netlink::name(0)),
        54 => match (a[1], a[2]) {
            (SOL_SOCKET, 7 | 8 | 32 | 33) | (SOL_NETLINK, 10..=12) => Ok(0),
            _ => Err(ENOPROTOOPT),
        },
        55 => {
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
            address_out(p, a[4], a[5], &Netlink::name(0))?;
            Ok(if a[3] & MSG_TRUNC != 0 { message.len() } else { taken } as u64)
        }
        47 => {
            let bytes = read_user(p, a[1], super::super::abi::MSGHDR_BYTES as u64)?;
            let header = super::super::abi::MessageHeader::decode(&bytes).ok_or(EINVAL)?;
            let iov = read_iov(p, header.iov, header.iov_len)?;
            let capacity = iov.iter().try_fold(0u64, |sum, &(_, len)| sum.checked_add(len)).ok_or(EINVAL)?;
            let message = netlink.read(nonblocking || a[2] & MSG_DONTWAIT != 0, a[2] & MSG_PEEK != 0)?;
            address_out(p, header.name, a[1] + 8, &Netlink::name(0))?;
            write_user(p, a[1] + 40, &0u64.to_le_bytes())?;
            let truncated = message.len() as u64 > capacity;
            write_user(p, a[1] + 48, &(if truncated { MSG_TRUNC as u32 } else { 0 }).to_le_bytes())?;
            let taken = scatter(p, &iov, &message)?;
            Ok(if a[2] & MSG_TRUNC != 0 { message.len() } else { taken } as u64)
        }
        _ => Err(ENOSYS),
    }
}
