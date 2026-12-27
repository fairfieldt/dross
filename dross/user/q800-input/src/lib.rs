//! QEMU Quadra 800 ADB keyboard and mouse decoding, and the read-only kernel event ring.
#![cfg_attr(not(test), no_std)]

pub mod keys;
pub mod mouse;
pub mod ring;
