//! Making text from outside safe and honest to display. These never change stored text;
//! they produce what to draw.
use alloc::{borrow::Cow, string::String, vec::Vec};
use core::ops::Range;
use icu_segmenter::{GraphemeClusterSegmenter, WordSegmenter};

const PLACEHOLDER: char = '\u{FFFD}';

fn hidden_control(c: char) -> bool {
    c.is_control() && c != '\t' && c != '\n'
}
fn bidi_format(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// For untrusted text: control characters other than tab and newline show as a placeholder.
pub fn display(text: &str) -> Cow<'_, str> {
    if text.chars().any(hidden_control) {
        Cow::Owned(
            text.chars()
                .map(|c| if hidden_control(c) { PLACEHOLDER } else { c })
                .collect(),
        )
    } else {
        Cow::Borrowed(text)
    }
}

/// For text set in blocks, such as code and terminal output: as [`display`], with each tab as four
/// spaces, since no font draws a tab. Anything copied should come from the original.
pub fn block(text: &str) -> Cow<'_, str> {
    if text.contains('\t') {
        Cow::Owned(display(text).replace('\t', "    "))
    } else {
        display(text)
    }
}

/// For names people act on, such as files and users. Also removes bidi formatting, which
/// could otherwise show `photo` U+202E `gpj.exe` as `photoexe.jpg`, and shows every line
/// break and tab as a placeholder.
pub fn identifier(text: &str) -> Cow<'_, str> {
    let changed = |c: char| c.is_control() || bidi_format(c);
    if !text.chars().any(changed) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .filter(|c| !bidi_format(*c))
            .map(|c| if c.is_control() { PLACEHOLDER } else { c })
            .collect(),
    )
}

/// Bytes that may not be UTF-8, such as an ext4 file name, for display only. Actions must
/// use the original bytes.
pub fn from_bytes(bytes: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(bytes)
}

/// Wraps a value interpolated into a sentence, so its direction can't reorder the sentence.
pub fn isolate(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 6);
    out.push('\u{2068}');
    out.push_str(value);
    out.push('\u{2069}');
    out
}

/// Where the words are, by the segmenter's rules: numbers count, spaces and punctuation don't. By dictionary in
/// Chinese, Japanese, Thai, Lao, Khmer and Burmese where the build has them (`COMPLEX_SCRIPTS`).
pub fn words(text: &str) -> Vec<Range<usize>> {
    #[cfg(any(target_pointer_width = "64", target_family = "wasm"))]
    let segmenter = WordSegmenter::new_dictionary(Default::default());
    #[cfg(not(any(target_pointer_width = "64", target_family = "wasm")))]
    let segmenter = WordSegmenter::new_for_non_complex_scripts(Default::default());
    let mut breaks = segmenter.segment_str(text);
    let mut out = Vec::new();
    let mut start = 0;
    while let Some(end) = breaks.next() {
        if end > start && breaks.is_word_like() {
            out.push(start..end);
        }
        start = end;
    }
    out
}

/// The first grapheme boundary after `offset`, or the end of the text. Accepts any offset.
pub fn next_grapheme(text: &str, offset: usize) -> usize {
    for boundary in GraphemeClusterSegmenter::new().segment_str(text) {
        if boundary > offset {
            return boundary;
        }
    }
    text.len()
}

/// The nearest grapheme boundary at or before `offset`. Accepts any offset.
pub fn snap_to_grapheme(text: &str, offset: usize) -> usize {
    if offset >= text.len() {
        return text.len();
    }
    let mut last = 0;
    for boundary in GraphemeClusterSegmenter::new().segment_str(text) {
        if boundary > offset {
            break;
        }
        last = boundary;
    }
    last
}
