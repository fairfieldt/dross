//! One allocation-free ring for both native and compatibility log readers.
use alloc::vec::Vec;
use core::fmt::{self, Write};
use dross_abi::{
    Error,
    log_record::{self, HEADER_BYTES, Header, kmsg},
};

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Native,
    Kmsg,
}

/// Record starts have the same byte positions as in the original kmsg ring.
/// Each record occupies exactly its old rendered span; metadata takes less
/// space than the old prefix. This keeps the 1 MiB overwrite window and lets
/// old and new readers exchange a cursor across a service restart.
pub(crate) struct Ring<const N: usize> {
    buf: [u8; N],
    /// First wholly retained record. The byte window may start inside its predecessor.
    oldest: u64,
    written: u64,
    sequence: u64,
}

impl<const N: usize> Ring<N> {
    pub(crate) const fn new() -> Self {
        Self {
            buf: [0; N],
            oldest: 0,
            written: 0,
            sequence: 0,
        }
    }

    fn at(position: u64) -> usize {
        (position % N as u64) as usize
    }

    fn put(&mut self, position: u64, bytes: &[u8]) {
        let start = Self::at(position);
        let (first, second) = bytes.split_at(bytes.len().min(N - start));
        self.buf[start..start + first.len()].copy_from_slice(first);
        self.buf[..second.len()].copy_from_slice(second);
    }

    fn append_text(&mut self, mut position: u64, bytes: &[u8]) {
        for (index, chunk) in bytes.split(|&b| b == b'\n').enumerate() {
            if index != 0 {
                self.put(position, b" ");
                position += 1;
            }
            self.put(position, chunk);
            position += chunk.len() as u64;
        }
    }

    fn extend_text(&self, out: &mut Vec<u8>, position: u64, len: usize) {
        let start = Self::at(position);
        let first = len.min(N - start);
        out.extend_from_slice(&self.buf[start..start + first]);
        out.extend_from_slice(&self.buf[..len - first]);
    }

    fn span(&self, start: u64) -> usize {
        u32::from_le_bytes(core::array::from_fn(|i| {
            self.buf[Self::at(start + i as u64)]
        })) as usize
    }

    /// Evict whole records before any byte of their metadata is overwritten.
    fn make_room(&mut self, end: u64) {
        let floor = end.saturating_sub(N as u64);
        while self.oldest < floor {
            self.oldest += self.span(self.oldest) as u64;
        }
    }

    pub(crate) fn record(&mut self, monotonic_us: u64, args: fmt::Arguments) {
        let sequence = self.sequence;
        let start = self.written;
        let overhead = kmsg::overhead(sequence, monotonic_us);
        let mut writer = TextWriter {
            ring: self,
            end: start + overhead as u64,
            limit: start + N as u64,
        };
        let _ = writer.write_fmt(args);
        let end = writer.end;
        self.written = end;
        self.sequence += 1;
        // As before, a line larger than the whole ring overwrites all older
        // records but cannot itself be read from any cursor.
        if end - start > N as u64 {
            self.oldest = end;
            return;
        }
        let span = (end - start) as u32;
        self.make_room(end);
        // Span (LE u32), then unsigned LEB128 sequence and timestamp. For each
        // u64, LEB128 takes at most as many bytes as its decimal representation.
        let mut meta = [0; kmsg::MAX_PREFIX + 1];
        meta[..4].copy_from_slice(&span.to_le_bytes());
        let after_seq = 4 + write_varint(sequence, &mut meta[4..]);
        write_varint(monotonic_us, &mut meta[after_seq..]);
        self.put(start, &meta[..overhead]);
    }

    pub(crate) fn record_loss(&mut self, us: u64, lost: u64) {
        if lost != 0 {
            self.record(
                us,
                format_args!("({lost} log records lost: the log was held too long)"),
            );
        }
    }

    fn read_varint(&self, start: &mut u64, end: u64) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            if *start >= end {
                return None;
            }
            let byte = self.buf[Self::at(*start)];
            *start += 1;
            if shift == 63 && byte > 1 {
                return None;
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Some(value);
            }
        }
        None
    }

    pub(crate) fn read(
        &self,
        cursor: &mut u64,
        format: Format,
        capacity: usize,
    ) -> Result<Vec<u8>, Error> {
        let floor = self.written.saturating_sub(N as u64);
        let mut start = *cursor;
        if start < floor {
            start = self.oldest;
            // LOG_READ used to scan for the next newline from floor, even
            // if floor was precisely at the start of a retained record.
            if self.oldest == floor {
                start += self.span(start) as u64;
            }
        }
        if start >= self.written {
            return Err(Error::ShouldWait);
        }
        // User cursors are opaque. Bound every decode, including a bad value
        // pointing inside a record, by the initialized portion of the ring.
        if self.written - start < 4 {
            return Err(Error::InvalidArgs);
        }
        let span = self.span(start);
        if span < 9 || span as u64 > self.written - start {
            return Err(Error::InvalidArgs);
        }
        let end = start + span as u64;
        let mut meta = start + 4;
        let sequence = self.read_varint(&mut meta, end).ok_or(Error::InvalidArgs)?;
        let monotonic_us = self.read_varint(&mut meta, end).ok_or(Error::InvalidArgs)?;
        let overhead = kmsg::overhead(sequence, monotonic_us);
        let text_bytes = span.checked_sub(overhead).ok_or(Error::InvalidArgs)?;
        let text_start = start + overhead as u64;
        if meta > text_start {
            return Err(Error::InvalidArgs);
        }
        let header = Header {
            sequence,
            monotonic_us,
            priority: log_record::INFO,
            text_bytes: text_bytes as u32,
        };
        let size = match format {
            Format::Native => HEADER_BYTES + text_bytes,
            Format::Kmsg => span,
        };
        if size > capacity {
            return Err(Error::OutOfRange);
        }
        let mut out = Vec::new();
        out.try_reserve_exact(size).map_err(|_| Error::NoMemory)?;
        match format {
            Format::Native => out.extend_from_slice(&header.encode()),
            Format::Kmsg => out.extend_from_slice(kmsg::prefix(header, &mut [0; kmsg::MAX_PREFIX])),
        }
        self.extend_text(&mut out, text_start, text_bytes);
        if matches!(format, Format::Kmsg) {
            out.push(b'\n');
        }
        *cursor = end;
        Ok(out)
    }
}

struct TextWriter<'a, const N: usize> {
    ring: &'a mut Ring<N>,
    end: u64,
    limit: u64,
}

impl<const N: usize> Write for TextWriter<'_, N> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.end + text.len() as u64;
        if end <= self.limit {
            self.ring.make_room(end);
            self.ring.append_text(self.end, text.as_bytes());
        }
        self.end = end;
        Ok(())
    }
}

fn write_varint(mut value: u64, mut out: &mut [u8]) -> usize {
    let capacity = out.len();
    while value >= 0x80 {
        out[0] = value as u8 | 0x80;
        out = &mut out[1..];
        value >>= 7;
    }
    out[0] = value as u8;
    capacity - out.len() + 1
}
