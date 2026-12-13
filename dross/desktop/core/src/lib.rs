//! Portable desktop policy. No syscalls, device pointers, host APIs, or global state.
#![no_std]

extern crate alloc;

pub mod accel;
pub mod canvas;
pub mod composer;
pub mod hid;
pub mod input;
pub mod keyboard;
pub mod latency;
pub mod layouts;
pub mod pack;
pub mod pixels;
pub mod popup;
pub mod protocol;
pub mod seat;
pub mod server;
pub mod settings;
pub mod shell;
pub mod status;
pub mod terminal;
pub mod theme;
pub mod timezone;
