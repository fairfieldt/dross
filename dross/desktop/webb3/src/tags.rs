//! What harnesses and webb3 wrap around text in a message, as the web client's `tags.ts` reads it
//! (webb3's docs/envelopes.md). A tag of webb3's is webb3's because of where the message came from,
//! never because of what its text says: in anyone else's message it's just text, word for word.
use alloc::{string::{String, ToString}, vec::Vec};

/// Tags Claude Code and Codex add, which carry no mark of where they came from.
const HARNESS_NAMES: &[&str] = &[
    "system-reminder",
    "task-notification",
    "cross-session-message",
    "agent-message",
    "side-sessions-event",
    "command-name",
    "command-message",
    "command-args",
    "local-command-stdout",
    "local-command-stderr",
    "local-command-caveat",
    "bash-input",
    "bash-stdout",
    "bash-stderr",
    "pasted_content",
    "user-prompt-submit-hook",
    "ide_opened_file",
    "ide_selection",
    "heartbeat",
    "in-app-browser-context",
    "send_user_message_question_reply",
];
/// Only the harness itself sends these: anyone else's copy is a quote.
const HARNESS_NOTIFICATIONS: &[&str] = &["task-notification", "side-sessions-event"];

/// Tags meant only for the model.
pub const NEVER_SHOWN: &[&str] = &["local-command-caveat", "command-message", "webb3-note", "command-args"];
pub const PEER_TAGS: &[&str] = &[
    "cross-session-message",
    "agent-message",
    "webb3-message",
    "webb3-task",
    "webb3-task-notification",
    "webb3-post",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub body: String,
}
impl Tag {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    Text(String),
    Tag(Tag),
}

/// Who wrote a message's text, as far as reading its tags goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Source {
    /// webb3 wrote it: the item, or this part of it, has a sender.
    pub webb3: bool,
    /// It's the prompt of a task started in its own worktree, whose end the daemon wrote.
    pub worktree: bool,
    /// The harness itself sent it: the item's origin is `system`.
    pub harness: bool,
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn known(name: &str, source: Source) -> bool {
    if HARNESS_NAMES.contains(&name) {
        return source.harness || !HARNESS_NOTIFICATIONS.contains(&name);
    }
    source.webb3 && name.strip_prefix("webb3-").is_some_and(|rest| {
        rest.starts_with(|c: char| c.is_ascii_lowercase()) && rest.chars().all(|c| c.is_ascii_lowercase() || c == '-')
    })
}

fn unescape(value: &str) -> String {
    value.replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// `name="value"` pairs up to the `>`, and where the opening tag ends. `None` if it's anything else.
fn attributes(text: &str) -> Option<(Vec<(String, String)>, usize)> {
    let mut attrs = Vec::new();
    let mut at = 0;
    loop {
        let rest = &text[at..];
        let space = rest.len() - rest.trim_start().len();
        let after = &rest[space..];
        if let Some(stripped) = after.strip_prefix('>') {
            return Some((attrs, text.len() - stripped.len()));
        }
        if space == 0 {
            return None;
        }
        let name_end = after.find(|c: char| !is_name_char(c))?;
        if name_end == 0 || !after[name_end..].starts_with("=\"") {
            return None;
        }
        let value = &after[name_end + 2..];
        let close = value.find('"')?;
        attrs.push((after[..name_end].to_string(), unescape(&value[..close])));
        at += space + name_end + 2 + close + 1;
    }
}

/// The tag starting at this `<`, and the text after it. An unclosed tag is text: it may be the user's.
fn tag_at(text: &str, source: Source) -> Option<(Tag, &str)> {
    let open = text.strip_prefix('<')?;
    let end = open.find(|c: char| !is_name_char(c))?;
    let name = &open[..end];
    if !known(name, source) {
        return None;
    }
    let (attrs, after_open) = attributes(&open[end..])?;
    let body_and_rest = &open[end + after_open..];
    let closing = format!("</{name}");
    let mut from = 0;
    loop {
        let close = body_and_rest[from..].find(&closing)? + from;
        let after = &body_and_rest[close + closing.len()..];
        // The Claude app repeats the attributes on the closing tag of pasted content.
        let finished = after.strip_prefix('>').or_else(|| {
            if after.starts_with(char::is_whitespace) {
                after.find('>').map(|at| &after[at + 1..])
            } else {
                None
            }
        });
        if let Some(rest) = finished {
            return Some((Tag { name: name.to_string(), attrs, body: body_and_rest[..close].to_string() }, rest));
        }
        from = close + closing.len();
    }
}

/// The daemon's `<webb3-worktree>` that ends this text, if it does.
fn worktree_tail(text: &str) -> Option<(usize, Tag)> {
    let at = text.rfind("<webb3-worktree")?;
    let tail = Source { webb3: true, ..Source::default() };
    let (tag, rest) = tag_at(&text[at..], tail)?;
    (tag.name == "webb3-worktree" && rest.trim().is_empty()).then_some((at, tag))
}

/// Splits text into plain runs and the tags this source can write, in order.
pub fn segments(text: &str, source: Source) -> Vec<Segment> {
    if !source.webb3 && source.worktree && let Some((at, tag)) = worktree_tail(text) {
        let mut out = segments(&text[..at], Source { worktree: false, ..source });
        out.push(Segment::Tag(tag));
        return out;
    }
    let mut out = Vec::new();
    let (mut plain_from, mut at) = (0, 0);
    while let Some(found) = text[at..].find('<') {
        let start = at + found;
        match tag_at(&text[start..], source) {
            Some((tag, rest)) => {
                if start > plain_from {
                    out.push(Segment::Text(text[plain_from..start].to_string()));
                }
                out.push(Segment::Tag(tag));
                plain_from = text.len() - rest.len();
                at = plain_from;
            }
            None => at = start + 1,
        }
    }
    if plain_from < text.len() {
        out.push(Segment::Text(text[plain_from..].to_string()));
    }
    out
}

/// A tool's result: Claude Code wraps a whole result in `<tool_use_error>` or `<persisted-output>`
/// and may append reminders. Tags elsewhere are file contents and stay as they are.
pub fn tool_text(text: &str) -> (String, Vec<String>) {
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    let mut reminders = Vec::new();
    let mut t = text.trim_end();
    while let Some(inner) = t.strip_suffix(CLOSE) {
        let Some(at) = inner.rfind(OPEN) else { break };
        reminders.insert(0, inner[at + OPEN.len()..].trim().to_string());
        t = inner[..at].trim_end();
    }
    for wrap in ["tool_use_error", "persisted-output"] {
        let (open, close) = (format!("<{wrap}>"), format!("</{wrap}>"));
        if let Some(inner) = t.trim_start().strip_prefix(&open).and_then(|t| t.strip_suffix(&close)) {
            return (inner.trim().to_string(), reminders);
        }
    }
    (t.to_string(), reminders)
}

/// Codex appends a `<heartbeat>` to replies in automation runs.
pub fn trailing_heartbeat(text: &str) -> (&str, Option<&str>) {
    const OPEN: &str = "<heartbeat>";
    const CLOSE: &str = "</heartbeat>";
    let trimmed = text.trim_end();
    if let Some(inner) = trimmed.strip_suffix(CLOSE)
        && let Some(at) = inner.find(OPEN)
    {
        return (text[..at].trim_end(), Some(&inner[at + OPEN.len()..]));
    }
    (text, None)
}

/// The text of the first `<name>` element inside `body`.
pub fn field<'a>(body: &'a str, name: &str) -> Option<&'a str> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    let start = body.find(&open)? + open.len();
    let end = body[start..].find(&close)? + start;
    Some(body[start..end].trim())
}

/// `body` without any `<name>…</name>` elements.
pub fn without_fields(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let end = after.find(|c: char| !is_name_char(c)).unwrap_or(after.len());
        let close = format!("</{}>", &after[..end]);
        let inner = after[end..].strip_prefix('>').filter(|_| end > 0);
        match inner.and_then(|inner| inner.find(&close).map(|c| &inner[c + close.len()..])) {
            Some(remaining) => rest = remaining,
            None => {
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// A text's first line that has anything on it.
pub fn first_line(text: &str) -> &str {
    text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim()
}

/// A text's first sentence, for a preview, and whether there's more. A line break ends it too,
/// Markdown marks at its start go, and one too long is cut near `MAX` bytes.
pub fn first_sentence(text: &str) -> (String, bool) {
    const MAX: usize = 160;
    let lines: Vec<&str> = text.trim().lines().collect();
    let Some(at) = lines.iter().position(|l| !l.trim().is_empty() && !l.trim().starts_with("```")) else {
        return (String::new(), !text.trim().is_empty());
    };
    let mut line = lines[at].trim();
    line = line.trim_start_matches('#').trim_start();
    for mark in ["> ", "- ", "* ", "+ "] {
        line = line.strip_prefix(mark).unwrap_or(line);
    }
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits > 0 && let Some(rest) = line[digits..].strip_prefix(". ").or(line[digits..].strip_prefix(") ")) {
        line = rest;
    }
    let mut end = line.len();
    let mut ends = line.char_indices().filter(|(_, c)| matches!(c, '.' | '!' | '?' | '…'));
    if let Some((i, c)) = ends.find(|(i, c)| {
        let next = line[i + c.len_utf8()..].trim_start();
        let spaced = line[i + c.len_utf8()..].starts_with(char::is_whitespace);
        next.is_empty()
            || spaced && next.trim_start_matches(['"', '\'', '“', '‘', '(', '[', '*', '_']).starts_with(|n: char| n.is_uppercase() || n.is_ascii_digit())
    }) {
        end = i + c.len_utf8();
    }
    let mut first = line[..end].trim().to_string();
    let mut more = lines[at + 1..].iter().any(|l| !l.trim().is_empty()) || first.len() < line.len();
    if first.len() > MAX {
        let mut cut = MAX;
        while !first.is_char_boundary(cut) {
            cut -= 1;
        }
        let word = first[..cut].rfind(' ').filter(|w| *w > MAX / 2).unwrap_or(cut);
        first = format!("{}…", first[..word].trim_end());
        more = true;
    }
    (first, more)
}

/// A `/command` as its notice wraps it: its name and arguments as a line.
pub fn command_line(text: &str) -> Option<String> {
    let list = segments(text, Source { harness: true, ..Source::default() });
    let tag = |name: &str| {
        list.iter().find_map(|s| match s {
            Segment::Tag(tag) if tag.name == name => Some(tag.body.trim()),
            _ => None,
        })
    };
    let name = tag("command-name")?;
    let slash = if name.starts_with('/') { "" } else { "/" };
    Some(match tag("command-args").filter(|a| !a.is_empty()) {
        Some(args) => format!("{slash}{name} {args}"),
        None => format!("{slash}{name}"),
    })
}
