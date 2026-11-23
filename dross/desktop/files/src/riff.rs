//! Bounded, seek-based readers for PCM WAVE and Motion JPEG AVI with optional PCM audio.
use core::ops::Range;

pub trait ReadAt {
    fn read(&mut self, at: u64, bytes: &mut [u8]) -> Option<()>;
}
struct Chunk {
    tag: [u8; 4],
    data: Range<u64>,
}
fn chunk(src: &mut impl ReadAt, rest: &mut Range<u64>) -> Option<Chunk> {
    let mut header = [0; 8];
    let start = rest.start.checked_add(8)?;
    if start > rest.end {
        return None;
    }
    src.read(rest.start, &mut header)?;
    let len = u32::from_le_bytes(header[4..].try_into().ok()?) as u64;
    let end = start.checked_add(len)?;
    if end > rest.end {
        return None;
    }
    rest.start = end.checked_add(len & 1)?;
    if rest.start > rest.end {
        return None;
    }
    Some(Chunk {
        tag: header[..4].try_into().ok()?,
        data: start..end,
    })
}
fn find(
    src: &mut impl ReadAt,
    mut range: Range<u64>,
    tag: &[u8; 4],
    kind: Option<&[u8; 4]>,
) -> Option<Range<u64>> {
    // A malformed file can't make opening a window walk millions of empty chunks.
    for _ in 0..256 {
        let mut c = chunk(src, &mut range)?;
        if &c.tag != tag {
            continue;
        }
        if let Some(kind) = kind {
            if c.data.end - c.data.start < 4 {
                continue;
            }
            let mut id = [0; 4];
            src.read(c.data.start, &mut id)?;
            if &id != kind {
                continue;
            }
            c.data.start += 4;
        }
        return Some(c.data);
    }
    None
}
pub struct Wave {
    pub data: Range<u64>,
    pub channels: u16,
    pub rate: u32,
}
pub struct Movie {
    pub data: Range<u64>,
    pub interval_ns: u64,
    video_id: [u8; 2],
    pub audio: Option<MovieAudio>,
}
pub struct MovieAudio {
    id: [u8; 2],
    channels: u16,
    rate: u32,
    cursor: u64,
    block: Option<Wave>,
    output: u64,
    pub due: u64,
}
pub enum Media {
    Wave(Wave),
    Movie(Movie),
}

fn pcm_format(src: &mut impl ReadAt, fmt: Range<u64>) -> Option<(u16, u32)> {
    if fmt.end - fmt.start < 16 {
        return None;
    }
    let mut f = [0; 16];
    src.read(fmt.start, &mut f)?;
    let word = |i| u16::from_le_bytes([f[i], f[i + 1]]);
    let channels = word(2);
    let rate = u32::from_le_bytes(f[4..8].try_into().ok()?);
    if word(0) != 1
        || !(1..=2).contains(&channels)
        || !(8000..=96000).contains(&rate)
        || word(14) != 16
        || word(12) != channels * 2
    {
        return None;
    }
    Some((channels, rate))
}

pub fn open(src: &mut impl ReadAt, size: u64) -> Option<Media> {
    let mut header = [0; 12];
    src.read(0, &mut header)?;
    if &header[..4] != b"RIFF" {
        return None;
    }
    let end = u32::from_le_bytes(header[4..8].try_into().ok()?) as u64 + 8;
    if end < 12 || end > size {
        return None;
    }
    let body = 12..end;
    match &header[8..] {
        b"WAVE" => {
            let fmt = find(src, body.clone(), b"fmt ", None)?;
            if fmt.end - fmt.start < 16 {
                return None;
            }
            let (channels, rate) = pcm_format(src, fmt)?;
            let data = find(src, body, b"data", None)?;
            if (data.end - data.start) % u64::from(channels * 2) != 0 {
                return None;
            }
            Some(Media::Wave(Wave {
                data,
                channels,
                rate,
            }))
        }
        b"AVI " => {
            let hdrl = find(src, body.clone(), b"LIST", Some(b"hdrl"))?;
            let main = find(src, hdrl.clone(), b"avih", None)?;
            if main.end - main.start < 28 {
                return None;
            }
            let mut h = [0; 28];
            src.read(main.start, &mut h)?;
            let streams = u32::from_le_bytes(h[24..].try_into().ok()?);
            if !(1..=2).contains(&streams) {
                return None;
            }
            let interval = u32::from_le_bytes(h[..4].try_into().ok()?);
            if !(1000..=10_000_000).contains(&interval) {
                return None;
            }
            let data = find(src, body, b"LIST", Some(b"movi"))?;
            let mut video = None;
            let mut audio = None;
            let mut track = 0;
            let mut lists = hdrl;
            for _ in 0..256 {
                if lists.is_empty() {
                    break;
                }
                let entry = chunk(src, &mut lists)?;
                if &entry.tag != b"LIST" || entry.data.end - entry.data.start < 4 {
                    continue;
                }
                let mut kind = [0; 4];
                src.read(entry.data.start, &mut kind)?;
                if &kind != b"strl" {
                    continue;
                }
                if track >= streams {
                    return None;
                }
                let id = [b'0', b'0' + track as u8];
                track += 1;
                let sub = entry.data.start + 4..entry.data.end;
                let header = find(src, sub.clone(), b"strh", None)?;
                if header.end - header.start < 8 {
                    return None;
                }
                let mut kind = [0; 8];
                src.read(header.start, &mut kind)?;
                match &kind[..4] {
                    b"vids" if video.is_none() && kind[4..].eq_ignore_ascii_case(b"MJPG") => {
                        video = Some(id)
                    }
                    b"auds" if audio.is_none() => {
                        let fmt = find(src, sub, b"strf", None)?;
                        let (channels, rate) = pcm_format(src, fmt)?;
                        audio = Some(MovieAudio {
                            id,
                            channels,
                            rate,
                            cursor: data.start,
                            block: None,
                            output: 0,
                            due: 0,
                        });
                    }
                    _ => return None,
                }
            }
            if track != streams {
                return None;
            }
            Some(Media::Movie(Movie {
                data,
                interval_ns: u64::from(interval) * 1000,
                video_id: video?,
                audio,
            }))
        }
        _ => None,
    }
}

impl Movie {
    /// Finds a frame within the movie list. None is the end; Err is corrupt or unsupported data.
    pub fn frame(&self, src: &mut impl ReadAt, at: &mut u64) -> Result<Option<Range<u64>>, ()> {
        let mut left = *at..self.data.end;
        for _ in 0..256 {
            if left.is_empty() {
                return Ok(None);
            }
            let c = chunk(src, &mut left).ok_or(())?;
            *at = left.start;
            if c.tag[..2] == self.video_id && matches!(&c.tag[2..], b"dc" | b"db") {
                return Ok(Some(c.data));
            }
            if &c.tag != b"JUNK"
                && !self
                    .audio
                    .as_ref()
                    .is_some_and(|a| a.id == c.tag[..2] && &c.tag[2..] == b"wb")
            {
                return Err(());
            }
        }
        Err(())
    }
}

impl MovieAudio {
    pub fn rewind(&mut self, start: u64) {
        self.cursor = start;
        self.block = None;
        self.output = 0;
        self.due = 0;
    }
    /// Read at most one audio block. Advance the PCM position only after the sink accepts it.
    pub fn next(&mut self, src: &mut impl ReadAt, end: u64, pcm: &mut [u8]) -> Option<usize> {
        let mut rest = self.cursor..end;
        for _ in 0..512 {
            if let Some(wave) = &self.block
                && self.output < wave.output_frames()
            {
                return wave.pcm(src, self.output, pcm);
            }
            self.block = None;
            if rest.is_empty() {
                return Some(0);
            }
            let c = chunk(src, &mut rest)?;
            self.cursor = rest.start;
            if c.tag[..2] == self.id && &c.tag[2..] == b"wb" {
                if (c.data.end - c.data.start) % u64::from(self.channels * 2) != 0 {
                    return None;
                }
                self.block = Some(Wave {
                    data: c.data,
                    channels: self.channels,
                    rate: self.rate,
                });
                self.output = 0;
            }
        }
        None
    }
    pub fn advance(&mut self, n: usize) {
        self.output += n as u64
    }
}
impl Wave {
    pub fn output_frames(&self) -> u64 {
        let frames = (self.data.end - self.data.start) / u64::from(self.channels * 2);
        (frames * 48000).div_ceil(u64::from(self.rate))
    }
    /// Render the next bounded block for audiod (48kHz, signed stereo).
    pub fn pcm(&self, src: &mut impl ReadAt, first: u64, pcm: &mut [u8]) -> Option<usize> {
        let count = (pcm.len() / 4)
            .min(960)
            .min(self.output_frames().saturating_sub(first) as usize);
        if count == 0 {
            return Some(0);
        }
        let source_frame = |f: u64| f * u64::from(self.rate) / 48000;
        let start = source_frame(first);
        let step = usize::from(self.channels) * 2;
        let bytes = (source_frame(first + count as u64 - 1) - start + 1) as usize * step;
        let mut input = [0; 7680];
        src.read(self.data.start + start * step as u64, &mut input[..bytes])?;
        for (i, dst) in pcm[..count * 4].chunks_exact_mut(4).enumerate() {
            let n = (source_frame(first + i as u64) - start) as usize * step;
            dst[..2].copy_from_slice(&input[n..n + 2]);
            dst[2..].copy_from_slice(&input[n + step - 2..n + step]);
        }
        Some(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    struct Bytes(Vec<u8>);
    impl ReadAt for Bytes {
        fn read(&mut self, at: u64, out: &mut [u8]) -> Option<()> {
            let at = at as usize;
            out.copy_from_slice(self.0.get(at..at.checked_add(out.len())?)?);
            Some(())
        }
    }
    fn record(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = Vec::from(tag.as_slice());
        v.extend((body.len() as u32).to_le_bytes());
        v.extend(body);
        if body.len() % 2 == 1 {
            v.push(0)
        }
        v
    }
    fn wave() -> Bytes {
        let mut body = Vec::from(&b"WAVE"[..]);
        let mut fmt = Vec::from(1u16.to_le_bytes());
        fmt.extend(1u16.to_le_bytes());
        fmt.extend(24_000u32.to_le_bytes());
        fmt.extend(48_000u32.to_le_bytes());
        fmt.extend(2u16.to_le_bytes());
        fmt.extend(16u16.to_le_bytes());
        body.extend(record(b"JUNK", &[7]));
        body.extend(record(b"fmt ", &fmt));
        body.extend(record(b"data", &[1, 0, 255, 255]));
        Bytes(record(b"RIFF", &body))
    }
    #[test]
    fn pcm_handles_odd_metadata_and_resamples_mono_in_independent_blocks() {
        let mut bytes = wave();
        let len = bytes.0.len() as u64;
        let Some(Media::Wave(w)) = open(&mut bytes, len) else {
            panic!()
        };
        assert_eq!(w.output_frames(), 4);
        let mut block = [0; 8];
        assert_eq!(w.pcm(&mut bytes, 0, &mut block), Some(2));
        assert_eq!(block, [1, 0, 1, 0, 1, 0, 1, 0]);
        assert_eq!(w.pcm(&mut bytes, 2, &mut block), Some(2));
        assert_eq!(block, [255; 8]);
        assert_eq!(w.pcm(&mut bytes, 4, &mut block), Some(0));
    }
    #[test]
    fn corrupt_and_truncated_lengths_are_refused() {
        let mut bytes = wave();
        let size = bytes.0.len();
        assert!(open(&mut bytes, (size - 1) as u64).is_none());
        bytes.0[size - 8..size - 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(open(&mut bytes, size as u64).is_none());
        let mut movie = Movie {
            data: 0..12,
            interval_ns: 1,
            video_id: *b"00",
            audio: None,
        };
        let mut b = Bytes(record(b"00dc", &[1, 2, 3]));
        let mut at = 0;
        assert_eq!(movie.frame(&mut b, &mut at), Ok(Some(8..11)));
        assert_eq!(movie.frame(&mut b, &mut at), Ok(None));
        movie.data.end = 11;
        at = 0;
        assert_eq!(movie.frame(&mut b, &mut at), Err(()));
    }
}
