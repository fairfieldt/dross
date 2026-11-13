// SPDX-License-Identifier: GPL-2.0-only
//! A630 firmware and wire protocols. Hardware power, DMA and MMIO stay with the trusted device owner.
#![no_std]
mod catalog;
pub mod core;
mod core_regs;
pub mod firmware;
pub mod gmu;
pub mod hfi;
pub mod pm4;
pub mod power;
mod regs;
pub mod ring;

pub mod client_memory;
