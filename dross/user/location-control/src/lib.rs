//! Location control: an app starts and stops the GNSS receiver and reads its
//! state. The position never crosses this protocol. See PROTOCOL.md.
#![no_std]

extern crate alloc;

#[cfg(feature = "native")]
pub mod client;
pub mod fake;
#[cfg(feature = "native")]
pub mod server;
pub mod service;
pub mod wire;

/// The broker service name the location owner registers.
pub const SERVICE: &str = "location/control";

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
pub enum BackendKind {
    QualcommModem = 2,
    Fake = 255,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    Unavailable = 0,
    Ready = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Description {
    pub backend: BackendKind,
    pub readiness: Readiness,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Off = 0,
    /// The modem is starting; nothing to search with yet.
    Starting = 1,
    Searching = 2,
    Fix = 3,
    Failed = 4,
}

/// What an app may know about a session. Deliberately no position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub in_view: u8,
    pub heard: u8,
    /// Strongest C/N0 this session, dB-Hz; 0 when none was heard.
    pub best_cn0: u8,
    /// ms since Start; 0 when off.
    pub since_start_ms: u32,
    /// ms from Start to the first fix.
    pub first_fix_ms: Option<u32>,
}
impl Status {
    pub fn fix(&self) -> bool {
        self.state == State::Fix
    }
}
