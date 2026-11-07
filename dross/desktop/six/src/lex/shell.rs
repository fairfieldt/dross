//! Shell: comments, quotes across lines, here documents by their end word, keywords, variables and the first word of a command.
use super::Kind;
use core::ops::Range;

const CODE: u16 = 0;
const DOUBLE: u16 = 1;
const SINGLE: u16 = 2;
/// A here document that ends at a line of `EOF` or `END`, the two everyone writes. Others show as text.
const HERE: u16 = 3;
const HERE_END: u16 = 4;

fn keyword(word: &[u8]) -> bool {
    matches!(
        word,
        b"if" | b"then" | b"else" | b"elif" | b"fi" | b"case" | b"esac" | b"for" | b"in" | b"while" | b"until" | b"do" | b"done"
            | b"function" | b"return" | b"exit" | b"local" | b"export" | b"readonly" | b"set" | b"unset" | b"shift" | b"trap" | b"eval"
            | b"exec" | b"source" | b"break" | b"continue"
    )
}

pub fn line(b: &[u8], state: &mut u16, token: &mut dyn FnMut(Range<usize>, Kind)) {
    let mut at = 0;
    match *state {
        DOUBLE => at = quoted(b, 0, 0, b'"', state, token),
        SINGLE => at = quoted(b, 0, 0, b'\'', state, token),
        HERE | HERE_END => {
            let trimmed: &[u8] = {
                let start = b.iter().position(|c| *c != b'\t').unwrap_or(b.len());
                &b[start..]
            };
            let done = (*state == HERE && trimmed == b"EOF") || (*state == HERE_END && trimmed == b"END");
            token(0..b.len(), Kind::Str);
            if done {
                *state = CODE;
            }
            return;
        }
        _ => {}
    }
    let mut command_start = at == 0;
    while at < b.len() {
        let c = b[at];
        match c {
            b' ' | b'\t' => at += 1,
            b'#' if at == 0 || matches!(b[at - 1], b' ' | b'\t' | b';') => {
                token(at..b.len(), Kind::Comment);
                return;
            }
            b'\\' => at += 2,
            b'"' => {
                at = quoted(b, at, at + 1, b'"', state, token);
                command_start = false;
            }
            b'\'' => {
                at = quoted(b, at, at + 1, b'\'', state, token);
                command_start = false;
            }
            b'$' => {
                let start = at;
                at += 1;
                match b.get(at) {
                    Some(b'{') => {
                        at = memchr::memchr(b'}', &b[at..]).map_or(b.len(), |found| at + found + 1);
                    }
                    Some(b'(') => at += 1,
                    Some(next) if next.is_ascii_alphanumeric() || *next == b'_' => {
                        while at < b.len() && (b[at].is_ascii_alphanumeric() || b[at] == b'_') {
                            at += 1;
                        }
                    }
                    Some(_) => at += 1,
                    None => {}
                }
                token(start..at.min(b.len()), Kind::Macro);
            }
            b'<' if b[at..].starts_with(b"<<") => {
                let rest = &b[at..];
                let has = |word: &[u8]| memchr::memmem::find(rest, word).is_some();
                if has(b"EOF") {
                    *state = HERE;
                } else if has(b"END") {
                    *state = HERE_END;
                }
                at += 2;
            }
            b';' | b'|' | b'&' | b'(' | b')' => {
                command_start = true;
                at += 1;
            }
            b'0'..=b'9' if !command_start => {
                let start = at;
                while at < b.len() && b[at].is_ascii_digit() {
                    at += 1;
                }
                if b.get(at).is_none_or(|next| matches!(next, b' ' | b'\t' | b';')) {
                    token(start..at, Kind::Number);
                }
            }
            _ => {
                let start = at;
                while at < b.len() && !matches!(b[at], b' ' | b'\t' | b';' | b'|' | b'&' | b'(' | b')' | b'"' | b'\'' | b'$' | b'#' | b'<' | b'>' | b'=' | b'\\') {
                    at += 1;
                }
                if at == start {
                    at += 1;
                    continue;
                }
                let word = &b[start..at];
                if keyword(word) {
                    token(start..at, Kind::Keyword);
                    command_start = matches!(word, b"then" | b"do" | b"else" | b"elif" | b"if" | b"while" | b"until");
                } else if command_start {
                    if b.get(at) != Some(&b'=') {
                        token(start..at, Kind::Type);
                    }
                    command_start = false;
                }
            }
        }
    }
}

fn quoted(b: &[u8], start: usize, from: usize, quote: u8, state: &mut u16, token: &mut dyn FnMut(Range<usize>, Kind)) -> usize {
    let mut at = from;
    while at < b.len() {
        if quote == b'"' && b[at] == b'\\' {
            at += 2;
        } else if b[at] == quote {
            at += 1;
            *state = CODE;
            token(start..at, Kind::Str);
            return at;
        } else {
            at += 1;
        }
    }
    *state = if quote == b'"' { DOUBLE } else { SINGLE };
    token(start..b.len(), Kind::Str);
    b.len()
}
