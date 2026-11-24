//! Stream MPEG Layer III from the document handle. Keep the decoded frame until audiod accepts it.
use crate::riff::ReadAt;
use alloc::{boxed::Box, vec, vec::Vec};
use nanomp3_core::{DecodeError, Decoder, FrameInfo, MAX_SAMPLES_PER_FRAME};

const INPUT: usize = 16 * 1024;
const OUTPUT_RATE: usize = 48_000;

pub struct Mp3 {
    decoder: Decoder,
    input: Vec<u8>,
    used: usize,
    read_to: u64,
    start: u64,
    end: u64,
    pcm: Vec<i16>,
    frame: Option<FrameInfo>,
    // Input sample position in units of 1/48000 of a sample, continuous across frame boundaries.
    phase: usize,
}

impl Mp3 {
    pub fn open(src: &mut impl ReadAt, end: u64) -> Option<Box<Self>> {
        let mut header = [0; 10];
        if end < header.len() as u64 {
            return None;
        }
        src.read(0, &mut header)?;
        let start = if &header[..3] == b"ID3" {
            if !(2..=4).contains(&header[3]) || header[6..].iter().any(|n| *n >= 128) {
                return None;
            }
            let tag = header[6..]
                .iter()
                .fold(0u64, |n, b| n * 128 + u64::from(*b));
            10 + tag
                + if header[3] == 4 && header[5] & 0x10 != 0 {
                    10
                } else {
                    0
                }
        } else if header[0] == 0xff && header[1] & 0xe0 == 0xe0 {
            0
        } else {
            return None;
        };
        if start >= end {
            return None;
        }
        let mut track = Box::new(Self {
            decoder: Decoder::new(),
            input: Vec::with_capacity(INPUT),
            used: 0,
            start,
            read_to: start,
            end,
            pcm: vec![0; MAX_SAMPLES_PER_FRAME],
            frame: None,
            phase: 0,
        });
        track.decode_frame(src)?.then_some(track)
    }

    fn decode_frame(&mut self, src: &mut impl ReadAt) -> Option<bool> {
        // Limit work on damaged tracks so the UI can close a file promptly.
        for _ in 0..8 {
            if self.input.len() - self.used < INPUT / 2 && self.read_to < self.end {
                self.input.drain(..self.used);
                self.used = 0;
                let old = self.input.len();
                let count = (self.end - self.read_to).min((INPUT - old) as u64) as usize;
                self.input.resize(old + count, 0);
                src.read(self.read_to, &mut self.input[old..])?;
                self.read_to += count as u64;
            }
            if self.used == self.input.len() {
                return Some(false);
            }
            let (consumed, result) = self.decoder.decode(&self.input[self.used..], &mut self.pcm);
            if consumed == 0 {
                return None;
            }
            self.used += consumed;
            match result {
                Ok(info) if info.layer == 3 && info.samples_produced > 0 => {
                    self.frame = Some(info);
                    return Some(true);
                }
                Err(DecodeError::NoFrame) if self.read_to == self.end => return Some(false),
                Err(DecodeError::ReservoirUnavailable(_)) | Err(DecodeError::Corrupt(_)) => {}
                _ => return None,
            }
        }
        None
    }

    /// Return stereo signed 16-bit samples at audiod's rate, without consuming a rejected write.
    pub fn pcm(&mut self, src: &mut impl ReadAt, out: &mut [u8]) -> Option<usize> {
        if self.frame.is_none() && !self.decode_frame(src)? {
            return Some(0);
        }
        let info = self.frame?;
        let channels = usize::from(info.channels.num());
        let mut phase = self.phase;
        let mut count = 0;
        for pair in out.chunks_exact_mut(4) {
            let sample = phase / OUTPUT_RATE;
            if sample >= info.samples_produced {
                break;
            }
            let left = sample * channels;
            pair[..2].copy_from_slice(&self.pcm[left].to_le_bytes());
            pair[2..].copy_from_slice(&self.pcm[left + channels - 1].to_le_bytes());
            count += 1;
            phase += info.sample_rate as usize;
        }
        Some(count)
    }

    pub fn advance(&mut self, frames: usize) {
        if let Some(info) = self.frame {
            self.phase += frames * info.sample_rate as usize;
            let limit = info.samples_produced * OUTPUT_RATE;
            if self.phase >= limit {
                self.phase -= limit;
                self.frame = None;
            }
        }
    }

    pub fn rewind(&mut self) {
        self.decoder = Decoder::new();
        self.input.clear();
        self.used = 0;
        self.read_to = self.start;
        self.frame = None;
        self.phase = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Document(Vec<u8>);
    impl ReadAt for Document {
        fn read(&mut self, at: u64, bytes: &mut [u8]) -> Option<()> {
            let at = usize::try_from(at).ok()?;
            bytes.copy_from_slice(self.0.get(at..at.checked_add(bytes.len())?)?);
            Some(())
        }
    }

    #[test]
    fn tagged_mono_stream_refills_resamples_retries_and_replays() {
        let mut data = b"ID3\x04\x00\x00\x00\x00\x00\x05hello".to_vec();
        // MPEG-1 Layer III, 128 kbit/s, 44.1 kHz, mono. Empty side information encodes silence.
        let mut frame = [0; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0xc0]);
        for _ in 0..64 {
            data.extend_from_slice(&frame);
        }
        let size = data.len() as u64;
        let mut document = Document(data);
        let mut stream = Mp3::open(&mut document, size).unwrap();
        let expected = (64usize * 1152 * 48_000).div_ceil(44_100);
        for _ in 0..2 {
            let mut frames = 0;
            loop {
                let mut pcm = [0xff; 2048];
                let n = stream.pcm(&mut document, &mut pcm).unwrap();
                if n == 0 {
                    break;
                }
                assert!(pcm[..4 * n].iter().all(|&b| b == 0));
                let mut retry = [0; 2048];
                assert_eq!(stream.pcm(&mut document, &mut retry), Some(n));
                assert_eq!(&retry[..4 * n], &pcm[..4 * n]);
                stream.advance(n);
                frames += n;
                assert!(frames <= expected);
            }
            assert_eq!(frames, expected);
            stream.rewind();
        }
    }
}
