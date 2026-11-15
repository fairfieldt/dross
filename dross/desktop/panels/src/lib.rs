//! The panels the tray and Settings share: Wi-Fi, the time zone and the volume. Each is built in a window the caller
//! made, hears that window's events through `handle`, and is brought up to date by the caller. One implementation,
//! shown in two places.
#![no_std]
extern crate alloc;

pub mod volume;
pub mod wifi;
pub mod zone;

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

/// Whether the panel stays open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Stay,
    Close,
}
