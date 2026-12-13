//! A small Bluetooth LE host: an HCI command, event and ACL codec, a passive scan, and a central
//! that connects to one known peer and reads attributes over ATT.
//!
//! Written from the Bluetooth Core Specification 5.x: Vol 4 Part E (HCI), Vol 3 Part A (L2CAP),
//! Vol 3 Part F (ATT) and Vol 6 Part B §1.3 (device addresses). Section numbers in comments and
//! tests refer to those parts.
//!
//! The crate does no I/O. [`host::Host`] is a state machine driven by the caller: hand it HCI event
//! and ACL packets with the current time, take the packets it wants sent, call
//! [`host::Host::tick`] by [`host::Host::next_deadline`], and read its [`host::HostEvent`]s.
//! Packets carry no transport framing; the UART transport adds the packet type byte
//! ([`hci::PacketType`]).
//!
//! Privacy: a scan receives other people's addresses and advertising data. They are compared in
//! memory only. The public API returns counts and signal strength, never another device's address,
//! name or data: advertising reports are opaque outside this crate, and distinct advertisers are
//! counted by a 32-bit keyed digest that cannot recover an address and is wiped when the scan ends.
#![no_std]
extern crate alloc;

pub mod addr;
pub mod att;
pub mod classic;
pub mod crypto;
pub mod discovery;
pub mod hci;
pub mod hid;
pub mod hidp;
pub mod host;
pub mod l2cap;
pub mod rfcomm;
pub mod sco;
pub mod sdp;
mod scan;
pub mod smp;
mod siphash;

pub use addr::{Address, AddressKind, Peer};
pub use discovery::{Device, RssiHistogram, Transport};
pub use host::{Config, DiscoveryConfig, ConnectConfig, Failure, FailureKind, Host, HostEvent, ScanConfig, ScanSummary, Step};

/// Errors of the codec and of calls into the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// A packet or PDU does not match its layout: too short, too long, or a field out of range.
    Malformed,
    /// A parameter is outside the range the specification allows.
    InvalidParameter,
    /// Another procedure is running.
    Busy,
    /// The operation does not fit the host's state (not started, already done, no address set).
    InvalidState,
    /// There is no connection.
    NotConnected,
}

pub(crate) fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
