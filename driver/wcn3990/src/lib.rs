//! WCN3990 control-plane wire formats. This crate does not grant hardware authority.
#![no_std]
extern crate alloc;
pub mod session;
pub mod wlfw;
pub mod handshake;
pub mod board_data;

// The transport is qcom-ipc's; these paths stay so the WLAN code and its users keep their names.
pub use qcom_ipc::{Error, Result, fifo, glink, glink_edge, qmi, qrtr, router, save, smem, smem_owner, transport};
#[allow(unused_imports)]
use qcom_ipc::{le16, le32, le64};

pub mod ce;
pub mod copy_engine;
pub mod config;
pub mod snoc;
pub mod htc;
pub mod wmi;
pub mod wmi_scan;
pub mod htt_rx;
pub mod htt_tx;
pub mod wifi_key;
pub mod wmi_sta;
pub mod ieee80211;
pub mod wpa;
pub mod eapol;
pub mod net;
pub mod ath_regd;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod handshake_tests;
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
