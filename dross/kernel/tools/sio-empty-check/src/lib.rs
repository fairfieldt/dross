// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
//! Source/CPU policy only. This crate has no kernel, syscall or MMIO adapter.
#[path = "../../../src/platform/aarch64/sio_empty_policy.rs"]
pub mod policy;
#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;
