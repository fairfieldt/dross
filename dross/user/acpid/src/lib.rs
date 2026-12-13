//! acpid's machine-independent parts, tested on the host: the Sony SPIC's protocol, the control-method battery as
//! powerd's snapshot, and the small private channels acpid answers on PC laptops.
#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod battery;
pub mod spic;
pub mod vaio_routes;
pub mod wire;
