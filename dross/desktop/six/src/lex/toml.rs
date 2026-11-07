//! TOML: comments, strings on one line or several, numbers and dates, booleans, table headers and keys.
use super::Kind;
use core::ops::Range;

const CODE: u16 = 0;
const BASIC: u16 = 1;
const LITERAL: u16 = 2;

pub fn line(b: &[u8], state: &mut u16, token: &mut dyn FnMut(Range<usize>, Kind)) {
    let mut at = 0;
    match *state {
        BASIC => at = long_string(b, 0, 0, b"\"\"\"", true, state, BASIC, token),
        LITERAL => at = long_string(b, 0, 0, b"'''", false, state, LITERAL, token),
        _ => {}
    }
    let first = b.iter().position(|c| !c.is_ascii_whitespace());
    if at == 0 && first.is_some_and(|first| b[first] == b'[') {
        let start = first.unwrap_or(0);
        let end = memchr::memchr(b'#', b).unwrap_or(b.len());
        let closed = b[..end].iter().rposition(|c| *c == b']').map_or(end, |at| at + 1);
        token(start..closed, Kind::Type);
        at = closed;
    }
    // A key is what comes before the first `=` on a line.
    let equals = if at == 0 { key_end(b) } else { None };
    if let (Some(end), Some(start)) = (equals, first) {
        let mut stop = end;
        while stop > start && b[stop - 1].is_ascii_whitespace() {
            stop -= 1;
        }
        token(start..stop, Kind::Attribute);
        at = end;
    }
    while at < b.len() {
        match b[at] {
            b'#' => {
                token(at..b.len(), Kind::Comment);
                return;
            }
            b'"' if b[at..].starts_with(b"\"\"\"") => at = long_string(b, at, at + 3, b"\"\"\"", true, state, BASIC, token),
            b'\'' if b[at..].starts_with(b"'''") => at = long_string(b, at, at + 3, b"'''", false, state, LITERAL, token),
            b'"' => at = short_string(b, at, b'"', true, token),
            b'\'' => at = short_string(b, at, b'\'', false, token),
            b'0'..=b'9' | b'+' | b'-' => {
                let start = at;
                at += 1;
                while at < b.len() && (b[at].is_ascii_alphanumeric() || matches!(b[at], b'.' | b'_' | b':' | b'-' | b'+')) {
                    at += 1;
                }
                token(start..at, Kind::Number);
            }
            b't' if word_at(b, at, b"true") => {
                token(at..at + 4, Kind::Keyword);
                at += 4;
            }
            b'f' if word_at(b, at, b"false") => {
                token(at..at + 5, Kind::Keyword);
                at += 5;
            }
            _ => at += 1,
        }
    }
}

fn word_at(b: &[u8], at: usize, word: &[u8]) -> bool {
    b[at..].starts_with(word) && b.get(at + word.len()).is_none_or(|c| !c.is_ascii_alphanumeric() && *c != b'_')
}

fn key_end(b: &[u8]) -> Option<usize> {
    let mut quote = None;
    for (at, c) in b.iter().enumerate() {
        match (quote, *c) {
            (None, b'"' | b'\'') => quote = Some(*c),
            (Some(open), c) if open == c => quote = None,
            (None, b'#') => return None,
            (None, b'=') => return Some(at),
            _ => {}
        }
    }
    None
}

fn short_string(b: &[u8], start: usize, quote: u8, escapes: bool, token: &mut dyn FnMut(Range<usize>, Kind)) -> usize {
    let mut at = start + 1;
    while at < b.len() {
        if escapes && b[at] == b'\\' {
            at += 2;
        } else if b[at] == quote {
            at += 1;
            break;
        } else {
            at += 1;
        }
    }
    let end = at.min(b.len());
    token(start..end, Kind::Str);
    end
}

#[allow(clippy::too_many_arguments)]
fn long_string(b: &[u8], start: usize, from: usize, close: &[u8], escapes: bool, state: &mut u16, open: u16, token: &mut dyn FnMut(Range<usize>, Kind)) -> usize {
    let mut at = from;
    while at < b.len() {
        if escapes && b[at] == b'\\' {
            at += 2;
        } else if b[at..].starts_with(close) {
            at += close.len();
            *state = CODE;
            token(start..at, Kind::Str);
            return at;
        } else {
            at += 1;
        }
    }
    *state = open;
    token(start..b.len(), Kind::Str);
    b.len()
}
