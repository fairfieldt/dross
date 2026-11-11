//! Native SD block storage for the FU740's dedicated microSD SPI controller.
#![no_std]
pub mod assets;
pub mod block;
pub mod fixture;
pub mod gpt;
pub mod sd;
#[cfg(not(test))]
pub mod native;
#[cfg(not(test))]
pub mod probe;

#[cfg(not(test))]
pub mod platform;
