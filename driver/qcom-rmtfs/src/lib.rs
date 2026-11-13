//! Pure protocol/model only. No provider, hardware authority, DMA allocation,
//! NV access, secure call or kernel integration exists in this crate.
#![no_std]
extern crate alloc;
pub mod image;
pub mod metadata;
pub mod model;
pub mod plan;
pub mod wire;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Wire(wcn3990::Error),
    Length,
    Malformed,
    Unsupported,
    Correlation,
    Bounds,
    Busy,
    NoMemory,
    Uncertain,
}
pub type Result<T> = core::result::Result<T, Error>;
impl From<wcn3990::Error> for Error {
    fn from(e: wcn3990::Error) -> Self {
        Self::Wire(e)
    }
}

pub mod service;
