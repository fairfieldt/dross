//! Unix sockets (stream, datagram and seqpacket; paths in one namespace, no filesystem entries) with fd passing
//! (`SCM_RIGHTS`), and pipes, which are one-way streams.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use crate::compat::lock::Mutex;

use super::fs::{File, Kind, POLLERR, POLLHUP, POLLIN, POLLOUT};
use super::*;
use crate::sched::WaitCell;
mod gc;
#[cfg(feature = "audit-test")]
pub(super) fn audit_cycles() {
    gc::audit();
}
pub(super) fn has_deferred() -> bool {
    gc::has_deferred()
}
pub(super) fn reap_deferred() -> usize {
    gc::reap_deferred()
}
pub(super) fn collect_cycles() -> usize {
    gc::collect()
}
pub(super) struct CollectOnReturn;
impl Drop for CollectOnReturn {
    fn drop(&mut self) {
        if gc::needs_collection() {
            gc::collect();
        }
    }
}

const SOCK_STREAM: u32 = 1;
const SOCK_DGRAM: u32 = 2;
const SOCK_SEQPACKET: u32 = 5;
const SOCK_NONBLOCK: u32 = 0o4000;
const SOCK_CLOEXEC: u32 = 0o2000000;
const MSG_PEEK: u64 = 2;
const MSG_TRUNC: u64 = 0x20;
const MSG_DONTWAIT: u64 = 0x40;
const MSG_CMSG_CLOEXEC: u64 = 0x4000_0000;
/// Bytes a socket may hold unread before writers wait, and the most a pipe may be given.
const RX_LIMIT: usize = 8 << 20;
/// A new pipe's capacity: 1 MiB, the most Linux lets an unprivileged program ask for. Linux starts at 64 KiB, but here a
/// writer and reader then meet in unixd every 64 KiB, which cut throughput 3.6 times (results/linux-regr-20261109/pipebench).
const PIPE_DEFAULT: usize = 1 << 20;
/// The most one write puts in whole, as on Linux (pipe(7)).
const PIPE_BUF: usize = 4096;
/// Linux's per-message descriptor limit (include/net/scm.h).
pub(super) const MAX_RIGHTS: usize = 253;

struct Packet {
    _charge: crate::account::Charge,
    data: Vec<u8>,
    off: usize,
    fds: Vec<Arc<File>>,
}

struct Rx {
    _charge: crate::account::Charge,
    packets: VecDeque<Packet>,
    bytes: usize,
    /// The writer went away or shut down: reads end with EOF once the queue is empty.
    closed: bool,
}

/// Whether a socket option is `SO_SNDTIMEO` (true) or `SO_RCVTIMEO` (false).
fn timeout_option(level: u64, name: u64) -> Option<bool> {
    match (level, name) {
        (1, 20 | 66) => Some(false),
        (1, 21 | 67) => Some(true),
        _ => None,
    }
}

fn trim_packets(rx: &mut Rx) {
    let len = rx.packets.len();
    if len == 0 {
        rx.packets = VecDeque::new();
    } else if rx.packets.capacity() > len.saturating_mul(4) {
        let mut compact = VecDeque::new();
        if compact.try_reserve_exact(len).is_ok() {
            compact.append(&mut rx.packets);
            rx.packets = compact;
        }
    }
}

/// One end of a connected socket pair or pipe: it receives into `rx`, sends into the peer's.
pub struct Endpoint {
    ty: u32,
    rx: Arc<WaitCell<Rx>>,
    peer: Mutex<Weak<Endpoint>>,
    pipe: bool,
    /// A pipe's write end (its peer is the read end; a read end has no peer).
    writer: bool,
    /// Bytes this end may hold unread before writers wait. Both ends of a pipe share it.
    capacity: Arc<AtomicUsize>,
    /// `SO_RCVTIMEO` and `SO_SNDTIMEO` in nanoseconds. Zero means wait forever.
    read_timeout: AtomicU64,
    write_timeout: AtomicU64,
    peer_credentials: Mutex<Option<[u32; 3]>>,
}

/// A wait's deadline in the scheduler's clock for a timeout in nanoseconds.
fn wait_deadline(timeout: &AtomicU64) -> u64 {
    match timeout.load(Ordering::Relaxed) {
        0 => u64::MAX,
        ns => crate::time::tsc_at_ns(crate::time::now_ns().saturating_add(ns)),
    }
}

/// Reads a `struct timeval` socket option as nanoseconds.
pub(super) fn read_timeval(p: &Process, ptr: u64, len: u64) -> Result<u64, Errno> {
    if len < super::abi::CMSGHDR_BYTES as u64 {
        return Err(EINVAL);
    }
    let bytes = read_user(p, ptr, 16)?;
    let seconds = i64::from_le_bytes(bytes[..8].try_into().unwrap());
    let micros = i64::from_le_bytes(bytes[8..].try_into().unwrap());
    if !(0..1_000_000).contains(&micros) {
        return Err(33);
    }
    // A negative time means no timeout, as on Linux.
    if seconds < 0 {
        return Ok(0);
    }
    Ok((seconds as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(micros as u64 * 1000))
}

/// Writes nanoseconds as a `struct timeval` socket option.
pub(super) fn write_timeval(p: &Process, ptr: u64, len_ptr: u64, ns: u64) -> Result<u64, Errno> {
    if read_u32(p, len_ptr)? < 16 {
        return Err(EINVAL);
    }
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    bytes[8..].copy_from_slice(&(ns % 1_000_000_000 / 1000).to_le_bytes());
    write_user(p, ptr, &bytes)?;
    write_u32(p, len_ptr, 16)?;
    Ok(0)
}

impl Endpoint {
    fn new(
        ty: u32,
        pipe: bool,
        writer: bool,
        capacity: Arc<AtomicUsize>,
        charge: crate::account::Charge,
    ) -> Endpoint {
        Endpoint {
            ty,
            rx: Arc::new(WaitCell::new(Rx {
                _charge: charge,
                packets: VecDeque::new(),
                bytes: 0,
                closed: false,
            })),
            peer: Mutex::new(Weak::new()),
            pipe,
            writer,
            capacity,
            read_timeout: AtomicU64::new(0),
            write_timeout: AtomicU64::new(0),
            peer_credentials: Mutex::new(None),
        }
    }

    pub fn pair(ty: u32) -> Result<(Arc<Endpoint>, Arc<Endpoint>), Errno> {
        let mut charge = crate::account::current()
            .reserve(1024)
            .map_err(|_| ENOMEM)?;
        let a = Arc::new(Endpoint::new(
            ty,
            false,
            false,
            Arc::new(AtomicUsize::new(RX_LIMIT)),
            charge.split(512),
        ));
        let b = Arc::new(Endpoint::new(
            ty,
            false,
            false,
            Arc::new(AtomicUsize::new(RX_LIMIT)),
            charge,
        ));
        *a.peer.lock() = Arc::downgrade(&b);
        *b.peer.lock() = Arc::downgrade(&a);
        gc::endpoints(&a, &b)?;
        Ok((a, b))
    }

    /// (read end, write end).
    pub fn pipe() -> Result<(Arc<Endpoint>, Arc<Endpoint>), Errno> {
        let mut charge = crate::account::current()
            .reserve(1024)
            .map_err(|_| ENOMEM)?;
        let capacity = Arc::new(AtomicUsize::new(PIPE_DEFAULT));
        let r = Arc::new(Endpoint::new(
            SOCK_STREAM,
            true,
            false,
            capacity.clone(),
            charge.split(512),
        ));
        let w = Arc::new(Endpoint::new(SOCK_STREAM, true, true, capacity, charge));
        *w.peer.lock() = Arc::downgrade(&r);
        gc::endpoints(&r, &w)?;
        Ok((r, w))
    }

    pub fn is_pipe(&self) -> bool {
        self.pipe
    }

    /// Whether this end's queue has ended, for a FIFO, whose ends outlive those who have them open.
    pub fn set_closed(&self, closed: bool) {
        self.rx.update(|rx| rx.closed = closed);
    }

    pub fn pipe_capacity(&self) -> usize {
        self.capacity.load(Ordering::Relaxed)
    }

    /// Sets the capacity as Linux rounds it, a power of two of at least a page, and returns it. A writer already
    /// waiting goes on waiting for the reader.
    pub fn set_pipe_capacity(&self, size: u64) -> Result<usize, Errno> {
        if size > 1 << 31 {
            return Err(EINVAL);
        }
        let size = (size as usize).max(4096).next_power_of_two();
        if size > RX_LIMIT {
            return Err(1);
        }
        self.capacity.store(size, Ordering::Relaxed);
        Ok(size)
    }

    pub fn send(&self, data: &[u8], fds: Vec<Arc<File>>, nonblock: bool) -> Result<usize, Errno> {
        if self.pipe && !self.writer {
            return Err(EBADF);
        }
        if self.pipe && fds.is_empty() {
            return self.send_pipe(data, nonblock);
        }
        let _collect = CollectOnReturn;
        // Stream control messages need a byte; otherwise they can never be
        // received and must not retain descriptors indefinitely.
        if self.ty == SOCK_STREAM && data.is_empty() {
            return Ok(0);
        }
        let peer = self.peer.lock().clone();
        let deadline = if nonblock {
            0
        } else {
            wait_deadline(&self.write_timeout)
        };
        let bytes = core::mem::size_of::<Packet>()
            .checked_add(data.len())
            .and_then(|bytes| bytes.checked_add(fds.capacity() * core::mem::size_of::<Arc<File>>()))
            .ok_or(ENOMEM)?;
        let charge = crate::account::current()
            .reserve(bytes as u64)
            .map_err(|_| ENOMEM)?;
        let mut copied = Vec::new();
        copied.try_reserve_exact(data.len()).map_err(|_| ENOMEM)?;
        copied.extend_from_slice(data);
        let mut item = Some(Packet {
            _charge: charge,
            data: copied,
            off: 0,
            fds,
        });
        let n = data.len();
        let mut limit;
        loop {
            let waiting = {
                let _graph = gc::mutation();
                let peer = peer.upgrade().ok_or(EPIPE)?;
                limit = peer.capacity.load(Ordering::Relaxed);
                let result = peer.rx.with(|rx| {
                    if rx.closed {
                        return Err(EPIPE);
                    }
                    if (rx.bytes > 0 && rx.bytes.saturating_add(n) > limit)
                        || rx.packets.len() >= 4096
                    {
                        return Ok(false);
                    }
                    rx.packets.try_reserve(1).map_err(|_| ENOMEM)?;
                    let packet = item.take().unwrap();
                    gc::added_rights(packet.fds.len());
                    rx.bytes += n;
                    rx.packets.push_back(packet);
                    Ok(true)
                })?;
                (result, peer.rx.clone())
            };
            if waiting.0 {
                waiting.1.update(|_| {});
                return Ok(n);
            }
            // A blocked sender owns the wait cell, not the receiver endpoint.
            // Closing the last receiver therefore closes this queue and wakes us.
            waiting
                .1
                .wait(deadline, |rx| {
                    (rx.closed
                        || ((rx.bytes == 0 || rx.bytes.saturating_add(n) <= limit)
                            && rx.packets.len() < 4096))
                        .then_some(())
                })
                .map_err(|error| {
                    if error == WaitError::TimedOut {
                        EAGAIN
                    } else {
                        wait_errno(error)
                    }
                })?;
        }
    }

    /// A write to a pipe, as Linux makes it (pipe(7)): up to PIPE_BUF bytes go in whole once there is room for them;
    /// a larger write takes what room there is and waits for more. If the reader goes, or the wait ends, after some
    /// of it went in, the write returns how much did.
    fn send_pipe(&self, data: &[u8], nonblock: bool) -> Result<usize, Errno> {
        let peer = self.peer.lock().clone();
        let deadline = if nonblock {
            0
        } else {
            wait_deadline(&self.write_timeout)
        };
        let atomic = data.len() <= PIPE_BUF;
        let mut sent = 0;
        while sent < data.len() {
            let rest = data.len() - sent;
            let Some(reader) = peer.upgrade() else {
                return if sent > 0 { Ok(sent) } else { Err(EPIPE) };
            };
            let limit = reader.capacity.load(Ordering::Relaxed);
            let rx = reader.rx.clone();
            drop(reader);
            // The most this round can put in; the charge and copy are made before the queue is locked.
            let most = rest.min(limit);
            let charge = crate::account::current()
                .reserve((core::mem::size_of::<Packet>() + most) as u64)
                .map_err(|_| ENOMEM)?;
            let mut copied = Vec::new();
            copied.try_reserve_exact(most).map_err(|_| ENOMEM)?;
            copied.extend_from_slice(&data[sent..sent + most]);
            let mut item = Some((charge, copied));
            let graph = gc::mutation();
            let put = rx.with(|rx| {
                if rx.closed {
                    return Err(EPIPE);
                }
                let room = limit.saturating_sub(rx.bytes);
                let take = if atomic && room < rest { 0 } else { room.min(most) };
                if take == 0 || rx.packets.len() >= 4096 {
                    return Ok(0);
                }
                rx.packets.try_reserve(1).map_err(|_| ENOMEM)?;
                let (charge, mut copied) = item.take().unwrap();
                copied.truncate(take);
                rx.bytes += take;
                rx.packets.push_back(Packet {
                    _charge: charge,
                    data: copied,
                    off: 0,
                    fds: Vec::new(),
                });
                Ok(take)
            });
            drop(graph);
            match put {
                Ok(0) => {}
                Ok(take) => {
                    rx.update(|_| {});
                    sent += take;
                    continue;
                }
                Err(_) if sent > 0 => return Ok(sent),
                Err(error) => return Err(error),
            }
            drop(item);
            // A blocked writer owns the wait cell, not the reader: closing the last reader closes the queue and wakes it.
            let need = if atomic { rest } else { 1 };
            let waited = rx.wait(deadline, |rx| {
                (rx.closed || (limit.saturating_sub(rx.bytes) >= need && rx.packets.len() < 4096))
                    .then_some(())
            });
            match waited {
                Ok(()) => {}
                Err(_) if sent > 0 => return Ok(sent),
                Err(WaitError::TimedOut) => return Err(EAGAIN),
                Err(error) => return Err(wait_errno(error)),
            }
        }
        Ok(sent)
    }

    /// Receives up to `max` bytes and the fds of the packet they come from. Returns (data, fds, full length of
    /// the packet for datagram types).
    pub fn recv(
        &self,
        max: usize,
        flags: u64,
        nonblock: bool,
        _: bool,
    ) -> Result<(Vec<u8>, Vec<Arc<File>>, usize), Errno> {
        if self.pipe && self.writer {
            return Err(EBADF);
        }
        let _collect = CollectOnReturn;
        let peek = flags & MSG_PEEK != 0;
        let stream = self.ty == SOCK_STREAM;
        let deadline = if nonblock || flags & MSG_DONTWAIT != 0 {
            0
        } else {
            wait_deadline(&self.read_timeout)
        };
        let r = (|| loop {
            let attempt = {
                let _graph = gc::mutation();
                self.rx.with(|rx| {
                    if rx.packets.is_empty() {
                        // EOF once the writer is gone (its drop sets `closed`) or shut down.
                        return if rx.closed {
                            Some((Vec::new(), Vec::new(), 0))
                        } else {
                            None
                        };
                    }
                    if stream {
                        let mut out = Vec::new();
                        let mut fds = Vec::new();
                        let mut i = 0;
                        while out.len() < max && i < rx.packets.len() {
                            let pk = &mut rx.packets[i];
                            // fds arrive with the first byte of their packet; don't merge past a packet that has some.
                            if i > 0 && !pk.fds.is_empty() {
                                break;
                            }
                            let n = (max - out.len()).min(pk.data.len() - pk.off);
                            out.extend_from_slice(&pk.data[pk.off..pk.off + n]);
                            if !peek {
                                gc::removed_rights(pk.fds.len());
                                fds.append(&mut pk.fds);
                                pk.off += n;
                            }
                            i += 1;
                        }
                        if !peek {
                            rx.bytes -= out.len();
                            while rx.packets.front().is_some_and(|p| p.off == p.data.len()) {
                                rx.packets.pop_front();
                            }
                        }
                        if !peek {
                            trim_packets(rx);
                        }
                        let n = out.len();
                        Some((out, fds, n))
                    } else {
                        let pk = if peek { None } else { rx.packets.pop_front() };
                        let (data, fds) = match pk {
                            Some(p) => {
                                rx.bytes -= p.data.len();
                                gc::removed_rights(p.fds.len());
                                (p.data, p.fds)
                            }
                            None => (rx.packets.front().unwrap().data.clone(), Vec::new()),
                        };
                        let full = data.len();
                        if !peek {
                            trim_packets(rx);
                        }
                        Some((data[..full.min(max)].to_vec(), fds, full))
                    }
                })
            };
            if let Some(value) = attempt {
                return Ok(value);
            }
            self.rx.wait(deadline, |rx| {
                (!rx.packets.is_empty() || rx.closed).then_some(())
            })?;
        })();
        match r {
            Ok(v) => {
                // Writers waiting for room.
                if !peek {
                    self.rx.update(|_| {});
                }
                Ok(v)
            }
            Err(WaitError::TimedOut) => Err(EAGAIN),
            Err(e) => Err(wait_errno(e)),
        }
    }

    pub fn shutdown_read(&self) {
        let packets = {
            let _graph = gc::mutation();
            self.rx.with(|rx| {
                rx.closed = true;
                rx.bytes = 0;
                let packets = core::mem::take(&mut rx.packets);
                gc::removed_rights(packets.iter().map(|packet| packet.fds.len()).sum());
                packets
            })
        };
        self.rx.update(|_| {});
        drop(packets);
    }

    pub fn shutdown_write(&self) {
        if let Some(peer) = self.peer.lock().upgrade() {
            peer.rx.update(|r| r.closed = true);
        }
    }

    pub fn poll(&self, me: &Arc<dyn crate::sched::Waiter>, events: u16) -> u16 {
        // Only what was asked for counts as ready, or `me` wouldn't stay registered for what was.
        let asked = events | POLLERR | POLLHUP;
        let mut r = self.rx.poll(me, |rx| {
            let mut r = 0;
            if !rx.packets.is_empty() {
                r |= POLLIN;
            }
            if rx.closed {
                r |= POLLIN | POLLHUP;
            }
            r & asked
        });
        // Writable while the peer has room; a pipe's write end without its reader is an error.
        let peer = self.peer.lock().upgrade();
        if let Some(peer) = peer {
            if !self.pipe || self.writer {
                // A pipe is writable when a write of PIPE_BUF bytes would go in at once.
                let limit = peer.capacity.load(Ordering::Relaxed);
                let need = if self.pipe { PIPE_BUF } else { 1 };
                r |= peer.rx.poll(me, |rx| {
                    if rx.closed || (limit.saturating_sub(rx.bytes) >= need && rx.packets.len() < 4096) {
                        POLLOUT & asked
                    } else {
                        0
                    }
                });
            }
        } else if self.writer {
            r |= POLLERR;
        }
        r
    }

    pub fn unpoll(&self, me: &Arc<dyn crate::sched::Waiter>) {
        self.rx.unregister(me);
        if let Some(peer) = self.peer.lock().upgrade() {
            peer.rx.unregister(me);
        }
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        gc::retired();
        let packets = self.rx.update(|rx| {
            rx.closed = true;
            rx.bytes = 0;
            core::mem::take(&mut rx.packets)
        });
        gc::removed_rights(packets.iter().map(|packet| packet.fds.len()).sum());
        drop(packets);
        if let Some(peer) = self.peer.lock().upgrade() {
            peer.rx.update(|r| r.closed = true);
        }
    }
}

pub struct Listener {
    _charge: crate::account::Charge,
    ty: u32,
    path: String,
    node: Arc<super::unix::vfs::Node>,
    credentials: [u32; 3],
    queue: WaitCell<VecDeque<Arc<Endpoint>>>,
}

impl Listener {
    pub fn poll(&self, me: &Arc<dyn crate::sched::Waiter>) -> u16 {
        self.queue
            .poll(me, |q| if q.is_empty() { 0 } else { POLLIN })
    }

    pub fn unpoll(&self, me: &Arc<dyn crate::sched::Waiter>) {
        self.queue.unregister(me);
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        gc::retired();
        let mut ns = NAMES.lock();
        if ns.get(&self.path).is_some_and(|w| w.strong_count() == 0) {
            ns.remove(&self.path);
        }
    }
}

static NAMES: Mutex<BTreeMap<String, Weak<Listener>>> = Mutex::new(BTreeMap::new());

/// A socket that isn't connected yet.
pub enum State {
    Fresh { ty: u32 },
    Bound { ty: u32, path: String, node: Arc<super::unix::vfs::Node> },
}

fn read_path(p: &Process, addr: u64, len: u64) -> Result<String, Errno> {
    if len < 2 || len > 110 {
        return Err(EINVAL);
    }
    let b = read_user(p, addr, len)?;
    if u16::from_le_bytes([b[0], b[1]]) != 1 {
        return Err(EAFNOSUPPORT);
    }
    let raw = &b[2..];
    // Abstract sockets need a separate namespace and are not supported here.
    if raw.first() == Some(&0) { return Err(EAFNOSUPPORT); }
    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    if end == 0 { return Err(EINVAL); }
    let path = String::from_utf8(raw[..end].to_vec()).map_err(|_| EINVAL)?;
    Ok(super::unix::files::absolute(p, &path))
}
fn credentials(p: &Process) -> [u32; 3] {
    let c = super::unix::state(p).credentials.lock();
    [p.pid(), c.uid[1], c.gid[1]]
}

fn socket_type(f: &File) -> Option<u32> {
    match &f.kind {
        Kind::Socket(s) => Some(match &*s.lock() {
            State::Fresh { ty } | State::Bound { ty, .. } => *ty,
        }),
        Kind::Stream(e) => Some(e.ty),
        Kind::Listener(l) => Some(l.ty),
        _ => None,
    }
}

/// sendmsg/recvmsg's header.
struct MsgHdr {
    iov: Vec<(u64, u64)>,
    control: u64,
    controllen: u64,
}

fn read_msghdr(p: &Process, ptr: u64) -> Result<MsgHdr, Errno> {
    let bytes = read_user(p, ptr, super::abi::MSGHDR_BYTES as u64)?;
    let header = super::abi::MessageHeader::decode(&bytes).ok_or(EINVAL)?;
    Ok(MsgHdr {
        iov: read_iov(p, header.iov, header.iov_len)?,
        control: header.control,
        controllen: header.control_len,
    })
}

/// The fds of every SCM_RIGHTS message in a control buffer.
fn rights_in(p: &Process, control: u64, len: u64) -> Result<Vec<Arc<File>>, Errno> {
    let mut fds = Vec::new();
    if control == 0 || len < super::abi::CMSGHDR_BYTES as u64 {
        return Ok(fds);
    }
    let b = read_user(p, control, len.min(4096))?;
    let mut at = 0;
    while at + super::abi::CMSGHDR_BYTES <= b.len() {
        let clen = u64::from_le_bytes(b[at..at + 8].try_into().unwrap()) as usize;
        let (level, ty) = (
            i32::from_le_bytes(b[at + 8..at + 12].try_into().unwrap()),
            i32::from_le_bytes(b[at + 12..at + 16].try_into().unwrap()),
        );
        let Some(end) = at.checked_add(clen) else {
            return Err(EINVAL);
        };
        if clen < super::abi::CMSGHDR_BYTES || end > b.len() {
            break;
        }
        if level == 1 && ty == 1 {
            let count = (end - at - 16) / 4;
            if fds.len() + count > MAX_RIGHTS {
                return Err(EINVAL);
            }
            fds.try_reserve_exact(count).map_err(|_| ENOMEM)?;
            for c in b[at + 16..end].chunks_exact(4) {
                fds.push(
                    linux(p)
                        .files
                        .get(i32::from_le_bytes(c.try_into().unwrap()))?,
                );
            }
        }
        at += clen.next_multiple_of(super::abi::CMSG_ALIGN);
    }
    Ok(fds)
}

pub fn syscall(p: &Arc<Process>, n: u64, a: [u64; 6]) -> R {
    let _collect = CollectOnReturn;
    let files = &linux(p).files;
    let get = |fd: u64| files.get(fd as i32);
    match n {
        // socket
        41 => {
            if a[0] != 1 {
                return Err(EAFNOSUPPORT);
            }
            let ty = a[1] as u32;
            let base = ty & 0xf;
            if ![SOCK_STREAM, SOCK_DGRAM, SOCK_SEQPACKET].contains(&base) {
                return Err(EINVAL);
            }
            files.insert(
                File::new(
                    Kind::Socket(Mutex::new(State::Fresh { ty: base })),
                    ty & SOCK_NONBLOCK,
                ),
                ty & SOCK_CLOEXEC != 0,
            )
        }
        // socketpair
        53 => {
            if a[0] != 1 {
                return Err(EAFNOSUPPORT);
            }
            let ty = a[1] as u32;
            let (x, y) = Endpoint::pair(ty & 0xf)?;
            *x.peer_credentials.lock() = Some(credentials(p));
            *y.peer_credentials.lock() = Some(credentials(p));
            files
                .insert_pair(
                    File::new(Kind::Stream(x), ty & SOCK_NONBLOCK),
                    File::new(Kind::Stream(y), ty & SOCK_NONBLOCK),
                    ty & SOCK_CLOEXEC != 0,
                    |first, second| {
                        let mut bytes = [0u8; 8];
                        bytes[..4].copy_from_slice(&(first as u32).to_le_bytes());
                        bytes[4..].copy_from_slice(&(second as u32).to_le_bytes());
                        write_user(p, a[3], &bytes)
                    },
                )
                .map(|()| 0)
        }
        // bind
        49 => {
            let f = get(a[0])?;
            let path = read_path(p, a[1], a[2])?;
            let Kind::Socket(s) = &f.kind else {
                return Err(EINVAL);
            };
            let mut s = s.lock();
            let State::Fresh { ty } = *s else {
                return Err(EINVAL);
            };
            let path = super::unix::vfs::destination(p, &path)?;
            let mask = super::unix::state(p).mask.load(Ordering::Relaxed);
            let node = super::unix::vfs::create(p, &path, 0o140000 | (0o777 & !mask), Vec::new())
                .map_err(|e| if e == EEXIST { EADDRINUSE } else { e })?;
            *s = State::Bound { ty, path, node };
            Ok(0)
        }
        // listen: the fd becomes a listener in place.
        50 => {
            let f = get(a[0])?;
            let Kind::Socket(s) = &f.kind else {
                return if matches!(f.kind, Kind::Listener(_)) {
                    Ok(0)
                } else {
                    Err(EINVAL)
                };
            };
            let State::Bound { ty, path, node } = &*s.lock() else {
                return Err(EINVAL);
            };
            let charge = crate::account::current()
                .reserve(512 + path.capacity() as u64)
                .map_err(|_| ENOMEM)?;
            let l = Arc::new(Listener {
                _charge: charge,
                ty: *ty,
                path: path.clone(),
                node: node.clone(),
                credentials: credentials(p),
                queue: WaitCell::new(VecDeque::new()),
            });
            gc::listener(&l)?;
            let _graph = gc::mutation();
            NAMES.lock().insert(path.clone(), Arc::downgrade(&l));
            let nf = File::new(
                Kind::Listener(l),
                f.flags.load(core::sync::atomic::Ordering::Relaxed),
            );
            files.fds_replace(a[0] as i32, nf)?;
            Ok(0)
        }
        // accept, accept4
        43 | 288 => {
            let f = get(a[0])?;
            let Kind::Listener(l) = &f.kind else {
                return Err(EINVAL);
            };
            let e = loop {
                let endpoint = {
                    let _graph = gc::mutation();
                    l.queue.with(|queue| {
                        let endpoint = queue.pop_front();
                        if queue.is_empty() {
                            *queue = VecDeque::new();
                        }
                        endpoint
                    })
                };
                if let Some(endpoint) = endpoint {
                    break endpoint;
                }
                l.queue
                    .wait(if f.nonblocking() { 0 } else { u64::MAX }, |queue| {
                        (!queue.is_empty()).then_some(())
                    })
                    .map_err(|error| {
                        if error == WaitError::TimedOut {
                            EAGAIN
                        } else {
                            wait_errno(error)
                        }
                    })?;
            };
            // The peer is unnamed: an address of just the family.
            if a[1] != 0 && a[2] != 0 {
                write_user(p, a[1], &1u16.to_le_bytes())?;
                write_u32(p, a[2], 2)?;
            }
            let flags = if n == 288 { a[3] as u32 } else { 0 };
            files.insert(
                File::new(Kind::Stream(e), flags & SOCK_NONBLOCK),
                flags & SOCK_CLOEXEC != 0,
            )
        }
        // connect
        42 => {
            let f = get(a[0])?;
            let path = read_path(p, a[1], a[2])?;
            let (path, node) = super::unix::vfs::lookup_as(p, &path, true)?;
            super::unix::vfs::check(p, &node, 2)?;
            let Kind::Socket(s) = &f.kind else {
                return Err(EINVAL);
            };
            let ty = match &*s.lock() {
                State::Fresh { ty } | State::Bound { ty, .. } => *ty,
            };
            let (mine, theirs) = Endpoint::pair(ty)?;
            let _graph = gc::mutation();
            let l = NAMES
                .lock()
                .get(&path)
                .and_then(|w| w.upgrade())
                .ok_or(ECONNREFUSED)?;
            if !Arc::ptr_eq(&l.node, &node) { return Err(ECONNREFUSED); }
            *mine.peer_credentials.lock() = Some(l.credentials);
            *theirs.peer_credentials.lock() = Some(credentials(p));
            if l.ty != ty {
                return Err(ECONNREFUSED);
            }
            l.queue.update(|q| {
                q.try_reserve(1).map_err(|_| ENOMEM)?;
                q.push_back(theirs);
                Ok::<_, Errno>(())
            })?;
            let nf = File::new(
                Kind::Stream(mine),
                f.flags.load(core::sync::atomic::Ordering::Relaxed),
            );
            files.fds_replace(a[0] as i32, nf)?;
            Ok(0)
        }
        // sendto, sendmsg
        44 | 46 => {
            let f = get(a[0])?;
            let Kind::Stream(e) = &f.kind else {
                return Err(if socket_type(&f).is_some() {
                    ENOTCONN
                } else {
                    ENOTSOCK
                });
            };
            let (data, fds, flags) = if n == 44 {
                (read_user(p, a[1], a[2].min(16 << 20))?, Vec::new(), a[3])
            } else {
                let h = read_msghdr(p, a[1])?;
                (
                    gather(p, &h.iov)?,
                    rights_in(p, h.control, h.controllen)?,
                    a[2],
                )
            };
            e.send(&data, fds, f.nonblocking() || flags & MSG_DONTWAIT != 0)
                .map(|n| n as u64)
        }
        // recvfrom, recvmsg
        45 | 47 => {
            let f = get(a[0])?;
            let Kind::Stream(e) = &f.kind else {
                return Err(if socket_type(&f).is_some() {
                    ENOTCONN
                } else {
                    ENOTSOCK
                });
            };
            if n == 45 {
                let (data, _, full) = e.recv(a[2] as usize, a[3], f.nonblocking(), false)?;
                write_user(p, a[1], &data)?;
                if a[4] != 0 && a[5] != 0 {
                    write_u32(p, a[5], 0)?;
                }
                return Ok(if a[3] & MSG_TRUNC != 0 {
                    full
                } else {
                    data.len()
                } as u64);
            }
            let h = read_msghdr(p, a[1])?;
            let total = h
                .iov
                .iter()
                .try_fold(0u64, |sum, &(_, len)| sum.checked_add(len))
                .ok_or(EINVAL)?;
            if total > i64::MAX as u64 {
                return Err(EINVAL);
            }
            let (data, fds, full) = e.recv(total as usize, a[2], f.nonblocking(), false)?;
            scatter(p, &h.iov, &data)?;
            let mut out_flags = 0u32;
            if full > data.len() {
                out_flags |= MSG_TRUNC as u32;
            }
            let finish_header = |control_len: u64, flags: u32| -> Result<(), Errno> {
                write_u64(p, a[1] + 40, control_len)?;
                write_u32(p, a[1] + 48, flags)?;
                write_u32(p, a[1] + 8, 0)
            };
            // Reserve/copy/publish the entire descriptor group. An exhausted
            // table or failed copyout must not leave unreported descriptors.
            if !fds.is_empty() {
                let need = super::abi::CMSGHDR_BYTES as u64 + fds.len() as u64 * 4;
                if h.control != 0 && h.controllen >= need {
                    files.insert_group(&fds, a[2] & MSG_CMSG_CLOEXEC != 0, |slots| {
                        let mut control = [0u8; super::abi::CMSGHDR_BYTES + MAX_RIGHTS * 4];
                        control[..8].copy_from_slice(&need.to_le_bytes());
                        control[8..12].copy_from_slice(&1i32.to_le_bytes());
                        control[12..16].copy_from_slice(&1i32.to_le_bytes());
                        for (i, &fd) in slots.iter().enumerate() {
                            control[16 + i * 4..20 + i * 4]
                                .copy_from_slice(&(fd as u32).to_le_bytes());
                        }
                        write_user(p, h.control, &control[..need as usize])?;
                        finish_header(
                            need.next_multiple_of(super::abi::CMSG_ALIGN as u64)
                                .min(h.controllen),
                            out_flags,
                        )
                    })?;
                    return Ok(if a[2] & MSG_TRUNC != 0 {
                        full
                    } else {
                        data.len()
                    } as u64);
                }
                out_flags |= 8; // MSG_CTRUNC: the fds are dropped.
            }
            finish_header(0, out_flags)?;
            Ok(if a[2] & MSG_TRUNC != 0 {
                full
            } else {
                data.len()
            } as u64)
        }
        // shutdown
        48 => {
            let f = get(a[0])?;
            let Kind::Stream(e) = &f.kind else {
                return Err(ENOTCONN);
            };
            if a[1] > 2 {
                return Err(EINVAL);
            }
            if a[1] == 0 || a[1] == 2 {
                e.shutdown_read();
            }
            if a[1] == 1 || a[1] == 2 {
                e.shutdown_write();
            }
            Ok(0)
        }
        // getsockname, getpeername: an unnamed AF_UNIX address.
        51 | 52 => {
            let f = get(a[0])?;
            if socket_type(&f).is_none() {
                return Err(ENOTSOCK);
            }
            // A socket's own name; a peer's isn't kept, nor whether a name was abstract.
            let name = match &f.kind {
                Kind::Socket(s) if n == 51 => match &*s.lock() {
                    State::Bound { path, .. } => Some(path.clone()),
                    State::Fresh { .. } => None,
                },
                Kind::Listener(l) if n == 51 => Some(l.path.clone()),
                _ => None,
            };
            let mut address = 1u16.to_le_bytes().to_vec();
            if let Some(name) = name {
                address.extend_from_slice(name.as_bytes());
                address.push(0);
            }
            if a[1] != 0 && a[2] != 0 {
                let room = read_u32(p, a[2])? as usize;
                write_user(p, a[1], &address[..address.len().min(room)])?;
                write_u32(p, a[2], address.len() as u32)?;
            }
            Ok(0)
        }
        // setsockopt: timeouts kept, the rest accepted; getsockopt: timeouts, SO_TYPE and SO_ERROR
        // answered, the rest zero.
        54 => {
            let f = get(a[0])?;
            if let (Kind::Stream(e), Some(write)) = (&f.kind, timeout_option(a[1], a[2])) {
                let timeout = if write {
                    &e.write_timeout
                } else {
                    &e.read_timeout
                };
                timeout.store(read_timeval(p, a[3], a[4])?, Ordering::Relaxed);
            }
            Ok(0)
        }
        55 => {
            let f = get(a[0])?;
            if let (Kind::Stream(e), Some(write)) = (&f.kind, timeout_option(a[1], a[2])) {
                let timeout = if write {
                    &e.write_timeout
                } else {
                    &e.read_timeout
                };
                return write_timeval(p, a[3], a[4], timeout.load(Ordering::Relaxed));
            }
            if a[1] == 1 && a[2] == 17 {
                let Kind::Stream(endpoint) = &f.kind else { return Err(ENOTCONN); };
                let c = endpoint.peer_credentials.lock().ok_or(ENOTCONN)?;
                let bytes: Vec<u8> = c.into_iter().flat_map(u32::to_le_bytes).collect();
                let room = read_u32(p, a[4])? as usize;
                write_user(p, a[3], &bytes[..room.min(bytes.len())])?;
                write_u32(p, a[4], room.min(bytes.len()) as u32)?;
                return Ok(0);
            }
            let v = match (a[1], a[2]) {
                (1, 3) => socket_type(&f).ok_or(ENOTSOCK)?,
                _ => 0,
            };
            write_u32(p, a[3], v)?;
            write_u32(p, a[4], 4)?;
            Ok(0)
        }
        _ => Err(ENOSYS),
    }
}
