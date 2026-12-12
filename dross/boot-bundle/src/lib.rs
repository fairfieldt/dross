//! The boot bundle's outer form, as the loader hands it to the kernel: a `DROSSRV1` module bundle as it is, or one
//! deflated to fit a small boot partition (the phones' 64 MiB `boot_a`), as `rv64/pack.py --deflate` writes it:
//!
//! | bytes | field |
//! |---|---|
//! | 0..8 | `DROSSRZ1` |
//! | 8..16 | the `DROSSRV1` bundle's length, little-endian: a nonzero multiple of 4096, at most `MAX_BUNDLE` |
//! | 16..24 | the zlib stream's length |
//! | 24..32 | zero |
//! | 32.. | the zlib stream (RFC 1950, its Adler-32 checked), then zeros to a page boundary |
#![no_std]
extern crate alloc;

pub mod boot_profiles;
pub mod directory;

use core::fmt;
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};

/// A module bundle as it is (`rv64/pack.py`).
pub const PLAIN: &[u8; 8] = b"DROSSRV1";
/// A deflated module bundle.
pub const DEFLATED: &[u8; 8] = b"DROSSRZ1";
/// The deflated form's header; the stream follows it.
pub const HEADER: usize = 32;
/// The largest bundle a deflated one may unpack to.
pub const MAX_BUNDLE: u64 = 1 << 30;

/// What the loader handed over.
#[derive(Debug, PartialEq, Eq)]
pub enum Form<'a> {
    /// A `DROSSRV1` bundle, used where it lies.
    Plain,
    /// A deflated bundle: `inflate(stream, out)` with `out` exactly `size` bytes gives the `DROSSRV1` bundle.
    Deflated { size: usize, stream: &'a [u8] },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Neither magic: not a bundle from `rv64/pack.py`.
    Magic,
    /// Fewer bytes than the deflated header, or its reserved word isn't zero.
    Header,
    /// The bundle length the header gives isn't a nonzero multiple of 4096 up to `MAX_BUNDLE`.
    Size(u64),
    /// The stream length runs past what the loader handed over.
    Stream { stream: u64, available: u64 },
    /// The stream is not valid zlib, or its Adler-32 doesn't match: the bundle was damaged.
    Corrupt(TINFLStatus),
    /// The stream ended this many bytes short of the length the header gives.
    Short { got: usize, want: usize },
    /// The stream holds more than the length the header gives.
    Long(usize),
    /// The stream ended before its last byte was read.
    Trailing { read: usize, stream: usize },
    /// It unpacked to something that isn't a `DROSSRV1` bundle.
    Inner,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Magic => write!(f, "neither DROSSRV1 nor DROSSRZ1: not a module bundle"),
            Error::Header => write!(f, "deflated bundle header is short or damaged"),
            Error::Size(size) => write!(f, "deflated bundle says it unpacks to {size} bytes, not a page multiple up to 1 GiB"),
            Error::Stream { stream, available } => {
                write!(f, "deflated bundle's stream is {stream} bytes, but only {available} follow the header")
            }
            Error::Corrupt(status) => write!(f, "deflated bundle is corrupt ({status:?}: bad data or Adler-32)"),
            Error::Short { got, want } => write!(f, "deflated bundle unpacked to {got} bytes, not {want}"),
            Error::Long(want) => write!(f, "deflated bundle unpacks to more than the {want} bytes its header gives"),
            Error::Trailing { read, stream } => write!(f, "deflated bundle's stream ended at {read} of {stream} bytes"),
            Error::Inner => write!(f, "deflated bundle unpacked to something that isn't a DROSSRV1 bundle"),
        }
    }
}

/// Which form `bytes`, the whole range the loader handed over, is in.
pub fn form(bytes: &[u8]) -> Result<Form<'_>, Error> {
    match bytes.get(..8) {
        Some(m) if m == PLAIN => return Ok(Form::Plain),
        Some(m) if m == DEFLATED => {}
        _ => return Err(Error::Magic),
    }
    let header = bytes.get(..HEADER).ok_or(Error::Header)?;
    let word = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().unwrap());
    if word(24) != 0 {
        return Err(Error::Header);
    }
    let size = word(8);
    if size == 0 || size % 4096 != 0 || size > MAX_BUNDLE {
        return Err(Error::Size(size));
    }
    let (stream, available) = (word(16), (bytes.len() - HEADER) as u64);
    if stream == 0 || stream > available {
        return Err(Error::Stream { stream, available });
    }
    Ok(Form::Deflated { size: size as usize, stream: &bytes[HEADER..HEADER + stream as usize] })
}

/// Unpacks `stream` into all of `out`, which must be the length the header gives. On an error `out` holds no bundle.
pub fn inflate(stream: &[u8], out: &mut [u8]) -> Result<(), Error> {
    // 10.5 KB of tables: on the heap, not the boot stack.
    let mut state = alloc::boxed::Box::<DecompressorOxide>::default();
    let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    let (status, read, written) = decompress(&mut state, stream, out, 0, flags);
    match status {
        TINFLStatus::Done if written != out.len() => Err(Error::Short { got: written, want: out.len() }),
        TINFLStatus::Done if read != stream.len() => Err(Error::Trailing { read, stream: stream.len() }),
        TINFLStatus::Done if out.get(..8) != Some(PLAIN) => Err(Error::Inner),
        TINFLStatus::Done => Ok(()),
        TINFLStatus::HasMoreOutput => Err(Error::Long(out.len())),
        TINFLStatus::NeedsMoreInput | TINFLStatus::FailedCannotMakeProgress => {
            Err(Error::Short { got: written, want: out.len() })
        }
        other => Err(Error::Corrupt(other)),
    }
}

#[cfg(test)]
mod tests;
