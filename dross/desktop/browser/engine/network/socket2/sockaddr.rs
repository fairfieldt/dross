//! Typed native addresses, without a sockaddr or descriptor ABI.
use crate::Domain;
use std::fmt;
use std::io;
use std::net::{SocketAddr, SocketAddrV4, SocketAddrV6};
use std::path::Path;

/// Native address-length type. It does not describe a Unix sockaddr.
#[allow(non_camel_case_types)]
pub type socklen_t = u32;
/// Address-domain discriminator.
#[allow(non_camel_case_types)]
pub type sa_family_t = u16;

/// An IPv4 or IPv6 socket address.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SockAddr(SocketAddr);

impl SockAddr {
    /// Native address domain.
    pub fn domain(&self) -> Domain {
        Domain::for_address(self.0)
    }
    /// Native address family.
    pub fn family(&self) -> sa_family_t {
        i32::from(self.domain()) as sa_family_t
    }
    /// Whether this is an IPv4 address.
    pub fn is_ipv4(&self) -> bool {
        self.0.is_ipv4()
    }
    /// Whether this is an IPv6 address.
    pub fn is_ipv6(&self) -> bool {
        self.0.is_ipv6()
    }
    /// Native path-address sockets are unsupported.
    pub fn is_unix(&self) -> bool {
        false
    }
    /// Return the typed IP socket address.
    pub fn as_socket(&self) -> Option<SocketAddr> {
        Some(self.0)
    }
    /// Return an IPv4 address if applicable.
    pub fn as_socket_ipv4(&self) -> Option<SocketAddrV4> {
        match self.0 {
            SocketAddr::V4(address) => Some(address),
            _ => None,
        }
    }
    /// Return an IPv6 address if applicable.
    pub fn as_socket_ipv6(&self) -> Option<SocketAddrV6> {
        match self.0 {
            SocketAddr::V6(address) => Some(address),
            _ => None,
        }
    }
    /// Path-address sockets require a separate delegated native service.
    pub fn unix<P: AsRef<Path>>(_: P) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
impl From<SocketAddr> for SockAddr {
    fn from(address: SocketAddr) -> Self {
        Self(address)
    }
}
impl From<SocketAddrV4> for SockAddr {
    fn from(address: SocketAddrV4) -> Self {
        Self(address.into())
    }
}
impl From<SocketAddrV6> for SockAddr {
    fn from(address: SocketAddrV6) -> Self {
        Self(address.into())
    }
}
impl fmt::Debug for SockAddr {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}
