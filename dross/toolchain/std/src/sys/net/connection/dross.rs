//! Native sockets through explicitly delegated protocol clients.
use crate::fmt;
use crate::io;
use crate::net::{Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use crate::sys::unsupported;
use crate::time::Duration;

mod tcp;
pub use tcp::{TcpListener, TcpStream};

use crate::sync::{Arc, Mutex};
unsafe extern "C" {
    fn dross_host_lookup(
        name: *const u8,
        len: usize,
        port: u16,
        addresses: *mut u8,
        capacity: usize,
        count: *mut usize,
    ) -> i32;
    fn dross_host_udp_open_reuse(address: *const u8, reuse: bool, out: *mut usize) -> i32;
    fn dross_host_udp_membership_v4(id: usize, group: *const u8, interface: *const u8, join: bool) -> i32;
    fn dross_host_udp_close(id: usize);
    fn dross_host_udp_addr(id: usize, out: *mut u8) -> i32;
    fn dross_host_udp_subscribe(
        id: usize,
        queue: u32,
        signals: u64,
        key: u64,
        out: *mut u64,
    ) -> i32;
    fn dross_host_udp_option(id: usize, option: u32, set: bool, value: *mut u32) -> i32;
    fn dross_host_udp_ttl(id: usize, set: bool, value: *mut u32) -> i32;
    fn dross_host_udp_take_error(id: usize, out: *mut i32) -> i32;
    fn dross_host_udp_error(id: usize, out: *mut i32) -> i32;
    fn dross_host_udp_send(
        id: usize,
        bytes: *const u8,
        len: usize,
        address: *const u8,
        nonblocking: bool,
        end: u64,
    ) -> isize;
    fn dross_host_udp_receive(
        id: usize,
        bytes: *mut u8,
        len: usize,
        address: *mut u8,
        peer: *const u8,
        peek: bool,
        nonblocking: bool,
        end: u64,
    ) -> isize;
}
fn error(code: i32) -> io::Error {
    use io::ErrorKind::*;
    match code {
        1 => WouldBlock,
        2 => TimedOut,
        3 => PermissionDenied,
        4 => Unsupported,
        5 => NotConnected,
        6 => AddrInUse,
        7 => ConnectionRefused,
        8 => ConnectionReset,
        9 | 14 => InvalidInput,
        10 => NetworkUnreachable,
        11 => OutOfMemory,
        12 => BrokenPipe,
        15 => NotFound,
        16 => InvalidData,
        17 => Interrupted,
        _ => Other,
    }
    .into()
}
fn result(code: i32) -> io::Result<()> {
    if code == 0 { Ok(()) } else { Err(error(code)) }
}
fn count(n: isize) -> io::Result<usize> {
    if n < 0 {
        Err(error(-n as i32))
    } else {
        Ok(n as usize)
    }
}
fn encode(address: &SocketAddr) -> io::Result<[u8; 24]> {
    let mut out = [0; 24];
    out[2..4].copy_from_slice(&address.port().to_le_bytes());
    match address {
        SocketAddr::V4(a) => {
            out[..2].copy_from_slice(&4u16.to_le_bytes());
            out[8..12].copy_from_slice(&a.ip().octets());
        }
        SocketAddr::V6(a) => {
            if a.flowinfo() != 0 {
                return unsupported();
            }
            out[..2].copy_from_slice(&6u16.to_le_bytes());
            out[4..8].copy_from_slice(&a.scope_id().to_le_bytes());
            out[8..].copy_from_slice(&a.ip().octets());
        }
    }
    Ok(out)
}
fn decode(bytes: [u8; 24]) -> io::Result<SocketAddr> {
    let port = u16::from_le_bytes(bytes[2..4].try_into().unwrap());
    match u16::from_le_bytes(bytes[..2].try_into().unwrap()) {
        4 if bytes[4..8] == [0; 4] && bytes[12..] == [0; 12] => Ok(SocketAddr::from((
            <[u8; 4]>::try_from(&bytes[8..12]).unwrap(),
            port,
        ))),
        6 => Ok(SocketAddr::V6(crate::net::SocketAddrV6::new(
            Ipv6Addr::from(<[u8; 16]>::try_from(&bytes[8..]).unwrap()),
            port,
            0,
            u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
        ))),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}
#[derive(Clone, Copy, Default)]
struct Options {
    nonblocking: bool,
    read: Option<Duration>,
    write: Option<Duration>,
    peer: Option<SocketAddr>,
}
struct Description {
    id: usize,
    options: Mutex<Options>,
}
impl Drop for Description {
    fn drop(&mut self) {
        unsafe { dross_host_udp_close(self.id) };
    }
}
pub struct UdpSocket(Arc<Description>);
fn end(timeout: Option<Duration>) -> u64 {
    timeout.map_or(u64::MAX, |t| {
        unsafe { crate::sys::pal::dross_host_clock() }
            .saturating_add(t.as_nanos().min(u64::MAX as u128 - 1) as u64)
            .min(u64::MAX - 1)
    })
}
fn valid_timeout(timeout: Option<Duration>) -> io::Result<()> {
    if timeout == Some(Duration::ZERO) {
        Err(io::ErrorKind::InvalidInput.into())
    } else {
        Ok(())
    }
}
impl UdpSocket {
    pub(crate) fn is_nonblocking(&self) -> bool {
        self.options().nonblocking
    }
    pub(crate) fn subscribe_readiness(
        &self,
        queue: u32,
        signals: u64,
        key: u64,
    ) -> io::Result<u64> {
        let mut subscription = 0;
        result(unsafe {
            dross_host_udp_subscribe(self.0.id, queue, signals, key, &mut subscription)
        })?;
        Ok(subscription)
    }
    pub(crate) fn socket_error(&self) -> io::Result<Option<io::Error>> {
        let mut status = 0;
        result(unsafe { dross_host_udp_error(self.0.id, &mut status) })?;
        Ok((status != 0).then(|| error(status)))
    }
    pub fn bind<A: ToSocketAddrs>(address: A) -> io::Result<Self> { Self::bind_with_reuse(address, false) }
    pub fn bind_with_reuse<A: ToSocketAddrs>(address: A, reuse: bool) -> io::Result<Self> {
        super::each_addr(address, |address| {
            let address = encode(address)?;
            let mut id = 0;
            result(unsafe { dross_host_udp_open_reuse(address.as_ptr(), reuse, &mut id) })?;
            Ok(Self(Arc::new(Description {
                id,
                options: Mutex::new(Options::default()),
            })))
        })
    }
    fn options(&self) -> Options {
        *self.0.options.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.options().peer.ok_or_else(|| error(5))
    }
    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        let mut bytes = [0; 24];
        result(unsafe { dross_host_udp_addr(self.0.id, bytes.as_mut_ptr()) })?;
        decode(bytes)
    }
    fn receive(&self, bytes: &mut [u8], peek: bool) -> io::Result<(usize, SocketAddr)> {
        let options = self.options();
        let peer = options.peer.as_ref().map(encode).transpose()?;
        let mut address = [0; 24];
        let n = count(unsafe {
            dross_host_udp_receive(
                self.0.id,
                bytes.as_mut_ptr(),
                bytes.len(),
                address.as_mut_ptr(),
                peer.as_ref().map_or(crate::ptr::null(), |p| p.as_ptr()),
                peek,
                options.nonblocking,
                end(options.read),
            )
        })?;
        Ok((n, decode(address)?))
    }
    pub fn recv_from(&self, bytes: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.receive(bytes, false)
    }
    pub fn peek_from(&self, bytes: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.receive(bytes, true)
    }
    pub fn send_to(&self, bytes: &[u8], address: &SocketAddr) -> io::Result<usize> {
        let address = encode(address)?;
        let options = self.options();
        count(unsafe {
            dross_host_udp_send(
                self.0.id,
                bytes.as_ptr(),
                bytes.len(),
                address.as_ptr(),
                options.nonblocking,
                end(options.write),
            )
        })
    }
    pub fn duplicate(&self) -> io::Result<Self> {
        Ok(Self(self.0.clone()))
    }
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        valid_timeout(timeout)?;
        self.0
            .options
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .read = timeout;
        Ok(())
    }
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        valid_timeout(timeout)?;
        self.0
            .options
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .write = timeout;
        Ok(())
    }
    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(self.options().read)
    }
    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(self.options().write)
    }
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.0
            .options
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .nonblocking = nonblocking;
        Ok(())
    }
    pub fn recv(&self, bytes: &mut [u8]) -> io::Result<usize> {
        self.recv_from(bytes).map(|(n, _)| n)
    }
    pub fn peek(&self, bytes: &mut [u8]) -> io::Result<usize> {
        self.peek_from(bytes).map(|(n, _)| n)
    }
    pub fn send(&self, bytes: &[u8]) -> io::Result<usize> {
        self.send_to(bytes, &self.peer_addr()?)
    }
    pub fn connect<A: ToSocketAddrs>(&self, address: A) -> io::Result<()> {
        super::each_addr(address, |address| {
            let address = *address;
            encode(&address)?;
            if address.port() == 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            // The native datagram capability is connectionless. This shared
            // peer selects send's destination and filters received packets.
            let local = self.socket_addr()?;
            if local.is_ipv4() != address.is_ipv4() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            self.0
                .options
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .peer = Some(address);
            Ok(())
        })
    }
    fn ipv4_option(&self, option: u32, requested: Option<u32>) -> io::Result<u32> {
        let mut value = requested.unwrap_or(0);
        result(unsafe { dross_host_udp_option(self.0.id, option, requested.is_some(), &mut value) })?;
        Ok(value)
    }
    pub fn set_broadcast(&self, value: bool) -> io::Result<()> {
        self.ipv4_option(0, Some(u32::from(value))).map(|_| ())
    }
    pub fn broadcast(&self) -> io::Result<bool> {
        self.ipv4_option(0, None).map(|value| value != 0)
    }
    pub fn set_multicast_loop_v4(&self, value: bool) -> io::Result<()> {
        self.ipv4_option(1, Some(u32::from(value))).map(|_| ())
    }
    pub fn multicast_loop_v4(&self) -> io::Result<bool> {
        self.ipv4_option(1, None).map(|value| value != 0)
    }
    pub fn set_multicast_ttl_v4(&self, value: u32) -> io::Result<()> {
        self.ipv4_option(2, Some(value)).map(|_| ())
    }
    pub fn multicast_ttl_v4(&self) -> io::Result<u32> {
        self.ipv4_option(2, None)
    }
    pub fn set_multicast_loop_v6(&self, _: bool) -> io::Result<()> {
        unsupported()
    }
    pub fn multicast_loop_v6(&self) -> io::Result<bool> {
        unsupported()
    }
    pub fn join_multicast_v4(&self, group: &Ipv4Addr, interface: &Ipv4Addr) -> io::Result<()> {
        result(unsafe { dross_host_udp_membership_v4(self.0.id, group.octets().as_ptr(), interface.octets().as_ptr(), true) })
    }
    pub fn join_multicast_v6(&self, _: &Ipv6Addr, _: u32) -> io::Result<()> {
        unsupported()
    }
    pub fn leave_multicast_v4(&self, group: &Ipv4Addr, interface: &Ipv4Addr) -> io::Result<()> {
        result(unsafe { dross_host_udp_membership_v4(self.0.id, group.octets().as_ptr(), interface.octets().as_ptr(), false) })
    }
    pub fn leave_multicast_v6(&self, _: &Ipv6Addr, _: u32) -> io::Result<()> {
        unsupported()
    }
    pub fn set_ttl(&self, mut ttl: u32) -> io::Result<()> {
        result(unsafe { dross_host_udp_ttl(self.0.id, true, &mut ttl) })
    }
    pub fn ttl(&self) -> io::Result<u32> {
        let mut ttl = 0;
        result(unsafe { dross_host_udp_ttl(self.0.id, false, &mut ttl) })?;
        Ok(ttl)
    }
    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        let mut status = 0;
        result(unsafe { dross_host_udp_take_error(self.0.id, &mut status) })?;
        Ok((status != 0).then(|| error(status)))
    }
}
impl fmt::Debug for UdpSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UdpSocket")
            .field("local", &self.socket_addr())
            .field("peer", &self.options().peer)
            .finish_non_exhaustive()
    }
}
pub struct LookupHost(crate::vec::IntoIter<SocketAddr>);
impl Iterator for LookupHost {
    type Item = SocketAddr;
    fn next(&mut self) -> Option<SocketAddr> {
        self.0.next()
    }
}
pub fn lookup_host(host: &str, port: u16) -> io::Result<LookupHost> {
    if host.eq_ignore_ascii_case("localhost") {
        Ok(LookupHost(
            vec![
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
                SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
            ]
            .into_iter(),
        ))
    } else {
        let mut encoded = [[0u8; 24]; 32];
        let mut count = 0;
        result(unsafe {
            dross_host_lookup(
                host.as_ptr(),
                host.len(),
                port,
                encoded.as_mut_ptr().cast(),
                encoded.len(),
                &mut count,
            )
        })?;
        if count > encoded.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(LookupHost(
            encoded[..count]
                .iter()
                .map(|bytes| decode(*bytes))
                .collect::<io::Result<Vec<_>>>()?
                .into_iter(),
        ))
    }
}
