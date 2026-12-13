// SPDX-License-Identifier: GPL-2.0-or-later
//! Shared power coordination and read-only state. Raw SMC/PMGR/ACPI authority
//! belongs to platform owners, never to clients of this service.
#![no_std]
#[cfg(all(target_arch = "x86_64", feature = "native"))]
extern crate alloc;
pub mod apple;
pub mod battery;
pub mod client;
pub mod coordinator;
pub mod cpu_performance;
#[cfg(all(target_arch = "x86_64", feature = "native"))]
pub mod deck;
#[cfg(any(test, all(target_arch = "x86_64", feature = "native")))]
mod deck_plan;
pub mod deck_wifi;
pub mod display_idle;
pub mod events;
pub mod fajita_charge;
pub mod lid;
pub mod participant;
pub mod platform;
pub mod provider;
pub mod qcom;
pub mod restart;
pub mod service;
pub mod smc;
pub mod source;
pub mod supervisor;
pub mod suspend;
pub mod system;
pub mod wire;

pub mod retained;
#[cfg(any(test,target_arch="x86"))]
pub mod vaio_plan;
