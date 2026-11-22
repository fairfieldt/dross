// SPDX-License-Identifier: GPL-2.0-or-later
//! Shared power coordination and read-only state. Raw SMC/PMGR/ACPI authority
//! belongs to platform owners, never to clients of this service.
#![no_std]
pub mod apple;
pub mod battery;
pub mod client;
pub mod coordinator;
pub mod display_idle;
pub mod events;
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
