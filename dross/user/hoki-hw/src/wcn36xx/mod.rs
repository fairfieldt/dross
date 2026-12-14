// SPDX-License-Identifier: GPL-2.0-only
//! Pure `#![no_std]` + `alloc` Qualcomm Pronto v3 WCN36xx Wi-Fi driver for
//! Fossil Gen 6 (`hoki`, SDM429W).
//!
//! Layers:
//! - [`dxe`]: Pronto v3 DMA Transfer Engine (DXE) descriptor rings at
//!   `wcnss_mmio + 0x20_2000`, CCU interrupt routing at `wcnss_mmio + 0x20_50dc`,
//!   and V1 TX (40-byte) / RX (76-byte) Buffer Descriptor codecs.
//! - [`hal`]: `WLAN_CTRL` SMD HAL message encoders and response/indication
//!   parsers for Pronto v3 (both WCN3660 non-VHT and WCN3680 VHT variants).
//! - [`station`]: High-level WPA2-PSK / Open STA state machine tying `hal`,
//!   `dxe`, `wcn3990::ieee80211`, `wifi_supplicant::Session`, and
//!   802.3 <-> 802.11 LLC/SNAP conversion together.

extern crate alloc;

pub mod dxe;
pub mod hal;
pub mod station;

/// Physical base address of `wcnss_mmio` on SDM429W (`hoki`).
pub const WCNSS_MMIO_BASE: u64 = 0x0a00_0000;
/// Mapped size of `wcnss_mmio` (`hoki-wcnss-mmio` grant in `qcom_hoki.rs`).
pub const WCNSS_MMIO_SIZE: u64 = 0x0028_0000;
/// Offset of DXE register block inside `wcnss_mmio` (`0x0a20_2000`, 4 KiB).
pub const DXE_BASE_OFF: u64 = 0x0020_2000;
/// Offset of CCU register block inside `wcnss_mmio` (`0x0a20_4000`, 8 KiB).
pub const CCU_BASE_OFF: u64 = 0x0020_4000;
/// Offset of Pronto PMU register block inside `wcnss_mmio` (`0x0a21_b000`, 12 KiB).
pub const PMU_BASE_OFF: u64 = 0x0021_b000;

/// GIC SPI numbers for Pronto WLAN DXE TX and RX interrupts on SDM429W.
pub const WLAN_TX_SPI: u32 = 145;
pub const WLAN_RX_SPI: u32 = 146;

/// Iris RF / Pronto chip variant controlling V1 vs V1-NOVHT HAL message lengths,
/// init CFG tables, and `FEATURE_CAPS_EXCHANGE` flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipVariant {
    /// WCN3620 / WCN3660 / WCN3660B (no 802.11ac VHT: `CONFIG_STA`/`CONFIG_BSS`
    /// use `MSG_VERSION0` and omit the trailing VHT fields).
    Wcn3660,
    /// WCN3680 / WCN3680B (802.11ac VHT: `CONFIG_STA`/`CONFIG_BSS` use
    /// `MSG_VERSION1` and full V1 lengths).
    Wcn3680,
}

pub use dxe::{DxeDma, DxeError, DxeIo, RxBd, RxPacket, TxBd};
pub use hal::{HalError, HalHeader, HalIndication};
pub use station::{
    HalTransport, ScanResult, Security, StationError, StationEvent, StationState, Wcn36xxStation,
    decap_80211_to_eth, encap_eth_to_80211,
};
