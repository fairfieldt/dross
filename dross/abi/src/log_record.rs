//! Version 1 of the native retained diagnostic record.

pub const VERSION: u16 = 1;
pub const HEADER_BYTES: usize = 24;
pub const RETAINED_BYTES: usize = 1 << 20;
/// Also covers a line that fills the entire retention window.
pub const MAX_RECORD_BYTES: usize = RETAINED_BYTES + HEADER_BYTES;
pub const INFO: u8 = 6;

/// Fields of the little-endian header. The wire byte after priority is reserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub sequence: u64,
    pub monotonic_us: u64,
    pub priority: u8,
    pub text_bytes: u32,
}

impl Header {
    pub fn encode(self) -> [u8; HEADER_BYTES] {
        let mut bytes = [0; HEADER_BYTES];
        bytes[..2].copy_from_slice(&VERSION.to_le_bytes());
        bytes[2] = self.priority;
        bytes[4..8].copy_from_slice(&self.text_bytes.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.sequence.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.monotonic_us.to_le_bytes());
        bytes
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record<'a> {
    pub header: Header,
    /// Bytes of one line, without the final newline.
    pub text: &'a [u8],
}

impl<'a> Record<'a> {
    pub fn decode(bytes: &'a [u8]) -> Option<Self> {
        let (header, text) = bytes.split_at_checked(HEADER_BYTES)?;
        let text_bytes = u32::from_le_bytes(header[4..8].try_into().ok()?);
        if u16::from_le_bytes(header[..2].try_into().ok()?) != VERSION
            || header[2] > 7
            || header[3] != 0
            || text.len() != text_bytes as usize
            || bytes.len() > MAX_RECORD_BYTES
        {
            return None;
        }
        Some(Self {
            header: Header {
                priority: header[2],
                text_bytes,
                sequence: u64::from_le_bytes(header[8..16].try_into().ok()?),
                monotonic_us: u64::from_le_bytes(header[16..24].try_into().ok()?),
            },
            text,
        })
    }
}

/// Compatibility presentation for Unixd and old native binaries using LOG_READ.
pub mod kmsg {
    use super::Header;
    use core::fmt::{self, Write};

    /// A priority digit, two decimal u64s and the separators, excluding newline.
    pub const MAX_PREFIX: usize = 46;

    /// Legacy byte span of the prefix and final newline. The retention cursor is
    /// measured in these spans plus text bytes, even when read as native records.
    pub fn overhead(sequence: u64, monotonic_us: u64) -> usize {
        9 + sequence.max(1).ilog10() as usize + monotonic_us.max(1).ilog10() as usize
    }

    pub fn prefix(header: Header, out: &mut [u8; MAX_PREFIX]) -> &[u8] {
        struct Writer<'a> {
            out: &'a mut [u8],
            used: usize,
        }
        impl Write for Writer<'_> {
            fn write_str(&mut self, text: &str) -> fmt::Result {
                let end = self.used + text.len();
                self.out[self.used..end].copy_from_slice(text.as_bytes());
                self.used = end;
                Ok(())
            }
        }
        assert!(header.priority <= 7);
        let mut writer = Writer { out, used: 0 };
        let _ = write!(
            writer,
            "{},{},{},-;",
            header.priority, header.sequence, header.monotonic_us
        );
        let used = writer.used;
        &out[..used]
    }
}
