// SPDX-License-Identifier: GPL-2.0-only
//! Fossil Gen 6 (Qualcomm SDM429W / hoki) hardware driver library.
//!
//! Pure register-trait implementations of the SDM429W SPMI PMIC Arbiter v2/v3,
//! PM660 RTC / Fuel Gauge Gen3 / PON / ERM Haptics, BLSP QUPv2 PIO I2C master,
//! Raydium WT030 PDA2 touchscreen decoder, TLMM button debouncer, and watch IPC
//! wire codecs. All logic builds `#![no_std]` for `aarch64-unknown-none` and
//! is unit-tested on the host with `cargo test -p hoki-hw`.
#![no_std]

#[cfg(test)]
extern crate std;

pub mod adsp_audio;
pub mod bt_watch;
pub mod buttons;
pub mod chatgpt_voice;
pub mod ci13xxx;
pub mod config_store;
pub mod dsi_brightness;
pub mod gnss_client;
pub mod mss_q6v5;
pub mod pm660;
pub mod pn544_nfc;
pub mod protocol;
pub mod qup_i2c;
pub mod qup_spi;
pub mod raydium;
pub mod sdhci_emmc;
pub mod slimbus_bt;
pub mod smd;
pub mod spmi_v2;
pub mod tfa9897;
pub mod uartdm;
pub mod wcn36xx;
pub mod ws_client;
