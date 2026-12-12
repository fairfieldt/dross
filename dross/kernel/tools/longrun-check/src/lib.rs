//! The kernel's LongRun protocol (`kernel/src/platform/pc/longrun.rs`) against a model of a Transmeta Crusoe's
//! registers, on the host: what only the VAIO's own CPU can show is listed in README.md.
#![no_std]
#[path = "../../../src/platform/pc/longrun.rs"]
pub mod longrun;
#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;
