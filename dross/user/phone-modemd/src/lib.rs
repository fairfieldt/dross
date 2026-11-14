//! The SDM845 modem owner. It starts the modem the first time a client asks,
//! serves the modem's file requests for as long as the modem runs, and runs the
//! location service (`location/control`) on the same QRTR session. Wi-Fi will
//! share it. Grants and bootstrap: src/main.rs.
#![no_std]

extern crate alloc;

pub mod opmode;
pub mod stats;

#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod loc;
#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod modem;
#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod storage;
