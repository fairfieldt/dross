//! One control plane for Bluetooth on every dross machine. The controller's
//! transport and firmware differ per platform; this protocol and its service
//! loop do not. See PROTOCOL.md.
#![no_std]

extern crate alloc;

pub mod client;
pub mod classic_input;
pub mod counts;
pub mod fake;
pub mod host;
pub mod hid_links;
pub mod links;
pub mod server;
pub mod service;
pub mod sim;
pub mod switched;
pub mod store;
pub mod wire;

use alloc::vec::Vec;

pub const MAX_PAGE: usize = 16;
pub const MAX_DISCOVERED: usize = 256;
pub const MAX_PAIRED: usize = 16;
pub const MAX_NAME: usize = 44;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    Denied,
    Unavailable,
    Limit,
    Malformed,
    BadState,
    TimedOut,
    WouldBlock,
}
pub type Result<T> = core::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Le = 1,
    Classic = 2,
}

/// Names one remote device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceId {
    pub transport: Transport,
    /// LE address type as HCI gives it (0 public, 1 random); 0 for BR/EDR.
    pub address_type: u8,
    /// Least significant byte first, as on the air.
    pub address: [u8; 6],
}

/// A device name, cut at a character boundary to fit [`MAX_NAME`] bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Name {
    bytes: [u8; MAX_NAME],
    len: u8,
}
impl Name {
    pub fn new(text: &str) -> Self {
        let mut len = text.len().min(MAX_NAME);
        while !text.is_char_boundary(len) {
            len -= 1;
        }
        let mut bytes = [0; MAX_NAME];
        bytes[..len].copy_from_slice(&text.as_bytes()[..len]);
        Self { bytes, len: len as u8 }
    }
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}
impl core::fmt::Debug for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

pub mod flag {
    /// Accepts connections (LE: connectable advertising).
    pub const CONNECTABLE: u8 = 1;
    /// A keyboard, mouse or other input device.
    pub const INPUT: u8 = 2;
    pub const PAIRED: u8 = 4;
    pub const CONNECTED: u8 = 8;
    /// Paired, and connected again by itself whenever it comes back (a keyboard or mouse that was not
    /// disconnected on purpose).
    pub const RECONNECTS: u8 = 16;
    pub const ALL: u8 = 31;
}

/// A device as discovered or as paired.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: DeviceId,
    pub flags: u8,
    /// dBm, when heard in the current discovery.
    pub rssi: Option<i8>,
    /// GAP Appearance (LE), 0 if unknown.
    pub appearance: u16,
    /// Class of Device (BR/EDR), 0 if unknown.
    pub class: u32,
    pub name: Name,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendKind {
    /// BCM4387 over PCIe (Apple silicon Macs).
    AppleBcm4387 = 1,
    /// WCN3990 over UART (SDM845 phones).
    QualcommWcn3990 = 2,
    /// A USB controller of class e0/01/01 over usbd's HCI link (the VAIO C1MSX's CSR module).
    UsbHci = 3,
    Fake = 255,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    Unavailable = 0,
    Ready = 1,
}
pub mod operation {
    pub const DISCOVER: u32 = 1;
    pub const PAIR: u32 = 2;
    pub const CONNECT: u32 = 4;
    pub const POWER: u32 = 8;
    pub const ALL: u32 = 15;
}
pub mod transports {
    pub const LE: u32 = 1;
    pub const CLASSIC: u32 = 2;
    pub const ALL: u32 = 3;
}
/// What this controller and its host can do now, not what was compiled in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Description {
    pub backend: BackendKind,
    pub readiness: Readiness,
    pub operations: u32,
    /// Transports discovery covers.
    pub transports: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Unknown = 0,
    Off = 1,
    On = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiscoveryState {
    Idle = 0,
    Running = 1,
    Complete = 2,
    Failed = 3,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingState {
    Idle = 0,
    InProgress = 1,
    /// Type the passkey on the device being paired.
    DisplayPasskey = 2,
    /// Both sides show the passkey; Confirm accepts or rejects it.
    ConfirmPasskey = 3,
    Paired = 4,
    Failed = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub power: Power,
    pub discovery: DiscoveryState,
    pub pairing: PairingState,
    /// The newest discovery, 0 before the first.
    pub generation: u64,
    /// This machine's public address, once known.
    pub address: Option<[u8; 6]>,
    pub paired: u8,
    pub connected: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pairing {
    pub state: PairingState,
    pub device: Option<DeviceId>,
    /// 0 to 999999, in the two passkey states.
    pub passkey: Option<u32>,
}
impl Pairing {
    pub const IDLE: Self = Self { state: PairingState::Idle, device: None, passkey: None };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiscoverRequest {
    /// 0 with cursor 0 starts a discovery; otherwise the generation to read.
    pub generation: u64,
    pub cursor: u16,
}
impl DiscoverRequest {
    pub fn validate(self) -> Result<Self> {
        if self.cursor as usize >= MAX_DISCOVERED || (self.generation == 0 && self.cursor != 0) {
            return Err(Error::Malformed);
        }
        Ok(self)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveryPage {
    pub generation: u64,
    pub state: DiscoveryState,
    /// Where to read on; None when this page reached the end of what is known so far.
    pub next_cursor: Option<u16>,
    pub entries: Vec<Device>,
}
