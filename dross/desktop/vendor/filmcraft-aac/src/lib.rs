//! FilmCraft AAC-LC decoder for freestanding Rust targets.
#![no_std]
#![forbid(unsafe_code)]
// Shared upstream table and transform tests also exercise their encoding direction.
#![allow(dead_code)]
extern crate alloc;
mod config;
mod decoder;
mod bitstream;
mod huffman;
mod huffman_tables;
mod ics;
mod mdct;
mod tables;
mod tns;

pub use config::{AdtsHeader, AudioSpecificConfig, ElementType, ProgramConfig, config_layout, split_adts};
pub use decoder::Decoder;

pub use mdct::WindowShape;
pub use tables::{SAMPLE_RATES, sample_rate_index};

/// Samples per AAC-LC frame (per channel).
pub const FRAME_LEN: usize = 1024;

/// Errors from configuration parsing, encoding and decoding.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid configuration: {0}")]
    InvalidConfig(&'static str),
    #[error("unsupported feature: {0}")]
    Unsupported(&'static str),
    #[error("invalid bitstream: {0}")]
    Bitstream(&'static str),
    #[error("unexpected end of access unit")]
    Eof,
}

impl From<bitstream::BitError> for Error {
    fn from(_: bitstream::BitError) -> Self {
        Error::Eof
    }
}

pub type Result<T> = core::result::Result<T, Error>;
