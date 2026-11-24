//! Native socket readiness for capability-based event loops.
use crate::io;
use crate::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use crate::sys::{AsInner, FromInner, net as net_imp};
use crate::time::Duration;

/// Bind a readiness watch to a socket without exposing its private RPC channel.
#[stable(feature = "dross_os", since = "1.99.1")]
pub trait SocketExt {
    /// Whether the shared native std description returns WouldBlock instead of waiting.
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn is_nonblocking(&self) -> bool;
    /// Register native socket signals on a native EventQueue capability.
    ///
    /// The returned subscription belongs to `queue`; cancel it before dropping
    /// the socket. Closing or retiring the socket cancels its subscriptions.
    /// An invalid queue, signal mask or missing authority returns an error.
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn subscribe_readiness(&self, queue: u32, signals: u64, key: u64) -> io::Result<u64>;
    /// Inspect the current native socket error without clearing it.
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn socket_error(&self) -> io::Result<Option<io::Error>>;
}
#[stable(feature = "dross_os", since = "1.99.1")]
impl SocketExt for TcpStream {
    fn is_nonblocking(&self) -> bool {
        self.as_inner().is_nonblocking()
    }
    fn subscribe_readiness(&self, queue: u32, signals: u64, key: u64) -> io::Result<u64> {
        self.as_inner().subscribe_readiness(queue, signals, key)
    }
    fn socket_error(&self) -> io::Result<Option<io::Error>> {
        self.as_inner().socket_error()
    }
}
#[stable(feature = "dross_os", since = "1.99.1")]
impl SocketExt for TcpListener {
    fn is_nonblocking(&self) -> bool {
        self.as_inner().is_nonblocking()
    }
    fn subscribe_readiness(&self, queue: u32, signals: u64, key: u64) -> io::Result<u64> {
        self.as_inner().subscribe_readiness(queue, signals, key)
    }
    fn socket_error(&self) -> io::Result<Option<io::Error>> {
        self.as_inner().socket_error()
    }
}
#[stable(feature = "dross_os", since = "1.99.1")]
impl SocketExt for UdpSocket {
    fn is_nonblocking(&self) -> bool {
        self.as_inner().is_nonblocking()
    }
    fn subscribe_readiness(&self, queue: u32, signals: u64, key: u64) -> io::Result<u64> {
        self.as_inner().subscribe_readiness(queue, signals, key)
    }
    fn socket_error(&self) -> io::Result<Option<io::Error>> {
        self.as_inner().socket_error()
    }
}
/// Native TCP connection admission without waiting for the handshake.
#[stable(feature = "dross_os", since = "1.99.1")]
pub trait TcpStreamExt: Sized {
    /// Return a nonblocking stream after the service admits the connection.
    /// Wait for writability, inspect `SocketExt::socket_error`, then verify the
    /// peer address before sending application data. Admission has a bounded
    /// 30-second handshake deadline; this never grants network authority.
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn connect_nonblocking(address: &SocketAddr) -> io::Result<Self>;
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn set_keepalive_enabled(&self, enabled: bool) -> io::Result<()>;
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn keepalive_enabled(&self) -> io::Result<bool>;
    /// Set the idle time in whole seconds (1..=32767).
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn set_keepalive_idle(&self, duration: Duration) -> io::Result<()>;
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn keepalive_idle(&self) -> io::Result<Duration>;
    /// Set the probe interval in whole seconds (1..=32767).
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn set_keepalive_interval(&self, duration: Duration) -> io::Result<()>;
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn keepalive_interval(&self) -> io::Result<Duration>;
    /// Set the maximum unanswered probes (1..=127).
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn set_keepalive_retries(&self, retries: u32) -> io::Result<()>;
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn keepalive_retries(&self) -> io::Result<u32>;
}
fn keepalive_seconds(duration: Duration) -> io::Result<u32> {
    if duration.subsec_nanos() != 0 || !(1..=32767).contains(&duration.as_secs()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(duration.as_secs() as u32)
}
#[stable(feature = "dross_os", since = "1.99.1")]
impl TcpStreamExt for TcpStream {
    fn connect_nonblocking(address: &SocketAddr) -> io::Result<Self> {
        net_imp::TcpStream::connect_nonblocking(address).map(Self::from_inner)
    }
    fn set_keepalive_enabled(&self, enabled: bool) -> io::Result<()> {
        self.as_inner().set_option(0, u32::from(enabled))
    }
    fn keepalive_enabled(&self) -> io::Result<bool> {
        Ok(self.as_inner().option(0)? != 0)
    }
    fn set_keepalive_idle(&self, duration: Duration) -> io::Result<()> {
        self.as_inner().set_option(1, keepalive_seconds(duration)?)
    }
    fn keepalive_idle(&self) -> io::Result<Duration> {
        Ok(Duration::from_secs(u64::from(self.as_inner().option(1)?)))
    }
    fn set_keepalive_interval(&self, duration: Duration) -> io::Result<()> {
        self.as_inner().set_option(2, keepalive_seconds(duration)?)
    }
    fn keepalive_interval(&self) -> io::Result<Duration> {
        Ok(Duration::from_secs(u64::from(self.as_inner().option(2)?)))
    }
    fn set_keepalive_retries(&self, retries: u32) -> io::Result<()> {
        if !(1..=127).contains(&retries) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.as_inner().set_option(3, retries)
    }
    fn keepalive_retries(&self) -> io::Result<u32> {
        self.as_inner().option(3)
    }
}

/// Native listener binding options, applied before the service chooses a port.
#[stable(feature = "dross_os", since = "1.99.1")]
pub trait TcpListenerExt: Sized {
    /// Allow rebinding a port still used by connections accepted by an earlier listener.
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn bind_with_reuse(address: &SocketAddr, reuse_address: bool) -> io::Result<Self>;
}
#[stable(feature = "dross_os", since = "1.99.1")]
impl TcpListenerExt for TcpListener {
    fn bind_with_reuse(address: &SocketAddr, reuse_address: bool) -> io::Result<Self> {
        net_imp::TcpListener::bind_with_reuse(address, reuse_address).map(Self::from_inner)
    }
}

/// Native UDP binding options applied before assigning an address.
#[stable(feature = "dross_os", since = "1.99.1")]
pub trait UdpSocketExt: Sized {
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn bind_with_reuse(address: &SocketAddr, reuse_address: bool) -> io::Result<Self>;
}
#[stable(feature = "dross_os", since = "1.99.1")]
impl UdpSocketExt for UdpSocket {
    fn bind_with_reuse(address: &SocketAddr, reuse_address: bool) -> io::Result<Self> {
        net_imp::UdpSocket::bind_with_reuse(address, reuse_address).map(Self::from_inner)
    }
}
