//! What this client keeps between runs: drafts, preferences and what's been seen, in small files of JSON. All of it is
//! held in memory, so it works the same with no disk. A file that's missing, too long or corrupt counts as empty, and is
//! replaced by the next save. Nothing here waits for the disk except reading, once, at the start.
use alloc::{
    boxed::Box,
    collections::BTreeMap,
    string::{String, ToString},
    vec::Vec,
};
use serde_json::{Map, Value, json};

const DRAFTS: &str = "drafts.json";
const SEEN: &str = "seen.json";
const PREFS: &str = "prefs.json";
const PARTS: &str = "draft-parts.json";

/// The longest a file can be and still be read. Escaping can make a file much longer than what's in it.
const MAX_DRAFTS_FILE: usize = 8 << 20;
const MAX_SEEN_FILE: usize = 1 << 20;
const MAX_PREFS_FILE: usize = 64 << 10;
const MAX_PARTS_FILE: usize = 16 << 20;
/// As much as a message box holds.
const MAX_DRAFT: usize = 64 << 10;
/// Past these, what's oldest goes.
const MAX_DRAFTS: usize = 200;
const MAX_DRAFT_BYTES: usize = 1 << 20;
const MAX_PARTS_BYTES: usize = 8 << 20;
const MAX_SEEN: usize = 5000;

/// How long after a change to save it, in nanoseconds. A draft is worth saving soon. What's been seen changes all the
/// time while a task works, and is no loss if the last few seconds of it go.
const DRAFT_DELAY: u64 = 400_000_000;
const PREFS_DELAY: u64 = 400_000_000;
const SEEN_DELAY: u64 = 10_000_000_000;

/// Where the files go. A write replaces the whole file, and a crash at any moment leaves the old one or the new one.
pub trait Disk {
    /// A file's bytes. `None` if it isn't there, or is longer than `limit`.
    fn read(&mut self, name: &str, limit: usize) -> Option<Vec<u8>>;
    /// Replaces a file. If this can't, what's in memory stays and the next change tries again.
    fn write(&mut self, name: &str, bytes: Vec<u8>);
    /// Returns once what was written has reached the disk, as far as it's going to.
    fn finish(&mut self) {}
}

struct Draft {
    text: String,
    /// Which was changed most recently.
    stamp: u64,
}

/// What a draft has besides its words, which changes far less often: its pastes, its files and the send that's on its way.
struct Parts {
    value: Value,
    /// How long it is as text.
    size: usize,
    /// Which was changed most recently.
    stamp: u64,
}

/// One file's state: whether it needs saving, and when.
#[derive(Clone, Copy, Default)]
struct Saving {
    dirty: bool,
    due: Option<u64>,
}
impl Saving {
    fn schedule(&mut self, now: u64, delay: u64) {
        if self.dirty && self.due.is_none() {
            self.due = Some(now.saturating_add(delay));
        }
    }
    fn take_due(&mut self, now: u64) -> bool {
        if self.due.is_some_and(|due| due <= now) {
            *self = Self::default();
            true
        } else {
            false
        }
    }
}

pub struct Store {
    disk: Option<Box<dyn Disk>>,
    drafts: BTreeMap<String, Draft>,
    parts: BTreeMap<String, Parts>,
    stamp: u64,
    seen: BTreeMap<String, i64>,
    since: Option<i64>,
    prefs: Map<String, Value>,
    saving_drafts: Saving,
    saving_parts: Saving,
    saving_seen: Saving,
    saving_prefs: Saving,
}

impl Default for Store {
    fn default() -> Self {
        Self::in_memory()
    }
}

fn read_json(disk: &mut dyn Disk, name: &str, limit: usize) -> Value {
    disk.read(name, limit).and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or(Value::Null)
}

/// The longest start of `text` that fits, cut between characters.
fn cut(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl Store {
    /// Keeps it only for as long as this runs.
    pub fn in_memory() -> Self {
        Self {
            disk: None,
            drafts: BTreeMap::new(),
            parts: BTreeMap::new(),
            stamp: 0,
            seen: BTreeMap::new(),
            since: None,
            prefs: Map::new(),
            saving_drafts: Saving::default(),
            saving_parts: Saving::default(),
            saving_seen: Saving::default(),
            saving_prefs: Saving::default(),
        }
    }

    /// Reads what's on the disk.
    pub fn open(mut disk: Box<dyn Disk>) -> Self {
        let mut store = Self::in_memory();
        let drafts = read_json(&mut *disk, DRAFTS, MAX_DRAFTS_FILE);
        if let Some(drafts) = drafts.get("drafts").and_then(Value::as_object) {
            for (key, draft) in drafts {
                if let Some(text) = draft.get("text").and_then(Value::as_str).filter(|text| !text.is_empty()) {
                    let stamp = draft.get("stamp").and_then(Value::as_u64).unwrap_or(0);
                    store.stamp = store.stamp.max(stamp);
                    store.drafts.insert(key.clone(), Draft { text: cut(text, MAX_DRAFT).to_string(), stamp });
                }
            }
            store.trim_drafts();
        }
        if let Value::Object(parts) = read_json(&mut *disk, PARTS, MAX_PARTS_FILE) {
            for (key, entry) in parts {
                let Some(value) = entry.get("parts").cloned() else { continue };
                let stamp = entry.get("stamp").and_then(Value::as_u64).unwrap_or(0);
                store.stamp = store.stamp.max(stamp);
                store.parts.insert(key, Parts { size: value.to_string().len(), value, stamp });
            }
            store.trim_parts();
        }
        let seen = read_json(&mut *disk, SEEN, MAX_SEEN_FILE);
        store.since = seen.get("since").and_then(Value::as_i64);
        if let Some(tasks) = seen.get("tasks").and_then(Value::as_object) {
            store.seen = tasks.iter().filter_map(|(task, at)| Some((task.clone(), at.as_i64()?))).collect();
            store.trim_seen();
        }
        if let Value::Object(prefs) = read_json(&mut *disk, PREFS, MAX_PREFS_FILE) {
            store.prefs = prefs;
        }
        store.disk = Some(disk);
        store
    }

    fn trim_drafts(&mut self) {
        let mut total: usize = self.drafts.values().map(|d| d.text.len()).sum();
        while self.drafts.len() > MAX_DRAFTS || total > MAX_DRAFT_BYTES {
            let oldest = self.drafts.iter().min_by_key(|(_, d)| d.stamp).map(|(key, _)| key.clone());
            let Some(draft) = oldest.and_then(|key| self.drafts.remove(&key)) else { break };
            total -= draft.text.len();
        }
    }

    fn trim_parts(&mut self) {
        let mut total: usize = self.parts.values().map(|p| p.size).sum();
        while total > MAX_PARTS_BYTES {
            let oldest = self.parts.iter().min_by_key(|(_, p)| p.stamp).map(|(key, _)| key.clone());
            let Some(parts) = oldest.and_then(|key| self.parts.remove(&key)) else { break };
            total -= parts.size;
        }
    }

    fn trim_seen(&mut self) {
        while self.seen.len() > MAX_SEEN {
            let oldest = self.seen.iter().min_by_key(|(_, at)| **at).map(|(task, _)| task.clone());
            let Some(task) = oldest else { break };
            self.seen.remove(&task);
        }
    }

    /// What's being written for this: a task's message box, or anything else with a key of its own.
    pub fn draft(&self, key: &str) -> Option<&str> {
        self.drafts.get(key).map(|draft| draft.text.as_str())
    }

    /// Empty means there's no draft.
    pub fn set_draft(&mut self, key: &str, text: &str) {
        if text.is_empty() {
            if self.drafts.remove(key).is_none() {
                return;
            }
        } else {
            if self.drafts.get(key).is_some_and(|draft| draft.text == text) {
                return;
            }
            self.stamp += 1;
            self.drafts.insert(key.to_string(), Draft { text: cut(text, MAX_DRAFT).to_string(), stamp: self.stamp });
            self.trim_drafts();
        }
        self.saving_drafts.dirty = self.disk.is_some();
    }

    /// What this draft has besides its words.
    pub fn draft_parts(&self, key: &str) -> Option<&Value> {
        self.parts.get(key).map(|parts| &parts.value)
    }

    /// `None` means it has nothing but its words.
    pub fn set_draft_parts(&mut self, key: &str, value: Option<Value>) {
        match value {
            None => {
                if self.parts.remove(key).is_none() {
                    return;
                }
            }
            Some(value) => {
                if self.parts.get(key).is_some_and(|parts| parts.value == value) {
                    return;
                }
                self.stamp += 1;
                self.parts.insert(key.to_string(), Parts { size: value.to_string().len(), value, stamp: self.stamp });
                self.trim_parts();
            }
        }
        self.saving_parts.dirty = self.disk.is_some();
    }

    /// A task's last activity when it was last on show.
    pub fn seen(&self, task: &str) -> Option<i64> {
        self.seen.get(task).copied()
    }

    pub fn set_seen(&mut self, task: &str, at: i64) {
        if self.seen.get(task) == Some(&at) {
            return;
        }
        self.seen.insert(task.to_string(), at);
        self.trim_seen();
        self.saving_seen.dirty = self.disk.is_some();
    }

    /// When this client began keeping track, so that an install doesn't start with everything unread. With no clock
    /// there's no such time, and only a reply not yet seen is unread.
    pub fn seen_since(&self) -> i64 {
        self.since.unwrap_or(i64::MAX)
    }

    /// It's this time now. This is when tracking began if it hadn't.
    pub fn begin_seen(&mut self, now: i64) {
        if self.since.is_none() {
            self.since = Some(now);
            self.saving_seen.dirty = self.disk.is_some();
        }
    }

    pub fn pref(&self, key: &str) -> Option<&Value> {
        self.prefs.get(key)
    }

    pub fn set_pref(&mut self, key: &str, value: Value) {
        if self.prefs.get(key) == Some(&value) {
            return;
        }
        self.prefs.insert(key.to_string(), value);
        self.saving_prefs.dirty = self.disk.is_some();
    }

    /// Starts the wait to save whatever has changed.
    pub fn schedule(&mut self, now: u64) {
        self.saving_drafts.schedule(now, DRAFT_DELAY);
        self.saving_parts.schedule(now, DRAFT_DELAY);
        self.saving_seen.schedule(now, SEEN_DELAY);
        self.saving_prefs.schedule(now, PREFS_DELAY);
    }

    /// When something's next due to be saved, on the clock `schedule` was given.
    pub fn wake_at(&self) -> Option<u64> {
        [self.saving_drafts.due, self.saving_parts.due, self.saving_seen.due, self.saving_prefs.due].into_iter().flatten().min()
    }

    /// Saves what's due.
    pub fn tick(&mut self, now: u64) {
        if self.saving_drafts.take_due(now) {
            self.save_drafts();
        }
        if self.saving_parts.take_due(now) {
            self.save_parts();
        }
        if self.saving_seen.take_due(now) {
            self.save_seen();
        }
        if self.saving_prefs.take_due(now) {
            self.save_prefs();
        }
    }

    /// Writes what's changed in drafts and preferences now, rather than a moment from now: a request is about to go that
    /// a restart must know about. The disk has it as soon as it can, and nothing here waits for that.
    pub fn save_now(&mut self) {
        if core::mem::take(&mut self.saving_drafts).dirty {
            self.save_drafts();
        }
        if core::mem::take(&mut self.saving_parts).dirty {
            self.save_parts();
        }
        if core::mem::take(&mut self.saving_prefs).dirty {
            self.save_prefs();
        }
    }

    fn save_drafts(&mut self) {
        let drafts: Map<String, Value> = self.drafts.iter().map(|(key, draft)| (key.clone(), json!({"text": draft.text, "stamp": draft.stamp}))).collect();
        self.write(DRAFTS, json!({"drafts": drafts}), MAX_DRAFTS_FILE);
    }

    fn save_parts(&mut self) {
        let parts: Map<String, Value> = self.parts.iter().map(|(key, parts)| (key.clone(), json!({"parts": parts.value, "stamp": parts.stamp}))).collect();
        self.write(PARTS, Value::Object(parts), MAX_PARTS_FILE);
    }

    fn save_seen(&mut self) {
        let tasks: Map<String, Value> = self.seen.iter().map(|(task, at)| (task.clone(), json!(at))).collect();
        self.write(SEEN, json!({"since": self.since, "tasks": tasks}), MAX_SEEN_FILE);
    }

    fn save_prefs(&mut self) {
        let prefs = Value::Object(self.prefs.clone());
        self.write(PREFS, prefs, MAX_PREFS_FILE);
    }

    /// A file too long to be read back isn't written.
    fn write(&mut self, name: &str, value: Value, limit: usize) {
        let bytes = value.to_string().into_bytes();
        if let Some(disk) = &mut self.disk
            && bytes.len() <= limit
        {
            disk.write(name, bytes);
        }
    }

    /// Saves everything that has changed, and returns once it has reached the disk, as far as it's going to: the program
    /// is ending.
    pub fn finish(&mut self) {
        self.save_now();
        if core::mem::take(&mut self.saving_seen).dirty {
            self.save_seen();
        }
        if let Some(disk) = &mut self.disk {
            disk.finish();
        }
    }
}
