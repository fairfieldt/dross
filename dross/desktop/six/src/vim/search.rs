//! Patterns as Vim writes them, turned into `regex-automata`'s, and searching the buffer with them. Backreferences and
//! lookaround aren't in that engine, so `\1` in a pattern and `\@=` and the like are refused. Everything else daily use asks of
//! a pattern is here.
use super::{Vim, motion::Moved, walk::Walker};
use crate::{buffer::Pos, chars::next_grapheme, m};
use alloc::{format, string::String, vec::Vec};
use regex_automata::{
    Input,
    meta::{self, Regex},
    util::syntax,
};

/// A compiled pattern.
pub struct Pattern {
    regex: Regex,
    /// It can match line breaks, so the search goes over the whole text rather than a line at a time.
    multiline: bool,
    /// `\zs` and `\ze` moved the match's ends, by capture group.
    has_bounds: bool,
    pub source: String,
    ignore_case: bool,
}

/// A match in a line or the text: where it starts and ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Magic {
    Very,
    On,
    Off,
    VeryOff,
}

/// Puts a backslash before what would mean something in a pattern.
pub fn escape_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 4);
    for c in text.chars() {
        if matches!(c, '/' | '.' | '*' | '~' | '[' | '^' | '$' | '\\' | '?') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Whether `c`, as a plain character, is special at this level.
fn plain_special(c: char, magic: Magic) -> bool {
    match magic {
        Magic::Very => c.is_ascii() && !c.is_ascii_alphanumeric() && c != '_',
        Magic::On => matches!(c, '^' | '$' | '.' | '*' | '[' | '~'),
        Magic::Off => matches!(c, '^' | '$'),
        Magic::VeryOff => matches!(c, '^' | '$'),
    }
}

/// How a pattern reads, with any case flags it holds.
struct Translated {
    text: String,
    multiline: bool,
    has_bounds: bool,
    /// `\c` or `\C`.
    case: Option<bool>,
}

#[derive(Debug)]
pub struct BadPattern;

fn push_literal(out: &mut String, c: char) {
    if matches!(c, '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$' | '#' | '&' | '-' | '~' | ' ') {
        out.push('\\');
    }
    out.push(c);
}

fn translate(pattern: &str) -> Result<Translated, BadPattern> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = Translated { text: String::with_capacity(pattern.len() + 8), multiline: false, has_bounds: false, case: None };
    let mut magic = Magic::On;
    let mut at = 0;
    // Whether what's been written so far can take a `*`: an atom came last.
    let mut after_atom = false;
    // How many groups are open, and whether this is the start of a branch, where `^` is an anchor.
    let mut groups: Vec<bool> = Vec::new();
    let mut branch_start = true;
    while at < chars.len() {
        let c = chars[at];
        at += 1;
        // Is this a special token? Normalize to the name it has at Very Magic.
        let (token, escaped): (char, bool) = if c == '\\' {
            let Some(&next) = chars.get(at) else {
                // A trailing backslash stands for itself.
                out.text.push_str("\\\\");
                after_atom = true;
                continue;
            };
            at += 1;
            (next, true)
        } else {
            (c, false)
        };
        let special = if escaped {
            // A backslash on what's plain-special makes it literal; on what isn't, it makes it special.
            !plain_special(token, magic) && !token.is_ascii_alphanumeric() && token != '_' || token.is_ascii_alphanumeric() || token == '_'
        } else {
            plain_special(token, magic)
        };
        if !special {
            push_literal(&mut out.text, token);
            after_atom = true;
            branch_start = false;
            continue;
        }
        match token {
            'v' if escaped => magic = Magic::Very,
            'm' if escaped => magic = Magic::On,
            'M' if escaped => magic = Magic::Off,
            'V' if escaped => magic = Magic::VeryOff,
            'c' if escaped => out.case = Some(true),
            'C' if escaped => out.case = Some(false),
            'Z' if escaped => {}
            '^' => {
                let next_is_end = false;
                if branch_start || magic == Magic::Very || next_is_end {
                    out.text.push('^');
                    after_atom = false;
                } else {
                    out.text.push_str("\\^");
                    after_atom = true;
                }
            }
            '$' => {
                // An anchor only at the end of the pattern or a branch.
                let rest = &chars[at..];
                let ends = rest.is_empty() || (rest.len() >= 2 && rest[0] == '\\' && matches!(rest[1], ')' | '|' | '&' | 'n')) || (magic == Magic::Very);
                if ends {
                    out.text.push('$');
                    after_atom = false;
                } else {
                    out.text.push_str("\\$");
                    after_atom = true;
                }
                branch_start = false;
            }
            '.' => {
                out.text.push('.');
                after_atom = true;
                branch_start = false;
            }
            '*' => {
                if after_atom {
                    out.text.push('*');
                    after_atom = false;
                } else {
                    out.text.push_str("\\*");
                    after_atom = true;
                    branch_start = false;
                }
            }
            '+' => {
                if !after_atom {
                    return Err(BadPattern);
                }
                out.text.push('+');
                after_atom = false;
            }
            '=' | '?' => {
                if !after_atom {
                    return Err(BadPattern);
                }
                out.text.push('?');
                after_atom = false;
            }
            '{' => {
                if !after_atom {
                    return Err(BadPattern);
                }
                let mut lazy = false;
                if chars.get(at) == Some(&'-') {
                    lazy = true;
                    at += 1;
                }
                let mut body = String::new();
                while let Some(&d) = chars.get(at) {
                    if d == '}' || d == '\\' {
                        break;
                    }
                    if !d.is_ascii_digit() && d != ',' {
                        return Err(BadPattern);
                    }
                    body.push(d);
                    at += 1;
                }
                if chars.get(at) == Some(&'\\') {
                    at += 1;
                }
                if chars.get(at) != Some(&'}') {
                    return Err(BadPattern);
                }
                at += 1;
                match body.as_str() {
                    "" | "," => out.text.push('*'),
                    other => {
                        out.text.push('{');
                        if other.starts_with(',') {
                            out.text.push('0');
                        }
                        out.text.push_str(other);
                        out.text.push('}');
                    }
                }
                if lazy {
                    out.text.push('?');
                }
                after_atom = false;
            }
            '(' => {
                out.text.push('(');
                groups.push(true);
                after_atom = false;
                branch_start = true;
            }
            '%' => {
                let Some(&next) = chars.get(at) else { return Err(BadPattern) };
                at += 1;
                match next {
                    '(' => {
                        out.text.push_str("(?:");
                        groups.push(false);
                        after_atom = false;
                        branch_start = true;
                    }
                    '^' => {
                        out.text.push_str("\\A");
                        after_atom = false;
                    }
                    '$' => {
                        out.text.push_str("\\z");
                        after_atom = false;
                    }
                    'd' | 'x' | 'u' | 'U' | 'o' => {
                        let radix = match next {
                            'd' => 10,
                            'o' => 8,
                            _ => 16,
                        };
                        let mut digits = String::new();
                        while let Some(&d) = chars.get(at) {
                            if !d.is_digit(radix) || digits.len() >= 8 {
                                break;
                            }
                            digits.push(d);
                            at += 1;
                        }
                        let code = u32::from_str_radix(&digits, radix).map_err(|_| BadPattern)?;
                        push_literal(&mut out.text, char::from_u32(code).ok_or(BadPattern)?);
                        after_atom = true;
                    }
                    _ => return Err(BadPattern),
                }
            }
            ')' => {
                if groups.pop().is_none() {
                    return Err(BadPattern);
                }
                out.text.push(')');
                after_atom = true;
                branch_start = false;
            }
            '|' => {
                out.text.push('|');
                after_atom = false;
                branch_start = true;
            }
            '<' => {
                out.text.push_str("\\b{start}");
                after_atom = false;
                branch_start = false;
            }
            '>' => {
                out.text.push_str("\\b{end}");
                after_atom = false;
                branch_start = false;
            }
            '[' => {
                match collection(&chars, at, false) {
                    Some((text, next)) => {
                        out.text.push_str(&text);
                        at = next;
                    }
                    None => out.text.push_str("\\["),
                }
                after_atom = true;
                branch_start = false;
            }
            'z' if escaped => {
                match chars.get(at) {
                    Some('s') => out.text.push_str("(?P<six_zs>)"),
                    Some('e') => out.text.push_str("(?P<six_ze>)"),
                    _ => return Err(BadPattern),
                }
                at += 1;
                out.has_bounds = true;
                after_atom = false;
            }
            '_' if escaped => {
                let Some(&next) = chars.get(at) else { return Err(BadPattern) };
                at += 1;
                out.multiline = true;
                match next {
                    '.' => out.text.push_str("(?s:.)"),
                    '^' => out.text.push('^'),
                    '$' => out.text.push('$'),
                    '[' => match collection(&chars, at, true) {
                        Some((text, end)) => {
                            out.text.push_str(&text);
                            at = end;
                        }
                        None => return Err(BadPattern),
                    },
                    other => {
                        let class = class_of(other).ok_or(BadPattern)?;
                        out.text.push_str("(?:\\n|");
                        out.text.push_str(class);
                        out.text.push(')');
                    }
                }
                after_atom = !matches!(next, '^' | '$');
            }
            'n' if escaped => {
                out.text.push_str("\\n");
                out.multiline = true;
                after_atom = true;
                branch_start = false;
            }
            't' if escaped => {
                out.text.push_str("\\t");
                after_atom = true;
                branch_start = false;
            }
            'r' if escaped => {
                out.text.push_str("\\r");
                after_atom = true;
                branch_start = false;
            }
            'e' if escaped => {
                out.text.push_str("\\x1b");
                after_atom = true;
                branch_start = false;
            }
            'b' if escaped => {
                out.text.push_str("\\x08");
                after_atom = true;
                branch_start = false;
            }
            '1'..='9' if escaped => return Err(BadPattern),
            '&' | '@' | '~' => return Err(BadPattern),
            other => match class_of(other) {
                Some(class) if escaped => {
                    out.text.push_str(class);
                    after_atom = true;
                    branch_start = false;
                }
                _ => {
                    push_literal(&mut out.text, other);
                    after_atom = true;
                    branch_start = false;
                }
            },
        }
    }
    if !groups.is_empty() {
        return Err(BadPattern);
    }
    Ok(out)
}

fn class_of(c: char) -> Option<&'static str> {
    Some(match c {
        'i' => "[0-9A-Za-z_\\x{c0}-\\x{ff}]",
        'I' => "[A-Za-z_\\x{c0}-\\x{ff}]",
        'k' => "[0-9A-Za-z_\\x{c0}-\\x{ff}]",
        'K' => "[A-Za-z_\\x{c0}-\\x{ff}]",
        'f' => "[0-9A-Za-z_/.\\-+,#$%~=]",
        'F' => "[A-Za-z_/.\\-+,#$%~=]",
        'p' => "[\\x{20}-\\x{7e}\\x{a0}-\\x{10ffff}]",
        'P' => "[\\x{20}-\\x{2f}\\x{3a}-\\x{7e}\\x{a0}-\\x{10ffff}]",
        's' => "[ \\t]",
        'S' => "[^ \\t\\n]",
        'd' => "[0-9]",
        'D' => "[^0-9\\n]",
        'x' => "[0-9A-Fa-f]",
        'X' => "[^0-9A-Fa-f\\n]",
        'o' => "[0-7]",
        'O' => "[^0-7\\n]",
        'w' => "[0-9A-Za-z_]",
        'W' => "[^0-9A-Za-z_\\n]",
        'h' => "[A-Za-z_]",
        'H' => "[^A-Za-z_\\n]",
        'a' => "[A-Za-z]",
        'A' => "[^A-Za-z\\n]",
        'l' => "[a-z]",
        'L' => "[^a-z\\n]",
        'u' => "[A-Z]",
        'U' => "[^A-Z\\n]",
        _ => return None,
    })
}

/// `[...]`, from just past the bracket, as the other engine writes it, and where it ended. `None` if it never closes.
fn collection(chars: &[char], start: usize, with_newline: bool) -> Option<(String, usize)> {
    let mut at = start;
    let mut out = String::from("[");
    if chars.get(at) == Some(&'^') {
        out.push('^');
        at += 1;
    }
    let body_start = at;
    while at < chars.len() {
        let c = chars[at];
        if c == ']' && at > body_start {
            if with_newline {
                out.push_str("\\n");
            }
            out.push(']');
            return Some((out, at + 1));
        }
        match c {
            '[' if chars.get(at + 1) == Some(&':') => {
                let name_end = (at + 2..chars.len()).find(|n| chars[*n] == ':')?;
                if chars.get(name_end + 1) != Some(&']') {
                    return None;
                }
                let name: String = chars[at + 2..name_end].iter().collect();
                out.push_str(match name.as_str() {
                    "alpha" => "A-Za-z",
                    "digit" => "0-9",
                    "alnum" => "0-9A-Za-z",
                    "lower" => "a-z",
                    "upper" => "A-Z",
                    "punct" => "!-/:-@\\[-`{-~",
                    "space" => " \\t\\r\\x0b\\x0c",
                    "blank" => " \\t",
                    "xdigit" => "0-9A-Fa-f",
                    "cntrl" => "\\x00-\\x1f\\x7f",
                    "print" => "\\x20-\\x7e",
                    "graph" => "\\x21-\\x7e",
                    "return" => "\\r",
                    "tab" => "\\t",
                    "escape" => "\\x1b",
                    "backspace" => "\\x08",
                    _ => return None,
                });
                at = name_end + 2;
                continue;
            }
            '\\' => {
                let next = *chars.get(at + 1)?;
                at += 2;
                match next {
                    'e' => out.push_str("\\x1b"),
                    't' => out.push_str("\\t"),
                    'r' => out.push_str("\\r"),
                    'b' => out.push_str("\\x08"),
                    'n' => out.push_str("\\n"),
                    '\\' | ']' | '^' | '-' => {
                        out.push('\\');
                        out.push(next);
                    }
                    other => {
                        // Anything else keeps its backslash as a character of its own, as Vim does.
                        out.push_str("\\\\");
                        push_class_char(&mut out, other);
                    }
                }
                continue;
            }
            '-' => {
                // A range if there's something on both sides, otherwise a plain minus.
                let is_range = at > body_start && chars.get(at + 1).is_some_and(|n| *n != ']');
                out.push_str(if is_range { "-" } else { "\\-" });
            }
            other => push_class_char(&mut out, other),
        }
        at += 1;
    }
    None
}

fn push_class_char(out: &mut String, c: char) {
    if matches!(c, '[' | ']' | '\\' | '^' | '&' | '~') {
        out.push('\\');
    }
    out.push(c);
}

impl Pattern {
    pub fn new(pattern: &str, ignore_case: bool, smart_case: bool, no_smart: bool) -> Result<Self, BadPattern> {
        let translated = translate(pattern)?;
        let has_upper = pattern.chars().any(char::is_uppercase);
        let ignore = translated.case.unwrap_or(ignore_case && (!smart_case || no_smart || !has_upper));
        let syntax = syntax::Config::new().case_insensitive(ignore).multi_line(true).unicode(true);
        let regex = Regex::builder()
            .syntax(syntax)
            .configure(meta::Config::new().match_kind(regex_automata::MatchKind::LeftmostFirst))
            .build(&translated.text)
            .map_err(|_| BadPattern)?;
        Ok(Self {
            regex,
            multiline: translated.multiline,
            has_bounds: translated.has_bounds,
            source: String::from(pattern),
            ignore_case: ignore,
        })
    }

    pub fn multiline(&self) -> bool {
        self.multiline
    }

    pub fn ignores_case(&self) -> bool {
        self.ignore_case
    }

    /// The first match in a text at or after `from`.
    pub fn find(&self, text: &str, from: usize) -> Option<Found> {
        if from > text.len() {
            return None;
        }
        let input = Input::new(text).span(from..text.len());
        if self.has_bounds {
            let mut caps = self.regex.create_captures();
            self.regex.captures(input, &mut caps);
            let whole = caps.get_match()?;
            let start = caps.get_group_by_name("six_zs").map_or(whole.start(), |span| span.start);
            let end = caps.get_group_by_name("six_ze").map_or(whole.end(), |span| span.end);
            return Some(Found { start, end: end.max(start) });
        }
        let found = self.regex.search(&input)?;
        Some(Found { start: found.start(), end: found.end() })
    }

    /// What each group holds of a match starting from `from`, for `:s`. The first is the whole match.
    pub fn captures(&self, text: &str, from: usize) -> Option<(Found, Vec<Option<(usize, usize)>>)> {
        if from > text.len() {
            return None;
        }
        let input = Input::new(text).span(from..text.len());
        let mut caps = self.regex.create_captures();
        self.regex.captures(input, &mut caps);
        let whole = caps.get_match()?;
        let mut start = whole.start();
        let mut end = whole.end();
        if self.has_bounds {
            start = caps.get_group_by_name("six_zs").map_or(start, |span| span.start);
            end = caps.get_group_by_name("six_ze").map_or(end, |span| span.end).max(start);
        }
        let mut groups = Vec::new();
        groups.push(Some((start, end)));
        let info = caps.group_info().clone();
        for index in 1..info.group_len(regex_automata::PatternID::ZERO) {
            if info.to_name(regex_automata::PatternID::ZERO, index).is_some_and(|name| name.starts_with("six_")) {
                continue;
            }
            groups.push(caps.get_group(index).map(|span| (span.start, span.end)));
        }
        Some((Found { start, end }, groups))
    }

    /// A line's matches, for showing them.
    pub fn all_in_line(&self, line: &str, limit: usize) -> Vec<Found> {
        let mut out = Vec::new();
        let mut from = 0;
        while from <= line.len() && out.len() < limit {
            let Some(found) = self.find(line, from) else { break };
            out.push(found);
            from = if found.end > found.start {
                found.end
            } else if found.end < line.len() {
                next_grapheme(line, found.end)
            } else {
                break;
            };
        }
        out
    }
}

/// How a search typed with an offset moves after its match.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Offset {
    line: bool,
    end: bool,
    off: i64,
}

/// Parses `/e+1`, `/-1` and the like, from just past the second slash.
fn parse_offset(text: &str) -> Offset {
    let mut offset = Offset::default();
    let mut rest = text;
    match rest.as_bytes().first() {
        Some(b'e') => {
            offset.end = true;
            rest = &rest[1..];
        }
        Some(b's' | b'b') => rest = &rest[1..],
        _ => offset.line = !rest.is_empty(),
    }
    let (sign, digits) = match rest.as_bytes().first() {
        Some(b'+') => (Some(1), &rest[1..]),
        Some(b'-') => (Some(-1), &rest[1..]),
        _ => (None, rest),
    };
    let number = digits.split(|c: char| !c.is_ascii_digit()).next().unwrap_or("").parse::<i64>().ok();
    offset.off = match (sign, number) {
        (Some(sign), Some(number)) => sign * number,
        (Some(sign), None) => sign,
        (None, Some(number)) => number,
        (None, None) => 0,
    };
    offset
}

/// Splits what was typed for a search at its first unescaped delimiter: the pattern, and what comes after it.
pub fn split_search(text: &str, delimiter: char) -> (String, Option<String>) {
    let mut chars = text.char_indices().peekable();
    let mut in_brackets = false;
    let mut pattern = String::new();
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            pattern.push(c);
            if let Some((_, next)) = chars.next() {
                if next == delimiter && delimiter != '/' {
                    // `\?` searching backward is the plain character, as the delimiter would otherwise be.
                    pattern.pop();
                }
                pattern.push(next);
            }
            continue;
        }
        if c == '[' {
            in_brackets = !in_brackets && text[at + 1..].contains(']');
        } else if c == ']' {
            in_brackets = false;
        }
        if c == delimiter && !in_brackets {
            return (pattern, Some(String::from(&text[at + c.len_utf8()..])));
        }
        pattern.push(c);
    }
    (pattern, None)
}

impl Vim {
    /// A pattern, using the options. Errors say so in the status row.
    pub(super) fn pattern_for(&mut self, text: &str) -> Result<Pattern, BadPattern> {
        let (ignore, smart) = (self.options.ignorecase, self.options.smartcase);
        Pattern::new(text, ignore, smart, false).inspect_err(|_| {
            self.note = Some(m::bad_pattern(String::from(text)));
            self.note_is_error = true;
        })
    }

    /// The pattern being shown, if matches are to be shown.
    pub fn highlight_pattern(&self) -> Option<Pattern> {
        if !self.options.hlsearch || !self.search.highlight || self.search.text.is_empty() {
            return None;
        }
        Pattern::new(&self.search.text, self.options.ignorecase, self.options.smartcase, false).ok()
    }

    /// The next match from `from` in this direction, wrapping if the option allows.
    pub(super) fn search_from(&self, pattern: &Pattern, from: Pos, backward: bool, use_end: bool) -> Option<Pos> {
        if pattern.multiline {
            return self.search_multiline(pattern, from, backward, use_end);
        }
        let buffer = self.buffer();
        let lines = buffer.line_count();
        let start_line = from.line.min(lines - 1);
        let passes = if self.options.wrapscan { 2 } else { 1 };
        for pass in 0..passes {
            if backward {
                let range: Vec<usize> = if pass == 0 {
                    (0..=start_line).rev().collect()
                } else {
                    (start_line..lines).rev().collect()
                };
                for line_no in range {
                    let text = buffer.line(line_no);
                    let limit = if pass == 0 && line_no == start_line { Some(from.col) } else { None };
                    if let Some(found) = last_match(pattern, &text, limit, use_end) {
                        return Some(Pos::new(line_no, if use_end { end_place(&text, found) } else { found.start }));
                    }
                }
            } else {
                let range: core::ops::Range<usize> = if pass == 0 { start_line..lines } else { 0..start_line + 1 };
                for line_no in range {
                    let text = buffer.line(line_no);
                    let found = if pass == 0 && line_no == start_line {
                        first_after(pattern, &text, from.col, use_end)
                    } else {
                        pattern.find(&text, 0)
                    };
                    if let Some(found) = found {
                        return Some(Pos::new(line_no, if use_end { end_place(&text, found) } else { found.start }));
                    }
                }
            }
        }
        None
    }

    fn search_multiline(&self, pattern: &Pattern, from: Pos, backward: bool, use_end: bool) -> Option<Pos> {
        let buffer = self.buffer();
        let text = buffer.text();
        let start = buffer.offset(from);
        let mut all = Vec::new();
        let mut at = 0;
        while let Some(found) = pattern.find(&text, at) {
            all.push(found);
            at = if found.end > found.start {
                found.end
            } else if found.end < text.len() {
                next_grapheme(&text, found.end)
            } else {
                break;
            };
        }
        let place = |found: &Found| if use_end && found.end > found.start { found.end - 1 } else { found.start };
        let chosen = if backward {
            all.iter().rev().find(|found| place(found) < start).or_else(|| if self.options.wrapscan { all.last() } else { None })
        } else {
            all.iter().find(|found| place(found) > start).or_else(|| if self.options.wrapscan { all.first() } else { None })
        }?;
        Some(buffer.pos_at(place(chosen)))
    }

    /// The first match from the start of this place, for what wants any match at all.
    pub(super) fn first_match_from(&self, pattern: &Pattern, from: Pos) -> Option<Pos> {
        let buffer = self.buffer();
        for line_no in from.line..buffer.line_count() {
            let text = buffer.line(line_no);
            let start = if line_no == from.line { from.col } else { 0 };
            if let Some(found) = pattern.find(&text, start) {
                return Some(Pos::new(line_no, found.start));
            }
        }
        None
    }

    /// Searches with what's remembered, from where the cursor is, `count` times.
    fn search_repeat(&mut self, backward: bool, count: usize, mark: bool) -> Option<Moved> {
        let (text, offset_text) = (self.search.text.clone(), self.search.offset.clone());
        if text.is_empty() {
            self.fail_note(m::no_previous_search());
            return None;
        }
        let pattern = self.pattern_for(&text).ok()?;
        let offset = parse_offset(&offset_text);
        let mut pos = self.cursor();
        // With a character offset, the search starts where the match would be, so that `n` moves on.
        let mut from_top = false;
        if !offset.line && offset.off != 0 {
            let steps = offset.off.unsigned_abs() as usize;
            for _ in 0..steps {
                if offset.off > 0 && pos == Pos::default() {
                    // Before the file's start, where a match at its very first character counts.
                    from_top = !backward;
                    break;
                }
                pos = if offset.off > 0 { self.decl_pos(pos).0 } else { self.incl_pos(pos).0 };
            }
        }
        for round in 0..count {
            let found = if round == 0 && from_top && !offset.end {
                self.first_match_from(&pattern, Pos::default())
            } else {
                self.search_from(&pattern, pos, backward, offset.end)
            };
            match found {
                Some(found) => pos = found,
                None => {
                    self.fail_note(m::pattern_not_found(text));
                    return None;
                }
            }
        }
        if mark {
            self.set_previous_mark();
        }
        let mut moved = Moved { big_delete: true, ..Moved::default() };
        if offset.end {
            moved.inclusive = true;
        }
        if offset.line {
            let lines = self.line_count() as i64;
            let line = (pos.line as i64 + offset.off).clamp(0, lines - 1);
            pos = Pos::new(line as usize, 0);
            moved.linewise = true;
        } else {
            let steps = offset.off.unsigned_abs() as usize;
            for _ in 0..steps {
                pos = if offset.off > 0 { self.incl_pos(pos).0 } else { self.decl_pos(pos).0 };
            }
        }
        self.set_cursor(pos);
        self.want_curswant();
        self.search.highlight = true;
        Some(moved)
    }

    pub(super) fn search_next(&mut self, reverse: bool, count: usize) -> Option<Moved> {
        let backward = self.search.backward != reverse;
        self.search_repeat(backward, count, true)
    }

    pub(super) fn search_word(&mut self, backward: bool, whole: bool, count: usize) -> Option<Moved> {
        let Some((start, word)) = self.word_under_cursor() else {
            self.fail();
            return None;
        };
        self.set_previous_mark();
        let cursor = self.cursor();
        self.set_cursor(Pos::new(cursor.line, start));
        let mut text = String::new();
        let first_word = word.chars().next().is_some_and(crate::chars::is_keyword_or_wide);
        let last_word = word.chars().last().is_some_and(crate::chars::is_keyword_or_wide);
        if whole && first_word {
            text.push_str("\\<");
        }
        text.push_str(&escape_for_search(&word, backward));
        if whole && last_word {
            text.push_str("\\>");
        }
        self.search.text = text;
        self.search.backward = backward;
        self.search.offset = String::new();
        // `*` looks for what's there as it is: smart case doesn't apply.
        let pattern = Pattern::new(&self.search.text, self.options.ignorecase, self.options.smartcase, true);
        let Ok(pattern) = pattern else {
            self.fail();
            return None;
        };
        let mut pos = self.cursor();
        for _ in 0..count {
            match self.search_from(&pattern, pos, backward, false) {
                Some(found) => pos = found,
                None => {
                    let text = self.search.text.clone();
                    self.fail_note(m::pattern_not_found(text));
                    return None;
                }
            }
        }
        self.set_cursor(pos);
        self.want_curswant();
        self.search.highlight = true;
        Some(Moved { big_delete: true, ..Moved::default() })
    }

    /// A search that's just been typed: pattern and maybe an offset.
    pub(super) fn search_motion(&mut self, backward: bool, typed: &str, count: usize) -> Option<Moved> {
        let delimiter = if backward { '?' } else { '/' };
        let (pattern, offset) = split_search(typed, delimiter);
        if !pattern.is_empty() {
            self.search.text = pattern;
        }
        if let Some(offset) = offset {
            self.search.offset = offset;
        } else if !typed.is_empty() {
            self.search.offset = String::new();
        }
        self.search.backward = backward;
        self.search_repeat(backward, count, true)
    }

    /// While a search is typed: where the match would be, from the cursor. Leaves the cursor alone.
    pub fn search_preview(&self, typed: &str, backward: bool) -> Option<Pos> {
        let delimiter = if backward { '?' } else { '/' };
        let (pattern, _) = split_search(typed, delimiter);
        if pattern.is_empty() {
            return None;
        }
        let pattern = Pattern::new(&pattern, self.options.ignorecase, self.options.smartcase, false).ok()?;
        self.search_from(&pattern, self.cursor(), backward, false)
    }

    /// Moves to where a search being typed would land, for `incsearch`, from wherever it started.
    pub fn preview_search(&mut self, typed: &str, backward: bool) {
        let home = *self.preview_home.get_or_insert((self.cursor(), self.window().top));
        self.preview_end();
        self.preview_home = Some(home);
        if let Some(found) = self.search_preview(typed, backward) {
            self.set_cursor(found);
            self.scroll_to_cursor();
        }
    }

    /// Back to where it started, so that the search itself goes from there.
    pub(super) fn preview_end(&mut self) {
        if let Some((cursor, top)) = self.preview_home.take() {
            self.set_cursor(cursor);
            self.window_mut().top = top;
        }
    }
}

fn escape_for_search(word: &str, backward: bool) -> String {
    let mut out = String::new();
    for c in word.chars() {
        let special = matches!(c, '/' | '.' | '*' | '~' | '[' | '^' | '$' | '\\') || (backward && c == '?');
        if special {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Where a search with the `e` offset puts the cursor: the match's last character.
fn end_place(text: &str, found: Found) -> usize {
    if found.end > found.start { crate::chars::prev_grapheme(text, found.end) } else { found.start }
}

/// The first match that starts past `col`, skipping on from the end of each that doesn't, as Vim does.
fn first_after(pattern: &Pattern, text: &str, col: usize, use_end: bool) -> Option<Found> {
    let past = next_grapheme(text, col.min(text.len()));
    let wanted = if col >= text.len() { col + 1 } else { past };
    let mut from = 0;
    loop {
        let found = pattern.find(text, from)?;
        // A match at the very end of the line counts as on the character before it.
        let on_nul = usize::from(found.start >= text.len() && !text.is_empty());
        let place = if use_end { found.end.saturating_sub(1).max(found.start) } else { found.start - on_nul };
        if use_end && found.end == found.start {
            if place >= wanted {
                return Some(found);
            }
        } else if place >= wanted {
            return Some(found);
        }
        from = if found.end > found.start {
            found.end
        } else if found.end < text.len() {
            next_grapheme(text, found.end)
        } else {
            return None;
        };
        if from >= text.len() {
            return None;
        }
    }
}

/// The last match that starts before `limit`, if there is one, skipping from each one's end to the next.
fn last_match(pattern: &Pattern, text: &str, limit: Option<usize>, use_end: bool) -> Option<Found> {
    let mut last = None;
    let mut from = 0;
    while let Some(found) = pattern.find(text, from) {
        let place = if use_end && found.end > found.start { found.end - 1 } else { found.start };
        if limit.is_some_and(|limit| place >= limit) {
            break;
        }
        last = Some(found);
        from = if found.end > found.start {
            found.end
        } else if found.end < text.len() {
            next_grapheme(text, found.end)
        } else {
            break;
        };
        if from >= text.len() {
            break;
        }
    }
    last
}

// Keeps `format!` honest in this file's error paths without a warning about unused imports.
#[allow(dead_code)]
fn _describe(found: Found) -> String {
    format!("{}..{}", found.start, found.end)
}
