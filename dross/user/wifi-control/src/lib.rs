//! One control plane for Wi-Fi policy; OETH remains the packet transport.
#![no_std]

extern crate alloc;

pub mod profile;
pub mod service;
pub mod wire;
pub mod store;
pub mod client;
pub mod server;
pub mod fake;
pub mod owner;

use alloc::vec::Vec;

pub const MAX_SCAN_PAGE: usize = 32;
pub const MAX_SCAN_ENTRIES: usize = 256;
pub const MAX_PROFILES: usize = 16;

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
pub struct Ssid {
    bytes: [u8; 32],
    len: u8,
}
impl Ssid {
    /// An empty SSID represents a hidden BSS; saved profiles require a name.
    pub fn new(value: &[u8]) -> Result<Self> {
        if value.len() > 32 {
            return Err(Error::Malformed);
        }
        let mut bytes = [0; 32];
        bytes[..value.len()].copy_from_slice(value);
        Ok(Self {
            bytes,
            len: value.len() as u8,
        })
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }
    pub fn len(&self) -> usize {
        self.len as usize
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum BackendKind {
    Rtl8822ce = 1,
    AppleBrcmfmac = 2,
    QualcommWcn3990 = 3,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Readiness {
    Unavailable = 0,
    Ready = 1,
    Uncertain = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Radio {
    Unknown = 0,
    Off = 1,
    On = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Link {
    Down = 0,
    Associating = 1,
    Authenticating = 2,
    Authorized = 3,
    Unknown = 4,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ScanState {
    Idle = 0,
    Running = 1,
    Complete = 2,
    Failed = 3,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Security {
    Unknown = 0,
    Open = 1,
    Wpa2PersonalCcmp = 2,
    OtherProtected = 3,
}

/// These bits describe an admitted backend's actual operations, not compiled code.
pub mod capability {
    pub const SCAN: u32 = 1;
    pub const JOIN: u32 = 2;
    pub const DISCONNECT: u32 = 4;
    pub const SET_RADIO: u32 = 8;
    pub const ALL: u32 = SCAN | JOIN | DISCONNECT | SET_RADIO;
    pub const OPEN: u32 = 1;
    pub const WPA2_PERSONAL_CCMP: u32 = 2;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Description {
    pub backend: BackendKind,
    pub readiness: Readiness,
    pub operations: u32,
    pub security: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub radio: Radio,
    pub link: Link,
    pub profile: Option<profile::ProfileId>,
    pub bssid: Option<[u8; 6]>,
    pub ssid: Ssid,
    pub frequency_mhz: Option<u16>,
    pub signal_dbm: Option<i16>,
    pub scan_generation: u64,
    pub scan: ScanState,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bss {
    pub bssid: [u8; 6],
    pub ssid: Ssid,
    pub frequency_mhz: u16,
    pub signal_dbm: i16,
    pub security: Security,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanRequest {
    /// Zero starts a scan; nonzero reads that existing bounded result snapshot.
    pub generation: u64,
    pub cursor: u16,
}
impl ScanRequest {
    pub fn validate(self) -> Result<Self> {
        if (self.generation == 0 && self.cursor != 0) || self.cursor as usize >= MAX_SCAN_ENTRIES {
            return Err(Error::Malformed);
        }
        Ok(self)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanPage {
    pub generation: u64,
    pub state: ScanState,
    /// None is the end of this snapshot, not proof that a running scan finished.
    pub next_cursor: Option<u16>,
    pub entries: Vec<Bss>,
}

pub fn valid_bssid(value: [u8; 6]) -> bool {
    value != [0; 6] && value[0] & 1 == 0
}
