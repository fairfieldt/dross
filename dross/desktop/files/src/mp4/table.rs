//! Indexed MP4 sample ranges. Media payloads remain in the file.
use crate::riff::ReadAt;
use alloc::{vec, vec::Vec};

pub(super) fn word(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn long(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

fn header(data: &[u8], remaining: u64) -> Option<(u64, u64)> {
    let (length, prefix) = match word(data, 0)? {
        0 => (remaining, 8),
        1 => (long(data, 8)?, 16),
        n => (u64::from(n), 8),
    };
    (length >= prefix && length <= remaining).then_some((length, prefix))
}

pub(super) fn metadata(src: &mut impl ReadAt, size: u64) -> Option<Vec<u8>> {
    let mut at = 0;
    for _ in 0..1024 {
        let mut head = [0; 16];
        src.read(at, &mut head[..8])?;
        if word(&head, 0)? == 1 {
            src.read(at + 8, &mut head[8..])?;
        }
        let (length, prefix) = header(&head, size.checked_sub(at)?)?;
        if at == 0 && &head[4..8] != b"ftyp" {
            return None;
        }
        if &head[4..8] == b"moov" {
            let n = length - prefix;
            if n > 4 << 20 {
                return None;
            }
            let mut bytes = vec![0; n as usize];
            src.read(at + prefix, &mut bytes)?;
            return Some(bytes);
        }
        at += length;
        if at == size {
            break;
        }
    }
    None
}

pub(super) fn boxes(mut data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    core::iter::from_fn(move || {
        let (size, prefix) = header(data, data.len() as u64)?;
        let tag = data.get(4..8)?;
        let payload = data.get(prefix as usize..size as usize)?;
        data = &data[size as usize..];
        Some((tag, payload))
    })
}

pub(super) fn child<'a>(data: &'a [u8], tag: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(data)
        .find(|(name, _)| *name == tag)
        .map(|(_, data)| data)
}

fn rows(data: &[u8], stride: usize) -> Option<core::slice::ChunksExact<'_, u8>> {
    let count = word(data, 4)? as usize;
    let payload = data.get(8..)?;
    (payload.len() == count.checked_mul(stride)?).then(|| payload.chunks_exact(stride))
}

#[derive(Default, Clone, Copy)]
pub(super) struct Sample {
    pub offset: u64,
    pub size: u32,
    pub pts: i64,
    pub duration: u32,
}
impl Sample {
    pub fn read(&self, src: &mut impl ReadAt, out: &mut Vec<u8>) -> Option<()> {
        out.resize(self.size as usize, 0);
        src.read(self.offset, out)
    }
}

pub(super) fn samples(stbl: &[u8], file_size: u64, sample_limit: u32) -> Option<Vec<Sample>> {
    let stsz = child(stbl, b"stsz")?;
    let uniform = word(stsz, 4)?;
    let n = word(stsz, 8)? as usize;
    if n == 0 || n > 160_000 {
        return None;
    }
    if uniform == 0 && stsz.len() != 12 + n * 4 {
        return None;
    }
    let mut samples = vec![Sample::default(); n];
    let mut rules = rows(child(stbl, b"stsc")?, 12)?.peekable();
    let (chunks, stride) = if let Some(data) = child(stbl, b"stco") {
        (data, 4)
    } else {
        (child(stbl, b"co64")?, 8)
    };
    let mut count = 0;
    let mut cursor = 0usize;
    for (index, chunk) in rows(chunks, stride)?.enumerate() {
        let index = index as u32 + 1;
        if let Some(rule) = rules.peek() {
            let first = word(rule, 0)?;
            if first < index {
                return None;
            }
            if first == index {
                count = word(rule, 4)? as usize;
                if count == 0 || word(rule, 8)? != 1 {
                    return None;
                }
                rules.next();
            }
        }
        if count == 0 {
            return None;
        }
        let mut offset = if stride == 4 {
            u64::from(word(chunk, 0)?)
        } else {
            long(chunk, 0)?
        };
        for sample in samples.get_mut(cursor..cursor.checked_add(count)?)? {
            let size = if uniform == 0 {
                word(stsz, 12 + cursor * 4)?
            } else {
                uniform
            };
            if size == 0 || size > sample_limit || offset.checked_add(u64::from(size))? > file_size
            {
                return None;
            }
            sample.offset = offset;
            sample.size = size;
            offset += u64::from(size);
            cursor += 1;
        }
    }
    if cursor != n || rules.next().is_some() {
        return None;
    }
    let mut dts = 0i64;
    let mut cursor = 0usize;
    for row in rows(child(stbl, b"stts")?, 8)? {
        let delta = word(row, 4)?;
        if delta == 0 {
            return None;
        }
        let end = cursor.checked_add(word(row, 0)? as usize)?;
        for sample in samples.get_mut(cursor..end)? {
            sample.pts = dts;
            sample.duration = delta;
            dts += i64::from(delta);
        }
        cursor = end;
    }
    if cursor != n {
        return None;
    }
    if let Some(ctts) = child(stbl, b"ctts") {
        let signed = match ctts.first()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let mut cursor = 0usize;
        for row in rows(ctts, 8)? {
            let offset = word(row, 4)?;
            let end = cursor.checked_add(word(row, 0)? as usize)?;
            for sample in samples.get_mut(cursor..end)? {
                sample.pts += if signed {
                    i64::from(offset as i32)
                } else {
                    i64::from(offset)
                };
            }
            cursor = end;
        }
        if cursor != n {
            return None;
        }
    }
    Some(samples)
}

pub(super) struct Track<'a> {
    pub kind: &'a [u8],
    pub scale: u32,
    pub table: &'a [u8],
    pub entry: &'a [u8],
    pub codec: &'a [u8],
}
impl<'a> Track<'a> {
    pub fn parse(trak: &'a [u8]) -> Option<Self> {
        let mdia = child(trak, b"mdia")?;
        let kind = child(mdia, b"hdlr")?.get(8..12)?;
        let mdhd = child(mdia, b"mdhd")?;
        let scale = word(
            mdhd,
            match mdhd.first()? {
                0 => 12,
                1 => 20,
                _ => return None,
            },
        )?;
        if scale == 0 {
            return None;
        }
        let table = child(child(mdia, b"minf")?, b"stbl")?;
        let stsd = child(table, b"stsd")?;
        if word(stsd, 4)? != 1 {
            return None;
        }
        let (codec, entry) = boxes(stsd.get(8..)?).next()?;
        Some(Self {
            kind,
            scale,
            table,
            entry,
            codec,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn atom(out: &mut Vec<u8>, name: &[u8; 4], words: &[u32]) {
        out.extend_from_slice(&(8 + 4 * words.len() as u32).to_be_bytes());
        out.extend_from_slice(name);
        for word in words {
            out.extend_from_slice(&word.to_be_bytes());
        }
    }

    #[test]
    fn co64_chunk_runs_and_signed_composition_times() {
        let mut stbl = Vec::new();
        atom(&mut stbl, b"stsz", &[0, 0, 4, 3, 6, 2, 8]);
        atom(&mut stbl, b"stsc", &[0, 2, 1, 2, 1, 2, 1, 1]);
        atom(&mut stbl, b"co64", &[0, 3, 1, 7, 1, 31, 1, 64]);
        atom(&mut stbl, b"stts", &[0, 1, 4, 10]);
        atom(
            &mut stbl,
            b"ctts",
            &[1 << 24, 3, 1, 0, 1, 20, 2, (-10i32) as u32],
        );
        let base = 1u64 << 32;
        let s = samples(&stbl, base + 72, 8).unwrap();
        assert_eq!(
            s.iter().map(|s| s.offset - base).collect::<Vec<_>>(),
            [7, 10, 31, 64]
        );
        assert_eq!(s.iter().map(|s| s.pts).collect::<Vec<_>>(), [0, 30, 10, 20]);
        assert!(samples(&stbl, base + 71, 8).is_none());
        assert!(samples(&stbl, base + 72, 7).is_none());
        // Refuse truncated runs and a sample count larger than the app's memory bound.
        let mut missing_samples = stbl.clone();
        let last = missing_samples.len();
        missing_samples[last - 8..last - 4].copy_from_slice(&1u32.to_be_bytes());
        assert!(samples(&missing_samples, base + 72, 8).is_none());
        stbl[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(samples(&stbl, base + 72, 8).is_none());
    }
}
