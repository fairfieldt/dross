// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
extern crate alloc;
pub mod cable;
#[cfg(not(test))]
pub mod phy;
#[cfg(not(test))]
pub mod typec;
