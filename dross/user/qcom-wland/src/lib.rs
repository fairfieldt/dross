//! The phones' Wi-Fi owner (OnePlus 6 and 6T, WCN3990): the shared Wi-Fi control API over the radio
//! (`wcn3990::radio`), with saved networks in the owner store every Wi-Fi owner uses (oscar_wifi_control::owner).
//! `main.rs` is the service: grants, interrupts, netd's OETH link, the stop and handoff.
#![no_std]
extern crate alloc;

pub mod backend;
pub mod wlfw;
