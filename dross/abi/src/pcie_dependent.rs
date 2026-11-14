// SPDX-License-Identifier: GPL-2.0-or-later
//! A function on the M2 PCIe Wi-Fi link owned by another process than the Wi-Fi owner (Bluetooth, 01:00.1).
//! When the Wi-Fi owner dies without a handoff, the kernel's release of the link's DMA group stops DMA at the root
//! port, then takes the link down to reset the chip. MMIO to a link that is down resets the machine, so a
//! registered dependent is signalled first and the link goes down only after it acks, or after it has died.
//!
//! `PCIE_DEPENDENT(config, op, notification, bits)`, `config` a Physical resource covering the function's config page
//! with WRITE:
//! - `REGISTER`: signal `bits` on `notification` (SIGNAL) when a release needs the link. One dependent at a time;
//!   a registration from a new process replaces one whose process has died. Ends with the process.
//! - `QUIESCED`: the caller's process has stopped every access to the function's BARs and config (bus mastering
//!   off): the release finishes now. After it, touch nothing until the Wi-Fi owner says the chip is powered again.
pub const REGISTER: u64 = 1;
pub const QUIESCED: u64 = 2;
/// `PCIE_DEPENDENT(socdma, GROUP_STATE, 0, 0)`, `socdma` the Wi-Fi owner's SocDma grant (READ): where the link's DMA
/// group stands. A later run of the Wi-Fi owner touches the link only once it reads `GROUP_FREE`: a release may
/// still be taking the link down, or waiting for its dependent, when init starts the next run.
pub const GROUP_STATE: u64 = 3;
/// No owner: the next claim may begin.
pub const GROUP_FREE: u64 = 0;
/// An owner holds it, or a release is running.
pub const GROUP_OWNED: u64 = 1;
/// A release has stopped DMA and waits for its dependent's ack.
pub const GROUP_WAITING: u64 = 2;
/// Sealed until reset (a fault, a failed proof, or no generations left).
pub const GROUP_SEALED: u64 = 3;
/// Bluetooth's config page in the PCIe ECAM window.
pub const CONFIG_BASE: u64 = 0x6_9010_1000;
pub const CONFIG_BYTES: u64 = 4096;
