//! Capability RPC to the userspace IP service. No network driver or TCP stack in ring 0.
use super::*;
use crate::{
    ipc::{ChannelEnd, Message},
    object::{Entry, Object},
};
use core::sync::atomic::{AtomicBool, AtomicU64};
static SERVICE: Mutex<Option<Arc<ChannelEnd>>> = Mutex::new(None);
pub fn register(channel: Arc<ChannelEnd>) -> Result<(), dross_abi::Error> {
    let mut service = SERVICE.lock();
    if service
        .as_ref()
        .is_some_and(|channel| channel.readiness() & 16 == 0)
    {
        return Err(dross_abi::Error::Busy);
    }
    *service = Some(channel);
    Ok(())
}
/// What SO_SNDBUF and SO_RCVBUF read as before a program sets them: netd's TCP window, 1 MiB.
const BUFFER_DEFAULT: u64 = 1 << 20;
/// SO_SNDBUF, SO_RCVBUF and their FORCE forms: which of `Socket::buffers`.
fn buffer_option(level: u64, name: u64) -> Option<usize> {
    match (level, name) {
        (1, 7) | (1, 32) => Some(0),
        (1, 8) | (1, 33) => Some(1),
        _ => None,
    }
}
/// Compatibility flags for reuse and UDP; TCP settings go to the real engine.
fn option_bit(level: u64, name: u64, datagram: bool) -> Option<u32> {
    match (level, name) {
        (1, 2) => Some(1),
        (1, 9) => Some(2),
        (6, 1) => Some(4),
        (1, 6) if datagram => Some(8),
        _ => None,
    }
}
fn tcp_option(level: u64, name: u64, datagram: bool) -> Option<u32> {
    if datagram {
        return None;
    }
    match (level, name) {
        (1, 9) => Some(0), // SO_KEEPALIVE
        (6, 4) => Some(1), // TCP_KEEPIDLE
        (6, 5) => Some(2), // TCP_KEEPINTVL
        (6, 6) => Some(3), // TCP_KEEPCNT
        (6, 1) => Some(4), // TCP_NODELAY
        (0, 1) => Some(5), // IP_TOS
        _ => None,
    }
}
pub struct Socket {
    endpoint: Arc<ChannelEnd>,
    busy: WaitCell<bool>,
    dead: AtomicBool,
    /// `SO_RCVTIMEO` and `SO_SNDTIMEO` in nanoseconds. Zero means wait forever.
    read_timeout: AtomicU64,
    write_timeout: AtomicU64,
    /// Which options in `option_bit` a program has turned on. Nothing acts on them; they read back as on Linux.
    options: core::sync::atomic::AtomicU32,
    /// SO_SNDBUF and SO_RCVBUF as a program set them, or zero. netd sizes its own windows (up to `BUFFER_DEFAULT`);
    /// these read back doubled, as on Linux, so programs that set them (iperf3) go on.
    buffers: [AtomicU64; 2],
    /// UDP rather than TCP.
    datagram: bool,
    /// A connected UDP socket's peer, which the kernel keeps.
    peer: Mutex<Option<Vec<u8>>>,
}
struct Guard<'a>(&'a WaitCell<bool>);
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.update(|v| *v = false);
    }
}
impl Socket {
    fn with_endpoint(endpoint: Arc<ChannelEnd>, datagram: bool) -> Self {
        Self {
            endpoint,
            busy: WaitCell::new(false),
            dead: AtomicBool::new(false),
            read_timeout: AtomicU64::new(0),
            write_timeout: AtomicU64::new(0),
            options: core::sync::atomic::AtomicU32::new(0),
            buffers: [AtomicU64::new(0), AtomicU64::new(0)],
            datagram,
            peer: Mutex::new(None),
        }
    }
    fn new(datagram: bool) -> Result<Arc<Self>, Errno> {
        let service = SERVICE.lock().clone().ok_or(EAFNOSUPPORT)?;
        let (endpoint, b) = ChannelEnd::try_pair().map_err(|_| ENOMEM)?;
        service
            .write(Message::new(
                if datagram {
                    b"ONET\x02\0\0\0".to_vec()
                } else {
                    b"ONET\x01\0\0\0".to_vec()
                },
                alloc::vec![Entry::new(Object::Channel(b))],
            ))
            .map_err(|_| EAGAIN)?;
        let socket = Arc::new(Self::with_endpoint(endpoint, datagram));
        socket.rpc(0, &[])?;
        Ok(socket)
    }
    fn rpc(&self, op: u32, bytes: &[u8]) -> Result<Message, Errno> {
        if self.dead.load(Ordering::Acquire) {
            return Err(5);
        }
        let deadline = time::tsc_at_ns(time::now_ns() + 2_000_000_000);
        self.busy
            .wait_uninterruptible(deadline, |busy| {
                if !*busy {
                    *busy = true;
                    Some(())
                } else {
                    None
                }
            })
            .map_err(|_| EINTR)?;
        let _guard = Guard(&self.busy);
        let mut request = op.to_le_bytes().to_vec();
        request.extend_from_slice(bytes);
        self.endpoint
            .write(Message::new(request, Vec::new()))
            .map_err(|_| EPIPE)?;
        let reply = match self.endpoint.read_reply(dross_abi::MSG_BYTES, 1, deadline) {
            Ok(reply) => reply,
            Err(_) => {
                self.dead.store(true, Ordering::Release);
                return Err(ETIMEDOUT);
            }
        };
        if reply.bytes.len() < 8 {
            self.dead.store(true, Ordering::Release);
            return Err(5);
        }
        let status = i64::from_le_bytes(reply.bytes[..8].try_into().unwrap());
        if status < 0 { Err(-status) } else { Ok(reply) }
    }
    /// Repeats a request the service can't complete yet, for up to `timeout` nanoseconds if set.
    fn retry(
        &self,
        op: u32,
        bytes: &[u8],
        nonblocking: bool,
        timeout: &AtomicU64,
    ) -> Result<Message, Errno> {
        use dross_abi::event::{SOCKET_ERROR, SOCKET_HANGUP, SOCKET_READABLE, SOCKET_WRITABLE};
        let timeout = timeout.load(Ordering::Relaxed);
        let deadline = (timeout != 0).then(|| time::now_ns().saturating_add(timeout));
        // What would let this go on: netd sets it before it answers, so "try again" and the bit agree.
        let wanted = match op {
            4 => SOCKET_READABLE | SOCKET_ERROR,
            5 | 13 => SOCKET_READABLE | SOCKET_ERROR | SOCKET_HANGUP,
            _ => SOCKET_WRITABLE | SOCKET_ERROR | SOCKET_HANGUP,
        };
        loop {
            match self.rpc(op, bytes) {
                Err(EAGAIN) if !nonblocking => {
                    if deadline.is_some_and(|deadline| time::now_ns() >= deadline) {
                        return Err(EAGAIN);
                    }
                    if !self.wait_for(wanted, deadline)? {
                        // It says there is something and netd says there isn't: don't spin on that.
                        sched::sleep_ns(200_000).map_err(|_| EINTR)?;
                    }
                }
                result => return result,
            }
        }
    }
    /// Blocks until netd publishes one of `wanted`, for up to `deadline` (ns). Whether it had to block.
    fn wait_for(&self, wanted: u64, deadline: Option<u64>) -> Result<bool, Errno> {
        let me = sched::current();
        let waiter: Arc<dyn sched::Waiter> = me.clone();
        let signals = self.endpoint.signals();
        sched::prepare_block(&me, deadline.map_or(u64::MAX, time::tsc_at_ns));
        let found = signals.poll(&waiter, |bits| {
            u16::from(bits & (wanted | dross_abi::event::PEER_CLOSED) != 0)
        });
        let stop = super::interrupted(&sched::current_process()) || me.killed();
        if found != 0 || stop {
            sched::cancel_block(&me);
        } else {
            sched::schedule();
        }
        signals.unregister(&waiter);
        if stop || super::interrupted(&sched::current_process()) || me.killed() {
            return Err(EINTR);
        }
        Ok(found == 0)
    }
    fn send_to(&self, address: &[u8], bytes: &[u8], nonblocking: bool) -> Result<usize, Errno> {
        let mut request = address.to_vec();
        // On Linux, sending to INADDR_ANY means this machine: what an auto-bound socket's name says.
        if request[4..8] == [0; 4] {
            request[4..8].copy_from_slice(&[127, 0, 0, 1]);
        }
        request.extend_from_slice(&bytes[..bytes.len().min(60 * 1024)]);
        let reply = self.retry(12, &request, nonblocking, &self.write_timeout)?;
        Ok(u64::from_le_bytes(reply.bytes[..8].try_into().unwrap()) as usize)
    }
    /// The sender's address and the datagram. A connected socket hears only its peer.
    fn receive_from(
        &self,
        len: usize,
        nonblocking: bool,
        peek: bool,
    ) -> Result<(Vec<u8>, Vec<u8>), Errno> {
        let mut request = (len.min(60 * 1024) as u32).to_le_bytes().to_vec();
        request.extend_from_slice(&u32::from(peek).to_le_bytes());
        let peer = self.peer.lock().clone();
        loop {
            let reply = self.retry(13, &request, nonblocking, &self.read_timeout)?;
            let address = reply.bytes.get(8..24).ok_or(5i64)?.to_vec();
            if peer.as_ref().is_some_and(|peer| *peer != address) {
                // Peeking would find the same one again, so take it to get past it.
                if peek {
                    let mut take = request.clone();
                    take[4..].fill(0);
                    let _ = self.rpc(13, &take);
                }
                continue;
            }
            return Ok((address, reply.bytes[24..].to_vec()));
        }
    }
    pub fn read(&self, len: usize, nonblocking: bool, peek: bool) -> Result<Vec<u8>, Errno> {
        if self.datagram {
            return self
                .receive_from(len, nonblocking, peek)
                .map(|(_, data)| data);
        }
        let mut request = (len.min(60 * 1024) as u32).to_le_bytes().to_vec();
        request.extend_from_slice(&u32::from(peek).to_le_bytes());
        Ok(self
            .retry(5, &request, nonblocking, &self.read_timeout)?
            .bytes[8..]
            .to_vec())
    }
    pub fn write(&self, bytes: &[u8], nonblocking: bool) -> Result<usize, Errno> {
        if self.datagram {
            let peer = self.peer.lock().clone().ok_or(89i64)?;
            return self.send_to(&peer, bytes, nonblocking);
        }
        let reply = self.retry(
            6,
            &bytes[..bytes.len().min(60 * 1024)],
            nonblocking,
            &self.write_timeout,
        )?;
        Ok(u64::from_le_bytes(reply.bytes[..8].try_into().unwrap()) as usize)
    }
    fn timeout_option(&self, level: u64, name: u64) -> Option<&AtomicU64> {
        match (level, name) {
            (1, 20 | 66) => Some(&self.read_timeout),
            (1, 21 | 67) => Some(&self.write_timeout),
            _ => None,
        }
    }
    /// What netd last published, with no request: a thread polling hundreds of these asks no one.
    pub fn poll(&self, me: &Arc<dyn sched::Waiter>, events: u16) -> u16 {
        use dross_abi::event::{
            PEER_CLOSED, SOCKET_ERROR, SOCKET_HANGUP, SOCKET_READABLE, SOCKET_WRITABLE,
        };
        let dead = self.dead.load(Ordering::Acquire);
        self.endpoint.signals().poll(me, |bits| {
            if dead || bits & PEER_CLOSED != 0 {
                return 0x18;
            }
            let flags = u16::from(bits & SOCKET_READABLE != 0)
                | if bits & SOCKET_WRITABLE != 0 { 4 } else { 0 }
                | if bits & SOCKET_ERROR != 0 { 8 } else { 0 }
                | if bits & SOCKET_HANGUP != 0 { 16 } else { 0 };
            flags & (events | 0x18)
        })
    }
    pub fn unpoll(&self, me: &Arc<dyn sched::Waiter>) {
        self.endpoint.signals().unregister(me);
    }
}
/// What netd says the Ethernet interface is, if there is a netd.
pub(super) struct Interface {
    pub mac: [u8; 6],
    pub up: bool,
    pub prefix: u8,
    pub mtu: u32,
    pub address: [u8; 4],
}
pub(super) fn interface() -> Option<Interface> {
    let reply = Socket::new(true).ok()?.rpc(14, &[]).ok()?;
    let info: &[u8; 20] = reply.bytes.get(8..)?.try_into().ok()?;
    Some(Interface {
        mac: info[..6].try_into().ok()?,
        up: info[6] != 0,
        prefix: info[7],
        mtu: u32::from_le_bytes(info[8..12].try_into().ok()?),
        address: info[12..16].try_into().ok()?,
    })
}
fn get(p: &Process, fd: u64) -> Result<Arc<Socket>, Errno> {
    match &linux(p).files.get(fd as i32)?.kind {
        super::super::fs::Kind::Net(socket) => Ok(socket.clone()),
        _ => Err(ENOTSOCK),
    }
}
fn address(p: &Process, ptr: u64, len: u64) -> Result<Vec<u8>, Errno> {
    if len < 16 {
        return Err(EINVAL);
    }
    let bytes = read_user(p, ptr, 16)?;
    if bytes[..2] != [2, 0] {
        return Err(EAFNOSUPPORT);
    }
    Ok(bytes)
}
pub(super) fn address_out(p: &Process, ptr: u64, len: u64, bytes: &[u8]) -> R {
    if ptr != 0 {
        let capacity = read_u32(p, len)? as usize;
        write_user(p, ptr, &bytes[..capacity.min(bytes.len())])?;
        write_u32(p, len, bytes.len() as u32)?;
    }
    Ok(0)
}
pub fn dispatch(p: &Arc<Process>, n: u64, a: [u64; 6]) -> Option<R> {
    if n == 41 && a[0] == 2 {
        return Some((|| {
            let datagram = match (a[1] & 15, a[2]) {
                (1, 0 | 6) => false,
                (2, 0 | 17) => true,
                _ => return Err(93),
            };
            linux(p).files.insert(
                super::super::fs::File::new(
                    super::super::fs::Kind::Net(Socket::new(datagram)?),
                    a[1] as u32 & 0x800,
                ),
                a[1] & 0x80000 != 0,
            )
        })());
    }
    if !matches!(n, 42..=52 | 54 | 55 | 288 | 299 | 307) || get(p, a[0]).is_err() {
        return None;
    }
    Some(inner(p, n, a))
}
fn inner(p: &Arc<Process>, n: u64, a: [u64; 6]) -> R {
    let socket = get(p, a[0])?;
    let file = linux(p).files.get(a[0] as i32)?;
    let nb = file.nonblocking();
    match n {
        299 | 307 => many(p, n, a),
        49 => {
            let address = address(p, a[1], a[2])?;
            let port = u16::from_be_bytes([address[2], address[3]]);
            if port != 0 && port < 1024 && state(p).credentials.lock().uid[1] != 0 {
                return Err(EACCES);
            }
            socket.rpc(1, &address)?;
            Ok(0)
        }
        50 => {
            socket.rpc(2, &(a[1].min(128) as u32).to_le_bytes())?;
            Ok(0)
        }
        42 if socket.datagram => {
            // AF_UNSPEC forgets the peer.
            if a[2] >= 2 && read_user(p, a[1], 2)? == [0, 0] {
                *socket.peer.lock() = None;
                return Ok(0);
            }
            *socket.peer.lock() = Some(address(p, a[1], a[2])?);
            Ok(0)
        }
        42 => {
            let request = address(p, a[1], a[2])?;
            match socket.retry(3, &request, nb, &socket.write_timeout) {
                Ok(_) => Ok(0),
                // Still connecting, whether by choice or because `SO_SNDTIMEO` passed.
                Err(EAGAIN) => Err(115),
                Err(e) => Err(e),
            }
        }
        43 | 288 => {
            if n == 288 && a[3] & !(0x80000 | 0x800) != 0 {
                return Err(EINVAL);
            }
            let reply = socket.retry(4, &[], nb, &socket.read_timeout)?;
            address_out(p, a[1], a[2], &reply.bytes[8..])?;
            let endpoint = match reply.handles.into_iter().next().map(|e| e.object) {
                Some(Object::Channel(ch)) => ch,
                _ => return Err(5),
            };
            let accepted = Arc::new(Socket::with_endpoint(endpoint, false));
            linux(p).files.insert(
                super::super::fs::File::new(
                    super::super::fs::Kind::Net(accepted),
                    if n == 288 { a[3] as u32 & 0x800 } else { 0 },
                ),
                n == 288 && a[3] & 0x80000 != 0,
            )
        }
        44 if socket.datagram && a[4] != 0 => {
            let destination = address(p, a[4], a[5])?;
            let data = read_user(p, a[1], a[2].min(60 * 1024))?;
            socket
                .send_to(&destination, &data, nb || a[3] & 0x40 != 0)
                .map(|n| n as u64)
        }
        44 => {
            if a[4] != 0 {
                return Err(106);
            }
            let data = read_user(p, a[1], a[2].min(60 * 1024))?;
            socket
                .write(&data, nb || a[3] & 0x40 != 0)
                .map(|n| n as u64)
        }
        45 if socket.datagram => {
            let (from, data) =
                socket.receive_from(a[2] as usize, nb || a[3] & 0x40 != 0, a[3] & 2 != 0)?;
            write_user(p, a[1], &data)?;
            address_out(p, a[4], a[5], &from)?;
            Ok(data.len() as u64)
        }
        45 => {
            let data = socket.read(a[2] as usize, nb || a[3] & 0x40 != 0, a[3] & 2 != 0)?;
            write_user(p, a[1], &data)?;
            Ok(data.len() as u64)
        }
        46 => {
            let bytes = read_user(p, a[1], super::super::abi::MSGHDR_BYTES as u64)?;
            let header = super::super::abi::MessageHeader::decode(&bytes).ok_or(EINVAL)?;
            let data = gather_at_most(p, &read_iov(p, header.iov, header.iov_len)?, 60 * 1024)?;
            if socket.datagram && header.name != 0 {
                let destination = address(p, header.name, header.name_len as u64)?;
                return socket
                    .send_to(&destination, &data, nb || a[2] & 0x40 != 0)
                    .map(|n| n as u64);
            }
            socket
                .write(&data, nb || a[2] & 0x40 != 0)
                .map(|n| n as u64)
        }
        47 => {
            let bytes = read_user(p, a[1], super::super::abi::MSGHDR_BYTES as u64)?;
            let header = super::super::abi::MessageHeader::decode(&bytes).ok_or(EINVAL)?;
            let iov = read_iov(p, header.iov, header.iov_len)?;
            let capacity = iov
                .iter()
                .try_fold(0u64, |sum, &(_, len)| sum.checked_add(len))
                .ok_or(EINVAL)?;
            if capacity > i64::MAX as u64 {
                return Err(EINVAL);
            }
            let capacity = capacity.min(60 * 1024);
            if socket.datagram {
                let (from, data) = socket.receive_from(
                    capacity as usize,
                    nb || a[2] & 0x40 != 0,
                    a[2] & 2 != 0,
                )?;
                address_out(p, header.name, a[1] + 8, &from)?;
                write_user(p, a[1] + 40, &0u64.to_le_bytes())?;
                write_user(p, a[1] + 48, &0u32.to_le_bytes())?;
                return scatter(p, &iov, &data).map(|n| n as u64);
            }
            let data = socket.read(capacity as usize, nb || a[2] & 0x40 != 0, a[2] & 2 != 0)?;
            scatter(p, &iov, &data).map(|n| n as u64)
        }
        48 => {
            if a[1] > 2 {
                return Err(EINVAL);
            }
            socket.rpc(8, &(a[1] as u32).to_le_bytes())?;
            Ok(0)
        }
        52 if socket.datagram => {
            let peer = socket.peer.lock().clone().ok_or(107i64)?;
            address_out(p, a[1], a[2], &peer)
        }
        51 | 52 => {
            let reply = socket.rpc(if n == 51 { 9 } else { 10 }, &[])?;
            address_out(p, a[1], a[2], &reply.bytes[8..])
        }
        54 => {
            if let Some(timeout) = socket.timeout_option(a[1], a[2]) {
                timeout.store(
                    super::super::sock::read_timeval(p, a[3], a[4])?,
                    Ordering::Relaxed,
                );
                Ok(0)
            } else if let Some(which) = buffer_option(a[1], a[2]) {
                if a[4] < 4 {
                    return Err(EINVAL);
                }
                socket.buffers[which].store(u64::from(read_u32(p, a[3])?), Ordering::Relaxed);
                Ok(0)
            } else if let Some(option) = tcp_option(a[1], a[2], socket.datagram) {
                if a[4] < 4 {
                    return Err(EINVAL);
                }
                let mut request = option.to_le_bytes().to_vec();
                request.extend_from_slice(&read_u32(p, a[3])?.to_le_bytes());
                socket.rpc(15, &request)?;
                Ok(0)
            } else if let Some(bit) = option_bit(a[1], a[2], socket.datagram) {
                if read_u32(p, a[3])? != 0 {
                    socket.options.fetch_or(bit, Ordering::Relaxed);
                } else {
                    socket.options.fetch_and(!bit, Ordering::Relaxed);
                }
                Ok(0)
            } else {
                Err(92)
            }
        }
        55 => {
            if let Some(timeout) = socket.timeout_option(a[1], a[2]) {
                return super::super::sock::write_timeval(
                    p,
                    a[3],
                    a[4],
                    timeout.load(Ordering::Relaxed),
                );
            }
            let value: u32 = if a[1] == 1 && a[2] == 4 {
                let reply = socket.rpc(11, &[])?;
                u64::from_le_bytes(reply.bytes[..8].try_into().unwrap()) as u32
            } else if a[1] == 1 && a[2] == 3 {
                if socket.datagram { 2 } else { 1 }
            } else if let Some(which) = buffer_option(a[1], a[2]) {
                match socket.buffers[which].load(Ordering::Relaxed) {
                    0 => BUFFER_DEFAULT as u32,
                    set => (set * 2).min(u64::from(u32::MAX)) as u32,
                }
            } else if a[1] == 1 && a[2] == 39 {
                2
            } else if a[1] == 1 && a[2] == 38 {
                if socket.datagram { 17 } else { 6 }
            } else if let Some(option) = tcp_option(a[1], a[2], socket.datagram) {
                let reply = socket.rpc(16, &option.to_le_bytes())?;
                u64::from_le_bytes(reply.bytes[..8].try_into().unwrap()) as u32
            } else if let Some(bit) = option_bit(a[1], a[2], socket.datagram) {
                u32::from(socket.options.load(Ordering::Relaxed) & bit != 0)
            } else {
                return Err(92);
            };
            if read_u32(p, a[4])? < 4 {
                return Err(EINVAL);
            }
            write_u32(p, a[3], value)?;
            write_u32(p, a[4], 4)?;
            Ok(0)
        }
        _ => Err(ENOSYS),
    }
}

/// recvmmsg and sendmmsg: each message as recvmsg or sendmsg does it, and how many went. A failure after the first ends the
/// run and isn't reported, as on Linux. Only recvmmsg has a timeout, checked after each message, as on Linux.
fn many(p: &Arc<Process>, n: u64, a: [u64; 6]) -> R {
    const MSG_DONTWAIT: u64 = 0x40;
    const MSG_WAITFORONE: u64 = 0x10000;
    const UIO_MAXIOV: u64 = 1024;
    let stride = super::super::abi::MSGHDR_BYTES as u64 + 8;
    let (each, deadline) = if n == 299 {
        let timeout = (a[4] != 0).then(|| read_timespec(p, a[4])).transpose()?;
        (47, timeout.map(|ns| time::now_ns().saturating_add(ns)))
    } else {
        (46, None)
    };
    let mut done = 0;
    while done < a[2].min(UIO_MAXIOV) {
        let message = a[1] + done * stride;
        let dontwait = if done > 0 && a[3] & MSG_WAITFORONE != 0 { MSG_DONTWAIT } else { 0 };
        match inner(p, each, [a[0], message, a[3] & !MSG_WAITFORONE | dontwait, 0, 0, 0]) {
            Ok(length) => write_u32(p, message + super::super::abi::MSGHDR_BYTES as u64, length as u32)?,
            Err(e) if done == 0 => return Err(e),
            Err(_) => break,
        }
        done += 1;
        if deadline.is_some_and(|deadline| time::now_ns() >= deadline) {
            break;
        }
    }
    Ok(done)
}

impl Drop for Socket {
    fn drop(&mut self) {
        crate::ipc::request_collection();
    }
}
