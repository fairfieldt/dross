//! Large pastes in a message, as the web and the other clients have them: `windows/Webb.Core/ComposerPastes.cs`. A paste
//! over 800 characters or more than 2 line breaks goes in the message box as a token, and comes back in full when sent.
//! The tokens are a contract with those clients and the server's `pastes`, so they aren't translated. Counts are in UTF-16
//! units, as the server's are; positions in a text being edited are in bytes, as `TextArea`'s are.
use alloc::{collections::{BTreeMap, BTreeSet}, format, string::{String, ToString}, vec::Vec};
use crate::endpoints::Paste;

/// The most a paste can be, in UTF-16 units.
pub const MAX_RAW: usize = 1_000_000;
/// All the pasted text a message can have, in bytes.
pub const MAX_ALL: usize = 50 << 20;
const FOLD_LENGTH: usize = 800;
const FOLD_BREAKS: usize = 2;
const PREVIEW: usize = 60;
const TOKEN_START: &str = "[Pasted text #";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inspection {
    pub should_fold: bool,
    pub line_breaks: usize,
    /// In UTF-16 units, counting a CR LF once.
    pub normalized_length: usize,
    pub too_large: bool,
}

/// What a paste comes to. Only a paste asks this: typing and restored text stay as they are.
pub fn inspect(raw: &str) -> Inspection {
    let (mut breaks, mut units, mut normalized) = (0, 0, 0);
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        units += c.len_utf16();
        normalized += c.len_utf16();
        match c {
            '\r' => {
                breaks += 1;
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    units += 1;
                }
            }
            '\n' => breaks += 1,
            _ => {}
        }
    }
    let too_large = units > MAX_RAW;
    Inspection { should_fold: !too_large && (normalized > FOLD_LENGTH || breaks > FOLD_BREAKS), line_breaks: breaks, normalized_length: normalized, too_large }
}

/// A paste in a message: its text is never changed, or uploaded as a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pasted {
    pub id: String,
    pub raw: String,
    pub line_breaks: usize,
    pub preview: String,
}
impl Pasted {
    /// What it's called in what's sent.
    pub fn name(&self) -> String {
        format!("Pasted text #{}", self.id)
    }
    pub fn token(&self) -> String {
        token_of(&self.id, self.line_breaks)
    }
    /// How many lines it is.
    pub fn lines(&self) -> usize {
        self.line_breaks + 1
    }
}

fn token_of(id: &str, line_breaks: usize) -> String {
    match line_breaks {
        0 => format!("[Pasted text #{id}]"),
        count => format!("[Pasted text #{id} +{count} lines]"),
    }
}

fn describe(id: &str, raw: &str) -> Pasted {
    Pasted { id: id.to_string(), raw: raw.to_string(), line_breaks: inspect(raw).line_breaks, preview: preview(raw) }
}

/// A paste that isn't in the message yet, with the next number after those there have been.
pub fn create(raw: &str, pastes: &BTreeMap<String, String>) -> Pasted {
    let highest = pastes.keys().filter_map(|id| id.parse::<u64>().ok()).max().unwrap_or(0);
    describe(&highest.saturating_add(1).to_string(), raw)
}

/// The tokens in a text, each where it is and its number.
fn tokens(text: &str) -> impl Iterator<Item = (core::ops::Range<usize>, &str)> {
    let mut at = 0;
    core::iter::from_fn(move || {
        while let Some(found) = text[at..].find(TOKEN_START) {
            let start = at + found;
            let digits = start + TOKEN_START.len();
            let rest = &text[digits..];
            let count = rest.bytes().take_while(u8::is_ascii_digit).count();
            at = start + 1;
            if count == 0 {
                continue;
            }
            let after = &rest[count..];
            let end = if after.starts_with(']') {
                digits + count + 1
            } else {
                let Some(lines) = after.strip_prefix(" +") else { continue };
                let number = lines.bytes().take_while(u8::is_ascii_digit).count();
                if number == 0 || !lines[number..].starts_with(" lines]") {
                    continue;
                }
                digits + count + 2 + number + " lines]".len()
            };
            at = end;
            return Some((start..end, &text[digits..digits + count]));
        }
        None
    })
}

/// Which paste this token is, if it's that paste's exact token. An edited or unknown one is only text.
fn raw_of<'a>(text: &str, id: &str, pastes: &'a BTreeMap<String, String>, known: &mut BTreeMap<String, (&'a str, String)>) -> Option<&'a str> {
    // A repeated token doesn't count a megabyte's lines again.
    if !known.contains_key(id) {
        let found = pastes.get(id).map_or(("", String::new()), |raw| (raw.as_str(), token_of(id, inspect(raw).line_breaks)));
        known.insert(id.to_string(), found);
    }
    known.get(id).filter(|(_, token)| token == text).map(|(raw, _)| *raw)
}

/// The pastes a text has, in its order, each once.
pub fn present(text: &str, pastes: &BTreeMap<String, String>) -> Vec<Pasted> {
    let (mut seen, mut known, mut out) = (BTreeSet::new(), BTreeMap::new(), Vec::new());
    for (range, id) in tokens(text) {
        if let Some(raw) = raw_of(&text[range], id, pastes, &mut known)
            && seen.insert(id)
        {
            out.push(describe(id, raw));
        }
    }
    out
}

/// Only those a text has, to keep with a draft. The map being edited stays whole, so that Undo brings a paste back.
pub fn prune(text: &str, pastes: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    present(text, pastes).into_iter().map(|paste| (paste.id, paste.raw)).collect()
}

/// A message, expanded and trimmed, and where its pastes are in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Expansion {
    pub text: String,
    pub ranges: Vec<Paste>,
}

fn units(text: &str) -> u64 {
    text.chars().map(|c| c.len_utf16() as u64).sum()
}

/// As JavaScript's `trim`, as the web's composer does it: a byte-order mark goes, and U+0085 stays.
fn is_trimmed(c: char) -> bool {
    matches!(c, '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

fn trim(text: &str) -> &str {
    text.trim_matches(is_trimmed)
}

/// What's sent for a message. Each exact token gives way to its paste once, whose words aren't looked through again, and
/// then the whole message is trimmed. A paste only partly left by that has its range cut to fit.
pub fn expand(text: &str, pastes: &BTreeMap<String, String>) -> Expansion {
    let mut known = BTreeMap::new();
    let mut full = String::with_capacity(text.len());
    // The bytes each paste has in `full`, and its number.
    let mut found: Vec<(core::ops::Range<usize>, &str)> = Vec::new();
    let mut at = 0;
    for (range, id) in tokens(text) {
        let Some(raw) = raw_of(&text[range.clone()], id, pastes, &mut known) else { continue };
        full.push_str(&text[at..range.start]);
        let start = full.len();
        full.push_str(raw);
        found.push((start..full.len(), id));
        at = range.end + absorbed_break(raw, text, range.end);
    }
    full.push_str(&text[at..]);
    let sent = trim(&full);
    let lead = full.len() - full.trim_start_matches(is_trimmed).len();
    let tail = lead + sent.len();
    let ranges = found
        .into_iter()
        .filter_map(|(range, id)| {
            let (start, end) = (range.start.max(lead), range.end.min(tail));
            (end > start).then(|| {
                let before = units(&full[lead..start]);
                let piece = &full[start..end];
                Paste { start: before, end: before + units(piece), line_breaks: inspect(piece).line_breaks as u64, name: format!("Pasted text #{id}") }
            })
        })
        .collect();
    Expansion { text: sent.to_string(), ranges }
}

/// What a paste puts in the box, and where the caret goes, in bytes after the start of what's selected: its token and a line
/// break, so that what's typed next has its own line. Where a break already follows what's selected, the caret goes past it.
pub fn insertion(token: &str, text: &str, selection_end: usize) -> (String, usize) {
    match line_break_at(text, selection_end) {
        0 => (format!("{token}\n"), token.len() + 1),
        next => (token.to_string(), token.len() + next),
    }
}

/// How long the line break here is, in bytes.
pub fn line_break_at(text: &str, at: usize) -> usize {
    match text.as_bytes().get(at) {
        Some(b'\r') if text.as_bytes().get(at + 1) == Some(&b'\n') => 2,
        Some(b'\r' | b'\n') => 1,
        _ => 0,
    }
}

/// The line break after a token whose paste ends with one: that paste ends its line, so it isn't sent again as a blank one.
/// "Edit in message" takes it with the token too.
pub fn absorbed_break(raw: &str, text: &str, token_end: usize) -> usize {
    if raw.ends_with(['\r', '\n']) { line_break_at(text, token_end) } else { 0 }
}

/// The line break that Remove takes with a token: its line's, if the token starts a line, so no blank line stays.
pub fn removed_break(text: &str, token_start: usize, token_end: usize) -> usize {
    let starts_line = token_start == 0 || matches!(text.as_bytes().get(token_start - 1), Some(b'\r' | b'\n'));
    if starts_line { line_break_at(text, token_end) } else { 0 }
}

/// Message text and Markdown have LF, for what goes in the box.
pub fn normalize_line_breaks(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Its first line with something on it, cut short.
fn preview(raw: &str) -> String {
    let line = raw.split(['\r', '\n']).map(trim).find(|line| !line.is_empty()).unwrap_or("");
    let mut chars = line.chars();
    let mut shown: String = chars.by_ref().take(PREVIEW).collect();
    if chars.next().is_some() {
        shown.push('…');
    }
    shown
}

/// A size as it's said: whole bytes, or tenths of a KB or MB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Bytes(u64),
    Kb(u64),
    Mb(u64),
}
impl Size {
    pub fn of(bytes: u64) -> Self {
        // In tenths, a half going up.
        let tenths = |unit: u64| (bytes * 10 + unit / 2) / unit;
        match bytes {
            0..1024 => Self::Bytes(bytes),
            1024..0x10_0000 => Self::Kb(tenths(1024)),
            _ => Self::Mb(tenths(0x10_0000)),
        }
    }
}
