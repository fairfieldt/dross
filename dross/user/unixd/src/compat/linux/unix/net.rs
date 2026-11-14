//! Capability RPC to the userspace IP service. No network driver or TCP stack in ring 0.
use super::*;
use crate::{
    ipc::{ChannelEnd, Message, ReadError},
    object::{Entry, Object},
};
use core::sync::atomic::{AtomicBool, AtomicU64};
static SERVICE: Mutex<Option<Arc<ChannelEnd>>> = Mutex::new(None);
/// The most requests on one socket waiting for replies: a send and a receive, and one more.
const MOST_OUTSTANDING: u64 = 3;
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
/// DIAGNOSTIC ONLY (scratch commit): live UDP sockets, and when they were last reported.
static DIAG_SOCKETS: Mutex<Vec<alloc::sync::Weak<Socket>>> = Mutex::new(Vec::new());
static DIAG_LAST: AtomicU64 = AtomicU64::new(0);
/// Every 5 s, from whatever request comes then: each UDP socket's requests and try-agains since, the readiness bits
/// unixd last saw on its channel, how many wait on them, whether the monitor watches them; and the TUN files.
/// DIAGNOSTIC: sendto, recvfrom, sendmsg, recvmsg, sendmmsg calls and messages, recvmmsg calls and messages, ONET
/// sends (12), receives (13) and receives that found nothing, since the last report.
const PERF_KINDS: usize = 11;
pub(super) static PERF: [AtomicU64; PERF_KINDS] = [const { AtomicU64::new(0) }; PERF_KINDS];
fn diag_report() {
    let now = time::now_ns();
    let last = DIAG_LAST.load(Ordering::Relaxed);
    if now.saturating_sub(last) < 5_000_000_000
        || DIAG_LAST.compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed).is_err()
    {
        return;
    }
    let sockets: Vec<Arc<Socket>> = {
        let mut all = DIAG_SOCKETS.lock();
        all.retain(|w| w.strong_count() != 0);
        all.iter().filter_map(alloc::sync::Weak::upgrade).collect()
    };
    let mut line = alloc::format!("unixd: DIAG {} ms", (now - last) / 1_000_000);
    for (i, s) in sockets.iter().enumerate() {
        let [requests, again_read, again_write] = s.diag.each_ref().map(|c| c.swap(0, Ordering::Relaxed));
        if requests == 0 && again_read == 0 && again_write == 0 {
            continue;
        }
        let (bits, actual, waiters, watched) = s.endpoint.signals().diag();
        line.push_str(&alloc::format!(
            " | udp{i} req {requests} again r {again_read} w {again_write} bits {bits:#x} actual {actual:#x} waiters {waiters} watched {watched} busy {} dead {}",
            s.busy.with(|b| *b),
            s.dead.load(Ordering::Relaxed)
        ));
    }
    let p: [u64; PERF_KINDS] = core::array::from_fn(|i| PERF[i].swap(0, Ordering::Relaxed));
    line.push_str(&alloc::format!(
        " | calls sendto {} recvfrom {} sendmsg {} recvmsg {} sendmmsg {}/{} recvmmsg {}/{} rpc-send {} rpc-recv {} rpc-recv-again {}",
        p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8], p[9], p[10]
    ));
    line.push_str(&super::tun::diag());
    line.push_str(&super::super::diag_syscalls());
    crate::println!("{line}");
}
/// A new channel to netd's ONET service: `ONET`, `kind` and three zero bytes, then `payload`, with the other end. This end.
pub(super) fn open(kind: u8, payload: &[u8]) -> Result<Arc<ChannelEnd>, Errno> {
    let service = SERVICE.lock().clone().ok_or(EAFNOSUPPORT)?;
    let (endpoint, b) = ChannelEnd::try_pair().map_err(|_| ENOMEM)?;
    let mut request = alloc::vec![b'O', b'N', b'E', b'T', kind, 0, 0, 0];
    request.extend_from_slice(payload);
    service
        .write(Message::new(request, alloc::vec![Entry::new(Object::Channel(b))]))
        .map_err(|_| EAGAIN)?;
    Ok(endpoint)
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
/// Linux's `struct tcp_info` through `tcpi_snd_wnd` (include/uapi/linux/tcp.h), as kernels before `tcpi_rcv_wnd`
/// returned it. Programs pass their own size and read what was filled.
const TCP_INFO_BYTES: usize = 232;
/// Netd's TCP info record (ONET opcode 18) as `struct tcp_info`: zero, then what the record has. `tcpi_retransmits`
/// stays 0: Linux counts unrecovered timeouts of the current segment there, which netd doesn't report; the total is
/// `tcpi_total_retrans`. Counters wrap at 32 bits, as Linux's do.
fn linux_tcp_info(record: &[u8]) -> Option<[u8; TCP_INFO_BYTES]> {
    if record.len() < 56 {
        return None;
    }
    let u32_at = |at: usize| u32::from_le_bytes(record[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(record[at..at + 8].try_into().unwrap());
    let mut info = [0; TCP_INFO_BYTES];
    info[0] = record[0]; // tcpi_state
    info[1] = record[1]; // tcpi_ca_state
    for (offset, value) in [
        (8, u32_at(4)),           // tcpi_rto
        (16, u32_at(16)),         // tcpi_snd_mss
        (20, u32_at(20)),         // tcpi_rcv_mss
        (68, u32_at(8)),          // tcpi_rtt
        (72, u32_at(12)),         // tcpi_rttvar
        (76, u32_at(28)),         // tcpi_snd_ssthresh
        (80, u32_at(24)),         // tcpi_snd_cwnd
        (100, u64_at(32) as u32), // tcpi_total_retrans
        (136, u64_at(40) as u32), // tcpi_segs_out
        (140, u64_at(48) as u32), // tcpi_segs_in
    ] {
        info[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    Some(info)
}
/// Which Linux socket: AF_INET stream or datagram, or ICMP echo as a ping socket (SOCK_DGRAM, IPPROTO_ICMP) or a raw
/// one (SOCK_RAW, IPPROTO_ICMP). Both ICMP kinds are netd echo sockets; a raw one gets its identifier from the first
/// request the program sends, and its replies with an IPv4 header in front.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Tcp,
    Udp,
    Ping,
    Raw,
}
/// ICMP echo request and its header, the only ICMP messages these sockets send.
const ECHO_REQUEST: u8 = 8;
const ICMP_HEADER: usize = 8;
const IPV4_HEADER: usize = 20;
/// The IPv4 header in front of a reply a raw socket reads, as Linux's would be. Netd doesn't say what the reply's TTL
/// was; 64 is what Linux and Netstack3 send with.
fn ipv4_header(source: &[u8], destination: &[u8], length: usize) -> [u8; IPV4_HEADER] {
    let mut h = [0u8; IPV4_HEADER];
    h[0] = 0x45;
    h[2..4].copy_from_slice(&((IPV4_HEADER + length).min(0xffff) as u16).to_be_bytes());
    h[8] = 64;
    h[9] = 1;
    h[12..16].copy_from_slice(source);
    h[16..20].copy_from_slice(destination);
    let mut sum = 0u32;
    for pair in h.chunks_exact(2) {
        sum += u32::from(u16::from_be_bytes([pair[0], pair[1]]));
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    h[10..12].copy_from_slice(&(!(sum as u16)).to_be_bytes());
    h
}
pub struct Socket {
    endpoint: Arc<ChannelEnd>,
    /// Held while a request is written.
    busy: WaitCell<bool>,
    /// Requests written and replies read. netd answers in order, so a request's reply is the one after those of the
    /// requests before it: a receive needn't wait for a send's reply to go in, only to come back.
    turn: WaitCell<(u64, u64)>,
    dead: AtomicBool,
    /// `SO_RCVTIMEO` and `SO_SNDTIMEO` in nanoseconds. Zero means wait forever.
    read_timeout: AtomicU64,
    write_timeout: AtomicU64,
    /// Which options in `option_bit` a program has turned on. Nothing acts on them; they read back as on Linux.
    options: core::sync::atomic::AtomicU32,
    /// SO_SNDBUF and SO_RCVBUF as a program set them, or zero. netd sizes its own windows (up to `BUFFER_DEFAULT`);
    /// these read back doubled, as on Linux, so programs that set them (iperf3) go on.
    buffers: [AtomicU64; 2],
    /// SO_MARK, which root may set. Only policy routing reads a mark, and netd has none, so it changes nothing, as on a
    /// Linux machine without fwmark rules; tailscaled marks its own sockets this way when it runs with a TUN device.
    mark: core::sync::atomic::AtomicU32,
    /// DIAGNOSTIC: requests, and try-agains of reads and of writes, since the last report.
    diag: [AtomicU64; 3],
    kind: Kind,
    /// Anything but TCP: whole messages, each sent to and received from an address.
    datagram: bool,
    /// A connected datagram socket's peer, which the kernel keeps.
    peer: Mutex<Option<Vec<u8>>>,
    /// Accepted from another machine: bytes read from or sent to it are remote traffic (qemu::remote_traffic).
    remote: AtomicBool,
    /// A raw socket's bound address, which netd hears with the first request's identifier; `bound` once it has.
    raw_local: Mutex<Option<Vec<u8>>>,
    bound: AtomicBool,
}
struct Guard<'a>(&'a WaitCell<bool>);
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.update(|v| *v = false);
    }
}
impl Socket {
    pub(super) fn with_endpoint(endpoint: Arc<ChannelEnd>, kind: Kind) -> Self {
        Self {
            endpoint,
            busy: WaitCell::new(false),
            turn: WaitCell::new((0, 0)),
            dead: AtomicBool::new(false),
            read_timeout: AtomicU64::new(0),
            write_timeout: AtomicU64::new(0),
            options: core::sync::atomic::AtomicU32::new(0),
            buffers: [AtomicU64::new(0), AtomicU64::new(0)],
            mark: core::sync::atomic::AtomicU32::new(0),
            diag: Default::default(),
            kind,
            datagram: kind != Kind::Tcp,
            peer: Mutex::new(None),
            remote: AtomicBool::new(false),
            raw_local: Mutex::new(None),
            bound: AtomicBool::new(false),
        }
    }
    fn icmp(&self) -> bool {
        matches!(self.kind, Kind::Ping | Kind::Raw)
    }
    fn new(kind: Kind) -> Result<Arc<Self>, Errno> {
        let endpoint = open(
            match kind {
                Kind::Tcp => 1,
                Kind::Udp => 2,
                Kind::Ping | Kind::Raw => 3,
            },
            &[],
        )?;
        let socket = Arc::new(Self::with_endpoint(endpoint, kind));
        if kind == Kind::Udp {
            DIAG_SOCKETS.lock().push(Arc::downgrade(&socket));
        }
        socket.rpc(0, &[])?;
        Ok(socket)
    }
    pub(super) fn endpoint(&self) -> &Arc<ChannelEnd> {
        &self.endpoint
    }
    pub(super) fn dead(&self) -> bool {
        self.dead.load(Ordering::Acquire)
    }
    pub(super) fn rpc(&self, op: u32, bytes: &[u8]) -> Result<Message, Errno> {
        self.diag[0].fetch_add(1, Ordering::Relaxed);
        diag_report();
        if self.dead.load(Ordering::Acquire) {
            return Err(5);
        }
        let deadline = time::tsc_at_ns(time::now_ns() + 2_000_000_000);
        let mut request = op.to_le_bytes().to_vec();
        request.extend_from_slice(bytes);
        // Requests go in one at a time, and at most `MOST_OUTSTANDING` wait for replies.
        let ticket = {
            self.busy
                .wait_uninterruptible(deadline, |busy| (!*busy).then(|| *busy = true))
                .map_err(|_| EINTR)?;
            let _guard = Guard(&self.busy);
            let ticket = self
                .turn
                .wait_uninterruptible(deadline, |(written, read)| {
                    (*written - *read < MOST_OUTSTANDING).then(|| {
                        *written += 1;
                        *written - 1
                    })
                })
                .map_err(|_| EINTR)?;
            if self.endpoint.write(Message::new(request, Vec::new())).is_err() {
                // No reply will come for it, so none for those after it can be told from it.
                self.dead.store(true, Ordering::Release);
                self.turn.update(|(_, read)| *read += 1);
                return Err(EPIPE);
            }
            ticket
        };
        // This one's reply comes once those before it have theirs.
        let turn = self.turn.wait_uninterruptible(deadline, |(_, read)| {
            (*read == ticket || self.dead.load(Ordering::Acquire)).then_some(())
        });
        let reply = match turn.ok().filter(|_| !self.dead.load(Ordering::Acquire)) {
            Some(()) => self.endpoint.read_reply(dross_abi::MSG_BYTES, 1, deadline),
            None => Err(ReadError::PeerClosed),
        };
        self.turn.update(|(_, read)| *read += 1);
        let reply = match reply {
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
            5 | 13 | 17 | 20 => SOCKET_READABLE | SOCKET_ERROR | SOCKET_HANGUP,
            _ => SOCKET_WRITABLE | SOCKET_ERROR | SOCKET_HANGUP,
        };
        loop {
            let result = self.rpc(op, bytes);
            match op {
                12 | 19 => PERF[8].fetch_add(1, Ordering::Relaxed),
                13 | 20 => PERF[9].fetch_add(1, Ordering::Relaxed),
                _ => 0,
            };
            if (op == 13 || op == 20) && result.as_ref().is_err_and(|&e| e == EAGAIN) {
                PERF[10].fetch_add(1, Ordering::Relaxed);
            }
            if result.as_ref().is_err_and(|&e| e == EAGAIN) {
                self.diag[if matches!(op, 4 | 5 | 13 | 17) { 1 } else { 2 }].fetch_add(1, Ordering::Relaxed);
            }
            match result {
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
        if self.icmp() {
            // Only echo requests: the kernel sends other ICMP messages itself.
            if bytes.len() < ICMP_HEADER || bytes[0] != ECHO_REQUEST || bytes[1] != 0 {
                return Err(EINVAL);
            }
            if self.kind == Kind::Raw && !self.bound.load(Ordering::Acquire) {
                // The program matches replies by the identifier it chose, so the socket takes that one.
                let mut local = self.raw_local.lock();
                if !self.bound.load(Ordering::Acquire) {
                    let mut name = local.clone().unwrap_or_else(|| {
                        let mut any = alloc::vec![0u8; 16];
                        any[0] = 2;
                        any
                    });
                    name[2..4].copy_from_slice(&bytes[4..6]);
                    self.rpc(1, &name)?;
                    self.bound.store(true, Ordering::Release);
                    *local = None;
                }
            }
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
        // A raw socket's reader wants an IPv4 header first, which this makes.
        let room = if self.kind == Kind::Raw {
            len.saturating_sub(IPV4_HEADER)
        } else {
            len
        };
        let mut request = (room.min(60 * 1024) as u32).to_le_bytes().to_vec();
        request.extend_from_slice(&u32::from(peek).to_le_bytes());
        let peer = self.peer.lock().clone();
        // An echo reply comes with the address it was sent to, after its sender's.
        let (op, data) = if self.icmp() { (17, 40) } else { (13, 24) };
        loop {
            let reply = self.retry(op, &request, nonblocking, &self.read_timeout)?;
            let address = reply.bytes.get(8..24).ok_or(5i64)?.to_vec();
            let message = reply.bytes.get(data..).ok_or(5i64)?;
            // An ICMP socket's peer is only an address: the port it was given means nothing.
            let other = |peer: &Vec<u8>| {
                if self.icmp() {
                    peer[4..8] != address[4..8]
                } else {
                    *peer != address
                }
            };
            if peer.as_ref().is_some_and(other) {
                // Peeking would find the same one again, so take it to get past it.
                if peek {
                    let mut take = request.clone();
                    take[4..].fill(0);
                    let _ = self.rpc(op, &take);
                }
                continue;
            }
            if self.kind == Kind::Raw {
                let mut packet =
                    ipv4_header(&address[4..8], &reply.bytes[28..32], message.len()).to_vec();
                packet.extend_from_slice(message);
                packet.truncate(len);
                return Ok((address, packet));
            }
            return Ok((address, message.to_vec()));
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
        let data = self.retry(5, &request, nonblocking, &self.read_timeout)?.bytes[8..].to_vec();
        if !data.is_empty() && self.remote.load(Ordering::Relaxed) {
            crate::qemu::remote_traffic();
        }
        Ok(data)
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
        let written = u64::from_le_bytes(reply.bytes[..8].try_into().unwrap()) as usize;
        // Sent and accepted by the network service: on a dead link its buffers fill and this stops.
        if written != 0 && self.remote.load(Ordering::Relaxed) {
            crate::qemu::remote_traffic();
        }
        Ok(written)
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
    /// The default route's next hop, zero if none.
    pub gateway: [u8; 4],
}
pub(super) fn interface() -> Option<Interface> {
    let reply = Socket::new(Kind::Udp).ok()?.rpc(14, &[]).ok()?;
    let info: &[u8; 20] = reply.bytes.get(8..)?.try_into().ok()?;
    Some(Interface {
        mac: info[..6].try_into().ok()?,
        up: info[6] != 0,
        prefix: info[7],
        mtu: u32::from_le_bytes(info[8..12].try_into().ok()?),
        address: info[12..16].try_into().ok()?,
        gateway: info[16..20].try_into().ok()?,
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
/// A peer address (sockaddr_in or sockaddr_in6) that isn't this machine's loopback.
fn remote_peer(address: &[u8]) -> bool {
    match address.get(..2).map(|f| u16::from_le_bytes([f[0], f[1]])) {
        Some(2) => address.get(4).is_some_and(|&first| first != 127),
        Some(10) => address.get(8..24).is_some_and(|ip| {
            let loopback = ip[..15].iter().all(|&b| b == 0) && ip[15] == 1;
            let mapped_loopback = ip[..10].iter().all(|&b| b == 0) && ip[10..12] == [0xff, 0xff] && ip[12] == 127;
            !loopback && !mapped_loopback
        }),
        _ => false,
    }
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
            let kind = match (a[1] & 15, a[2]) {
                (1, 0 | 6) => Kind::Tcp,
                (2, 0 | 17) => Kind::Udp,
                // Ping sockets are for everyone, as if net.ipv4.ping_group_range held every group.
                (2, 1) => Kind::Ping,
                (3, 1) if state(p).credentials.lock().uid[1] == 0 => Kind::Raw,
                (3, _) if state(p).credentials.lock().uid[1] != 0 => return Err(EPERM),
                _ => return Err(93),
            };
            linux(p).files.insert(
                super::super::fs::File::new(
                    super::super::fs::Kind::Net(Socket::new(kind)?),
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
    match n {
        44 => PERF[0].fetch_add(1, Ordering::Relaxed),
        45 => PERF[1].fetch_add(1, Ordering::Relaxed),
        46 => PERF[2].fetch_add(1, Ordering::Relaxed),
        47 => PERF[3].fetch_add(1, Ordering::Relaxed),
        307 => PERF[4].fetch_add(1, Ordering::Relaxed),
        299 => PERF[6].fetch_add(1, Ordering::Relaxed),
        _ => 0,
    };
    let socket = get(p, a[0])?;
    let file = linux(p).files.get(a[0] as i32)?;
    let nb = file.nonblocking();
    match n {
        299 | 307 => many(p, n, a),
        49 if socket.kind == Kind::Raw => {
            // Bound for real at the first send, which brings the identifier.
            let address = address(p, a[1], a[2])?;
            if socket.bound.load(Ordering::Acquire) {
                return Err(EINVAL);
            }
            *socket.raw_local.lock() = Some(address);
            Ok(0)
        }
        // A ping socket's port is its ICMP identifier, which needs no privilege.
        49 if socket.kind == Kind::Ping => {
            socket.rpc(1, &address(p, a[1], a[2])?)?;
            Ok(0)
        }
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
            let remote = remote_peer(&reply.bytes[8..]);
            if remote {
                crate::qemu::remote_traffic();
            }
            let endpoint = match reply.handles.into_iter().next().map(|e| e.object) {
                Some(Object::Channel(ch)) => ch,
                _ => return Err(5),
            };
            let accepted = Arc::new(Socket::with_endpoint(endpoint, Kind::Tcp));
            accepted.remote.store(remote, Ordering::Relaxed);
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
            } else if (a[1], a[2]) == (1, 36) {
                // SO_MARK
                if state(p).credentials.lock().uid[1] != 0 {
                    return Err(EPERM);
                }
                if a[4] < 4 {
                    return Err(EINVAL);
                }
                socket.mark.store(read_u32(p, a[3])?, Ordering::Relaxed);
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
            if (a[1], a[2]) == (6, 11) && socket.kind == Kind::Tcp {
                // TCP_INFO: as Linux, a negative length is EINVAL, a short one gets the start of the struct.
                let len = read_u32(p, a[4])? as i32;
                if len < 0 {
                    return Err(EINVAL);
                }
                let reply = socket.rpc(18, &[])?;
                let info = linux_tcp_info(&reply.bytes[8..]).ok_or(EIO)?;
                let len = (len as usize).min(info.len());
                write_u32(p, a[4], len as u32)?;
                write_user(p, a[3], &info[..len])?;
                return Ok(0);
            }
            let value: u32 = if a[1] == 1 && a[2] == 4 {
                let reply = socket.rpc(11, &[])?;
                u64::from_le_bytes(reply.bytes[..8].try_into().unwrap()) as u32
            } else if a[1] == 1 && a[2] == 3 {
                match socket.kind {
                    Kind::Tcp => 1,
                    Kind::Udp | Kind::Ping => 2,
                    Kind::Raw => 3,
                }
            } else if let Some(which) = buffer_option(a[1], a[2]) {
                match socket.buffers[which].load(Ordering::Relaxed) {
                    0 => BUFFER_DEFAULT as u32,
                    set => (set * 2).min(u64::from(u32::MAX)) as u32,
                }
            } else if a[1] == 1 && a[2] == 36 {
                socket.mark.load(Ordering::Relaxed)
            } else if a[1] == 1 && a[2] == 39 {
                2
            } else if a[1] == 1 && a[2] == 38 {
                match socket.kind {
                    Kind::Tcp => 6,
                    Kind::Udp => 17,
                    Kind::Ping | Kind::Raw => 1,
                }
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
    // An unconnected UDP socket's messages go to netd in one request each way (ONET 19 and 20), not one apiece.
    let socket = get(p, a[0])?;
    if socket.kind == Kind::Udp && socket.peer.lock().is_none() && a[3] & 2 == 0 {
        let nonblocking = linux(p).files.get(a[0] as i32)?.nonblocking() || a[3] & MSG_DONTWAIT != 0;
        if n == 307 {
            return send_many(p, &socket, a[1], a[2].min(UIO_MAXIOV), stride, nonblocking);
        }
        // Linux's blocking recvmmsg waits for all of them unless MSG_WAITFORONE; that one stays below.
        if a[4] == 0 && (nonblocking || a[3] & MSG_WAITFORONE != 0) {
            return receive_many(p, &socket, a[1], a[2].min(UIO_MAXIOV), stride, nonblocking);
        }
    }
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
        PERF[if n == 299 { 7 } else { 5 }].fetch_add(1, Ordering::Relaxed);
        done += 1;
        if deadline.is_some_and(|deadline| time::now_ns() >= deadline) {
            break;
        }
    }
    Ok(done)
}

/// The most one ONET 19 request carries: netd's channel takes 64 KiB a message.
const MANY_BYTES: usize = 60 * 1024;

/// sendmmsg on an unconnected UDP socket: as many of the messages as fit in one ONET 19 request, which netd sends in
/// turn. How many went, as sendmmsg says it.
fn send_many(p: &Process, socket: &Socket, vec: u64, count: u64, stride: u64, nonblocking: bool) -> R {
    let mut request = Vec::new();
    request.extend_from_slice(&0u32.to_le_bytes());
    let mut taken = 0u32;
    for i in 0..count {
        let bytes = read_user(p, vec + i * stride, super::super::abi::MSGHDR_BYTES as u64)?;
        let header = super::super::abi::MessageHeader::decode(&bytes).ok_or(EINVAL)?;
        if header.name == 0 {
            // Unconnected: there is nowhere to send it.
            if taken == 0 {
                return Err(89);
            }
            break;
        }
        let mut to = address(p, header.name, header.name_len as u64)?;
        if to[4..8] == [0; 4] {
            to[4..8].copy_from_slice(&[127, 0, 0, 1]);
        }
        let data = gather_at_most(p, &read_iov(p, header.iov, header.iov_len)?, MANY_BYTES as u64)?;
        if taken > 0 && request.len() + 20 + data.len() > MANY_BYTES {
            break;
        }
        request.extend_from_slice(&to);
        request.extend_from_slice(&(data.len() as u32).to_le_bytes());
        request.extend_from_slice(&data);
        taken += 1;
    }
    request[..4].copy_from_slice(&taken.to_le_bytes());
    let reply = socket.retry(19, &request, nonblocking, &socket.write_timeout)?;
    let sent = u64::from_le_bytes(reply.bytes[..8].try_into().unwrap()).min(u64::from(taken));
    // Each sent message's length, as sendmsg would have said it.
    let mut rest = &request[4..];
    for i in 0..sent {
        let length = u32::from_le_bytes(rest[16..20].try_into().unwrap());
        write_u32(p, vec + i * stride + super::super::abi::MSGHDR_BYTES as u64, length)?;
        rest = &rest[20 + length as usize..];
    }
    PERF[5].fetch_add(sent, Ordering::Relaxed);
    Ok(sent)
}

/// recvmmsg on an unconnected UDP socket with no timeout: what netd has queued, up to `count`, in one ONET 20 request,
/// waiting for the first unless nonblocking. Each message gets its sender and its bytes, cut to its buffers (MSG_TRUNC).
fn receive_many(p: &Process, socket: &Socket, vec: u64, count: u64, stride: u64, nonblocking: bool) -> R {
    let count = count.min(64);
    if count == 0 {
        return Ok(0);
    }
    // The headers are read in one go and written back in one go: each is a copy between address spaces.
    let mut table = read_user(p, vec, count * stride)?;
    let at = |i: usize| i * stride as usize;
    let mut headers = Vec::new();
    let mut each = 0;
    for i in 0..count as usize {
        let header = super::super::abi::MessageHeader::decode(&table[at(i)..at(i) + super::super::abi::MSGHDR_BYTES])
            .ok_or(EINVAL)?;
        let iov = read_iov(p, header.iov, header.iov_len)?;
        let capacity = iov.iter().try_fold(0u64, |sum, &(_, len)| sum.checked_add(len)).ok_or(EINVAL)?;
        each = each.max(capacity);
        headers.push((header, iov, capacity));
    }
    let mut request = (headers.len() as u32).to_le_bytes().to_vec();
    request.extend_from_slice(&(each.min(MANY_BYTES as u64) as u32).to_le_bytes());
    let reply = socket.retry(20, &request, nonblocking, &socket.read_timeout)?;
    let got = u64::from_le_bytes(reply.bytes[..8].try_into().unwrap()).min(headers.len() as u64);
    let mut rest = reply.bytes.get(8..).ok_or(5i64)?;
    for (i, (header, iov, capacity)) in headers.iter().take(got as usize).enumerate() {
        let from = rest.get(..16).ok_or(5i64)?;
        let copied = u32::from_le_bytes(rest.get(16..20).ok_or(5i64)?.try_into().unwrap()) as usize;
        let whole = u32::from_le_bytes(rest.get(20..24).ok_or(5i64)?.try_into().unwrap()) as u64;
        let data = rest.get(24..24 + copied).ok_or(5i64)?;
        // As recvmsg: the sender cut to msg_namelen, which then says its whole length; no control data.
        let entry = &mut table[at(i)..at(i) + stride as usize];
        if header.name != 0 {
            write_user(p, header.name, &from[..(header.name_len as usize).min(from.len())])?;
            entry[8..12].copy_from_slice(&(from.len() as u32).to_le_bytes());
        }
        entry[40..48].fill(0);
        let taken = scatter(p, iov, &data[..data.len().min(*capacity as usize)])?;
        entry[48..52].copy_from_slice(&(if whole > taken as u64 { 0x20u32 } else { 0 }).to_le_bytes());
        entry[56..60].copy_from_slice(&(taken as u32).to_le_bytes());
        rest = &rest[24 + copied..];
    }
    write_user(p, vec, &table[..at(got as usize)])?;
    PERF[7].fetch_add(got, Ordering::Relaxed);
    Ok(got)
}

impl Drop for Socket {
    fn drop(&mut self) {
        crate::ipc::request_collection();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record as netd's opcode 18 sends it (ONET.md).
    fn record() -> [u8; 56] {
        let mut b = [0; 56];
        b[0] = 1;
        b[1] = 3;
        for (at, value) in [(4, 204_000u32), (8, 1_500), (12, 750), (16, 1448), (20, 536), (24, 10), (28, 0x7fff_ffff)] {
            b[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (at, value) in [(32, 7u64), (40, (1 << 32) + 5), (48, 9)] {
            b[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        b
    }
    fn u32_at(info: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(info[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn tcp_info_fields_land_at_linux_offsets() {
        let info = linux_tcp_info(&record()).unwrap();
        assert_eq!((info[0], info[1], info[2]), (1, 3, 0));
        let expected = [
            (8, 204_000),
            (16, 1448),
            (20, 536),
            (68, 1_500),
            (72, 750),
            (76, 0x7fff_ffff),
            (80, 10),
            (100, 7),
            (136, 5),
            (140, 9),
        ];
        for (at, value) in expected {
            assert_eq!(u32_at(&info, at), value, "offset {at}");
        }
        // Everything else is zero.
        let mut rest = info;
        rest[..2].fill(0);
        for (at, _) in expected {
            rest[at..at + 4].fill(0);
        }
        assert!(rest.iter().all(|&b| b == 0));
    }

    #[test]
    fn tcp_info_needs_a_whole_record() {
        assert!(linux_tcp_info(&record()[..55]).is_none());
        assert!(linux_tcp_info(&[]).is_none());
    }
}
