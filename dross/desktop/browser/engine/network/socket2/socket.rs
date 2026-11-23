//! Socket ownership is a typed std socket or an unconnected configuration.
//! No successful operation claims a bind/reservation that the service did not do.
use crate::{Domain, Protocol, SockAddr, TcpKeepalive, Type};
use std::fmt;
use std::io::{self, IoSlice, IoSliceMut, Read, Write};
use std::mem::MaybeUninit;
use std::net::{self, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr};
use std::os::dross::net::{SocketExt, TcpStreamExt};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

fn unsupported<T>() -> io::Result<T> {
    Err(io::ErrorKind::Unsupported.into())
}
fn invalid<T>() -> io::Result<T> {
    Err(io::ErrorKind::InvalidInput.into())
}
fn disconnected<T>() -> io::Result<T> {
    Err(io::ErrorKind::NotConnected.into())
}
fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|error| error.into_inner())
}

#[derive(Clone, Copy)]
struct Config {
    nonblocking: Option<bool>,
    read: Option<Duration>,
    write: Option<Duration>,
    keepalive: Option<bool>,
    idle: Option<Duration>,
    interval: Option<Duration>,
    retries: Option<u32>,
    nodelay: Option<bool>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            nonblocking: Some(false),
            read: None,
            write: None,
            keepalive: Some(false),
            idle: None,
            interval: None,
            retries: None,
            nodelay: Some(false),
        }
    }
}
#[derive(Clone)]
enum Ready {
    Tcp(Arc<net::TcpStream>),
    Listener(Arc<net::TcpListener>),
    Udp(Arc<net::UdpSocket>),
}
struct Description {
    domain: Option<Domain>,
    ty: Type,
    config: Config,
    ready: Option<Ready>,
}
enum Inner {
    Owned(Arc<Mutex<Description>>),
    Tcp(*const net::TcpStream),
    Listener(*const net::TcpListener),
    Udp(*const net::UdpSocket),
}

/// An owned native socket, or a TCP/UDP configuration before connection/binding.
/// A TCP local bind is unsupported until the native service can reserve it.
pub struct Socket {
    inner: Inner,
}

// SAFETY: owned descriptions are synchronized. Borrowed variants are private,
// constructed only inside SockRef with a matching borrow lifetime, and point
// only to Sync std socket types. Borrowed values cannot be moved out of SockRef;
// try_clone always creates a new owned description instead of copying a pointer.
unsafe impl Send for Socket {}
unsafe impl Sync for Socket {}

impl Socket {
    /// Create an IPv4/IPv6 TCP or UDP configuration. No address is reserved.
    pub fn new(domain: Domain, ty: Type, protocol: Option<Protocol>) -> io::Result<Self> {
        if domain != Domain::IPV4 && domain != Domain::IPV6 {
            return unsupported();
        }
        let expected = if ty == Type::STREAM {
            Protocol::TCP
        } else if ty == Type::DGRAM {
            Protocol::UDP
        } else {
            return unsupported();
        };
        if protocol.is_some_and(|protocol| protocol != expected) {
            return unsupported();
        }
        Ok(Self {
            inner: Inner::Owned(Arc::new(Mutex::new(Description {
                domain: Some(domain),
                ty,
                config: Config::default(),
                ready: None,
            }))),
        })
    }
    /// Create a native configuration; native sockets have no Unix creation flags.
    pub fn new_raw(domain: Domain, ty: Type, protocol: Option<Protocol>) -> io::Result<Self> {
        Self::new(domain, ty, protocol)
    }

    fn owned(ready: Ready, ty: Type) -> Self {
        let mut config = Config::default();
        config.nonblocking = None; // std imports do not expose a mode getter.
        Self {
            inner: Inner::Owned(Arc::new(Mutex::new(Description {
                domain: None,
                ty,
                config,
                ready: Some(ready),
            }))),
        }
    }
    pub(crate) unsafe fn borrow_tcp(stream: *const net::TcpStream) -> Self {
        Self {
            inner: Inner::Tcp(stream),
        }
    }
    pub(crate) unsafe fn borrow_listener(stream: *const net::TcpListener) -> Self {
        Self {
            inner: Inner::Listener(stream),
        }
    }
    pub(crate) unsafe fn borrow_udp(stream: *const net::UdpSocket) -> Self {
        Self {
            inner: Inner::Udp(stream),
        }
    }
    pub(crate) unsafe fn borrow_socket(socket: &Self) -> Self {
        let inner = match &socket.inner {
            Inner::Owned(value) => Inner::Owned(value.clone()),
            Inner::Tcp(value) => Inner::Tcp(*value),
            Inner::Listener(value) => Inner::Listener(*value),
            Inner::Udp(value) => Inner::Udp(*value),
        };
        Self { inner }
    }

    fn ready(&self) -> io::Result<Ready> {
        match &self.inner {
            Inner::Owned(description) => lock(description)
                .ready
                .clone()
                .ok_or_else(|| io::ErrorKind::NotConnected.into()),
            // SAFETY: the matching SockRef keeps each typed std borrow alive.
            Inner::Tcp(stream) => Ok(Ready::Tcp(Arc::new(unsafe { &**stream }.try_clone()?))),
            Inner::Listener(stream) => {
                Ok(Ready::Listener(Arc::new(unsafe { &**stream }.try_clone()?)))
            }
            Inner::Udp(stream) => Ok(Ready::Udp(Arc::new(unsafe { &**stream }.try_clone()?))),
        }
    }
    fn description(&self) -> io::Result<MutexGuard<'_, Description>> {
        match &self.inner {
            Inner::Owned(description) => Ok(lock(description)),
            _ => unsupported(),
        }
    }
    fn validate_address(description: &Description, address: &SocketAddr) -> io::Result<()> {
        if description
            .domain
            .is_some_and(|domain| domain != Domain::for_address(*address))
        {
            invalid()
        } else if matches!(address, SocketAddr::V6(address) if address.flowinfo() != 0) {
            unsupported()
        } else {
            Ok(())
        }
    }
    fn configure_tcp(stream: &net::TcpStream, config: Config) -> io::Result<()> {
        stream.set_nonblocking(config.nonblocking.unwrap_or(false))?;
        stream.set_read_timeout(config.read)?;
        stream.set_write_timeout(config.write)?;
        if let Some(value) = config.idle {
            stream.set_keepalive_idle(value)?
        }
        if let Some(value) = config.interval {
            stream.set_keepalive_interval(value)?
        }
        if let Some(value) = config.retries {
            stream.set_keepalive_retries(value)?
        }
        if let Some(value) = config.keepalive {
            stream.set_keepalive_enabled(value)?
        }
        if let Some(value) = config.nodelay {
            stream.set_nodelay(value)?
        }
        Ok(())
    }
    fn connect_inner(&self, address: &SockAddr, timeout: Option<Duration>) -> io::Result<()> {
        let address = address.as_socket().ok_or(io::ErrorKind::InvalidInput)?;
        let mut description = self.description()?;
        Self::validate_address(&description, &address)?;
        if let Some(ready) = &description.ready {
            return match ready {
                Ready::Udp(socket) if timeout.is_none() => socket.connect(address),
                _ => invalid(),
            };
        }
        if description.ty == Type::DGRAM {
            if timeout.is_some() {
                return unsupported();
            }
            let socket = Self::open_udp(&description)?;
            socket.connect(address)?;
            description.ready = Some(Ready::Udp(Arc::new(socket)));
            return Ok(());
        }
        let nonblocking = timeout.is_none() && description.config.nonblocking == Some(true);
        let stream = if nonblocking {
            net::TcpStream::connect_nonblocking(&address)?
        } else {
            net::TcpStream::connect_timeout(&address, timeout.unwrap_or(Duration::from_secs(30)))?
        };
        let stream = Arc::new(stream);
        description.ready = Some(Ready::Tcp(stream.clone()));
        // Admission owns a real connecting object already. Retain it even if a
        // concurrent refusal makes an option RPC fail, so readiness and the
        // atomic take_error operation still describe that actual connection.
        if let Err(error) = Self::configure_tcp(&stream, description.config) {
            drop(description);
            return Err(stream.socket_error()?.unwrap_or(error));
        }
        drop(description);
        if nonblocking {
            if let Some(error) = stream.socket_error()? {
                return Err(error);
            }
            match stream.peer_addr() {
                Ok(_) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotConnected => {
                    Err(io::ErrorKind::WouldBlock.into())
                }
                Err(error) => Err(error),
            }
        } else {
            Ok(())
        }
    }
    /// Connect TCP or UDP. A pending nonblocking TCP connection returns WouldBlock.
    pub fn connect(&self, address: &SockAddr) -> io::Result<()> {
        self.connect_inner(address, None)
    }
    /// Connect TCP within the supplied nonzero timeout.
    pub fn connect_timeout(&self, address: &SockAddr, timeout: Duration) -> io::Result<()> {
        if timeout.is_zero() {
            return invalid();
        }
        self.connect_inner(address, Some(timeout))
    }
    fn open_udp(description: &Description) -> io::Result<net::UdpSocket> {
        let address: SocketAddr = if description.domain == Some(Domain::IPV6) {
            (Ipv6Addr::UNSPECIFIED, 0).into()
        } else {
            (Ipv4Addr::UNSPECIFIED, 0).into()
        };
        let socket = net::UdpSocket::bind(address)?;
        Self::configure_udp(&socket, description.config)?;
        Ok(socket)
    }
    fn configure_udp(socket: &net::UdpSocket, config: Config) -> io::Result<()> {
        socket.set_nonblocking(config.nonblocking.unwrap_or(false))?;
        socket.set_read_timeout(config.read)?;
        socket.set_write_timeout(config.write)
    }
    /// Bind UDP through the real native service. TCP source reservation is unsupported.
    pub fn bind(&self, address: &SockAddr) -> io::Result<()> {
        let address = address.as_socket().ok_or(io::ErrorKind::InvalidInput)?;
        let mut description = self.description()?;
        Self::validate_address(&description, &address)?;
        if description.ty != Type::DGRAM {
            return unsupported();
        }
        if description.ready.is_some() {
            return invalid();
        }
        let socket = net::UdpSocket::bind(address)?;
        Self::configure_udp(&socket, description.config)?;
        description.ready = Some(Ready::Udp(Arc::new(socket)));
        Ok(())
    }
    /// A separate native TCP bind/reservation API is required before listen.
    pub fn listen(&self, _: i32) -> io::Result<()> {
        unsupported()
    }
    /// Accept from an imported native listener.
    pub fn accept(&self) -> io::Result<(Self, SockAddr)> {
        match self.ready()? {
            Ready::Listener(listener) => {
                let (stream, address) = listener.accept()?;
                Ok((stream.into(), address.into()))
            }
            _ => invalid(),
        }
    }
    /// Accept from an imported native listener without Unix descriptor flags.
    pub fn accept_raw(&self) -> io::Result<(Self, SockAddr)> {
        self.accept()
    }
    /// Share the same open native socket description.
    pub fn try_clone(&self) -> io::Result<Self> {
        match &self.inner {
            Inner::Owned(description) => Ok(Self {
                inner: Inner::Owned(description.clone()),
            }),
            _ => match self.ready()? {
                Ready::Tcp(stream) => Ok(stream.try_clone()?.into()),
                Ready::Listener(listener) => Ok(listener.try_clone()?.into()),
                Ready::Udp(socket) => Ok(socket.try_clone()?.into()),
            },
        }
    }
    /// Consume an admitted TCP socket, including one whose handshake is pending.
    /// An unconnected configuration returns NotConnected; no fake std stream is created.
    pub fn into_tcp_stream(self) -> io::Result<net::TcpStream> {
        match self.ready()? {
            Ready::Tcp(stream) => stream.try_clone(),
            _ => invalid(),
        }
    }
    /// Consume an imported native TCP listener.
    pub fn into_tcp_listener(self) -> io::Result<net::TcpListener> {
        match self.ready()? {
            Ready::Listener(listener) => listener.try_clone(),
            _ => invalid(),
        }
    }
    /// Consume a genuinely bound native UDP socket.
    pub fn into_udp_socket(self) -> io::Result<net::UdpSocket> {
        match self.ready()? {
            Ready::Udp(socket) => socket.try_clone(),
            _ => invalid(),
        }
    }
    /// The actual local address, or NotConnected before binding/connection.
    pub fn local_addr(&self) -> io::Result<SockAddr> {
        let address = match self.ready()? {
            Ready::Tcp(stream) => stream.local_addr()?,
            Ready::Listener(listener) => listener.local_addr()?,
            Ready::Udp(socket) => socket.local_addr()?,
        };
        Ok(address.into())
    }
    /// The connected peer address.
    pub fn peer_addr(&self) -> io::Result<SockAddr> {
        match self.ready()? {
            Ready::Tcp(stream) => Ok(stream.peer_addr()?.into()),
            Ready::Udp(socket) => Ok(socket.peer_addr()?.into()),
            _ => disconnected(),
        }
    }
    /// Inspect the native socket domain.
    pub fn domain(&self) -> io::Result<Domain> {
        if let Inner::Owned(description) = &self.inner {
            if let Some(domain) = lock(description).domain {
                return Ok(domain);
            }
        }
        Ok(self.local_addr()?.domain())
    }
    /// Inspect the native socket type.
    pub fn r#type(&self) -> io::Result<Type> {
        match &self.inner {
            Inner::Owned(description) => Ok(lock(description).ty),
            Inner::Udp(_) => Ok(Type::DGRAM),
            _ => Ok(Type::STREAM),
        }
    }
    /// Inspect the TCP or UDP protocol.
    pub fn protocol(&self) -> io::Result<Option<Protocol>> {
        Ok(Some(if self.r#type()? == Type::DGRAM {
            Protocol::UDP
        } else {
            Protocol::TCP
        }))
    }
    /// Set native SDK blocking mode.
    pub fn set_nonblocking(&self, value: bool) -> io::Result<()> {
        if let Inner::Owned(description) = &self.inner {
            let mut description = lock(description);
            if let Some(ready) = &description.ready {
                Self::nonblocking_ready(ready, value)?
            }
            description.config.nonblocking = Some(value);
            return Ok(());
        }
        Self::nonblocking_ready(&self.ready()?, value)
    }
    fn nonblocking_ready(ready: &Ready, value: bool) -> io::Result<()> {
        match ready {
            Ready::Tcp(stream) => stream.set_nonblocking(value),
            Ready::Listener(listener) => listener.set_nonblocking(value),
            Ready::Udp(socket) => socket.set_nonblocking(value),
        }
    }
    /// The actual native open-description mode, or the unconnected configuration.
    pub fn nonblocking(&self) -> io::Result<bool> {
        Ok(self.is_nonblocking())
    }
    /// Read timeout of this native socket/configuration.
    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        self.timeout(false)
    }
    /// Write timeout of this native socket/configuration.
    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        self.timeout(true)
    }
    fn timeout(&self, write: bool) -> io::Result<Option<Duration>> {
        if let Inner::Owned(description) = &self.inner {
            let description = lock(description);
            if description.ready.is_none() {
                return Ok(if write {
                    description.config.write
                } else {
                    description.config.read
                });
            }
        }
        match self.ready()? {
            Ready::Tcp(stream) => {
                if write {
                    stream.write_timeout()
                } else {
                    stream.read_timeout()
                }
            }
            Ready::Udp(socket) => {
                if write {
                    socket.write_timeout()
                } else {
                    socket.read_timeout()
                }
            }
            _ => unsupported(),
        }
    }
    /// Set the native read timeout; zero is invalid.
    pub fn set_read_timeout(&self, value: Option<Duration>) -> io::Result<()> {
        self.set_timeout(value, false)
    }
    /// Set the native write timeout; zero is invalid.
    pub fn set_write_timeout(&self, value: Option<Duration>) -> io::Result<()> {
        self.set_timeout(value, true)
    }
    fn set_timeout(&self, value: Option<Duration>, write: bool) -> io::Result<()> {
        if value == Some(Duration::ZERO) {
            return invalid();
        }
        if let Inner::Owned(description) = &self.inner {
            let mut description = lock(description);
            if let Some(ready) = &description.ready {
                Self::timeout_ready(ready, value, write)?
            }
            if write {
                description.config.write = value
            } else {
                description.config.read = value
            }
            return Ok(());
        }
        Self::timeout_ready(&self.ready()?, value, write)
    }
    fn timeout_ready(ready: &Ready, value: Option<Duration>, write: bool) -> io::Result<()> {
        match ready {
            Ready::Tcp(stream) => {
                if write {
                    stream.set_write_timeout(value)
                } else {
                    stream.set_read_timeout(value)
                }
            }
            Ready::Udp(socket) => {
                if write {
                    socket.set_write_timeout(value)
                } else {
                    socket.set_read_timeout(value)
                }
            }
            _ => unsupported(),
        }
    }
    /// Atomically consume a pending transport error.
    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        match self.ready()? {
            Ready::Tcp(stream) => stream.take_error(),
            Ready::Udp(socket) => socket.take_error(),
            Ready::Listener(listener) => listener.take_error(),
        }
    }
    /// Shut down TCP directions through the native service.
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        match self.ready()? {
            Ready::Tcp(stream) => stream.shutdown(how),
            _ => unsupported(),
        }
    }
    /// Receive TCP bytes or a connected UDP datagram.
    pub fn recv(&self, bytes: &mut [MaybeUninit<u8>]) -> io::Result<usize> {
        self.recv_with_flags(bytes, 0)
    }
    /// Native receive supports only ordinary reads and MSG_PEEK (2).
    pub fn recv_with_flags(&self, bytes: &mut [MaybeUninit<u8>], flags: i32) -> io::Result<usize> {
        if flags != 0 && flags != 2 {
            return unsupported();
        }
        for byte in bytes.iter_mut() {
            byte.write(0);
        }
        // SAFETY: every element was initialized before creating a byte slice.
        let bytes =
            unsafe { std::slice::from_raw_parts_mut(bytes.as_mut_ptr().cast(), bytes.len()) };
        match self.ready()? {
            Ready::Tcp(stream) => {
                if flags == 2 {
                    stream.peek(bytes)
                } else {
                    (&*stream).read(bytes)
                }
            }
            Ready::Udp(socket) => {
                if flags == 2 {
                    socket.peek(bytes)
                } else {
                    socket.recv(bytes)
                }
            }
            _ => invalid(),
        }
    }
    /// Peek without consuming TCP bytes or a connected UDP datagram.
    pub fn peek(&self, bytes: &mut [MaybeUninit<u8>]) -> io::Result<usize> {
        self.recv_with_flags(bytes, 2)
    }
    /// Receive a UDP datagram and its actual source address.
    pub fn recv_from(&self, bytes: &mut [MaybeUninit<u8>]) -> io::Result<(usize, SockAddr)> {
        self.recv_from_with_flags(bytes, 0)
    }
    /// Receive or peek (flag2) a UDP datagram. Other flags are unsupported.
    pub fn recv_from_with_flags(
        &self,
        bytes: &mut [MaybeUninit<u8>],
        flags: i32,
    ) -> io::Result<(usize, SockAddr)> {
        if flags != 0 && flags != 2 {
            return unsupported();
        }
        for byte in bytes.iter_mut() {
            byte.write(0);
        }
        // SAFETY: every element was initialized above.
        let bytes =
            unsafe { std::slice::from_raw_parts_mut(bytes.as_mut_ptr().cast(), bytes.len()) };
        match self.ready()? {
            Ready::Udp(socket) => {
                let (count, address) = if flags == 2 {
                    socket.peek_from(bytes)?
                } else {
                    socket.recv_from(bytes)?
                };
                Ok((count, address.into()))
            }
            _ => invalid(),
        }
    }
    /// Peek at a UDP datagram without consuming it.
    pub fn peek_from(&self, bytes: &mut [MaybeUninit<u8>]) -> io::Result<(usize, SockAddr)> {
        self.recv_from_with_flags(bytes, 2)
    }
    /// Inspect the next datagram's real source without consuming its payload.
    pub fn peek_sender(&self) -> io::Result<SockAddr> {
        let mut byte = [MaybeUninit::uninit(); 1];
        self.peek_from(&mut byte).map(|(_, address)| address)
    }
    /// Send TCP bytes or a connected UDP datagram.
    pub fn send(&self, bytes: &[u8]) -> io::Result<usize> {
        match self.ready()? {
            Ready::Tcp(stream) => (&*stream).write(bytes),
            Ready::Udp(socket) => socket.send(bytes),
            _ => invalid(),
        }
    }
    /// Native sending does not support ancillary or out-of-band flags.
    pub fn send_with_flags(&self, bytes: &[u8], flags: i32) -> io::Result<usize> {
        if flags != 0 {
            unsupported()
        } else {
            self.send(bytes)
        }
    }
    /// Send one UDP datagram; an unbound UDP socket gets a real ephemeral bind.
    pub fn send_to(&self, bytes: &[u8], address: &SockAddr) -> io::Result<usize> {
        let address = address.as_socket().ok_or(io::ErrorKind::InvalidInput)?;
        if let Inner::Owned(description) = &self.inner {
            let mut description = lock(description);
            Self::validate_address(&description, &address)?;
            if description.ty != Type::DGRAM {
                return unsupported();
            }
            if description.ready.is_none() {
                description.ready = Some(Ready::Udp(Arc::new(Self::open_udp(&description)?)));
            }
        }
        match self.ready()? {
            Ready::Udp(socket) => socket.send_to(bytes, address),
            _ => invalid(),
        }
    }
    /// Native sending supports no per-message UDP flags.
    pub fn send_to_with_flags(
        &self,
        bytes: &[u8],
        address: &SockAddr,
        flags: i32,
    ) -> io::Result<usize> {
        if flags != 0 {
            unsupported()
        } else {
            self.send_to(bytes, address)
        }
    }
    /// Send TCP vectors with std partial-write semantics. UDP stays one datagram.
    pub fn send_vectored(&self, bytes: &[IoSlice<'_>]) -> io::Result<usize> {
        match self.ready()? {
            Ready::Tcp(stream) => (&*stream).write_vectored(bytes),
            _ => unsupported(),
        }
    }
}

#[derive(Clone, Copy)]
enum Setting {
    Keepalive(bool),
    Idle(Duration),
    Interval(Duration),
    Retries(u32),
    NoDelay(bool),
}
impl Setting {
    fn validate(self) -> io::Result<()> {
        match self {
            Self::Idle(value) | Self::Interval(value)
                if value.subsec_nanos() != 0 || !(1..=32767).contains(&value.as_secs()) =>
            {
                invalid()
            }
            Self::Retries(value) if !(1..=127).contains(&value) => invalid(),
            _ => Ok(()),
        }
    }
    fn apply(self, stream: &net::TcpStream) -> io::Result<()> {
        match self {
            Self::Keepalive(value) => stream.set_keepalive_enabled(value),
            Self::Idle(value) => stream.set_keepalive_idle(value),
            Self::Interval(value) => stream.set_keepalive_interval(value),
            Self::Retries(value) => stream.set_keepalive_retries(value),
            Self::NoDelay(value) => stream.set_nodelay(value),
        }
    }
    fn save(self, config: &mut Config) {
        match self {
            Self::Keepalive(value) => config.keepalive = Some(value),
            Self::Idle(value) => config.idle = Some(value),
            Self::Interval(value) => config.interval = Some(value),
            Self::Retries(value) => config.retries = Some(value),
            Self::NoDelay(value) => config.nodelay = Some(value),
        }
    }
}
impl Socket {
    fn set_tcp(&self, setting: Setting) -> io::Result<()> {
        setting.validate()?;
        if let Inner::Owned(description) = &self.inner {
            let mut description = lock(description);
            if description.ty != Type::STREAM {
                return unsupported();
            }
            match &description.ready {
                Some(Ready::Tcp(stream)) => setting.apply(stream)?,
                Some(_) => return unsupported(),
                None => {}
            }
            setting.save(&mut description.config);
            return Ok(());
        }
        match self.ready()? {
            Ready::Tcp(stream) => setting.apply(&stream),
            _ => unsupported(),
        }
    }
    fn get_tcp<T>(
        &self,
        configured: impl FnOnce(Config) -> Option<T>,
        query: impl FnOnce(&net::TcpStream) -> io::Result<T>,
    ) -> io::Result<T> {
        if let Inner::Owned(description) = &self.inner {
            let description = lock(description);
            if description.ty != Type::STREAM {
                return unsupported();
            }
            if description.ready.is_none() {
                return configured(description.config)
                    .ok_or_else(|| io::ErrorKind::NotConnected.into());
            }
        }
        match self.ready()? {
            Ready::Tcp(stream) => query(&stream),
            _ => unsupported(),
        }
    }
    /// Enable native TCP keepalive, or configure it before connection.
    pub fn set_keepalive(&self, enabled: bool) -> io::Result<()> {
        self.set_tcp(Setting::Keepalive(enabled))
    }
    /// Inspect keepalive on the actual native stream or unconnected configuration.
    pub fn keepalive(&self) -> io::Result<bool> {
        self.get_tcp(
            |config| config.keepalive,
            |stream| stream.keepalive_enabled(),
        )
    }
    /// Apply supported native keepalive parameters, then enable keepalive.
    /// Durations must be whole seconds in1..=32767; retry count is1..=127.
    pub fn set_tcp_keepalive(&self, params: &TcpKeepalive) -> io::Result<()> {
        // Validate the complete input before changing even one live option.
        let settings = [
            params.time.map(Setting::Idle),
            params.interval.map(Setting::Interval),
            params.retries.map(Setting::Retries),
        ];
        for setting in settings.iter().flatten() {
            setting.validate()?;
        }
        for setting in settings.into_iter().flatten() {
            self.set_tcp(setting)?;
        }
        self.set_keepalive(true)
    }
    /// Query the real native keepalive idle time, or an explicitly staged value.
    pub fn tcp_keepalive_time(&self) -> io::Result<Duration> {
        self.get_tcp(|config| config.idle, |stream| stream.keepalive_idle())
    }
    /// Query the real native keepalive interval, or an explicitly staged value.
    pub fn tcp_keepalive_interval(&self) -> io::Result<Duration> {
        self.get_tcp(
            |config| config.interval,
            |stream| stream.keepalive_interval(),
        )
    }
    /// Query the real native keepalive retry count, or an explicitly staged value.
    pub fn tcp_keepalive_retries(&self) -> io::Result<u32> {
        self.get_tcp(|config| config.retries, |stream| stream.keepalive_retries())
    }
    /// Disable Nagle through the actual TCP option, or stage it before connection.
    pub fn set_tcp_nodelay(&self, enabled: bool) -> io::Result<()> {
        self.set_tcp(Setting::NoDelay(enabled))
    }
    /// Query Nagle configuration on the real stream or unconnected configuration.
    pub fn tcp_nodelay(&self) -> io::Result<bool> {
        self.get_tcp(|config| config.nodelay, |stream| stream.nodelay())
    }
}

macro_rules! unsupported_options {
    ($(fn $name:ident(&self $(, $argument:ident : $type:ty)*) -> $return:ty;)+) => {
        impl Socket {
            $(#[doc = "The delegated native service does not implement this operation; returns Unsupported."]
            pub fn $name(&self $(, $argument: $type)*) -> io::Result<$return> { unsupported() })+
        }
    }
}
unsupported_options! {
    fn set_reuse_address(&self, _value: bool) -> ();
    fn reuse_address(&self) -> bool;
    fn set_reuse_port(&self, _value: bool) -> ();
    fn reuse_port(&self) -> bool;
    fn set_send_buffer_size(&self, _value: usize) -> ();
    fn send_buffer_size(&self) -> usize;
    fn set_recv_buffer_size(&self, _value: usize) -> ();
    fn recv_buffer_size(&self) -> usize;
    fn set_linger(&self, _value: Option<Duration>) -> ();
    fn linger(&self) -> Option<Duration>;
    fn set_only_v6(&self, _value: bool) -> ();
    fn only_v6(&self) -> bool;
    fn set_ttl_v4(&self, _value: u32) -> ();
    fn ttl_v4(&self) -> u32;
    fn set_tos_v4(&self, _value: u32) -> ();
    fn tos_v4(&self) -> u32;
    fn set_tclass_v6(&self, _value: u32) -> ();
    fn tclass_v6(&self) -> u32;
    fn set_unicast_hops_v6(&self, _value: u32) -> ();
    fn unicast_hops_v6(&self) -> u32;
    fn set_broadcast(&self, _value: bool) -> ();
    fn broadcast(&self) -> bool;
    fn set_tcp_user_timeout(&self, _value: Option<Duration>) -> ();
    fn tcp_user_timeout(&self) -> Option<Duration>;
    fn set_tcp_quickack(&self, _value: bool) -> ();
    fn tcp_quickack(&self) -> bool;
    fn bind_device(&self, _value: Option<&[u8]>) -> ();
    fn device(&self) -> Option<Vec<u8>>;
    fn set_mark(&self, _value: u32) -> ();
    fn mark(&self) -> u32;
}

impl SocketExt for Socket {
    fn is_nonblocking(&self) -> bool {
        match &self.inner {
            Inner::Owned(description) => {
                let description = lock(description);
                match &description.ready {
                    Some(Ready::Tcp(stream)) => stream.is_nonblocking(),
                    Some(Ready::Listener(listener)) => listener.is_nonblocking(),
                    Some(Ready::Udp(socket)) => socket.is_nonblocking(),
                    None => description.config.nonblocking.unwrap_or(false),
                }
            }
            // SAFETY: each pointer is bounded by the owning SockRef lifetime.
            Inner::Tcp(stream) => unsafe { &**stream }.is_nonblocking(),
            Inner::Listener(listener) => unsafe { &**listener }.is_nonblocking(),
            Inner::Udp(socket) => unsafe { &**socket }.is_nonblocking(),
        }
    }
    fn subscribe_readiness(&self, queue: u32, signals: u64, key: u64) -> io::Result<u64> {
        match self.ready()? {
            Ready::Tcp(stream) => stream.subscribe_readiness(queue, signals, key),
            Ready::Listener(listener) => listener.subscribe_readiness(queue, signals, key),
            Ready::Udp(socket) => socket.subscribe_readiness(queue, signals, key),
        }
    }
    fn socket_error(&self) -> io::Result<Option<io::Error>> {
        match self.ready()? {
            Ready::Tcp(stream) => stream.socket_error(),
            Ready::Listener(listener) => listener.socket_error(),
            Ready::Udp(socket) => socket.socket_error(),
        }
    }
}
impl From<net::TcpStream> for Socket {
    fn from(stream: net::TcpStream) -> Self {
        Self::owned(Ready::Tcp(Arc::new(stream)), Type::STREAM)
    }
}
impl From<net::TcpListener> for Socket {
    fn from(listener: net::TcpListener) -> Self {
        Self::owned(Ready::Listener(Arc::new(listener)), Type::STREAM)
    }
}
impl From<net::UdpSocket> for Socket {
    fn from(socket: net::UdpSocket) -> Self {
        Self::owned(Ready::Udp(Arc::new(socket)), Type::DGRAM)
    }
}
impl TryFrom<Socket> for net::TcpStream {
    type Error = io::Error;
    fn try_from(socket: Socket) -> io::Result<Self> {
        socket.into_tcp_stream()
    }
}
impl TryFrom<Socket> for net::TcpListener {
    type Error = io::Error;
    fn try_from(socket: Socket) -> io::Result<Self> {
        socket.into_tcp_listener()
    }
}
impl TryFrom<Socket> for net::UdpSocket {
    type Error = io::Error;
    fn try_from(socket: Socket) -> io::Result<Self> {
        socket.into_udp_socket()
    }
}
impl fmt::Debug for Socket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Socket")
            .field("type", &self.r#type())
            .field("local", &self.local_addr().ok())
            .field("peer", &self.peer_addr().ok())
            .finish_non_exhaustive()
    }
}
impl Read for Socket {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        (&*self).read(bytes)
    }
}
impl Read for &Socket {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        match self.ready()? {
            Ready::Tcp(stream) => (&*stream).read(bytes),
            Ready::Udp(socket) => socket.recv(bytes),
            _ => invalid(),
        }
    }
    fn read_vectored(&mut self, bytes: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        match self.ready()? {
            Ready::Tcp(stream) => (&*stream).read_vectored(bytes),
            _ => unsupported(),
        }
    }
}
impl Write for Socket {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.send(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        (&*self).flush()
    }
}
impl Write for &Socket {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.send(bytes)
    }
    fn write_vectored(&mut self, bytes: &[IoSlice<'_>]) -> io::Result<usize> {
        self.send_vectored(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        match self.ready()? {
            Ready::Tcp(stream) => (&*stream).flush(),
            Ready::Udp(_) => Ok(()),
            _ => invalid(),
        }
    }
}

/// Multicast-interface requests are currently unsupported by the native service.
#[derive(Debug, Copy, Clone)]
pub enum InterfaceIndexOrAddress {
    /// An interface index.
    Index(u32),
    /// An assigned IPv4 address.
    Address(Ipv4Addr),
}
