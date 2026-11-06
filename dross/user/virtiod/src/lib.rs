//! Virtio 1.x over MMIO: what doesn't need a running system, so that it can be tested on a host.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
pub mod keys;
pub mod queue;
