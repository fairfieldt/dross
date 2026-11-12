//! Native socket2 types. These constants identify protocols and address domains;
//! they are never native capability handles or Unix descriptors.
#![allow(non_camel_case_types)]

use std::mem::MaybeUninit;

pub type c_int = i32;
pub const AF_UNIX: c_int = 1;
pub const AF_INET: c_int = 2;
pub const AF_INET6: c_int = 10;
pub const SOCK_STREAM: c_int = 1;
pub const SOCK_DGRAM: c_int = 2;
pub const SOCK_RAW: c_int = 3;
pub const SOCK_SEQPACKET: c_int = 5;
pub const IPPROTO_ICMP: c_int = 1;
pub const IPPROTO_TCP: c_int = 6;
pub const IPPROTO_UDP: c_int = 17;
pub const IPPROTO_ICMPV6: c_int = 58;
pub const IPPROTO_SCTP: c_int = 132;
pub const IPPROTO_UDPLITE: c_int = 136;

impl_debug!(crate::Domain, self::AF_UNIX, self::AF_INET, self::AF_INET6);
impl_debug!(
    crate::Type,
    self::SOCK_STREAM,
    self::SOCK_DGRAM,
    self::SOCK_RAW,
    self::SOCK_SEQPACKET
);
impl_debug!(
    crate::Protocol,
    self::IPPROTO_ICMP,
    self::IPPROTO_TCP,
    self::IPPROTO_UDP,
    self::IPPROTO_ICMPV6,
    self::IPPROTO_SCTP,
    self::IPPROTO_UDPLITE
);

#[derive(Debug)]
pub struct MaybeUninitSlice<'a>(&'a mut [MaybeUninit<u8>]);
impl<'a> MaybeUninitSlice<'a> {
    pub fn new(bytes: &'a mut [MaybeUninit<u8>]) -> Self {
        Self(bytes)
    }
    pub fn as_slice(&self) -> &[MaybeUninit<u8>] {
        self.0
    }
    pub fn as_mut_slice(&mut self) -> &mut [MaybeUninit<u8>] {
        self.0
    }
}
