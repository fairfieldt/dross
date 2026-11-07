//! What a line of text is made of, as far as an editor's keys go: graphemes to step over, classes of character for word
//! motions, and how many cells a character takes in a virtual column.
use icu_properties::{
    CodePointMapData, CodePointSetData,
    props::{EastAsianWidth, Emoji, GeneralCategory},
};
use icu_segmenter::GraphemeClusterSegmenter;

/// How far back a grapheme's start is looked for. A longer cluster is a stack of marks, and stepping back through it in
/// parts does no harm.
const LOOK_BACK: usize = 256;

/// The next grapheme boundary after `col`, which must be on a boundary, or the length of the line.
pub fn next_grapheme(line: &str, col: usize) -> usize {
    let bytes = line.as_bytes();
    if col >= bytes.len() {
        return bytes.len();
    }
    // Two ASCII bytes in a row always have a boundary between them, apart from a carriage return and a line feed, and a
    // line has no line feed.
    if bytes[col] < 0x80 && bytes.get(col + 1).is_none_or(|b| *b < 0x80) {
        return col + 1;
    }
    GraphemeClusterSegmenter::new().segment_str(&line[col..]).nth(1).map_or(bytes.len(), |end| col + end)
}

/// The grapheme boundary before `col`, or 0.
pub fn prev_grapheme(line: &str, col: usize) -> usize {
    let bytes = line.as_bytes();
    let col = col.min(bytes.len());
    if col == 0 {
        return 0;
    }
    if bytes[col - 1] < 0x80 && bytes.get(col).is_none_or(|b| *b < 0x80) {
        return col - 1;
    }
    let mut start = col.saturating_sub(LOOK_BACK);
    while !line.is_char_boundary(start) {
        start -= 1;
    }
    let mut last = start;
    for boundary in GraphemeClusterSegmenter::new().segment_str(&line[start..col]) {
        if start + boundary >= col {
            break;
        }
        last = start + boundary;
    }
    last
}

/// The start of the grapheme that holds `col`.
pub fn grapheme_start(line: &str, col: usize) -> usize {
    if col >= line.len() {
        return line.len();
    }
    let bytes = line.as_bytes();
    if bytes[col] < 0x80 && bytes.get(col + 1).is_none_or(|b| *b < 0x80) {
        return col;
    }
    let mut col = col;
    while !line.is_char_boundary(col) {
        col -= 1;
    }
    prev_grapheme(line, next_grapheme_from_scalar(line, col))
}

// The end of the grapheme holding a scalar that may not start one, by going back far enough to know.
fn next_grapheme_from_scalar(line: &str, col: usize) -> usize {
    let mut start = col.saturating_sub(LOOK_BACK);
    while !line.is_char_boundary(start) {
        start -= 1;
    }
    for boundary in GraphemeClusterSegmenter::new().segment_str(&line[start..]) {
        if start + boundary > col {
            return start + boundary;
        }
    }
    line.len()
}

/// A word character, as Vim's default `iskeyword` has it for the first 256 scalars.
pub fn is_keyword(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || ('\u{c0}'..='\u{ff}').contains(&c)
}

/// The class of a character for `w`, `b` and `e`: 0 for white space, and two characters are in one word if their classes
/// are the same. These ranges are Vim's, as its users know where those motions stop.
pub fn class(c: char) -> u32 {
    if (c as u32) < 0x100 {
        return match c {
            ' ' | '\t' | '\0' | '\u{a0}' => 0,
            c if is_keyword(c) => 2,
            _ => 1,
        };
    }
    if CodePointSetData::new::<Emoji>().contains(c) {
        return 3;
    }
    let c = c as u32;
    match CLASSES.binary_search_by(|(first, last, _)| {
        if c < *first {
            core::cmp::Ordering::Greater
        } else if c > *last {
            core::cmp::Ordering::Less
        } else {
            core::cmp::Ordering::Equal
        }
    }) {
        Ok(at) => CLASSES[at].2,
        Err(_) => 2,
    }
}

const CLASSES: &[(u32, u32, u32)] = &[
    (0x037e, 0x037e, 1),
    (0x0387, 0x0387, 1),
    (0x055a, 0x055f, 1),
    (0x0589, 0x0589, 1),
    (0x05be, 0x05be, 1),
    (0x05c0, 0x05c0, 1),
    (0x05c3, 0x05c3, 1),
    (0x05f3, 0x05f4, 1),
    (0x060c, 0x060c, 1),
    (0x061b, 0x061b, 1),
    (0x061f, 0x061f, 1),
    (0x066a, 0x066d, 1),
    (0x06d4, 0x06d4, 1),
    (0x0700, 0x070d, 1),
    (0x0964, 0x0965, 1),
    (0x0970, 0x0970, 1),
    (0x0df4, 0x0df4, 1),
    (0x0e4f, 0x0e4f, 1),
    (0x0e5a, 0x0e5b, 1),
    (0x0f04, 0x0f12, 1),
    (0x0f3a, 0x0f3d, 1),
    (0x0f85, 0x0f85, 1),
    (0x104a, 0x104f, 1),
    (0x10fb, 0x10fb, 1),
    (0x1361, 0x1368, 1),
    (0x166d, 0x166e, 1),
    (0x1680, 0x1680, 0),
    (0x169b, 0x169c, 1),
    (0x16eb, 0x16ed, 1),
    (0x1735, 0x1736, 1),
    (0x17d4, 0x17dc, 1),
    (0x1800, 0x180a, 1),
    (0x2000, 0x200b, 0),
    (0x200c, 0x2027, 1),
    (0x2028, 0x2029, 0),
    (0x202a, 0x202e, 1),
    (0x202f, 0x202f, 0),
    (0x2030, 0x205e, 1),
    (0x205f, 0x205f, 0),
    (0x2060, 0x206f, 1),
    (0x2070, 0x207f, 0x2070),
    (0x2080, 0x2094, 0x2080),
    (0x20a0, 0x27ff, 1),
    (0x2800, 0x28ff, 0x2800),
    (0x2900, 0x2998, 1),
    (0x29d8, 0x29db, 1),
    (0x29fc, 0x29fd, 1),
    (0x2e00, 0x2e7f, 1),
    (0x3000, 0x3000, 0),
    (0x3001, 0x3020, 1),
    (0x3030, 0x3030, 1),
    (0x303d, 0x303d, 1),
    (0x3040, 0x309f, 0x3040),
    (0x30a0, 0x30ff, 0x30a0),
    (0x3300, 0x9fff, 0x4e00),
    (0xac00, 0xd7a3, 0xac00),
    (0xf900, 0xfaff, 0x4e00),
    (0xfd3e, 0xfd3f, 1),
    (0xfe30, 0xfe6b, 1),
    (0xff00, 0xff0f, 1),
    (0xff1a, 0xff20, 1),
    (0xff3b, 0xff40, 1),
    (0xff5b, 0xff65, 1),
    (0x1d000, 0x1d24f, 1),
    (0x1d400, 0x1d7ff, 1),
    (0x1f000, 0x1f2ff, 1),
    (0x1f300, 0x1f9ff, 1),
    (0x20000, 0x2a6df, 0x4e00),
    (0x2a700, 0x2b73f, 0x4e00),
    (0x2b740, 0x2b81f, 0x4e00),
    (0x2f800, 0x2fa1f, 0x4e00),
];

/// Bidi formatting characters, which really reorder what's around them, so a line that seems to say one thing can
/// compile as another. A code view shows them as what they are.
pub fn is_bidi_format(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Control characters and other scalars with no glyph worth drawing, shown as a placeholder.
pub fn is_hidden(c: char) -> bool {
    c.is_control() || is_bidi_format(c)
}

/// How many cells a character takes, apart from a tab.
pub fn cells(c: char) -> usize {
    match c as u32 {
        0x20..=0x7e => 1,
        0..=0x1f | 0x7f => 2,
        0x80..=0x9f => 4,
        _ if is_bidi_format(c) => 6,
        0xa0..=0x2ff => 1,
        _ => wide_cells(c),
    }
}

fn wide_cells(c: char) -> usize {
    if is_zero_width(c) {
        return 0;
    }
    let width = CodePointMapData::<EastAsianWidth>::new().get(c);
    if width == EastAsianWidth::Wide || width == EastAsianWidth::Fullwidth { 2 } else { 1 }
}

fn is_zero_width(c: char) -> bool {
    if matches!(c, '\u{200b}'..='\u{200d}' | '\u{2060}'..='\u{2064}') {
        return true;
    }
    matches!(
        CodePointMapData::<GeneralCategory>::new().get(c),
        GeneralCategory::NonspacingMark | GeneralCategory::EnclosingMark | GeneralCategory::SpacingMark
    )
}

/// The cells of a line up to byte `col`, tabs reaching the next multiple of `tabstop`.
pub fn vcol_of(line: &str, col: usize, tabstop: usize) -> usize {
    let mut vcol = 0;
    let end = col.min(line.len());
    if line.as_bytes()[..end].is_ascii() {
        for &b in &line.as_bytes()[..end] {
            vcol += match b {
                b'\t' => tabstop - vcol % tabstop,
                0x20..=0x7e => 1,
                _ => 2,
            };
        }
        return vcol;
    }
    for (at, c) in line.char_indices() {
        if at >= end {
            break;
        }
        vcol += if c == '\t' { tabstop - vcol % tabstop } else { cells(c) };
    }
    vcol
}

/// The byte of the grapheme at virtual column `want`: the last one that starts at or before it. On a tab or wide character
/// that spans it, the character's own start.
pub fn col_at_vcol(line: &str, want: usize, tabstop: usize) -> usize {
    let mut vcol = 0;
    let mut col = 0;
    while col < line.len() {
        let next = next_grapheme(line, col);
        let width = grapheme_cells(&line[col..next], vcol, tabstop);
        if vcol + width > want {
            return col;
        }
        vcol += width;
        col = next;
    }
    line.len()
}

/// The cells of one grapheme starting at virtual column `vcol`.
pub fn grapheme_cells(grapheme: &str, vcol: usize, tabstop: usize) -> usize {
    let mut chars = grapheme.chars();
    match chars.next() {
        Some('\t') => tabstop - vcol % tabstop,
        Some(first) => {
            let mut width = cells(first);
            for c in chars {
                width += if is_zero_width(c) { 0 } else { cells(c) };
            }
            width
        }
        None => 0,
    }
}

/// A character `*` takes as part of a word, as far as Vim's `iskeyword` and the classes above go.
pub fn is_keyword_or_wide(c: char) -> bool {
    class(c) >= 2
}
