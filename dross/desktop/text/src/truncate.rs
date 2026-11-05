//! Fitting one line into a width with an ellipsis, cutting only between graphemes.
use crate::{Align, Direction, Style, TextLayout, TextSystem};
use alloc::{string::String, vec::Vec};
use icu_segmenter::GraphemeClusterSegmenter;

const ELLIPSIS: char = '\u{2026}';

/// Where text is removed. File paths want `Middle`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Truncate {
    #[default]
    End,
    Middle,
    Start,
}

impl TextSystem {
    /// One line no wider than `width` where possible. Returns the layout and whether text
    /// was removed. Direction stays that of the whole text, so a short remainder can't flip.
    pub fn layout_truncated(
        &mut self,
        text: &str,
        style: &Style,
        width: u32,
        mode: Truncate,
    ) -> (TextLayout, bool) {
        let mut full = self.layout(text, style, None);
        if full.width() <= width && full.lines() <= 1 {
            if style.align != Align::Start {
                // Its alignment needs the width.
                full.rewrap(Some(width));
            }
            return (full, false);
        }
        let mut fixed = *style;
        if fixed.direction == Direction::Auto {
            fixed.direction = if full.is_rtl() {
                Direction::Rtl
            } else {
                Direction::Ltr
            };
        }
        let boundaries: Vec<usize> = GraphemeClusterSegmenter::new().segment_str(text).collect();
        let graphemes = boundaries.len().saturating_sub(1);
        let (mut keep, mut high) = (0, graphemes);
        let mut best = self.layout(&candidate(text, &boundaries, 0, mode), &fixed, None);
        while keep < high {
            let middle = keep + (high - keep).div_ceil(2);
            let layout = self.layout(&candidate(text, &boundaries, middle, mode), &fixed, None);
            if layout.width() <= width {
                keep = middle;
                best = layout;
            } else {
                high = middle - 1;
            }
        }
        if style.align != Align::Start {
            best.rewrap(Some(width));
        }
        (best, true)
    }
}

/// The text with `keep` graphemes retained. Line breaks would add lines, so they go.
fn candidate(text: &str, boundaries: &[usize], keep: usize, mode: Truncate) -> String {
    let count = boundaries.len().saturating_sub(1);
    let (head, tail) = match mode {
        Truncate::End => (keep, 0),
        Truncate::Start => (0, keep),
        Truncate::Middle => (keep.div_ceil(2), keep / 2),
    };
    let mut out = String::new();
    out.push_str(&text[..boundaries[head]]);
    out.push(ELLIPSIS);
    out.push_str(&text[boundaries[count - tail.min(count)]..]);
    out.chars()
        .map(|c| {
            if matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}' | '\u{85}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}
