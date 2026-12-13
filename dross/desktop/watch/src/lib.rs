// SPDX-License-Identifier: GPL-2.0-only
//! Oscar watch shell for 416x416 round AMOLED smartwatches (Fossil Gen 6 / hoki).
//!
//! Pure `#![no_std]` + `alloc` graphics and UI state machine shared between the native
//! `aarch64-unknown-none` Dross binary (`oscar-watch`) and host visual verification (`oscar-watch-preview`).
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod gfx;
pub mod math;
pub mod ui;
