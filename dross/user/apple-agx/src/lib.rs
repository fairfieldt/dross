// SPDX-License-Identifier: GPL-2.0-or-later
//! Passive T8112/G14G protocol helpers for the trusted native AGX owner.
//!
//! No hardware access, allocation, table publication, cache maintenance or firmware startup is performed here.
#![no_std]
#![forbid(unsafe_code)]

pub mod bootstrap;
pub mod compute;
pub mod event;
pub mod fault;
pub mod handoff;
pub mod identity;
pub mod mailbox;
pub mod params;
pub mod queue;
pub mod render;
pub mod uat;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Address,
    Alignment,
    EmptyRange,
    CrossHalf,
    Context,
    ZeroTable,
    Priority,
    Length,
    Channel,
    Index,
    Overlap,
    Chip,
}
