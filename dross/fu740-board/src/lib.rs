//! Unmatched I2C devices, without any OS: the kernel reads the clock at boot with
//! this and `rv-board` runs it over a granted mapping.
#![no_std]
pub mod i2c;
pub mod sensors;
