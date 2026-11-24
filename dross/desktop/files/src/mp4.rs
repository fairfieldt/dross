//! Non-fragmented ISO BMFF video. Decode one access unit per event-loop turn.
mod audio;
mod color;
mod table;
use crate::riff::ReadAt;
use alloc::{boxed::Box, vec::Vec};
pub use audio::{Audio, AudioStep};
use oscar_ui::widgets::Picture;
use rusty_h264_common::{YuvFrame, nal::emulation_unprevent};
use rusty_h264_decoder::{Decoder, Sps};
use table::{Sample, Track, boxes, child, metadata, samples};

struct Avc {
    prefix: Vec<u8>,
    length_bytes: usize,
    width: usize,
    height: usize,
    bt709: bool,
    full_range: bool,
}

fn append_nal(target: &mut Vec<u8>, nal: &[u8]) -> Option<()> {
    if nal.first()? & 0x80 != 0 || nal.windows(3).any(|s| s == [0, 0, 1]) {
        return None;
    }
    target.extend_from_slice(&[0, 0, 0, 1]);
    target.extend_from_slice(nal);
    Some(())
}

impl Avc {
    fn parse(entry: &[u8]) -> Option<Self> {
        let dimensions = entry.get(24..28)?;
        let width = usize::from(u16::from_be_bytes(dimensions[..2].try_into().ok()?));
        let height = usize::from(u16::from_be_bytes(dimensions[2..].try_into().ok()?));
        let props = entry.get(78..)?;
        let config = child(props, b"avcC")?;
        if *config.first()? != 1 {
            return None;
        }
        let length_bytes = usize::from(config.get(4)? & 3) + 1;
        let mut rest = config.get(5..)?;
        let mut prefix = Vec::new();
        let mut signal = None;
        for kind in [7, 8] {
            let count = *rest.first()? & if kind == 7 { 31 } else { 255 };
            if count == 0 || count > 16 {
                return None;
            }
            rest = rest.get(1..)?;
            for _ in 0..count {
                let len = usize::from(u16::from_be_bytes(rest.get(..2)?.try_into().ok()?));
                let nal = rest.get(2..2 + len)?;
                if *nal.first()? & 31 != kind {
                    return None;
                }
                append_nal(&mut prefix, nal)?;
                if kind == 7 {
                    let rbsp = emulation_unprevent(&nal[1..]);
                    let sps = Sps::parse(&rbsp).ok()?;
                    // Limit the coded geometry, all reference planes and parameter-set IDs before decoding.
                    if !sps.frame_mbs_only
                        || sps.chroma_format_idc != 1
                        || sps.max_num_ref_frames > 6
                        || sps.pic_width_in_mbs > 80
                        || sps.pic_height_in_mbs > 80
                        || sps.pic_width_in_mbs * sps.pic_height_in_mbs > 3600
                        || sps.frame_crop_left != 0
                        || sps.frame_crop_top != 0
                        || sps.display_width() != width
                        || sps.display_height() != height
                        || sps.seq_parameter_set_id > 31
                    {
                        return None;
                    }
                    if signal.is_none() {
                        signal = color::signal(&rbsp);
                    }
                }
                rest = rest.get(2 + len..)?;
            }
        }
        let color = child(props, b"colr").filter(|c| matches!(c.get(..4), Some(b"nclx" | b"nclc")));
        let bt709 = color
            .and_then(|c| c.get(8..10))
            .map_or(signal.is_some_and(|s| s.0), |matrix| matrix == [0, 1]);
        let full_range = color
            .and_then(|c| c.get(10))
            .map_or(signal.is_some_and(|s| s.1), |flags| flags & 128 != 0);
        Some(Self {
            prefix,
            length_bytes,
            width,
            height,
            bt709,
            full_range,
        })
    }

    fn access_unit(&self, mut sample: &[u8], out: &mut Vec<u8>) -> Option<()> {
        out.clear();
        for _ in 0..256 {
            if sample.is_empty() {
                return (!out.is_empty()).then_some(());
            }
            let mut length = 0usize;
            for &byte in sample.get(..self.length_bytes)? {
                length = (length << 8) | usize::from(byte);
            }
            let start = self.length_bytes;
            let nal = sample.get(start..start.checked_add(length)?)?;
            match *nal.first()? & 31 {
                1 | 5 => append_nal(out, nal)?,
                // Parameter sets for avc1 are supplied by the sample entry.
                6 | 9 | 10 | 11 | 12 => (),
                _ => return None,
            }
            sample = sample.get(start + length..)?;
        }
        None
    }

    fn picture(&self, frame: &YuvFrame) -> Option<Picture> {
        if frame.width != self.width || frame.height != self.height || !frame.is_valid() {
            return None;
        }
        // Scale by 256. Coefficients account for the studio/full range of Y, Cb and Cr.
        let (gain, bias, red, green_u, green_v, blue) = match (self.bt709, self.full_range) {
            (true, false) => (298, 16, 459, 55, 136, 541),
            (true, true) => (256, 0, 403, 48, 120, 475),
            (false, false) => (298, 16, 409, 100, 208, 516),
            (false, true) => (256, 0, 359, 88, 183, 454),
        };
        let channel = |x: i32| ((x + 128) >> 8).clamp(0, 255) as u32;
        let mut pixels = Vec::with_capacity(frame.y.len());
        for (row, line) in frame.y.chunks_exact(frame.width).enumerate() {
            let start = (row / 2) * (frame.width / 2);
            for (col, &y) in line.iter().enumerate() {
                let at = start + col / 2;
                let u = i32::from(frame.u[at]) - 128;
                let v = i32::from(frame.v[at]) - 128;
                let y = (i32::from(y) - bias) * gain;
                let r = channel(y + red * v);
                let g = channel(y - green_u * u - green_v * v);
                let b = channel(y + blue * u);
                pixels.push((r << 16) | (g << 8) | b);
            }
        }
        Picture::new(frame.width as u32, frame.height as u32, pixels)
    }
}

pub enum Step {
    Decode,
    Frame(Picture, u64),
    End,
}

pub struct Movie {
    avc: Avc,
    decoder: Decoder,
    frames: Vec<Sample>,
    order: Vec<usize>,
    scale: u32,
    decode_index: usize,
    display_index: usize,
    pending: Vec<(usize, YuvFrame)>,
    sample: Vec<u8>,
    annex_b: Vec<u8>,
    pub has_sound: bool,
    pub audio: Option<Audio>,
    pub delay_ns: u64,
    start: i64,
    end: i64,
}
impl Movie {
    pub fn open(src: &mut impl ReadAt, size: u64) -> Option<Box<Self>> {
        let moov = metadata(src, size)?;
        let mvhd = child(&moov, b"mvhd")?;
        let movie_scale = table::word(
            mvhd,
            match mvhd.first()? {
                0 => 12,
                1 => 20,
                _ => return None,
            },
        )?;
        if movie_scale == 0 {
            return None;
        }
        let mut video = None;
        let mut audio = None;
        let mut has_sound = false;
        for (_, trak) in boxes(&moov).filter(|(name, _)| *name == b"trak").take(32) {
            let Some(track) = Track::parse(trak) else {
                continue;
            };
            if track.kind == b"vide" && track.codec == b"avc1" && video.is_none() {
                video = Avc::parse(track.entry).and_then(|avc| {
                    Some((
                        avc,
                        samples(track.table, size, 2 << 20)?,
                        track.scale,
                        audio::edit(trak, movie_scale, track.scale)?,
                    ))
                });
            } else if track.kind == b"soun" {
                has_sound = true;
                if audio.is_none() {
                    audio = audio::edit(trak, movie_scale, track.scale)
                        .and_then(|edit| Audio::open(&track, size, edit));
                }
            }
        }
        let (avc, frames, scale, edit) = video?;
        let start = edit.start;
        let end = match edit.duration {
            Some(d) => start.checked_add(i64::try_from(d).ok()?)?,
            None => i64::MAX,
        };
        let mut order: Vec<usize> = (0..frames.len())
            .filter(|&i| (start..end).contains(&frames[i].pts))
            .collect();
        order.sort_unstable_by_key(|&i| (frames[i].pts, i));
        let first = frames[*order.first()?].pts;
        let offset =
            u64::try_from(i128::from(first - start) * 1_000_000_000 / i128::from(scale)).ok()?;
        let delay_ns = edit.delay_ns.checked_add(offset)?;
        let mut decoder = Decoder::new();
        decoder.decode(&avc.prefix).ok()?;
        Some(Box::new(Self {
            avc,
            decoder,
            frames,
            order,
            scale,
            decode_index: 0,
            display_index: 0,
            pending: Vec::new(),
            sample: Vec::new(),
            annex_b: Vec::new(),
            has_sound,
            audio,
            start,
            end,
            delay_ns,
        }))
    }

    pub fn step(&mut self, src: &mut impl ReadAt) -> Option<Step> {
        let Some(&wanted) = self.order.get(self.display_index) else {
            return Some(Step::End);
        };
        if !self.pending.iter().any(|(index, _)| *index == wanted) {
            if self.pending.len() >= 8 {
                return None;
            }
            self.frames
                .get(self.decode_index)?
                .read(src, &mut self.sample)?;
            self.avc.access_unit(&self.sample, &mut self.annex_b)?;
            let frame = self.decoder.decode(&self.annex_b).ok()??;
            if (self.start..self.end).contains(&self.frames[self.decode_index].pts) {
                self.pending.push((self.decode_index, frame));
            } else {
                self.decoder.recycle_frame(frame);
            }
            self.decode_index += 1;
        }
        let Some(at) = self.pending.iter().position(|(index, _)| *index == wanted) else {
            return Some(Step::Decode);
        };
        let (_, frame) = self.pending.swap_remove(at);
        let image = self.avc.picture(&frame)?;
        self.decoder.recycle_frame(frame);
        let sample = self.frames[wanted];
        self.display_index += 1;
        let ticks = self.order.get(self.display_index).map_or(
            i64::from(sample.duration).min(self.end - sample.pts),
            |&next| self.frames[next].pts - sample.pts,
        );
        let ns = u64::try_from(i128::from(ticks) * 1_000_000_000 / i128::from(self.scale)).ok()?;
        Some(Step::Frame(image, ns))
    }

    pub fn rewind(&mut self) -> Option<()> {
        self.decoder = Decoder::new();
        self.decoder.decode(&self.avc.prefix).ok()?;
        self.decode_index = 0;
        self.display_index = 0;
        self.pending.clear();
        if let Some(audio) = self.audio.as_mut() {
            audio.rewind();
        }
        Some(())
    }
}
