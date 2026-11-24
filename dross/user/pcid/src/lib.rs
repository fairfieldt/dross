#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;
pub mod acp_parent;
pub mod chipset;
pub mod apple;
pub mod ecam;
pub mod designware;
#[cfg(feature = "native")]
pub mod fu740;
/// The FU740 MSI receiver's setup, rollback and dispatch, apart from the syscalls (fu740.rs).
#[path = "fu740/receiver.rs"]
#[allow(dead_code)]
pub(crate) mod msi_receiver;
pub mod assign;
pub mod enumeration;
pub mod function;
pub mod interrupts;
pub mod port;
pub mod power;

#[cfg(target_os = "none")]
pub mod restart;
