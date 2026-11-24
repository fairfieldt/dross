//! Decode one MP4 audio packet at a time, trimming encoder priming and final padding.
use super::table::{self, Sample, Track, child, word};
use crate::{aac::Decoder, riff::ReadAt};
use alloc::vec::Vec;

fn descriptor(data: &[u8], tag: u8) -> Option<&[u8]> {
    if data.first()? != &tag {
        return None;
    }
    let mut size = 0usize;
    for index in 1..=4 {
        let byte = *data.get(index)?;
        size = (size << 7) | usize::from(byte & 127);
        if byte & 128 == 0 {
            return data.get(index + 1..index + 1 + size);
        }
    }
    None
}

fn config(entry: &[u8]) -> Option<&[u8]> {
    // Version-zero ISO AudioSampleEntry, followed by an MPEG-4 ES descriptor.
    if entry.get(8..10)? != [0, 0] {
        return None;
    }
    let esds = child(entry.get(28..)?, b"esds")?;
    let es = descriptor(esds.get(4..)?, 3)?;
    let flags = *es.get(2)?;
    let mut at = 3 + usize::from(flags & 128 != 0) * 2;
    if flags & 64 != 0 {
        at += 1 + usize::from(*es.get(at)?);
    }
    if flags & 32 != 0 {
        at += 2;
    }
    let codec = descriptor(es.get(at..)?, 4)?;
    if *codec.first()? != 0x40 || codec.get(1)? >> 2 != 5 {
        return None;
    }
    descriptor(codec.get(13..)?, 5)
}

pub(super) struct Edit {
    pub start: i64,
    pub delay_ns: u64,
    pub duration: Option<u64>,
}

/// The common contiguous edit, optionally preceded by an empty edit on the movie timeline.
pub(super) fn edit(trak: &[u8], movie_scale: u32, track_scale: u32) -> Option<Edit> {
    let Some(elst) = child(trak, b"edts").and_then(|edts| child(edts, b"elst")) else {
        return Some(Edit {
            start: 0,
            delay_ns: 0,
            duration: None,
        });
    };
    let stride = match elst.first()? {
        0 => 12,
        1 => 20,
        _ => return None,
    };
    let count = word(elst, 4)? as usize;
    if !(1..=2).contains(&count) || elst.len() != 8 + count * stride {
        return None;
    }
    let mut delay_ns = 0;
    for (i, row) in elst[8..].chunks_exact(stride).enumerate() {
        if row.get(stride - 4..)? != [0, 1, 0, 0] {
            return None;
        }
        let (length, start) = if stride == 12 {
            (u64::from(word(row, 0)?), i64::from(word(row, 4)? as i32))
        } else {
            (
                u64::from_be_bytes(row[..8].try_into().ok()?),
                i64::from_be_bytes(row[8..16].try_into().ok()?),
            )
        };
        if start == -1 && i == 0 && count == 2 {
            delay_ns = length.checked_mul(1_000_000_000)? / u64::from(movie_scale);
        } else if start >= 0 && i + 1 == count {
            let duration = length.checked_mul(u64::from(track_scale))? / u64::from(movie_scale);
            return Some(Edit {
                start,
                delay_ns,
                duration: Some(duration),
            });
        } else {
            return None;
        }
    }
    None
}

pub enum AudioStep {
    Decode,
    Frames(usize),
    End,
}

pub struct Audio {
    decoder: Decoder,
    samples: Vec<Sample>,
    index: usize,
    packet: Vec<u8>,
    skip: u64,
    initial_skip: u64,
    output_frames: u64,
    total_frames: u64,
    pub delay_ns: u64,
    pub due: u64,
}
impl Audio {
    pub(super) fn open(track: &Track<'_>, size: u64, edit: Edit) -> Option<Self> {
        if track.codec != b"mp4a" {
            return None;
        }
        let decoder = Decoder::new(config(track.entry)?)?;
        // One media tick is one source sample in an AAC sound track.
        if track.scale != decoder.rate() {
            return None;
        }
        let samples = table::samples(track.table, size, 8192)?;
        let last = samples.last()?;
        let end = u64::try_from(last.pts + i64::from(last.duration)).ok()?;
        let skip = u64::try_from(edit.start).ok()?;
        let duration = end.checked_sub(skip)?;
        let duration = duration.min(edit.duration.unwrap_or(duration));
        let total_frames = duration
            .checked_mul(48_000)?
            .div_ceil(u64::from(track.scale));
        Some(Self {
            decoder,
            samples,
            index: 0,
            packet: Vec::new(),
            skip,
            initial_skip: skip,
            output_frames: 0,
            total_frames,
            delay_ns: edit.delay_ns,
            due: 0,
        })
    }

    pub fn next(&mut self, src: &mut impl ReadAt, pcm: &mut [u8]) -> Option<AudioStep> {
        if self.output_frames == self.total_frames {
            return Some(AudioStep::End);
        }
        if !self.decoder.pending() {
            let sample = self.samples.get(self.index)?;
            sample.read(src, &mut self.packet)?;
            self.decoder.decode(&self.packet)?;
            self.index += 1;
            let trim = self.skip.min(1024);
            self.decoder.skip_frames(trim as usize);
            self.skip -= trim;
            if !self.decoder.pending() {
                return Some(AudioStep::Decode);
            }
        }
        let n = self.decoder.pcm(pcm);
        let remaining = self.total_frames - self.output_frames;
        Some(AudioStep::Frames((n as u64).min(remaining) as usize))
    }

    pub fn advance(&mut self, count: usize) {
        self.decoder.advance(count);
        self.output_frames += count as u64;
    }

    pub(super) fn rewind(&mut self) {
        self.decoder.reset();
        self.index = 0;
        self.skip = self.initial_skip;
        self.output_frames = 0;
        self.due = 0;
    }
}
