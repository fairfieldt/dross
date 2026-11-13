// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
//! Source/CPU policy only. This crate has no kernel, syscall or MMIO adapter.
#[path = "../../../src/platform/aarch64/sio_empty_policy.rs"]
pub mod policy;
#[path = "../../../src/platform/aarch64/sio_admac_deny/empty_guard.rs"]
pub mod post_deny_guard;
pub use post_deny_guard as empty_guard;
#[path = "../../../src/platform/aarch64/sio_admac_deny/fresh.rs"]
pub mod fresh;
#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;
