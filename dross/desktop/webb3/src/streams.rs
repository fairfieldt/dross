//! Text as a task writes it, as the web client's `streams.ts` keeps it. A stream's `off` is where its text starts, in the
//! UTF-16 units the server counts in: repeats change nothing, overlaps add only what's new, text after a gap is dropped,
//! and a stream whose start is missing isn't shown. A stream is shown until the item that replaces it arrives. Nothing here
//! uses the UI.
use alloc::{collections::BTreeSet, string::{String, ToString}, vec::Vec};
use crate::api::{Delta, Item, ItemBody, Part};

fn units(text: &str) -> i64 {
    text.chars().map(|c| c.len_utf16() as i64).sum()
}

/// Where this many UTF-16 units of the text end. In the middle of a pair, it's before the pair.
fn byte_at(text: &str, count: i64) -> usize {
    let mut seen = 0;
    for (at, c) in text.char_indices() {
        seen += c.len_utf16() as i64;
        if seen > count {
            return at;
        }
    }
    text.len()
}

/// What's been heard of one stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stream {
    pub id: String,
    /// `text`, `reasoning` or `output`.
    pub kind: String,
    pub text: String,
    /// Where its text starts. A stream without offsets, as output is, only grows.
    pub off: Option<i64>,
    /// How long its text is, in UTF-16 units. Counting each time would make a long reply's every word cost more.
    length: i64,
}
impl Stream {
    fn new(delta: &Delta) -> Self {
        Self { id: delta.stream.clone(), kind: delta.kind.clone(), text: delta.text.clone(), off: delta.off, length: units(&delta.text) }
    }
    /// Shown only from its first word, never from somewhere in the middle.
    pub fn shown(&self) -> bool {
        self.off.unwrap_or(0) == 0
    }
    /// Adds what's new in `text`, which starts at `off`. Whether anything changed.
    fn add(&mut self, text: &str, off: Option<i64>) -> bool {
        let Some(off) = off else {
            self.text.push_str(text);
            self.length += units(text);
            return !text.is_empty();
        };
        let start = self.off.unwrap_or(0);
        let end = start + self.length;
        let d_end = off + units(text);
        if off >= start && off <= end {
            if d_end <= end {
                return false;
            }
            if off == end {
                self.text.push_str(text);
                self.length = d_end - start;
            } else {
                self.text.truncate(byte_at(&self.text, off - start));
                self.text.push_str(text);
                self.length = units(&self.text);
            }
            return true;
        }
        if off < start && d_end >= start {
            let rest = byte_at(&self.text, d_end - start);
            let mut joined = text.to_string();
            joined.push_str(&self.text[rest..]);
            self.length = units(&joined);
            self.text = joined;
            self.off = Some(off);
            return true;
        }
        false
    }
}

fn message_text(item: &Item) -> String {
    match &item.body {
        ItemBody::Agent { parts } => {
            parts.iter().filter_map(|p| if let Part::Text(t) = p { Some(t.as_str()) } else { None }).collect()
        }
        ItemBody::Reasoning { text } => text.clone(),
        _ => String::new(),
    }
}

/// Whether a persisted item takes this stream's place. Only then does a stream go.
pub fn replaces(item: &Item, stream: &Stream, harness: Option<&str>) -> bool {
    if stream.kind == "output" {
        return matches!(&item.body, ItemBody::Tool(call) if item.id == stream.id || call.call_id == stream.id);
    }
    let right_kind = if stream.kind == "text" { matches!(item.body, ItemBody::Agent { .. }) } else { matches!(item.body, ItemBody::Reasoning { .. }) };
    if !right_kind || item.unfinished() {
        return false;
    }
    if let Some(id) = &item.stream_id {
        return *id == stream.id;
    }
    if item.id == stream.id {
        return true;
    }
    // For older Claude items and pi, which have no stream's id.
    if !matches!(harness, Some("claude" | "pi")) {
        return false;
    }
    let text = stream.text.trim();
    !text.is_empty() && message_text(item).trim() == text
}

impl Item {
    /// It may still change, so it doesn't take a stream's place.
    pub fn unfinished(&self) -> bool {
        matches!(self.status.as_str(), "running" | "pending")
    }
    /// The stream this may have replaced, by id.
    pub fn replaces_stream(&self) -> Option<&str> {
        if self.unfinished() {
            return None;
        }
        Some(self.stream_id.as_deref().unwrap_or(&self.id))
    }
}

/// The streams open now, in the order they began, and those that are finished with.
#[derive(Clone, Debug, Default)]
pub struct Streams {
    open: Vec<Stream>,
    /// Their late or replayed deltas are dropped.
    ended: BTreeSet<String>,
}
impl Streams {
    pub fn open(&self) -> &[Stream] {
        &self.open
    }
    pub fn get(&self, id: &str) -> Option<&Stream> {
        self.open.iter().find(|s| s.id == id)
    }
    pub fn is_ended(&self, id: &str) -> bool {
        self.ended.contains(id)
    }
    /// Adds a delta. Whether its stream changed.
    pub fn receive(&mut self, delta: &Delta) -> bool {
        if self.ended.contains(&delta.stream) {
            return false;
        }
        match self.open.iter_mut().find(|s| s.id == delta.stream) {
            Some(stream) => stream.add(&delta.text, delta.off),
            None => {
                self.open.push(Stream::new(delta));
                true
            }
        }
    }
    /// Marks these ended, and remembers them. The ones that changed anything on screen.
    pub fn end<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let mut gone = Vec::new();
        for id in ids {
            self.ended.insert(id.to_string());
            if let Some(at) = self.open.iter().position(|s| s.id == id) {
                self.open.remove(at);
                gone.push(id.to_string());
            }
        }
        gone
    }
    /// The server's open streams, sent when the event stream connects. Text and reasoning it doesn't list have ended.
    /// What goes, and what changed.
    pub fn snapshot(&mut self, listed: &[Delta]) -> (Vec<String>, Vec<String>) {
        let unlisted: Vec<String> = self
            .open
            .iter()
            .filter(|s| s.kind != "output" && !listed.iter().any(|d| d.stream == s.id))
            .map(|s| s.id.clone())
            .collect();
        let gone = self.end(unlisted.iter().map(String::as_str));
        let changed = listed.iter().filter(|delta| self.receive(delta)).map(|delta| delta.stream.clone()).collect();
        (gone, changed)
    }
    /// The streams an arriving item takes the place of, which go. One it finished stays gone: a late word can't bring it
    /// back. Output retires with its call however that's going, as more output begins again after it.
    pub fn retire(&mut self, item: &Item, harness: Option<&str>) -> Vec<String> {
        let mut gone = Vec::new();
        self.open.retain(|s| {
            let replaced = replaces(item, s, harness);
            if replaced {
                gone.push(s.id.clone());
            }
            !replaced
        });
        if !item.unfinished() {
            let finished = gone.iter().cloned();
            self.ended.extend(finished);
        }
        gone
    }
    /// Forgets everything, for a task opened anew.
    pub fn clear(&mut self) {
        self.open.clear();
        self.ended.clear();
    }
}
