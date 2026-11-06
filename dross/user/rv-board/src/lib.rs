//! Native Unmatched board readings and the RTC time. No regulator, clock, alarm or power changes.
#![no_std]
pub use fu740_board::{i2c, sensors};
#[cfg(not(test))]
pub mod native;
