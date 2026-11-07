//! Working with the files around what's being edited: which of them `.gitignore` leaves out, fuzzy matching for the finder, and
//! looking for text in them. The program does the reading, in threads of its own.
use crate::vim::Pattern;
use alloc::{string::String, vec::Vec};
use core::cmp::Reverse;

/// One line of a `.gitignore`.
#[derive(Clone, Debug)]
struct Rule {
    pattern: String,
    negated: bool,
    directory_only: bool,
    /// It has a slash before its end, so it's relative to where the file is rather than any name below it.
    anchored: bool,
}

/// What's in a `.gitignore` of one directory.
#[derive(Clone, Debug, Default)]
pub struct Ignore {
    rules: Vec<Rule>,
}

impl Ignore {
    pub fn parse(text: &str) -> Self {
        let mut rules = Vec::new();
        for line in text.lines() {
            let line = line.trim_end_matches([' ', '\r']);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (negated, line) = match line.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, line.strip_prefix("\\!").unwrap_or(line)),
            };
            let (directory_only, line) = match line.strip_suffix('/') {
                Some(rest) => (true, rest),
                None => (false, line),
            };
            let anchored = line.contains('/');
            let pattern = String::from(line.strip_prefix('/').unwrap_or(line));
            rules.push(Rule { pattern, negated, directory_only, anchored });
        }
        Self { rules }
    }

    /// What this file says about a path relative to its own directory: `Some(true)` if ignored, `None` if it doesn't say.
    fn says(&self, path: &str, is_directory: bool) -> Option<bool> {
        let name = path.rsplit('/').next().unwrap_or(path);
        let mut result = None;
        for rule in &self.rules {
            if rule.directory_only && !is_directory {
                continue;
            }
            let matched = if rule.anchored { glob(&rule.pattern, path) } else { glob(&rule.pattern, name) };
            if matched {
                result = Some(!rule.negated);
            }
        }
        result
    }
}

/// The `.gitignore`s that apply as a walk goes down, from the top.
#[derive(Clone, Debug, Default)]
pub struct IgnoreStack {
    /// The directory each is in, relative to the top, and what it says.
    files: Vec<(String, Ignore)>,
}

impl IgnoreStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, directory: &str, ignore: Ignore) {
        if !ignore.rules.is_empty() {
            self.files.push((String::from(directory), ignore));
        }
    }

    /// Forgets what this directory and those below it said, as a walk comes back up.
    pub fn leave(&mut self, directory: &str) {
        self.files.retain(|(place, _)| place != directory && !in_directory(place, directory));
    }

    /// Whether a path is left out. The deepest file that says anything decides. `.git` always is.
    pub fn ignored(&self, path: &str, is_directory: bool) -> bool {
        if path == ".git" || path.ends_with("/.git") {
            return true;
        }
        for (place, ignore) in self.files.iter().rev() {
            if !place.is_empty() && !in_directory(path, place) {
                continue;
            }
            let relative = if place.is_empty() { path } else { &path[place.len() + 1..] };
            if let Some(ignored) = ignore.says(relative, is_directory) {
                return ignored;
            }
        }
        false
    }
}

fn in_directory(path: &str, directory: &str) -> bool {
    path.len() > directory.len() && path.starts_with(directory) && path.as_bytes()[directory.len()] == b'/'
}

/// Matches a `.gitignore` pattern: `*` stays in a path part, `**` crosses them, `?` is one character, and `[...]` a set.
pub fn glob(pattern: &str, text: &str) -> bool {
    glob_bytes(pattern.as_bytes(), text.as_bytes(), 0)
}

// Bounded, as a pattern is typed by someone and isn't likely to have many stars, and neither is a name long.
fn glob_bytes(pattern: &[u8], text: &[u8], depth: usize) -> bool {
    if depth > 64 {
        return false;
    }
    let (mut p, mut t) = (0, 0);
    while p < pattern.len() {
        match pattern[p] {
            b'*' => {
                let double = pattern.get(p + 1) == Some(&b'*');
                let rest_at = if double {
                    if pattern.get(p + 2) == Some(&b'/') { p + 3 } else { p + 2 }
                } else {
                    p + 1
                };
                let rest = &pattern[rest_at..];
                let mut at = t;
                loop {
                    if glob_bytes(rest, &text[at..], depth + 1) {
                        return true;
                    }
                    if at >= text.len() || (!double && text[at] == b'/') {
                        return false;
                    }
                    at += 1;
                }
            }
            b'?' => {
                if t >= text.len() || text[t] == b'/' {
                    return false;
                }
                t += 1;
                p += 1;
            }
            b'[' => {
                let Some(close) = pattern[p + 1..].iter().position(|c| *c == b']') else {
                    if text.get(t) != Some(&b'[') {
                        return false;
                    }
                    t += 1;
                    p += 1;
                    continue;
                };
                let Some(&c) = text.get(t) else { return false };
                let set = &pattern[p + 1..p + 1 + close];
                let (negate, set) = match set.first() {
                    Some(b'!' | b'^') => (true, &set[1..]),
                    _ => (false, set),
                };
                let mut found = false;
                let mut at = 0;
                while at < set.len() {
                    if at + 2 < set.len() && set[at + 1] == b'-' {
                        found |= set[at] <= c && c <= set[at + 2];
                        at += 3;
                    } else {
                        found |= set[at] == c;
                        at += 1;
                    }
                }
                if found == negate {
                    return false;
                }
                t += 1;
                p += close + 2;
            }
            b'\\' if p + 1 < pattern.len() => {
                if text.get(t) != Some(&pattern[p + 1]) {
                    return false;
                }
                t += 1;
                p += 2;
            }
            c => {
                if text.get(t) != Some(&c) {
                    return false;
                }
                t += 1;
                p += 1;
            }
        }
    }
    t == text.len()
}

/// How well `query` fits `path` as letters in order, more for a run and for the start of a word and most of all in the file's name.
/// `None` if it doesn't. Case doesn't matter unless the query has capitals. Scalars are compared, not graphemes: it's a filter, and a
/// name that's nearly right still shows.
pub fn fuzzy_score(query: &str, path: &str) -> Option<i64> {
    let exact_case = query.chars().any(char::is_uppercase);
    let name_start = path.rfind('/').map_or(0, |at| at + 1);
    let mut score = 0i64;
    let mut wanted = query.chars().peekable();
    let mut previous = '/';
    let mut run = 0i64;
    for (at, c) in path.char_indices() {
        let Some(&next) = wanted.peek() else { break };
        let same = if exact_case { c == next } else { c.to_lowercase().eq(next.to_lowercase()) };
        if same {
            wanted.next();
            run += 1;
            score += 1 + run * 2;
            if matches!(previous, '/' | '_' | '-' | '.' | ' ') {
                score += 6;
            }
            if at >= name_start {
                score += 4;
            }
        } else {
            run = 0;
        }
        previous = c;
    }
    if wanted.peek().is_some() {
        return None;
    }
    // Shorter paths first among equals.
    Some(score * 16 - path.len() as i64)
}

/// The paths that fit a query, best first, at most `limit`.
pub fn best_matches<'a>(query: &str, paths: &'a [String], limit: usize) -> Vec<&'a str> {
    let mut scored: Vec<(i64, &str)> = paths.iter().filter_map(|path| fuzzy_score(query, path).map(|score| (score, path.as_str()))).collect();
    scored.sort_by_key(|(score, path)| (Reverse(*score), *path));
    scored.truncate(limit);
    scored.into_iter().map(|(_, path)| path).collect()
}

/// A line that has what was looked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub path: String,
    /// From zero.
    pub line: usize,
    pub col: usize,
    pub text: String,
}

/// Longest line text kept for a hit.
const MOST_SHOWN: usize = 200;

/// Finds a pattern in a file's bytes, up to `limit` hits, skipping what isn't text. A literal `first_byte` makes that quick: most of
/// a tree has no such line, so `memchr` goes through it without splitting lines.
pub fn search_bytes(pattern: &Pattern, path: &str, bytes: &[u8], limit: usize) -> Vec<Hit> {
    let mut hits = Vec::new();
    // What has a NUL early on is taken as binary, as `git grep` and others do.
    if memchr::memchr(0, &bytes[..bytes.len().min(8000)]).is_some() {
        return hits;
    }
    let Ok(text) = core::str::from_utf8(bytes) else { return hits };
    let mut line_start = 0;
    let mut line_no = 0;
    let mut from = 0;
    while from <= text.len() && hits.len() < limit {
        let Some(found) = pattern.find(text, from) else { break };
        let breaks = memchr::memchr_iter(b'\n', &bytes[line_start..found.start]).count();
        if breaks > 0 {
            line_start = bytes[..found.start].iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
            line_no += breaks;
        }
        let line_end = memchr::memchr(b'\n', &bytes[found.start..]).map_or(text.len(), |at| found.start + at);
        let mut shown_end = line_end.min(line_start + MOST_SHOWN);
        while !text.is_char_boundary(shown_end) {
            shown_end -= 1;
        }
        hits.push(Hit { path: String::from(path), line: line_no, col: found.start - line_start, text: String::from(&text[line_start..shown_end]) });
        // One hit to a line.
        from = line_end + 1;
    }
    hits
}

/// Finds the places a compiler's output points at: `--> path:line:col` from Rust, and `path:line:col: message` from C compilers.
/// Terminal colors are taken out first.
pub fn places_in_output(output: &str) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut last_message = String::new();
    for line in output.lines() {
        let clean = strip_colors(line);
        let text = clean.trim_end_matches('\r');
        if let Some(rest) = text.trim_start().strip_prefix("--> ") {
            if let Some((path, line_no, col)) = place(rest) {
                hits.push(Hit { path: String::from(path), line: line_no, col, text: last_message.clone() });
            }
        } else if text.contains(": error") || text.contains(": warning") {
            if let Some((path, line_no, col)) = text.split(": ").next().and_then(place) {
                hits.push(Hit { path: String::from(path), line: line_no, col, text: String::from(text) });
            }
        } else if text.starts_with("error") || text.starts_with("warning") {
            last_message = String::from(text);
        }
    }
    hits
}

// `path:line:col`, both numbers from one, as places from zero.
fn place(text: &str) -> Option<(&str, usize, usize)> {
    let (rest, col) = text.trim().rsplit_once(':')?;
    let (path, line) = rest.rsplit_once(':')?;
    let (line, col) = (line.parse::<usize>().ok()?, col.parse::<usize>().ok()?);
    (!path.is_empty() && !path.contains(' ')).then(|| (path, line.saturating_sub(1), col.saturating_sub(1)))
}

fn strip_colors(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find('\x1b') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        if let Some(body) = rest.strip_prefix('[') {
            let end = body.find(|c: char| c.is_ascii_alphabetic()).map_or(body.len(), |end| end + 1);
            rest = &body[end..];
        }
    }
    out.push_str(rest);
    out
}

/// Reads this editor's configuration: `name = value` lines under any section, each value an option `:set` knows. Returns the `:set`
/// words, in order, and any line that isn't one.
pub fn parse_config(text: &str) -> (Vec<String>, Vec<usize>) {
    let mut words = Vec::new();
    let mut bad = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = match line.find('#') {
            Some(at) if !line[..at].contains('"') => &line[..at],
            _ => line,
        };
        let line = line.trim();
        if line.is_empty() || (line.starts_with('[') && line.ends_with(']')) {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            bad.push(number);
            continue;
        };
        let (name, value) = (name.trim(), value.trim());
        match value {
            "true" => words.push(String::from(name)),
            "false" => words.push(alloc::format!("no{name}")),
            value if value.parse::<usize>().is_ok() => words.push(alloc::format!("{name}={value}")),
            value if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') => {
                words.push(alloc::format!("{name}={}", &value[1..value.len() - 1]));
            }
            _ => bad.push(number),
        }
    }
    (words, bad)
}
