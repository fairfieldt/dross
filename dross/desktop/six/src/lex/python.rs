//! Python: comments, strings with their prefixes, triple-quoted ones across lines, numbers, keywords, decorators and names of
//! what `def` and `class` make.
use super::Kind;
use core::ops::Range;

const CODE: u16 = 0;
const TRIPLE_DOUBLE: u16 = 1;
const TRIPLE_SINGLE: u16 = 2;

fn keyword(word: &[u8]) -> bool {
    matches!(
        word,
        b"False" | b"None" | b"True" | b"and" | b"as" | b"assert" | b"async" | b"await" | b"break" | b"class" | b"continue"
            | b"def" | b"del" | b"elif" | b"else" | b"except" | b"finally" | b"for" | b"from" | b"global" | b"if" | b"import"
            | b"in" | b"is" | b"lambda" | b"match" | b"nonlocal" | b"not" | b"or" | b"pass" | b"raise" | b"return" | b"try"
            | b"while" | b"with" | b"yield" | b"self"
    )
}

fn ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}
fn ident_part(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

pub fn line(b: &[u8], state: &mut u16, token: &mut dyn FnMut(Range<usize>, Kind)) {
    let mut at = 0;
    match *state {
        TRIPLE_DOUBLE => at = triple(b, 0, 0, b"\"\"\"", state, TRIPLE_DOUBLE, token),
        TRIPLE_SINGLE => at = triple(b, 0, 0, b"'''", state, TRIPLE_SINGLE, token),
        _ => {}
    }
    let mut after_def = false;
    while at < b.len() {
        let c = b[at];
        match c {
            b'#' => {
                token(at..b.len(), Kind::Comment);
                return;
            }
            b'@' if b[..at].iter().all(u8::is_ascii_whitespace) => {
                token(at..b.len(), Kind::Attribute);
                return;
            }
            b'"' | b'\'' => at = string(b, at, at, state, token),
            b'0'..=b'9' => {
                let start = at;
                while at < b.len() && (b[at].is_ascii_alphanumeric() || b[at] == b'_' || b[at] == b'.') {
                    at += 1;
                }
                token(start..at, Kind::Number);
            }
            c if ident_start(c) => {
                let start = at;
                while at < b.len() && ident_part(b[at]) {
                    at += 1;
                }
                let word = &b[start..at];
                // A prefix goes with the string it's on.
                if matches!(b.get(at), Some(b'"' | b'\'')) && word.len() <= 2 && word.iter().all(|w| b"rRbBfFuU".contains(w)) {
                    at = string(b, at, start, state, token);
                    continue;
                }
                if after_def {
                    token(start..at, Kind::Type);
                    after_def = false;
                } else if keyword(word) {
                    token(start..at, Kind::Keyword);
                    after_def = word == b"def" || word == b"class";
                }
            }
            _ => at += 1,
        }
    }
}

fn string(b: &[u8], quote_at: usize, start: usize, state: &mut u16, token: &mut dyn FnMut(Range<usize>, Kind)) -> usize {
    let quote = b[quote_at];
    let three = if quote == b'"' { &b"\"\"\""[..] } else { &b"'''"[..] };
    if b[quote_at..].starts_with(three) {
        let open = if quote == b'"' { TRIPLE_DOUBLE } else { TRIPLE_SINGLE };
        return triple(b, start, quote_at + 3, three, state, open, token);
    }
    let mut at = quote_at + 1;
    while at < b.len() {
        match b[at] {
            b'\\' => at += 2,
            c if c == quote => {
                at += 1;
                break;
            }
            _ => at += 1,
        }
    }
    let end = at.min(b.len());
    token(start..end, Kind::Str);
    end
}

fn triple(b: &[u8], start: usize, from: usize, close: &[u8], state: &mut u16, open: u16, token: &mut dyn FnMut(Range<usize>, Kind)) -> usize {
    let mut at = from;
    while at < b.len() {
        if b[at] == b'\\' {
            at += 2;
        } else if b[at..].starts_with(close) {
            at += 3;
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
