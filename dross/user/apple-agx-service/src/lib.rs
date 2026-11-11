//! Restricted client protocol and host-testable lifetime bookkeeping only.
//! No firmware executor, hardware access, parameter fabrication or operational dispatcher.
#![no_std]
#![forbid(unsafe_code)]
extern crate alloc;

pub mod lifetime;
pub mod sync;
pub mod wire;
