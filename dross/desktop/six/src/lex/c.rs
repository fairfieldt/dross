//! C and its relatives: comments, strings and chars, numbers, keywords, preprocessor lines.
use super::Kind;
use core::ops::Range;

const CODE: u16 = 0;
const COMMENT: u16 = 1;
const STR: u16 = 2;
const DIRECTIVE: u16 = 3;

fn keyword(word: &[u8]) -> bool {
    matches!(
        word,
        b"auto" | b"break" | b"case" | b"const" | b"continue" | b"default" | b"do" | b"else" | b"enum" | b"extern"
            | b"for" | b"goto" | b"if" | b"inline" | b"register" | b"restrict" | b"return" | b"sizeof" | b"static"
            | b"struct" | b"switch" | b"typedef" | b"union" | b"volatile" | b"while" | b"class" | b"namespace"
            | b"template" | b"typename" | b"public" | b"private" | b"protected" | b"virtual" | b"new" | b"delete"
            | b"nullptr" | b"true" | b"false" | b"this" | b"using"
    )
}

fn base_type(word: &[u8]) -> bool {
    matches!(
        word,
        b"void" | b"char" | b"short" | b"int" | b"long" | b"float" | b"double" | b"signed" | b"unsigned" | b"bool"
            | b"size_t" | b"ssize_t" | b"int8_t" | b"int16_t" | b"int32_t" | b"int64_t" | b"uint8_t" | b"uint16_t"
            | b"uint32_t" | b"uint64_t" | b"uintptr_t" | b"intptr_t"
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
    let continued_directive = *state == DIRECTIVE;
    match *state {
        COMMENT => at = comment(b, 0, state, token),
        STR => at = string(b, 0, b'"', state, token),
        _ => *state = CODE,
    }
    // A preprocessor line goes to its end, and on if that's a backslash.
    if continued_directive || (at == 0 && b.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'#')) {
        let mut end = b.len();
        if let Some(found) = memchr::memmem::find(b, b"//") {
            end = found;
        }
        if let Some(found) = memchr::memmem::find(b, b"/*") {
            end = end.min(found);
        }
        token(0..end, Kind::Macro);
        if end == b.len() {
            if b.last() == Some(&b'\\') {
                *state = DIRECTIVE;
            }
            return;
        }
        at = end;
    }
    while at < b.len() {
        let c = b[at];
        match c {
            b'/' if b.get(at + 1) == Some(&b'/') => {
                token(at..b.len(), Kind::Comment);
                return;
            }
            b'/' if b.get(at + 1) == Some(&b'*') => {
                *state = COMMENT;
                let end = comment(b, at + 2, state, &mut |range, kind| token(at..range.end, kind));
                at = end;
            }
            b'"' => {
                let start = at;
                *state = STR;
                at = string(b, at + 1, b'"', state, &mut |range, kind| token(start..range.end, kind));
            }
            b'\'' => {
                let start = at;
                let mut inner = STR;
                at = string(b, at + 1, b'\'', &mut inner, &mut |range, kind| token(start..range.end, kind));
            }
            b'0'..=b'9' => {
                let start = at;
                while at < b.len() && (b[at].is_ascii_alphanumeric() || b[at] == b'.' || b[at] == b'_') {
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
                if keyword(word) {
                    token(start..at, Kind::Keyword);
                } else if base_type(word) || word.ends_with(b"_t") {
                    token(start..at, Kind::Type);
                }
            }
            _ => at += 1,
        }
    }
}

fn comment(b: &[u8], start: usize, state: &mut u16, token: &mut dyn FnMut(Range<usize>, Kind)) -> usize {
    match memchr::memmem::find(&b[start.min(b.len())..], b"*/") {
        Some(found) => {
            let end = start + found + 2;
            *state = CODE;
            token(start..end, Kind::Comment);
            end
        }
        None => {
            *state = COMMENT;
            token(start.min(b.len())..b.len(), Kind::Comment);
            b.len()
        }
    }
}

fn string(b: &[u8], start: usize, quote: u8, state: &mut u16, token: &mut dyn FnMut(Range<usize>, Kind)) -> usize {
    let mut at = start;
    while at < b.len() {
        match b[at] {
            // A backslash at the end of the line carries the string on.
            b'\\' if at + 1 == b.len() => {
                token(start..b.len(), Kind::Str);
                return b.len();
            }
            b'\\' => at += 2,
            c if c == quote => {
                at += 1;
                *state = CODE;
                token(start..at, Kind::Str);
                return at;
            }
            _ => at += 1,
        }
    }
    // C's strings end with the line, whatever comes.
    *state = CODE;
    token(start..b.len(), Kind::Str);
    b.len()
}
