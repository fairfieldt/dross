//! What this window tells the server it's showing, so that nothing alerts elsewhere about what the user is looking at:
//! `PUT /api/presence`, docs/notifications.md in webb3, and PARITY.md section 2.11.
//!
//! What's reported, exactly:
//! - **`conn`**: a random id for this window, kept while it runs.
//! - **`state`**: `foreground` while the window has the focus, and otherwise `background`. A window can't tell here that it's
//!   minimized or covered, or that it's on screen without the focus, so having the focus stands for all of that, and
//!   `visible` is never said. `closing` as the window closes.
//! - **`items`**: only with the focus. Inbox rows and permissions on screen now, by `List::visible_keys`, the one open on the
//!   page, and those a task's page shows above its message box or in view in its conversation. Not everything loaded.
//! - **`idle`**: seconds since this window last had input. That's what can be known here: there's no idle counter for the
//!   whole computer, so input elsewhere doesn't count, and while another window has the focus this means little.
//! - **`locked`**: never said, as it isn't known.
//! - `deviceId` is left out, as a browser tab leaves it, as there's no device registration here.
//!
//! Choosing another server closes every connection at once, so the last one's report runs out by itself, as the server has
//! it do for a window that's gone.
use alloc::{string::String, vec::Vec};
use super::Shared;
use crate::{
    endpoints::{Answer, Api},
    net::{News, Request},
};

/// How long a change waits, in nanoseconds, however many follow it, so that a scroll can't starve the report.
const DEBOUNCE: u64 = 1_000_000_000;
const SECOND: u64 = 1_000_000_000;
/// How often to report while in front, until the server says: in seconds, and what's accepted from it.
const HEARTBEAT: u64 = 30;
const HEARTBEAT_LEAST: u64 = 5;
const HEARTBEAT_MOST: u64 = 300;
/// What the server takes.
const MAX_ITEMS: usize = 50;
const MAX_ITEM: usize = 120;

pub(super) struct Presence {
    conn: String,
    /// The stream has connected, so there's a server to tell. Until then, and after it refuses the key, nothing goes.
    connected: bool,
    /// What it was last told.
    told: Option<(&'static str, Vec<String>)>,
    /// To be said again even if it's the same, as the stream has only just connected.
    force: bool,
    send_at: Option<u64>,
    beat_at: Option<u64>,
    beat: u64,
    /// One report at a time, and another's wanted once it's back.
    asking: bool,
    again: bool,
}

/// The keys of what's on show, as the server wants them.
pub(super) fn tidied(keys: impl Iterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    for key in keys.filter(|key| key.len() <= MAX_ITEM) {
        if !out.contains(&key) && out.len() < MAX_ITEMS {
            out.push(key);
        }
    }
    out
}

impl Presence {
    pub(super) fn new(conn: String) -> Self {
        Self { conn, connected: false, told: None, force: false, send_at: None, beat_at: None, beat: HEARTBEAT * SECOND, asking: false, again: false }
    }

    /// Something may have changed what's on show. Once a burst of these has passed, it's looked at.
    pub(super) fn touch(&mut self, now: u64) {
        if self.connected && self.send_at.is_none() {
            self.send_at = Some(now.saturating_add(DEBOUNCE));
        }
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        [self.send_at, self.beat_at].into_iter().flatten().min()
    }

    /// Whether it's time to look at what's on show.
    pub(super) fn due(&self, now: u64) -> bool {
        self.wake_at().is_some_and(|at| at <= now)
    }

    /// Says what's on show now, if the server needs to hear it. Only a window in front goes on saying so.
    pub(super) fn report(&mut self, shared: &mut Shared, now: u64, front: bool, items: Vec<String>, idle: u32) {
        let beating = self.beat_at.is_some_and(|at| at <= now);
        self.send_at = None;
        let state = if front { "foreground" } else { "background" };
        let same = self.told.as_ref().is_some_and(|(told, shown)| *told == state && *shown == items);
        if same && !beating && !self.force {
            return;
        }
        // Back at the next look, which the answer brings.
        if self.asking {
            self.again = true;
            self.beat_at = None;
            return;
        }
        self.force = false;
        self.beat_at = front.then(|| now.saturating_add(self.beat));
        self.asking = true;
        self.told = Some((state, items.clone()));
        shared.ask(Request::Api(Api::Presence { conn: self.conn.clone(), state: state.into(), items, idle: Some(idle), locked: None }));
    }

    /// The window is closing. Whether there was anyone to tell.
    pub(super) fn closing(&mut self, shared: &mut Shared) -> bool {
        self.send_at = None;
        self.beat_at = None;
        if !self.connected {
            return false;
        }
        self.connected = false;
        shared.ask(Request::Api(Api::Presence { conn: self.conn.clone(), state: "closing".into(), items: Vec::new(), idle: None, locked: None }));
        true
    }

    pub(super) fn news(&mut self, news: &News, now: u64) {
        match news {
            News::Stale => {
                self.connected = true;
                self.force = true;
                self.touch(now);
            }
            News::SignedOut => {
                self.connected = false;
                self.send_at = None;
                self.beat_at = None;
            }
            News::Answer(Answer::Presence(timing)) => {
                self.beat = (timing.heartbeat.max(0) as u64).clamp(HEARTBEAT_LEAST, HEARTBEAT_MOST) * SECOND;
                if self.beat_at.is_some() {
                    self.beat_at = Some(now.saturating_add(self.beat));
                }
                self.back(now);
            }
            // A report that didn't get there is sent with the next beat, and a window not in front tries when it next changes.
            News::ApiFailed { call: Api::Presence { .. }, .. } => {
                self.told = None;
                self.back(now);
            }
            _ => {}
        }
    }

    fn back(&mut self, now: u64) {
        self.asking = false;
        if core::mem::take(&mut self.again) {
            self.force = true;
            self.touch(now);
        }
    }
}
