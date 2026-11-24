//! Process-local socket descriptions backed by delegated native network clients.
//! IDs are never native handles or Core file IDs. Readiness uses SocketExt.
use dross_rt::{abi::event, sys};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    net::{
        IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, TcpStream, ToSocketAddrs, UdpSocket,
    },
    os::dross::net::{SocketExt, TcpStreamExt},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering},
    },
};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Address {
    pub family: u16,
    pub port: u16,
    pub scope: u32,
    pub bytes: [u8; 16],
}
impl Address {
    fn decode(self) -> io::Result<SocketAddr> {
        match self.family {
            4 if self.scope == 0 => Ok(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(
                    self.bytes[0],
                    self.bytes[1],
                    self.bytes[2],
                    self.bytes[3],
                )),
                self.port,
            )),
            6 => Ok(SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::from(self.bytes),
                self.port,
                0,
                self.scope,
            ))),
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }
    fn encode(address: SocketAddr) -> Self {
        let mut out = Self {
            port: address.port(),
            ..Self::default()
        };
        match address {
            SocketAddr::V4(a) => {
                out.family = 4;
                out.bytes[..4].copy_from_slice(&a.ip().octets());
            }
            SocketAddr::V6(a) => {
                out.family = 6;
                out.scope = a.scope_id();
                out.bytes = a.ip().octets();
            }
        }
        out
    }
}
fn errno(error: io::Error) -> i32 {
    use io::ErrorKind::*;
    match error.kind() {
        WouldBlock => 11,
        TimedOut => 110,
        PermissionDenied => 13,
        Unsupported => 95,
        NotConnected => 107,
        AddrInUse => 98,
        AddrNotAvailable => 99,
        ConnectionRefused => 111,
        ConnectionReset => 104,
        ConnectionAborted => 103,
        InvalidInput => 22,
        NetworkUnreachable => 101,
        HostUnreachable => 113,
        OutOfMemory => 12,
        BrokenPipe => 32,
        NotFound => 2,
        Interrupted => 4,
        _ => 5,
    }
}
enum Stream {
    Pending { family: u16, datagram: bool },
    Listener(std::net::TcpListener),
    Wake(Wake),
    Tcp(TcpStream),
    Udp(UdpSocket),
}
struct Socket {
    stream: Mutex<Stream>,
    options: Mutex<BTreeMap<i32, u32>>,
    closed: AtomicBool,
    nonblocking: AtomicBool,
    read_timeout: AtomicU64,
    write_timeout: AtomicU64,
}
static SOCKETS: Mutex<BTreeMap<i32, Arc<Socket>>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicI32 = AtomicI32::new(1);
/// An explicitly typed socket registry entry, independently owned from file IDs
/// and native capabilities. Transferring it to C++ consumes this ownership.
pub struct SocketHandle(i32);
impl SocketHandle {
    pub fn as_raw(&self) -> i32 {
        self.0
    }
    pub fn into_raw(self) -> i32 {
        let value = self.0;
        core::mem::forget(self);
        value
    }
}
impl Drop for SocketHandle {
    fn drop(&mut self) {
        ladybird_dross_socket_close(self.0);
    }
}
pub fn adopt_tcp_stream(stream: TcpStream) -> io::Result<SocketHandle> {
    stream.set_nonblocking(true)?;
    insert(Stream::Tcp(stream), true)
        .map(SocketHandle)
        .map_err(io::Error::from_raw_os_error)
}
fn get(id: i32) -> Result<Arc<Socket>, i32> {
    SOCKETS.lock().unwrap().get(&id).cloned().ok_or(9)
}
fn insert(stream: Stream, nonblocking: bool) -> Result<i32, i32> {
    let id = NEXT
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| 24)?;
    let mut sockets = SOCKETS.lock().unwrap();
    if sockets.len() >= 4096 {
        return Err(24);
    }
    sockets.insert(
        id,
        Arc::new(Socket {
            stream: Mutex::new(stream),
            options: Mutex::new(BTreeMap::new()),
            closed: AtomicBool::new(false),
            nonblocking: AtomicBool::new(nonblocking),
            read_timeout: AtomicU64::new(0),
            write_timeout: AtomicU64::new(0),
        }),
    );
    Ok(id)
}
impl Socket {
    fn subscribe(&self, queue: u32, signals: u64, key: u64) -> io::Result<u64> {
        let signals = signals | event::PEER_CLOSED;
        match &*self.stream.lock().unwrap() {
            Stream::Tcp(s) => s.subscribe_readiness(queue, signals, key),
            Stream::Udp(s) => s.subscribe_readiness(queue, signals, key),
            Stream::Listener(s) => s.subscribe_readiness(queue, signals, key),
            Stream::Wake(wake) => sys::object_subscribe(
                dross_rt::Handle(queue),
                wake.read,
                event::READABLE | event::PEER_CLOSED,
                key,
            )
            .map_err(|e| io::Error::from_raw_os_error(super::errno(e))),
            Stream::Pending { .. } => Err(io::ErrorKind::NotConnected.into()),
        }
    }
    fn wait(&self, write: bool, deadline: u64) -> Result<bool, i32> {
        let queue = sys::event_queue_create(1).map_err(super::errno)?;
        let result = (|| {
            self.subscribe(
                queue.0,
                (if write {
                    event::SOCKET_WRITABLE
                } else {
                    event::SOCKET_READABLE
                }) | event::SOCKET_ERROR
                    | event::SOCKET_HANGUP,
                1,
            )
            .map_err(errno)?;
            loop {
                if self.closed.load(Ordering::Acquire) {
                    return Err(9);
                }
                match sys::event_queue_wait(queue, deadline.min(sys::after_ms(10))) {
                    Ok(_) => return Ok(true),
                    Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {
                        if sys::clock() >= deadline {
                            return Ok(false);
                        }
                    }
                    Err(e) => return Err(super::errno(e)),
                }
            }
        })();
        let _ = sys::close(queue);
        result
    }
    fn deadline(&self, write: bool) -> u64 {
        let ns = if write {
            &self.write_timeout
        } else {
            &self.read_timeout
        }
        .load(Ordering::Relaxed);
        if ns == 0 {
            u64::MAX
        } else {
            sys::clock().saturating_add(ns)
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_dross_socket_connect(
    address: *const Address,
    datagram: bool,
    nonblocking: bool,
) -> i32 {
    if address.is_null() {
        return -22;
    }
    let result = (|| {
        let address = unsafe { *address }.decode().map_err(errno)?;
        let stream = if datagram {
            let bind = SocketAddr::new(
                if address.is_ipv4() {
                    Ipv4Addr::UNSPECIFIED.into()
                } else {
                    Ipv6Addr::UNSPECIFIED.into()
                },
                0,
            );
            let socket = UdpSocket::bind(bind).map_err(errno)?;
            socket.connect(address).map_err(errno)?;
            socket.set_nonblocking(true).map_err(errno)?;
            Stream::Udp(socket)
        } else {
            Stream::Tcp(TcpStream::connect_nonblocking(&address).map_err(errno)?)
        };
        let id = insert(stream, nonblocking)?;
        if !datagram && !nonblocking {
            let socket = get(id)?;
            let connected = (|| {
                if !socket.wait(true, sys::after_ms(30_000))? {
                    return Err(110);
                }
                let guard = socket.stream.lock().unwrap();
                let Stream::Tcp(stream) = &*guard else {
                    unreachable!()
                };
                if let Some(error) = stream.socket_error().map_err(errno)? {
                    return Err(errno(error));
                }
                stream.peer_addr().map_err(errno)?;
                Ok(())
            })();
            if let Err(error) = connected {
                ladybird_dross_socket_close(id);
                return Err(error);
            }
        }
        Ok(id)
    })();
    result.unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_close(id: i32) -> i32 {
    let Some(socket) = SOCKETS.lock().unwrap().remove(&id) else {
        return -9;
    };
    socket.closed.store(true, Ordering::Release);
    if let Stream::Tcp(s) = &*socket.stream.lock().unwrap() {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_subscribe(
    queue: u32,
    id: i32,
    signals: u64,
    key: u64,
) -> i64 {
    get(id)
        .and_then(|s| s.subscribe(queue, signals, key).map_err(errno))
        .map(|s| s as i64)
        .unwrap_or_else(|e| -i64::from(e))
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_wait(id: i32, write: bool, timeout_ms: i32) -> i32 {
    let deadline = if timeout_ms < 0 {
        u64::MAX
    } else {
        sys::after_ms(timeout_ms as u64)
    };
    get(id)
        .and_then(|s| s.wait(write, deadline))
        .map(i32::from)
        .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_blocking(id: i32, blocking: bool) -> i32 {
    get(id)
        .map(|s| {
            s.nonblocking.store(!blocking, Ordering::Relaxed);
            0
        })
        .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_timeout(id: i32, nanoseconds: u64, write: bool) -> i32 {
    get(id)
        .map(|s| {
            if write {
                &s.write_timeout
            } else {
                &s.read_timeout
            }
            .store(nanoseconds, Ordering::Relaxed);
            0
        })
        .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_type(id: i32) -> i32 {
    get(id)
        .map(|s| match &*s.stream.lock().unwrap() {
            Stream::Udp(_) | Stream::Pending { datagram: true, .. } => 2,
            Stream::Tcp(_)
            | Stream::Pending {
                datagram: false, ..
            }
            | Stream::Listener(_) => 1,
            Stream::Wake(_) => 3,
        })
        .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_dross_socket_read(
    id: i32,
    bytes: *mut u8,
    length: usize,
    peek: bool,
) -> isize {
    if length == 0 {
        return 0;
    }
    if bytes.is_null() {
        return -22;
    }
    let result = (|| {
        let socket = get(id)?;
        let deadline = socket.deadline(false);
        let bytes =
            unsafe { std::slice::from_raw_parts_mut(bytes, length.min(dross_rt::abi::MSG_BYTES)) };
        loop {
            let result = match &*socket.stream.lock().unwrap() {
                Stream::Tcp(s) => {
                    if peek {
                        s.peek(bytes)
                    } else {
                        (&*s).read(bytes)
                    }
                }
                Stream::Udp(s) => {
                    if peek {
                        s.peek(bytes)
                    } else {
                        s.recv(bytes)
                    }
                }
                _ => return Err(107),
            };
            match result {
                Ok(n) => return Ok(n),
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        && !socket.nonblocking.load(Ordering::Relaxed) => {}
                Err(e) => return Err(errno(e)),
            }
            if !socket.wait(false, deadline)? {
                return Err(110);
            }
        }
    })();
    result.map(|n| n as isize).unwrap_or_else(|e| -(e as isize))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_dross_socket_write(
    id: i32,
    bytes: *const u8,
    length: usize,
) -> isize {
    if length == 0 {
        return 0;
    }
    if bytes.is_null() {
        return -22;
    }
    let result = (|| {
        let socket = get(id)?;
        let deadline = socket.deadline(true);
        let bytes = unsafe { std::slice::from_raw_parts(bytes, length) };
        loop {
            let result = match &*socket.stream.lock().unwrap() {
                Stream::Tcp(s) => (&*s).write(bytes),
                Stream::Udp(s) => s.send(bytes),
                _ => return Err(107),
            };
            match result {
                Ok(n) => return Ok(n),
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        && !socket.nonblocking.load(Ordering::Relaxed) => {}
                Err(e) => return Err(errno(e)),
            }
            if !socket.wait(true, deadline)? {
                return Err(110);
            }
        }
    })();
    result.map(|n| n as isize).unwrap_or_else(|e| -(e as isize))
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_pending(id: i32) -> isize {
    let result = (|| {
        let socket = get(id)?;
        let mut bytes = vec![0; dross_rt::abi::MSG_BYTES];
        let n = match &*socket.stream.lock().unwrap() {
            Stream::Tcp(s) => s.peek(&mut bytes),
            Stream::Udp(s) => s.peek(&mut bytes),
            _ => return Err(107),
        };
        match n {
            Ok(n) => Ok(n),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(0),
            Err(e) => Err(errno(e)),
        }
    })();
    result.map(|n| n as isize).unwrap_or_else(|e| -(e as isize))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_dross_resolve(
    host: *const u8,
    length: usize,
    family: u16,
    context: *mut core::ffi::c_void,
    callback: unsafe extern "C" fn(*mut core::ffi::c_void, *const Address),
) -> i32 {
    if host.is_null() || length == 0 || length > 253 || ![0, 4, 6].contains(&family) {
        return -22;
    }
    (|| {
        let host = std::str::from_utf8(unsafe { std::slice::from_raw_parts(host, length) })
            .map_err(|_| 22)?;
        if host.contains('\0') {
            return Err(22);
        }
        let addresses = (host, 0).to_socket_addrs().map_err(errno)?;
        let mut count = 0;
        for address in addresses {
            if family == 0 || (family == 4) == address.is_ipv4() {
                let address = Address::encode(address);
                unsafe { callback(context, &address) };
                count += 1;
            }
        }
        if count == 0 { Err(2) } else { Ok(0) }
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_ipv6_reachable() -> bool {
    let Ok(socket) = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)) else {
        return false;
    };
    if socket
        .connect((
            Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888),
            443,
        ))
        .is_err()
    {
        return false;
    }
    let Ok(SocketAddr::V6(local)) = socket.local_addr() else {
        return false;
    };
    let a = local.ip().segments();
    !local.ip().is_unspecified() && a[0] & 0xffc0 != 0xfe80 && !(a[0] == 0x2001 && a[1] == 0)
}

// curl's unconnected socket lifecycle uses the same explicitly typed registry
// as Core::Socket. These adapters never expose a service channel as a descriptor.
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_create(family: u16, datagram: bool) -> i32 {
    if ![4, 6].contains(&family) {
        return -97;
    }
    insert(Stream::Pending { family, datagram }, true).unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_dross_socket_start(id: i32, address: *const Address) -> i32 {
    if address.is_null() {
        return -22;
    }
    (|| {
        let address = unsafe { *address }.decode().map_err(errno)?;
        let socket = get(id)?;
        let mut guard = socket.stream.lock().unwrap();
        let datagram = match &*guard {
            Stream::Pending { family, datagram } if (*family == 4) == address.is_ipv4() => {
                *datagram
            }
            Stream::Udp(_) => true,
            _ => return Err(106),
        };
        if datagram {
            if let Stream::Udp(s) = &*guard {
                s.connect(address).map_err(errno)?;
            } else {
                let s = UdpSocket::bind(SocketAddr::new(
                    if address.is_ipv4() {
                        Ipv4Addr::UNSPECIFIED.into()
                    } else {
                        Ipv6Addr::UNSPECIFIED.into()
                    },
                    0,
                ))
                .map_err(errno)?;
                s.set_nonblocking(true).map_err(errno)?;
                s.connect(address).map_err(errno)?;
                *guard = Stream::Udp(s);
            }
            Ok(0)
        } else {
            let s = TcpStream::connect_nonblocking(&address).map_err(errno)?;
            for (&option, &value) in socket.options.lock().unwrap().iter() {
                set_tcp_option(&s, option, value)?;
            }
            *guard = Stream::Tcp(s);
            Ok(-115)
        }
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_dross_socket_bind(id: i32, address: *const Address) -> i32 {
    if address.is_null() {
        return -22;
    }
    (|| {
        let socket = get(id)?;
        let address = unsafe { *address }.decode().map_err(errno)?;
        let mut guard = socket.stream.lock().unwrap();
        match &*guard {
            Stream::Pending {
                family,
                datagram: true,
            } if (*family == 4) == address.is_ipv4() => {
                let s = UdpSocket::bind(address).map_err(errno)?;
                s.set_nonblocking(true).map_err(errno)?;
                *guard = Stream::Udp(s);
                Ok(0)
            }
            Stream::Pending {
                family,
                datagram: false,
            } if (*family == 4) == address.is_ipv4() => {
                let reuse = socket.options.lock().unwrap().get(&8).copied().unwrap_or(0) != 0;
                let s = <std::net::TcpListener as std::os::dross::net::TcpListenerExt>::bind_with_reuse(&address, reuse).map_err(errno)?;
                s.set_nonblocking(true).map_err(errno)?;
                *guard = Stream::Listener(s);
                Ok(0)
            }
            _ => Err(22),
        }
    })()
    .unwrap_or_else(|e:i32| -e)
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_listen(id: i32) -> i32 {
    get(id)
        .and_then(|s| {
            if matches!(&*s.stream.lock().unwrap(), Stream::Listener(_)) {
                Ok(0)
            } else {
                Err(22)
            }
        })
        .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_dross_socket_accept(id: i32, address: *mut Address) -> i32 {
    (|| {
        let socket = get(id)?;
        loop {
            let result = {
                let guard = socket.stream.lock().unwrap();
                let Stream::Listener(listener) = &*guard else {
                    return Err(22);
                };
                listener.accept()
            };
            match result {
                Ok((stream, peer)) => {
                    stream.set_nonblocking(true).map_err(errno)?;
                    let id = insert(Stream::Tcp(stream), true)?;
                    if !address.is_null() {
                        unsafe { *address = Address::encode(peer) };
                    }
                    return Ok(id);
                }
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        && !socket.nonblocking.load(Ordering::Relaxed) =>
                {
                    if !socket.wait(false, socket.deadline(false))? {
                        return Err(110);
                    }
                }
                Err(error) => return Err(errno(error)),
            }
        }
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_dross_socket_address(
    id: i32,
    peer: bool,
    address: *mut Address,
) -> i32 {
    if address.is_null() {
        return -22;
    }
    (|| {
        let socket = get(id)?;
        let result = match &*socket.stream.lock().unwrap() {
            Stream::Tcp(s) => {
                if peer {
                    s.peer_addr()
                } else {
                    s.local_addr()
                }
            }
            Stream::Udp(s) => {
                if peer {
                    s.peer_addr()
                } else {
                    s.local_addr()
                }
            }
            Stream::Listener(s) if !peer => s.local_addr(),
            _ => return Err(107),
        }
        .map_err(errno)?;
        unsafe { *address = Address::encode(result) };
        Ok(0)
    })()
    .unwrap_or_else(|e: i32| -e)
}
fn set_tcp_option(s: &TcpStream, option: i32, value: u32) -> Result<(), i32> {
    let seconds = std::time::Duration::from_secs(value.into());
    match option {
        1 => s.set_nodelay(value != 0),
        2 => s.set_keepalive_enabled(value != 0),
        3 => s.set_keepalive_idle(seconds),
        4 => s.set_keepalive_interval(seconds),
        5 => s.set_keepalive_retries(value),
        6 => s.set_ttl(value),
        _ => return Err(92),
    }
    .map_err(errno)
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_option(id: i32, option: i32, value: u32) -> i32 {
    (|| {
        let socket = get(id)?;
        let guard = socket.stream.lock().unwrap();
        match &*guard {
            Stream::Tcp(s) => set_tcp_option(s, option, value)?,
            Stream::Pending {
                datagram: false, ..
            } if (1..=6).contains(&option) || (option == 8 && value <= 1) => {}
            Stream::Udp(s) => match option {
                6 => s.set_ttl(value).map_err(errno)?,
                7 => s.set_broadcast(value != 0).map_err(errno)?,
                _ => return Err(92),
            },
            _ => return Err(92),
        };
        socket.options.lock().unwrap().insert(option, value);
        Ok(0)
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_error(id: i32) -> i32 {
    (|| {
        let socket = get(id)?;
        let error = match &*socket.stream.lock().unwrap() {
            Stream::Tcp(s) => s.socket_error(),
            Stream::Udp(s) => s.socket_error(),
            Stream::Listener(s) => s.socket_error(),
            Stream::Pending { .. } => return Ok(0),
            Stream::Wake(_) => return Ok(0),
        }
        .map_err(errno)?;
        Ok(error.map(errno).unwrap_or(0))
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_shutdown(id: i32, how: i32) -> i32 {
    (|| {
        let socket = get(id)?;
        let guard = socket.stream.lock().unwrap();
        let Stream::Tcp(s) = &*guard else {
            return Err(95);
        };
        s.shutdown(match how {
            0 => std::net::Shutdown::Read,
            1 => std::net::Shutdown::Write,
            2 => std::net::Shutdown::Both,
            _ => return Err(22),
        })
        .map_err(errno)?;
        Ok(0)
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_dross_socket_receive_from(
    id: i32,
    bytes: *mut u8,
    length: usize,
    peek: bool,
    address: *mut Address,
) -> isize {
    if bytes.is_null() && length != 0 {
        return -22;
    }
    (|| {
        let socket = get(id)?;
        let guard = socket.stream.lock().unwrap();
        let Stream::Udp(s) = &*guard else {
            return Err(95);
        };
        let bytes = if length == 0 {
            &mut []
        } else {
            unsafe { std::slice::from_raw_parts_mut(bytes, length.min(dross_rt::abi::MSG_BYTES)) }
        };
        let (n, peer) = if peek {
            s.peek_from(bytes)
        } else {
            s.recv_from(bytes)
        }
        .map_err(errno)?;
        if !address.is_null() {
            unsafe { *address = Address::encode(peer) }
        };
        Ok(n as isize)
    })()
    .unwrap_or_else(|e| -(e as isize))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_dross_socket_send_to(
    id: i32,
    bytes: *const u8,
    length: usize,
    address: *const Address,
) -> isize {
    if address.is_null() || (bytes.is_null() && length != 0) {
        return -22;
    }
    (|| {
        let socket = get(id)?;
        let guard = socket.stream.lock().unwrap();
        let Stream::Udp(s) = &*guard else {
            return Err(95);
        };
        let bytes = if length == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(bytes, length) }
        };
        let address = unsafe { *address }.decode().map_err(errno)?;
        s.send_to(bytes, address).map(|n| n as isize).map_err(errno)
    })()
    .unwrap_or_else(|e| -(e as isize))
}
struct Wake {
    read: dross_rt::Handle,
    write: dross_rt::Handle,
}
impl Drop for Wake {
    fn drop(&mut self) {
        let _ = sys::close(self.read);
        let _ = sys::close(self.write);
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_wake_create() -> i32 {
    (|| {
        let (read, write) = sys::channel_create().map_err(super::errno)?;
        insert(Stream::Wake(Wake { read, write }), true)
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_dross_socket_wake(id: i32, consume: bool) -> i32 {
    (|| {
        let socket = get(id)?;
        let guard = socket.stream.lock().unwrap();
        let Stream::Wake(wake) = &*guard else {
            return Err(22);
        };
        if consume {
            let mut byte = [0];
            // Coalesce a bounded batch; a concurrent producer cannot trap the
            // event-loop thread in this drain, and unread messages stay ready.
            for _ in 0..64 {
                match sys::channel_read(wake.read, &mut byte, &mut [], 0) {
                    Ok((1, 0)) => {}
                    Ok(_) => return Err(5),
                    Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                    Err(e) => return Err(super::errno(e)),
                }
            }
        } else {
            match sys::channel_write(wake.write, &[1], &[]) {
                Ok(()) | Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => {}
                Err(e) => return Err(super::errno(e)),
            }
        }
        Ok(0)
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[repr(C)]
pub struct Poll {
    pub socket: i32,
    pub events: u16,
    pub result: u16,
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_dross_socket_poll(
    items: *mut Poll,
    count: usize,
    timeout: i32,
) -> i32 {
    if count > 4096 || (count != 0 && items.is_null()) {
        return -22;
    }
    let items = if count == 0 {
        &mut []
    } else {
        unsafe { std::slice::from_raw_parts_mut(items, count) }
    };
    let deadline = if timeout < 0 {
        u64::MAX
    } else {
        sys::after_ms(timeout as u64)
    };
    (|| {
        let queue = sys::event_queue_create(count.max(1)).map_err(super::errno)?;
        let result = (|| {
            let mut owners = Vec::new();
            let mut ready = 0;
            for (index, item) in items.iter_mut().enumerate() {
                item.result = 0;
                if item.socket < 0 {
                    continue;
                }
                let socket = match get(item.socket) {
                    Ok(s) => s,
                    Err(_) => {
                        item.result = 32;
                        ready += 1;
                        continue;
                    }
                };
                let signals = (if item.events & 1 != 0 {
                    event::SOCKET_READABLE
                } else {
                    0
                }) | (if item.events & 4 != 0 {
                    event::SOCKET_WRITABLE
                } else {
                    0
                }) | event::SOCKET_ERROR
                    | event::SOCKET_HANGUP;
                if socket.subscribe(queue.0, signals, index as u64).is_err() {
                    item.result = 32;
                    ready += 1;
                } else {
                    owners.push((index, socket));
                }
            }
            loop {
                match sys::event_queue_wait(
                    queue,
                    if ready > 0 {
                        0
                    } else {
                        deadline.min(sys::after_ms(10))
                    },
                ) {
                    Ok(event) => {
                        let index = event.key as usize;
                        if index >= items.len() {
                            return Err(5);
                        }
                        let item = &mut items[index];
                        let signals = event.observed;
                        let flags =
                            (if signals & (event::SOCKET_READABLE | event::READABLE) != 0 {
                                1
                            } else {
                                0
                            }) | (if signals & event::SOCKET_WRITABLE != 0 {
                                4
                            } else {
                                0
                            }) | (if signals & event::SOCKET_ERROR != 0 {
                                8
                            } else {
                                0
                            }) | (if signals & (event::SOCKET_HANGUP | event::PEER_CLOSED) != 0 {
                                16
                            } else {
                                0
                            });
                        if flags != 0 && item.result == 0 {
                            ready += 1;
                        }
                        item.result |= flags;
                    }
                    Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => {
                        for (index, socket) in &owners {
                            if socket.closed.load(Ordering::Acquire) && items[*index].result == 0 {
                                items[*index].result = 32;
                                ready += 1;
                            }
                        }
                        if ready > 0 || sys::clock() >= deadline {
                            return Ok(ready);
                        }
                    }
                    Err(e) => return Err(super::errno(e)),
                }
            }
        })();
        let _ = sys::close(queue);
        result
    })()
    .unwrap_or_else(|e: i32| -e)
}
