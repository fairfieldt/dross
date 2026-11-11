//! Compile the actual production module; no copied codec or runtime/RTKit model.
#![no_std]
#[path = "../../../src/radio.rs"]
pub mod radio;
#[cfg(test)]
mod tests;
