//! Editorial and research notes: what a research backend is asked for a document, and what it may answer.
//!
//! A backend reads the document as it was when asked and writes notes about it: grammar, clarity, facts with their
//! sources, and facts still to find where the draft has a placeholder. It never changes the document. A note may carry
//! the exact text it is about, an [`Anchor`], and what the user could put there instead. Only the user's explicit
//! Apply does that, and only while the anchor is exactly where and what it was: the same text, exactly once, with the
//! same words around it. Every other byte stays as the user wrote it.
//!
//! Nothing here depends on a platform or a transport. The program's driver starts an [`Ask`] with its
//! [`crate::shell::Files`] and polls for the [`Reply`]; `Config` is what the driver was configured with, less anything
//! secret.
use alloc::{format, string::String, vec::Vec};
use core::ops::Range;

/// What a note is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Grammar,
    Clarity,
    /// Something the draft says that came from, or should come from, a source.
    Fact,
    /// Somewhere the draft has a placeholder for something still to find or write.
    Placeholder,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Grammar => "grammar",
            Self::Clarity => "clarity",
            Self::Fact => "fact",
            Self::Placeholder => "placeholder",
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "grammar" => Some(Self::Grammar),
            "clarity" => Some(Self::Clarity),
            "fact" => Some(Self::Fact),
            "placeholder" => Some(Self::Placeholder),
            _ => None,
        }
    }
}

/// Where a fact came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub title: String,
    pub url: String,
}

/// The exact text a note is about, and the words right around it, as the document had them when the notes were made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchor {
    /// Literal text of the document, Markdown markup included.
    pub quote: String,
    /// The bytes immediately before `quote`, to tell one mention from another. May be empty.
    pub before: String,
    /// The bytes immediately after `quote`, to tell one mention from another. May be empty.
    pub after: String,
}

/// Why an anchor couldn't be found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// The text isn't there any more, or its surroundings changed.
    Gone,
    /// The text is there more than once, so which one the note meant is unclear.
    Ambiguous,
}

impl Anchor {
    /// Where this anchor is in `text`: exactly one place, with the same words around it.
    pub fn find(&self, text: &str) -> Result<Range<usize>, Missing> {
        if self.quote.is_empty() {
            return Err(Missing::Gone);
        }
        let mut found = None;
        let mut from = 0;
        while let Some(offset) = text[from..].find(&self.quote) {
            let start = from + offset;
            let end = start + self.quote.len();
            if text[..start].ends_with(&self.before) && text[end..].starts_with(&self.after) {
                if found.is_some() {
                    return Err(Missing::Ambiguous);
                }
                found = Some(start..end);
            }
            // Overlapping mentions count too, so move on by a character, not the whole quote.
            from = start + text[start..].chars().next().map_or(1, char::len_utf8);
        }
        found.ok_or(Missing::Gone)
    }
}

/// One note from the research backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    /// Identifies the note while it's shown, so that applying one doesn't disturb the others.
    pub id: String,
    pub kind: Kind,
    pub title: String,
    /// What the note has to say, in the user's language.
    pub detail: String,
    /// Whether the backend isn't sure. The reason, if it gave one, is in `detail`.
    pub uncertain: bool,
    /// The document text the note is about, if it is about any.
    pub anchor: Option<Anchor>,
    /// What to put in the anchor's place, if the user applies the note. `Some("")` deletes it. No suggestion means
    /// there's nothing to apply, only something to read.
    pub suggestion: Option<String>,
    pub sources: Vec<Source>,
}
impl Note {
    /// Whether applying this note would change the document.
    pub fn applicable(&self) -> bool {
        self.anchor.is_some() && self.suggestion.is_some()
    }
}

/// A document sent to be read, as it was at that moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub document: String,
    /// [`digest`] of `document`. A reply must echo it.
    pub digest: u64,
    pub path: Option<String>,
    /// What the draft is for, in the user's words, so that facts are researched for this piece.
    pub brief: String,
    pub target: Option<Config>,
}

/// What the backend found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    /// The [`Ask::digest`] this reply was made from. Scrawl refuses a reply for another document.
    pub digest: u64,
    pub notes: Vec<Note>,
    /// The task doing the research, for the user to find again.
    pub task: Option<String>,
    /// Where that task is, as a URL.
    pub link: Option<String>,
}

/// What the driver knows about the research backend: enough for the panel to say what it is, and nothing secret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub endpoint: String,
    /// Human-readable project and machine, never internal IDs.
    pub label: String,
    pub machine: String,
    /// The folder on that machine.
    pub project: String,
    /// What to research for, unless the document says otherwise in its brief.
    pub brief: String,
    pub harness: String,
    pub model: String,
    pub effort: String,
}

/// Result of finding a research destination for the current document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Context {
    SignIn,
    Targets { choices: Vec<Config>, automatic: bool },
    Failed(String),
}

/// FNV-1a, 64 bits: a document's fingerprint, for telling one snapshot from another. Not a security hash.
pub fn digest(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Notes kept beside a document, so that they're there when it's opened again.
///
/// It holds no credentials and no copy of the document: only the notes, the brief, and the digest they were made from,
/// to tell the user when they no longer go with the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub digest: u64,
    pub brief: String,
    pub task: Option<String>,
    pub link: Option<String>,
    pub notes: Vec<Note>,
}

const HEADER: &str = "scrawl-research-notes\t1";

/// The notes as the sidecar file holds them. Every value is escaped, so any text a backend sends survives.
pub fn saved_to_text(saved: &Saved) -> String {
    let mut out = String::from(HEADER);
    out.push('\n');
    write_field(&mut out, "digest", &format!("{}", saved.digest));
    write_field(&mut out, "brief", &saved.brief);
    if let Some(task) = &saved.task {
        write_field(&mut out, "task", task);
    }
    if let Some(link) = &saved.link {
        write_field(&mut out, "link", link);
    }
    for note in &saved.notes {
        out.push_str("note\n");
        write_field(&mut out, "id", &note.id);
        write_field(&mut out, "kind", note.kind.name());
        write_field(&mut out, "title", &note.title);
        write_field(&mut out, "detail", &note.detail);
        write_field(
            &mut out,
            "uncertain",
            if note.uncertain { "1" } else { "0" },
        );
        if let Some(anchor) = &note.anchor {
            write_field(&mut out, "quote", &anchor.quote);
            write_field(&mut out, "before", &anchor.before);
            write_field(&mut out, "after", &anchor.after);
        }
        if let Some(suggestion) = &note.suggestion {
            write_field(&mut out, "suggestion", suggestion);
        }
        for source in &note.sources {
            out.push_str("source\n");
            write_field(&mut out, "title", &source.title);
            write_field(&mut out, "url", &source.url);
        }
    }
    out
}

/// Reads what [`saved_to_text`] wrote. `None` if it isn't that at all.
pub fn saved_from_text(text: &str) -> Option<Saved> {
    let mut lines = text.lines();
    if lines.next()? != HEADER {
        return None;
    }
    let mut digest = None;
    let mut brief = String::new();
    let mut task = None;
    let mut link = None;
    let mut notes = Vec::new();
    let mut note: Option<Note> = None;
    let mut source: Option<Source> = None;
    for line in lines {
        if line == "note" {
            finish_source(&mut note, &mut source);
            if let Some(finished) = note.take() {
                notes.push(finished);
            }
            note = Some(Note {
                id: String::new(),
                kind: Kind::Clarity,
                title: String::new(),
                detail: String::new(),
                uncertain: false,
                anchor: None,
                suggestion: None,
                sources: Vec::new(),
            });
            continue;
        }
        if line == "source" {
            finish_source(&mut note, &mut source);
            source = Some(Source {
                title: String::new(),
                url: String::new(),
            });
            continue;
        }
        let Some((key, value)) = line.split_once('\t') else {
            continue;
        };
        let value = unescape(value);
        match (key, &mut note, &mut source) {
            ("title", _, Some(source)) => source.title = value,
            ("url", _, Some(source)) => source.url = value,
            ("digest", None, _) => digest = value.parse().ok(),
            ("brief", None, _) => brief = value,
            ("task", None, _) => task = Some(value),
            ("link", None, _) => link = Some(value),
            ("id", Some(note), _) => note.id = value,
            ("kind", Some(note), _) => note.kind = Kind::from_name(&value)?,
            ("title", Some(note), None) => note.title = value,
            ("detail", Some(note), None) => note.detail = value,
            ("uncertain", Some(note), None) => note.uncertain = value == "1",
            ("quote", Some(note), None) => {
                note.anchor = Some(Anchor {
                    quote: value,
                    before: String::new(),
                    after: String::new(),
                })
            }
            ("before", Some(note), None) => {
                if let Some(anchor) = &mut note.anchor {
                    anchor.before = value;
                }
            }
            ("after", Some(note), None) => {
                if let Some(anchor) = &mut note.anchor {
                    anchor.after = value;
                }
            }
            ("suggestion", Some(note), None) => note.suggestion = Some(value),
            _ => {}
        }
    }
    finish_source(&mut note, &mut source);
    if let Some(finished) = note {
        notes.push(finished);
    }
    // A note without an id can't be applied without confusing it with another.
    notes.retain(|note| !note.id.is_empty());
    Some(Saved {
        digest: digest.unwrap_or_default(),
        brief,
        task,
        link,
        notes,
    })
}

fn finish_source(note: &mut Option<Note>, source: &mut Option<Source>) {
    if let Some(source) = source.take()
        && let Some(note) = note
    {
        note.sources.push(source);
    }
}

fn write_field(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push('\t');
    out.push_str(&escape(value));
    out.push('\n');
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// A short name for a kind, for the notes list.
pub fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Grammar => "Grammar",
        Kind::Clarity => "Clarity",
        Kind::Fact => "Fact",
        Kind::Placeholder => "Placeholder",
    }
}

/// A one-line summary of a suggestion, for a note's row.
pub fn suggestion_summary(note: &Note) -> Option<String> {
    let suggestion = note.suggestion.as_ref()?;
    if suggestion.is_empty() {
        return Some(String::from("Remove the quoted text"));
    }
    Some(format!("Use “{}”", shorten(suggestion, 80)))
}

fn shorten(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return String::from(text.replace('\n', " "));
    }
    let mut out: String = text.chars().take(most).collect();
    out.push('…');
    out.replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn note() -> Note {
        Note {
            id: String::from("n1"),
            kind: Kind::Fact,
            title: String::from("A fact"),
            detail: String::from("It says a thing.\nAnd more."),
            uncertain: true,
            anchor: Some(Anchor {
                quote: String::from("the trashcan repo"),
                before: String::from("about "),
                after: String::from(" and"),
            }),
            suggestion: Some(String::from("the trashcan repository")),
            sources: vec![Source {
                title: String::from("A source"),
                url: String::from("https://example.com/a?b=c"),
            }],
        }
    }

    #[test]
    fn an_anchor_is_only_found_where_it_is_exactly_once() {
        let anchor = note().anchor.unwrap();
        let text = "A post about the trashcan repo and its leaves.";
        assert_eq!(anchor.find(text), Ok(13..30));
        assert_eq!(anchor.find("Nothing here."), Err(Missing::Gone));
        // Twice with the same words around it: which one is meant isn't known.
        assert_eq!(
            anchor.find("about the trashcan repo and about the trashcan repo and"),
            Err(Missing::Ambiguous)
        );
    }

    #[test]
    fn context_tells_two_mentions_apart() {
        let mut anchor = note().anchor.unwrap();
        anchor.before = String::from("post about ");
        anchor.after = String::from(" and");
        let text = "A note about the trashcan repo and a post about the trashcan repo and more.";
        assert_eq!(anchor.find(text), Ok(48..65));
        // The quote alone would be ambiguous.
        let bare = Anchor {
            before: String::new(),
            after: String::new(),
            ..anchor
        };
        assert_eq!(bare.find(text), Err(Missing::Ambiguous));
    }

    #[test]
    fn overlapping_mentions_are_counted() {
        let anchor = Anchor {
            quote: String::from("aa"),
            before: String::new(),
            after: String::new(),
        };
        assert_eq!(anchor.find("aaa"), Err(Missing::Ambiguous));
    }

    #[test]
    fn digests_tell_documents_apart() {
        assert_eq!(digest("hello"), digest("hello"));
        assert_ne!(digest("hello"), digest("hello\n"));
        assert_ne!(digest(""), digest(" "));
    }

    #[test]
    fn saved_notes_keep_everything_the_notes_had_without_the_document() {
        let saved = Saved {
            digest: digest("A post about the trashcan repo and its leaves."),
            brief: String::from("A post\nabout the trashcan repo"),
            task: Some(String::from("task-1")),
            link: Some(String::from("https://example.com/t/1")),
            notes: vec![note()],
        };
        let text = saved_to_text(&saved);
        assert!(
            !text.contains("A post about the trashcan repo and its leaves."),
            "no document copy"
        );
        assert_eq!(saved_from_text(&text), Some(saved));
    }

    #[test]
    fn an_unknown_file_isnt_notes() {
        assert_eq!(saved_from_text(""), None);
        assert_eq!(saved_from_text("something else\n"), None);
    }

    #[test]
    fn suggestions_and_deletions_are_told_apart() {
        let mut a = note();
        assert_eq!(
            suggestion_summary(&a).as_deref(),
            Some("Use “the trashcan repository”")
        );
        a.suggestion = Some(String::new());
        assert_eq!(
            suggestion_summary(&a).as_deref(),
            Some("Remove the quoted text")
        );
        a.suggestion = None;
        assert_eq!(suggestion_summary(&a), None);
        assert!(!a.applicable());
    }
}
