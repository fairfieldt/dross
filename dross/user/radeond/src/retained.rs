//! Bounds and replay of the RAM shadow used across S3. Only the driver's portion of
//! the M6's 8 MiB is shadowed, not the firmware framebuffer ahead of it.
use super::{
    Surface,
    reg::{CRTC_CUR_EN, CRTC_DISP_REQ_EN_B, CRTC_EN},
};

pub fn stopped(control: u32) -> u32 {
    control & !(CRTC_CUR_EN | CRTC_EN) | CRTC_DISP_REQ_EN_B
}

pub fn parked(control: u32, ext: u32, blank_mask: u32) -> bool {
    control & (CRTC_CUR_EN | CRTC_EN | CRTC_DISP_REQ_EN_B) == CRTC_DISP_REQ_EN_B && ext & blank_mask == blank_mask
}

pub fn span(surface: Surface, heap: Option<u64>, cursor: Option<u64>) -> Option<(u64, usize)> {
    let mut start = surface.offset;
    for offset in [cursor, heap].into_iter().flatten() {
        if offset >= start || offset % 4096 != 0 {
            return None;
        }
        start = offset;
    }
    let bytes = surface.offset.checked_add(surface.bytes)?.checked_sub(start)?;
    (start != 0 && start % 4096 == 0 && bytes % 4096 == 0 && (4096..=8 << 20).contains(&bytes))
        .then_some((start, bytes as usize))
}

/// Every saved word is checked, after every write has reached the aperture. Check
/// the deadline between chunks, to bound the time even on an uncached PCI mapping.
pub fn replay(
    words: &[u32],
    mut write: impl FnMut(usize, u32),
    mut fence: impl FnMut(),
    mut read: impl FnMut(usize) -> u32,
    mut expired: impl FnMut() -> bool,
) -> bool {
    for (i, &word) in words.iter().enumerate() {
        if i % 1024 == 0 && expired() {
            return false;
        }
        write(i, word);
    }
    fence();
    words.iter().enumerate().all(|(i, &v)| (i % 1024 != 0 || !expired()) && read(i) == v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    #[test]
    fn no_park_until_cursor_and_scanout_fetches_stop_and_screen_is_blank() {
        let off = stopped(0x03a1_0400);
        let blank = 0x700;
        assert!(parked(off, blank, blank));
        for bad in [off | CRTC_CUR_EN, off | CRTC_EN, off & !CRTC_DISP_REQ_EN_B] {
            assert!(!parked(bad, blank, blank));
        }
        assert!(!parked(off, 0, blank));
    }
    #[test]
    fn shadow_owns_heap_cursor_and_scanout_but_not_console() {
        let s = Surface { offset: 0x686000, bytes: 0x177000, pitch: 1280, pixel: 2 };
        assert_eq!(span(s, Some(0x1d5000), Some(0x66a000)), Some((0x1d5000, 0x628000)));
        assert_eq!(span(s, None, None), Some((s.offset, s.bytes as usize)));
        assert_eq!(span(s, Some(0), None), None);
        assert_eq!(span(s, Some(s.offset), None), None);
        assert_eq!(span(s, Some(0x670000), Some(0x66a000)), None);
        assert_eq!(span(s, None, Some(1)), None);
        assert_eq!(span(Surface { bytes: 9 << 20, ..s }, None, None), None);
        assert_eq!(span(Surface { offset: u64::MAX, ..s }, None, None), None);
    }
    #[test]
    fn every_pixel_survives_and_a_bad_word_or_deadline_denies_wake() {
        let memory = [const { Cell::new(0) }; 2050];
        let words = core::array::from_fn::<_, 2050, _>(|i| i as u32 + 1);
        for lost in [None, Some(2049)] {
            let ok = replay(
                &words,
                |i, v| memory[i].set(v),
                || {},
                |i| memory[i].get() ^ (lost == Some(i)) as u32,
                || false,
            );
            assert_eq!(ok, lost.is_none());
        }
        let mut writes = 0;
        assert!(!replay(&words, |_, _| writes += 1, || {}, |_| 0, || true));
        assert_eq!(writes, 0);
    }
}
