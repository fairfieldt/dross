use super::{Options, count, decode, encode, end, error, result, valid_timeout};
use crate::fmt;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut};
use crate::net::{Shutdown, SocketAddr, ToSocketAddrs};
use crate::sync::{Arc, Mutex};
use crate::sys::unsupported;
use crate::time::Duration;

unsafe extern "C" {
    fn dross_host_tcp_connect(
        address: *const u8,
        nonblocking: bool,
        end: u64,
        out: *mut usize,
    ) -> i32;
    fn dross_host_tcp_listen_reuse(address: *const u8, reuse: bool, out: *mut usize) -> i32;
    fn dross_host_tcp_close(id: usize);
    fn dross_host_tcp_listener_close(id: usize);
    fn dross_host_tcp_accept(
        id: usize,
        nonblocking: bool,
        end: u64,
        out: *mut usize,
        peer: *mut u8,
    ) -> i32;
    fn dross_host_tcp_receive(
        id: usize,
        bytes: *mut u8,
        len: usize,
        peek: bool,
        nonblocking: bool,
        end: u64,
    ) -> isize;
    fn dross_host_tcp_send(
        id: usize,
        bytes: *const u8,
        len: usize,
        nonblocking: bool,
        end: u64,
    ) -> isize;
    fn dross_host_tcp_addr(id: usize, listening: bool, peer: bool, out: *mut u8) -> i32;
    fn dross_host_tcp_shutdown(id: usize, mode: u32) -> i32;
    fn dross_host_tcp_error(id: usize, listening: bool, out: *mut i32) -> i32;
    fn dross_host_tcp_listener_take_error(id: usize, out: *mut i32) -> i32;
    fn dross_host_tcp_take_error(id: usize, out: *mut i32) -> i32;
    fn dross_host_tcp_option(id: usize, option: u32, set: bool, value: *mut u32) -> i32;
    fn dross_host_tcp_subscribe(
        id: usize,
        listening: bool,
        queue: u32,
        signals: u64,
        key: u64,
        out: *mut u64,
    ) -> i32;
}
struct Description {
    id: usize,
    listening: bool,
    options: Mutex<Options>,
}
impl Description {
    fn new(id: usize, listening: bool) -> Arc<Self> {
        Arc::new(Self {
            id,
            listening,
            options: Mutex::new(Options::default()),
        })
    }
    fn options(&self) -> Options {
        *self.options.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn address(&self, peer: bool) -> io::Result<SocketAddr> {
        let mut bytes = [0; 24];
        result(unsafe { dross_host_tcp_addr(self.id, self.listening, peer, bytes.as_mut_ptr()) })?;
        decode(bytes)
    }
    fn nonblocking(&self, value: bool) {
        self.options
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .nonblocking = value;
    }
    fn socket_error(&self) -> io::Result<Option<io::Error>> {
        let mut status = 0;
        result(unsafe { dross_host_tcp_error(self.id, self.listening, &mut status) })?;
        Ok((status != 0).then(|| error(status)))
    }
    fn subscribe(&self, queue: u32, signals: u64, key: u64) -> io::Result<u64> {
        let mut id = 0;
        result(unsafe {
            dross_host_tcp_subscribe(self.id, self.listening, queue, signals, key, &mut id)
        })?;
        Ok(id)
    }
}
impl Drop for Description {
    fn drop(&mut self) {
        unsafe {
            if self.listening {
                dross_host_tcp_listener_close(self.id)
            } else {
                dross_host_tcp_close(self.id)
            }
        }
    }
}

pub struct TcpStream(Arc<Description>);
impl TcpStream {
    pub(crate) fn is_nonblocking(&self) -> bool {
        self.0.options().nonblocking
    }
    pub fn connect<A: ToSocketAddrs>(address: A) -> io::Result<Self> {
        super::super::each_addr(address, |address| {
            Self::connect_timeout(address, Duration::from_secs(30))
        })
    }
    fn open(address: &SocketAddr, timeout: Duration, nonblocking: bool) -> io::Result<Self> {
        valid_timeout(Some(timeout))?;
        let address = encode(address)?;
        let mut id = 0;
        result(unsafe {
            dross_host_tcp_connect(address.as_ptr(), nonblocking, end(Some(timeout)), &mut id)
        })?;
        let description = Description::new(id, false);
        description.nonblocking(nonblocking);
        Ok(Self(description))
    }
    pub fn connect_timeout(address: &SocketAddr, timeout: Duration) -> io::Result<Self> {
        Self::open(address, timeout, false)
    }
    pub(crate) fn connect_nonblocking(address: &SocketAddr) -> io::Result<Self> {
        Self::open(address, Duration::from_secs(30), true)
    }
    pub fn set_read_timeout(&self, value: Option<Duration>) -> io::Result<()> {
        valid_timeout(value)?;
        self.0
            .options
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .read = value;
        Ok(())
    }
    pub fn set_write_timeout(&self, value: Option<Duration>) -> io::Result<()> {
        valid_timeout(value)?;
        self.0
            .options
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .write = value;
        Ok(())
    }
    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(self.0.options().read)
    }
    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(self.0.options().write)
    }
    fn receive(&self, bytes: &mut [u8], peek: bool) -> io::Result<usize> {
        let options = self.0.options();
        count(unsafe {
            dross_host_tcp_receive(
                self.0.id,
                bytes.as_mut_ptr(),
                bytes.len(),
                peek,
                options.nonblocking,
                end(options.read),
            )
        })
    }
    pub fn peek(&self, bytes: &mut [u8]) -> io::Result<usize> {
        self.receive(bytes, true)
    }
    pub fn read(&self, bytes: &mut [u8]) -> io::Result<usize> {
        self.receive(bytes, false)
    }
    pub fn read_buf(&self, mut cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        let n = self.read(cursor.ensure_init())?;
        cursor.advance_checked(n);
        Ok(())
    }
    pub fn read_vectored(&self, bytes: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        self.read(
            bytes
                .iter_mut()
                .find(|part| !part.is_empty())
                .map_or(&mut [], |part| &mut **part),
        )
    }
    pub fn is_read_vectored(&self) -> bool {
        false
    }
    pub fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        let options = self.0.options();
        count(unsafe {
            dross_host_tcp_send(
                self.0.id,
                bytes.as_ptr(),
                bytes.len(),
                options.nonblocking,
                end(options.write),
            )
        })
    }
    pub fn write_vectored(&self, bytes: &[IoSlice<'_>]) -> io::Result<usize> {
        self.write(
            bytes
                .iter()
                .find(|part| !part.is_empty())
                .map_or(&[], |part| &**part),
        )
    }
    pub fn is_write_vectored(&self) -> bool {
        false
    }
    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.0.address(true)
    }
    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        self.0.address(false)
    }
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        result(unsafe {
            dross_host_tcp_shutdown(
                self.0.id,
                match how {
                    Shutdown::Read => 1,
                    Shutdown::Write => 2,
                    Shutdown::Both => 3,
                },
            )
        })
    }
    pub fn duplicate(&self) -> io::Result<Self> {
        Ok(Self(self.0.clone()))
    }
    pub fn set_nonblocking(&self, value: bool) -> io::Result<()> {
        self.0.nonblocking(value);
        Ok(())
    }
    pub(crate) fn subscribe_readiness(
        &self,
        queue: u32,
        signals: u64,
        key: u64,
    ) -> io::Result<u64> {
        self.0.subscribe(queue, signals, key)
    }
    pub(crate) fn socket_error(&self) -> io::Result<Option<io::Error>> {
        self.0.socket_error()
    }
    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        let mut status = 0;
        result(unsafe { dross_host_tcp_take_error(self.0.id, &mut status) })?;
        Ok((status != 0).then(|| error(status)))
    }
    pub(crate) fn option(&self, option: u32) -> io::Result<u32> {
        let mut value = 0;
        result(unsafe { dross_host_tcp_option(self.0.id, option, false, &mut value) })?;
        Ok(value)
    }
    pub(crate) fn set_option(&self, option: u32, mut value: u32) -> io::Result<()> {
        result(unsafe { dross_host_tcp_option(self.0.id, option, true, &mut value) })
    }
    pub fn set_linger(&self, _: Option<Duration>) -> io::Result<()> {
        unsupported()
    }
    pub fn linger(&self) -> io::Result<Option<Duration>> {
        unsupported()
    }
    pub fn set_keepalive(&self, value: bool) -> io::Result<()> {
        self.set_option(0, u32::from(value))
    }
    pub fn keepalive(&self) -> io::Result<bool> {
        Ok(self.option(0)? != 0)
    }
    pub fn set_nodelay(&self, value: bool) -> io::Result<()> {
        self.set_option(4, u32::from(value))
    }
    pub fn nodelay(&self) -> io::Result<bool> {
        Ok(self.option(4)? != 0)
    }
    pub fn set_ttl(&self, _: u32) -> io::Result<()> {
        unsupported()
    }
    pub fn ttl(&self) -> io::Result<u32> {
        unsupported()
    }
}
impl fmt::Debug for TcpStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpStream")
            .field("local", &self.socket_addr())
            .field("peer", &self.peer_addr())
            .finish_non_exhaustive()
    }
}

pub struct TcpListener(Arc<Description>);
impl TcpListener {
    pub(crate) fn is_nonblocking(&self) -> bool {
        self.0.options().nonblocking
    }
    pub fn bind<A: ToSocketAddrs>(address: A) -> io::Result<Self> {
        Self::bind_with_reuse(address, false)
    }
    pub fn bind_with_reuse<A: ToSocketAddrs>(address: A, reuse: bool) -> io::Result<Self> {
        super::super::each_addr(address, |address| {
            let address = encode(address)?;
            let mut id = 0;
            result(unsafe { dross_host_tcp_listen_reuse(address.as_ptr(), reuse, &mut id) })?;
            Ok(Self(Description::new(id, true)))
        })
    }
    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        self.0.address(false)
    }
    pub fn accept(&self) -> io::Result<(TcpStream, SocketAddr)> {
        let mut id = 0;
        let mut peer = [0; 24];
        result(unsafe {
            dross_host_tcp_accept(
                self.0.id,
                self.0.options().nonblocking,
                end(None),
                &mut id,
                peer.as_mut_ptr(),
            )
        })?;
        // Keep ownership even if validation of the returned endpoint fails.
        let stream = TcpStream(Description::new(id, false));
        Ok((stream, decode(peer)?))
    }
    pub fn duplicate(&self) -> io::Result<Self> {
        Ok(Self(self.0.clone()))
    }
    pub fn set_nonblocking(&self, value: bool) -> io::Result<()> {
        self.0.nonblocking(value);
        Ok(())
    }
    pub(crate) fn subscribe_readiness(
        &self,
        queue: u32,
        signals: u64,
        key: u64,
    ) -> io::Result<u64> {
        self.0.subscribe(queue, signals, key)
    }
    pub(crate) fn socket_error(&self) -> io::Result<Option<io::Error>> {
        self.0.socket_error()
    }
    pub fn set_ttl(&self, _: u32) -> io::Result<()> {
        unsupported()
    }
    pub fn ttl(&self) -> io::Result<u32> {
        unsupported()
    }
    pub fn set_only_v6(&self, value: bool) -> io::Result<()> {
        if self.only_v6()? == value { Ok(()) } else { unsupported() }
    }
    pub fn only_v6(&self) -> io::Result<bool> {
        // The native engine disables dual stack when creating every IPv6 TCP socket.
        if self.socket_addr()?.is_ipv6() {
            Ok(true)
        } else {
            Err(io::ErrorKind::InvalidInput.into())
        }
    }
    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        let mut status = 0;
        result(unsafe { dross_host_tcp_listener_take_error(self.0.id, &mut status) })?;
        Ok((status != 0).then(|| error(status)))
    }
}
impl fmt::Debug for TcpListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpListener")
            .field("local", &self.socket_addr())
            .finish_non_exhaustive()
    }
}
