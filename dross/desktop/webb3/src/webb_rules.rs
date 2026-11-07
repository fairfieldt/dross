//! Webb's rules, as pure functions and a small state machine on what the server said: its unread count
//! (`windows/Webb.Core/WebbUnread.cs`), and how Notes and Scouts are filtered (`WebbListRules.cs`). PARITY.md sections 3.4
//! to 3.6 set them out. What its thread hides is in `display`. Nothing here uses the UI or the network.
use alloc::{
    collections::BTreeMap,
    string::{String, ToString},
};
use crate::api::{Note, Scout, WebbUnread};
use crate::endpoints::Api;
use crate::rules::{folded, task_number};

/// What a harness is called.
pub fn harness_name(harness: &str) -> &str {
    match harness {
        "claude" => "Claude",
        "codex" => "Codex",
        "pi" => "Pi",
        other => other,
    }
}

/// Whether a note's path has this in it. Nothing to look for matches all.
pub fn note_matches(note: &Note, filter: &str) -> bool {
    folded(&note.path).contains(&folded(filter.trim()))
}

/// Whether a Scout's name or title has this in it, or `number`, its task's number, is the one asked for.
pub fn scout_matches(scout: &Scout, number: Option<i64>, filter: &str) -> bool {
    let wanted = folded(filter.trim());
    wanted.is_empty()
        || folded(&scout.name).contains(&wanted)
        || scout.title.as_ref().is_some_and(|title| folded(title).contains(&wanted))
        || (number.is_some() && task_number(filter) == number)
}

/// How often a Scout runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Every {
    Minutes(i64),
    Hours(i64),
}
pub fn schedule(minutes: Option<i64>) -> Option<Every> {
    let minutes = minutes.filter(|minutes| *minutes > 0)?;
    Some(if minutes % 60 == 0 { Every::Hours(minutes / 60) } else { Every::Minutes(minutes) })
}

/// An unfinished edit of a note. It outlives the page that shows it, and what the server has moved on to doesn't replace
/// it: a save names the version it began from, and the server refuses it if that's old.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteDraft {
    pub version: i64,
    pub text: String,
    pub saving: bool,
}

/// What's kept of a draft on the disk: the version on the first line, and the text after.
pub fn note_draft_to_text(draft: &NoteDraft) -> String {
    format!("{}\n{}", draft.version, draft.text)
}
pub fn note_draft_from_text(text: &str) -> Option<NoteDraft> {
    let (version, text) = text.split_once('\n')?;
    Some(NoteDraft { version: version.parse().ok()?, text: text.to_string(), saving: false })
}

/// The unfinished edits, by path.
#[derive(Debug, Default)]
pub struct NoteDrafts {
    drafts: BTreeMap<String, NoteDraft>,
}
impl NoteDrafts {
    pub fn find(&self, path: &str) -> Option<&NoteDraft> {
        self.drafts.get(path)
    }
    /// Starts an edit, or finds the one already under way.
    pub fn begin(&mut self, note: &Note) -> &NoteDraft {
        self.drafts.entry(note.path.clone()).or_insert_with(|| NoteDraft { version: note.version, text: note.content.clone().unwrap_or_default(), saving: false })
    }
    /// Takes up one from an earlier run, unless there's one already.
    pub fn restore(&mut self, path: &str, draft: NoteDraft) {
        self.drafts.entry(path.to_string()).or_insert(draft);
    }
    pub fn set_text(&mut self, path: &str, text: &str) {
        if let Some(draft) = self.drafts.get_mut(path) {
            draft.text = text.to_string();
        }
    }
    /// What to send, if it isn't being sent already.
    pub fn start_save(&mut self, path: &str) -> Option<(String, i64)> {
        let draft = self.drafts.get_mut(path).filter(|draft| !draft.saving)?;
        draft.saving = true;
        Some((draft.text.clone(), draft.version))
    }
    /// The save of `submitted` worked. Returns whether the edit is over: it goes on if the text has changed since.
    pub fn saved(&mut self, path: &str, submitted: &str, saved: &Note) -> bool {
        let Some(draft) = self.drafts.get_mut(path) else { return false };
        draft.saving = false;
        draft.version = saved.version;
        if draft.text != submitted {
            return false;
        }
        self.drafts.remove(path);
        true
    }
    pub fn failed(&mut self, path: &str) {
        if let Some(draft) = self.drafts.get_mut(path) {
            draft.saving = false;
        }
    }
    pub fn cancel(&mut self, path: &str) {
        self.drafts.remove(path);
    }
    /// Its note has been deleted, so saving this makes it again.
    pub fn note_deleted(&mut self, path: &str) {
        if let Some(draft) = self.drafts.get_mut(path) {
            draft.version = 0;
        }
    }
}

/// How long after looking an unrelated `session` event may look again, with no Webb session to go by. On the backend's
/// clock, in nanoseconds.
const LOOK_AGAIN: u64 = 30_000_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Running {
    Load { revision: u64 },
    Read { marker: WebbUnread, revision: u64 },
}

/// The server's count of Webb's unread replies, and marking them read. Requests go one at a time. One overtaken by
/// something newer is discarded and asked again, and a read names only the exact marker the server gave. Each call returns
/// what to ask next, if anything; every request it returns must be followed by `answered` or `failed`.
#[derive(Debug, Default)]
pub struct UnreadCount {
    unread: Option<WebbUnread>,
    attempted: Option<(String, i64)>,
    looked: Option<u64>,
    reload: bool,
    running: Option<Running>,
    revision: u64,
    reader: Option<String>,
}

impl UnreadCount {
    /// What to show. A chat that's reading shows nothing unread, whatever the server has yet to hear.
    pub fn count(&self) -> i64 {
        match &self.unread {
            Some(unread) if self.reader.as_deref() != Some(unread.session.as_str()) => unread.count,
            _ => 0,
        }
    }

    /// Something happened that may change the count.
    pub fn refresh(&mut self, now: u64) -> Option<Api> {
        self.reload = true;
        self.revision += 1;
        self.next(now)
    }

    /// A `session` event: Webb's own always counts, and without one to go by, anything does now and then. It's only
    /// again once it has looked, which connecting does first.
    pub fn session_event(&mut self, id: &str, now: u64) -> Option<Api> {
        let refresh = match &self.unread {
            Some(unread) => unread.session == id,
            None => self.looked.is_some_and(|looked| now.saturating_sub(looked) > LOOK_AGAIN),
        };
        if refresh { self.refresh(now) } else { None }
    }

    /// Which session the chat in front of the user is reading, if one is.
    pub fn reading(&mut self, session: Option<&str>, now: u64) -> Option<Api> {
        if self.reader.as_deref() == session {
            return None;
        }
        self.reader = session.map(str::to_string);
        // What was counted before it came to the front isn't what's in front of it now.
        if session.is_some() { self.refresh(now) } else { None }
    }

    pub fn answered(&mut self, answer: Option<WebbUnread>, now: u64) -> Option<Api> {
        match self.running.take() {
            Some(Running::Load { revision }) if revision == self.revision => {
                self.unread = answer;
                self.attempted = None;
            }
            Some(Running::Read { marker, revision }) if revision == self.revision => {
                // A reply came after the marker it was given. Find out before reading again.
                if answer.as_ref().is_some_and(|unread| unread.count > 0 && unread.up_to > marker.up_to) {
                    self.reload = true;
                }
                self.unread = answer;
            }
            Some(_) => self.reload = true,
            // Nothing asked, but it's the server's word.
            None => self.unread = answer,
        }
        self.next(now)
    }

    /// The last count stays, and only an event or coming to the front tries again.
    pub fn failed(&mut self, now: u64) -> Option<Api> {
        let revision = match self.running.take() {
            Some(Running::Load { revision } | Running::Read { revision, .. }) => revision,
            None => self.revision,
        };
        if revision != self.revision {
            self.reload = true;
        }
        self.next(now)
    }

    fn next(&mut self, now: u64) -> Option<Api> {
        if self.running.is_some() {
            return None;
        }
        let revision = self.revision;
        if core::mem::take(&mut self.reload) {
            self.looked = Some(now);
            self.running = Some(Running::Load { revision });
            return Some(Api::WebbUnread);
        }
        let marker = self.unread.as_ref().filter(|unread| {
            unread.count > 0 && self.reader.as_deref() == Some(unread.session.as_str()) && self.attempted.as_ref().is_none_or(|(session, up_to)| *session != unread.session || *up_to != unread.up_to)
        })?;
        let marker = marker.clone();
        self.attempted = Some((marker.session.clone(), marker.up_to));
        let request = Api::WebbRead { session: marker.session.clone(), up_to: marker.up_to };
        self.running = Some(Running::Read { marker, revision });
        Some(request)
    }
}
