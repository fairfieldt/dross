//! Internal synchronous presentation protocol. The display owner retains all
//! GPU/PCI authority; the compositor receives only staging RAM and a channel.
use alloc::vec::Vec;
use dross_rt::Error;
use oscar_desktop::canvas::Rect;
pub const MAGIC: u32 = 0x3150_4643;
pub const MAX_RANGES: usize = 64;
pub const MAX_REQUEST: usize = 8 + MAX_RANGES * 8;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub page: u32,
    pub pages: u32,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Present(Vec<Range>),
    /// Show this scanout surface from the next vblank, and return once it is showing.
    Flip { buffer: u32 },
    Stop,
}

/// Round touched rectangles outward to pages, then merge. Unchanged staging
/// pixels are retained, so copying the intervening bytes preserves the image.
pub fn damage_ranges(
    damage: &[Rect],
    width: u32,
    height: u32,
    stride: u64,
    offset: u64,
    bytes: u64,
) -> Result<Vec<Range>, Error> {
    if stride < width as u64 || offset & 3 != 0 || bytes & 4095 != 0 {
        return Err(Error::InvalidArgs);
    }
    let mut ranges: Vec<Range> = Vec::new();
    for rect in damage {
        let r = rect.intersect(Rect::new(0, 0, width, height));
        if r.w == 0 || r.h == 0 {
            continue;
        }
        let first = (r.y as u64)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(r.x as u64))
            .and_then(|n| n.checked_mul(4))
            .and_then(|n| n.checked_add(offset))
            .ok_or(Error::InvalidArgs)?;
        let end = (r.y as u64 + r.h as u64 - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(r.x as u64 + r.w as u64))
            .and_then(|n| n.checked_mul(4))
            .and_then(|n| n.checked_add(offset))
            .ok_or(Error::InvalidArgs)?;
        if end > bytes {
            return Err(Error::InvalidArgs);
        }
        let start = first / 4096;
        let finish = end.div_ceil(4096);
        ranges.push(Range {
            page: u32::try_from(start).map_err(|_| Error::InvalidArgs)?,
            pages: u32::try_from(finish - start).map_err(|_| Error::InvalidArgs)?,
        });
    }
    ranges.sort_unstable_by_key(|r| r.page);
    let mut merged: Vec<Range> = Vec::new();
    for r in ranges {
        if let Some(last) = merged.last_mut() {
            let last_end = last
                .page
                .checked_add(last.pages)
                .ok_or(Error::InvalidArgs)?;
            if r.page <= last_end {
                last.pages = last_end.max(r.page.checked_add(r.pages).ok_or(Error::InvalidArgs)?)
                    - last.page;
                continue;
            }
        }
        merged.push(r);
    }
    if merged.len() > MAX_RANGES {
        let first = merged[0].page;
        let last = merged.last().unwrap();
        let end = last
            .page
            .checked_add(last.pages)
            .ok_or(Error::InvalidArgs)?;
        merged.clear();
        merged.push(Range {
            page: first,
            pages: end - first,
        });
    }
    Ok(merged)
}
const STOP: u32 = u32::MAX;
const FLIP: u32 = u32::MAX - 2;
/// A one-way message on the cursor channel: a hardware cursor shape (below
/// `oscar_desktop::server::CURSOR_SHAPES`) and hot-spot position.
pub const CURSOR_MESSAGE: usize = 12;
pub fn encode_cursor(shape: u32, x: i32, y: i32) -> [u8; CURSOR_MESSAGE] {
    let mut out = [0; CURSOR_MESSAGE];
    out[..4].copy_from_slice(&shape.to_le_bytes());
    out[4..8].copy_from_slice(&x.to_le_bytes());
    out[8..].copy_from_slice(&y.to_le_bytes());
    out
}
pub fn decode_cursor(bytes: &[u8]) -> Option<(u32, i32, i32)> {
    let bytes: &[u8; CURSOR_MESSAGE] = bytes.try_into().ok()?;
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    Some((word(0), word(4) as i32, word(8) as i32))
}
pub fn encode(request: &Request, out: &mut [u8]) -> Result<usize, Error> {
    if let Request::Flip { buffer } = request {
        if out.len() < 12 {
            return Err(Error::InvalidArgs);
        }
        out[..4].copy_from_slice(&MAGIC.to_le_bytes());
        out[4..8].copy_from_slice(&FLIP.to_le_bytes());
        out[8..12].copy_from_slice(&buffer.to_le_bytes());
        return Ok(12);
    }
    let (count, ranges) = match request {
        Request::Stop => (STOP, &[][..]),
        Request::Flip { .. } => unreachable!(),
        Request::Present(ranges) => {
            if ranges.len() > MAX_RANGES {
                return Err(Error::InvalidArgs);
            }
            (ranges.len() as u32, ranges.as_slice())
        }
    };
    let len = 8 + ranges.len() * 8;
    if out.len() < len {
        return Err(Error::InvalidArgs);
    }
    out[..4].copy_from_slice(&MAGIC.to_le_bytes());
    out[4..8].copy_from_slice(&count.to_le_bytes());
    for (chunk, r) in out[8..len].as_chunks_mut::<8>().0.iter_mut().zip(ranges) {
        chunk[..4].copy_from_slice(&r.page.to_le_bytes());
        chunk[4..].copy_from_slice(&r.pages.to_le_bytes());
    }
    Ok(len)
}
pub fn decode(bytes: &[u8]) -> Result<Request, Error> {
    if bytes.len() < 8 || u32::from_le_bytes(bytes[..4].try_into().unwrap()) != MAGIC {
        return Err(Error::InvalidArgs);
    }
    let count = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if count == FLIP {
        return if bytes.len() == 12 {
            Ok(Request::Flip { buffer: u32::from_le_bytes(bytes[8..12].try_into().unwrap()) })
        } else {
            Err(Error::InvalidArgs)
        };
    }
    if count == STOP {
        return if bytes.len() == 8 {
            Ok(Request::Stop)
        } else {
            Err(Error::InvalidArgs)
        };
    }
    if count as usize > MAX_RANGES || bytes.len() != 8 + count as usize * 8 {
        return Err(Error::InvalidArgs);
    }
    let mut ranges = Vec::new();
    for c in bytes[8..].as_chunks::<8>().0 {
        let page = u32::from_le_bytes(c[..4].try_into().unwrap());
        let pages = u32::from_le_bytes(c[4..].try_into().unwrap());
        if pages == 0 || page.checked_add(pages).is_none() {
            return Err(Error::InvalidArgs);
        }
        ranges.push(Range { page, pages });
    }
    Ok(Request::Present(ranges))
}
#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    #[test]
    fn clips_rounds_and_merges_damage_with_stride() {
        let r = damage_ranges(
            &[
                Rect::new(-10, -10, 11, 11),
                Rect::new(1599, 1199, 100, 100),
                Rect::new(0, 0, 32, 32),
            ],
            1600,
            1200,
            1600,
            0,
            7_680_000,
        )
        .unwrap();
        assert_eq!(r[0], Range { page: 0, pages: 49 });
        assert_eq!(
            r[1],
            Range {
                page: 1874,
                pages: 1
            }
        );
        let mut out = [0; MAX_REQUEST];
        let n = encode(&Request::Present(r.clone()), &mut out).unwrap();
        assert_eq!(decode(&out[..n]).unwrap(), Request::Present(r));
    }
    #[test]
    fn flip_request_round_trips_and_rejects_truncation() {
        let mut out = [0; MAX_REQUEST];
        let request = Request::Flip { buffer: 1 };
        let n = encode(&request, &mut out).unwrap();
        assert_eq!(decode(&out[..n]).unwrap(), request);
        assert!(decode(&out[..n - 1]).is_err());
    }
    #[test]
    fn cursor_message_round_trips_and_rejects_truncation() {
        let bytes = encode_cursor(2, -3, 1199);
        assert_eq!(decode_cursor(&bytes), Some((2, -3, 1199)));
        assert_eq!(decode_cursor(&bytes[..11]), None);
    }
    #[test]
    fn rejects_overflow_truncation_and_zero_pages() {
        assert!(
            damage_ranges(
                &[Rect::new(0, 0, 1600, 1200)],
                1600,
                1200,
                u64::MAX,
                0,
                4096
            )
            .is_err()
        );
        let mut out = [0; MAX_REQUEST];
        let n = encode(
            &Request::Present(vec![Range {
                page: u32::MAX,
                pages: 2,
            }]),
            &mut out,
        )
        .unwrap();
        assert!(decode(&out[..n]).is_err());
        let n = encode(
            &Request::Present(vec![Range { page: 0, pages: 0 }]),
            &mut out,
        )
        .unwrap();
        assert!(decode(&out[..n]).is_err());
        assert!(decode(&out[..7]).is_err());
    }
}
