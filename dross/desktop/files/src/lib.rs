//! File and media applications.
#![no_std]
extern crate alloc;
include!(concat!(env!("OUT_DIR"), "/messages.rs"));
#[cfg(feature = "app")]
pub mod app;
pub mod photo;
pub mod riff;
