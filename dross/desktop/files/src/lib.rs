//! File and media applications.
#![no_std]
extern crate alloc;
include!(concat!(env!("OUT_DIR"), "/messages.rs"));
#[cfg(feature = "app")]
pub mod app;
pub mod mp3;
pub mod photo;
pub mod riff;

pub enum Media {
    Wave(riff::Wave),
    Movie(riff::Movie),
    Mp3(alloc::boxed::Box<mp3::Mp3>),
}
