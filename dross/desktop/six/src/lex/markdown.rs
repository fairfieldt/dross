//! Markdown: headings, fenced code, emphasis, inline code, links, lists and quotes. It colors what's there and doesn't parse it.
use super::Kind;
use core::ops::Range;

const TEXT: u16 = 0;
const FENCE: u16 = 1;

pub fn line(b: &[u8], state: &mut u16, token: &mut dyn FnMut(Range<usize>, Kind)) {
    let indent = b.iter().take_while(|c| **c == b' ').count();
    let rest = &b[indent..];
    let fence = rest.starts_with(b"```") || rest.starts_with(b"~~~");
    if *state == FENCE {
        token(0..b.len(), Kind::Str);
        if fence {
            *state = TEXT;
        }
        return;
    }
    if fence {
        token(0..b.len(), Kind::Str);
        *state = FENCE;
        return;
    }
    if rest.starts_with(b"#") {
        let hashes = rest.iter().take_while(|c| **c == b'#').count();
        if hashes <= 6 && rest.get(hashes).is_none_or(|c| *c == b' ') {
            token(0..b.len(), Kind::Keyword);
            return;
        }
    }
    if rest.starts_with(b">") {
        token(0..b.len(), Kind::Comment);
        return;
    }
    if matches!(rest, [b'-' | b'*' | b'+', b' ', ..]) {
        token(indent..indent + 1, Kind::Macro);
    }
    let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && matches!(rest.get(digits), Some(b'.' | b')')) {
        token(indent..indent + digits + 1, Kind::Macro);
    }
    let mut at = indent;
    while at < b.len() {
        match b[at] {
            b'\\' => at += 2,
            b'`' => {
                let ticks = b[at..].iter().take_while(|c| **c == b'`').count();
                let close = "`".repeat(ticks);
                let start = at;
                let found = memchr::memmem::find(&b[at + ticks..], close.as_bytes());
                at = found.map_or(b.len(), |found| at + ticks + found + ticks);
                token(start..at, Kind::Str);
            }
            b'*' | b'_' => {
                let mark = b[at];
                let count = b[at..].iter().take_while(|c| **c == mark).count();
                // `_` inside a word isn't emphasis.
                if mark == b'_' && at > 0 && b[at - 1].is_ascii_alphanumeric() {
                    at += count;
                    continue;
                }
                let start = at;
                let close = core::iter::repeat_n(mark, count).collect::<alloc::vec::Vec<u8>>();
                match memchr::memmem::find(&b[at + count..], &close) {
                    Some(found) if found > 0 => {
                        at += count + found + count;
                        token(start..at, Kind::Type);
                    }
                    _ => at += count,
                }
            }
            b'[' => {
                // `[text](target)`.
                let Some(close) = memchr::memchr(b']', &b[at..]) else {
                    at += 1;
                    continue;
                };
                let after = at + close + 1;
                if b.get(after) == Some(&b'(')
                    && let Some(end) = memchr::memchr(b')', &b[after..])
                {
                    token(at..after, Kind::Number);
                    token(after..after + end + 1, Kind::Comment);
                    at = after + end + 1;
                } else {
                    at = after;
                }
            }
            _ => at += 1,
        }
    }
}
