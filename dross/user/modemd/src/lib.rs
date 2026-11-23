//! The SDM845 modem service (unified-architecture §4.3, PHONE-KERNEL-DRIVERS.md 5.3): boots the modem through the
//! kernel's SecureFirmware session, serves its link (GLINK, the QRTR router, the TFTP, RMTFS, RFSA and locator
//! servers), runs `location/control` on the same router, serves the router to other processes (the QRTR endpoint,
//! `qcom_ipc::client`) and hands the running modem to its next run. Grants and bootstrap: src/main.rs.
#![no_std]

extern crate alloc;

pub mod cellular;
pub mod files;
pub mod handoff;
pub mod opmode;
pub mod stats;

#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod boot;
#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod link;
#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod loc;
#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod modem;
