//! WCN3990 control-plane wire formats. This crate does not grant hardware authority.
#![no_std]
extern crate alloc;
pub mod qmi;
pub mod qrtr;
pub mod session;
pub mod router;
pub mod wlfw;
pub mod handshake;
pub mod board_data;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Length,
    Unsupported,
    Malformed,
    Duplicate,
    Missing,
    Range,
    Busy,
    Uncertain,
    Correlation,
    Remote { result: u16, error: u16 },
}
pub type Result<T> = core::result::Result<T, Error>;

fn le16(b: &[u8]) -> Result<u16> {
    Ok(u16::from_le_bytes(b.try_into().map_err(|_| Error::Length)?))
}
fn le32(b: &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(b.try_into().map_err(|_| Error::Length)?))
}
fn le64(b: &[u8]) -> Result<u64> {
    Ok(u64::from_le_bytes(b.try_into().map_err(|_| Error::Length)?))
}

pub mod ce;
pub mod copy_engine;
pub mod config;
pub mod snoc;
pub mod htc;
pub mod wmi;
pub mod wmi_scan;
pub mod htt_rx;
pub mod htt_tx;
pub mod wmi_sta;
pub mod station;
pub mod radio;
pub mod ieee80211;
pub mod wpa;
pub mod eapol;
pub mod ath_regd;
pub mod fifo;
pub mod glink;
pub mod glink_edge;
pub mod smem;
pub mod smem_owner;
#[cfg(test)]
mod smem_owner_tests;
#[cfg(test)]
mod router_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod handshake_tests;
pub mod transport;
pub mod discovery;
pub mod tftp;
pub mod wlan_asset;

pub mod servreg;
pub mod rfs_request;
#[cfg(test)]
#[path = "../fixtures/rfs_request_tests.rs"]
mod rfs_request_tests;

// Temporary bounded dependency-evidence provider; no backing/storage access.
pub mod rmtfs_negative;

pub mod file_service;
