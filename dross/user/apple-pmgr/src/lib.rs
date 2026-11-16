// SPDX-License-Identifier: GPL-2.0-or-later
//! Trusted PMGR hardware mechanism. Policy and system sleep belong to powerd.
#![no_std]
pub use bootinfo::apple_pmgr::{Domain, NODES};
pub mod client;
pub mod engine;
pub mod gate;
pub mod service;
pub mod wire;

pub mod muted;
#[cfg(feature = "native")]
pub mod muted_native;

pub mod muted_guard;

pub mod muted_service;

pub mod diagnostic;

pub mod muted_deny;

pub mod guard_reply;

pub mod deny_admission;
