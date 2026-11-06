//! What Webb's thread shows: Settings > Webb chooses it, and the Webb section honors it. PARITY.md sections 3.3 and 4.4.
//!
//! A section that cares calls `Shared::want_webb_display` when it opens, reads `Shared::webb_display`, and goes over what
//! it shows when it hears `News::Answer(Answer::WebbDisplay(_))`. The value is here by the time it hears. Until the server
//! has said, it's the last choice this client kept, so that the thread doesn't flash, or else everything shows.
use alloc::{collections::VecDeque, string::String};
use crate::{
    api::WebbDisplay,
    endpoints::{Answer, Api},
    net::{News, Request},
    store::Store,
};
use serde_json::{Map, Value, json};

/// The preference that keeps the last choice.
const PREF: &str = "webb-display";
/// The setting that changes every time Webb's thread is read, which says nothing about this one.
const READ_KEY: &str = "webb-read";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    Load,
    Save,
}

pub(super) struct Keeper {
    value: WebbDisplay,
    /// Whether the value is the server's, since this program started. Nothing can be changed until it is.
    confirmed: bool,
    /// Whether anything uses it yet. Until then the server isn't asked.
    wanted: bool,
    /// What's been asked and not answered, in order, as the network thread answers in order.
    asked: VecDeque<Asked>,
}

impl Default for Keeper {
    fn default() -> Self {
        Self { value: WebbDisplay::parse(&Value::Null), confirmed: false, wanted: false, asked: VecDeque::new() }
    }
}

fn saved(value: &WebbDisplay) -> Value {
    let categories: Map<String, Value> = value.hidden.iter().map(|name| (name.clone(), json!(false))).collect();
    json!({"internal": value.internal, "categories": categories})
}

impl Keeper {
    pub(super) fn value(&self) -> &WebbDisplay {
        &self.value
    }
    pub(super) fn confirmed(&self) -> bool {
        self.confirmed
    }
    /// Whether a change is on its way to the server.
    pub(super) fn saving(&self) -> bool {
        self.asked.contains(&Asked::Save)
    }
    /// Takes the last choice from where this client keeps things.
    pub(super) fn restore(&mut self, store: &Store) {
        if !self.confirmed
            && let Some(kept) = store.pref(PREF)
        {
            self.value = WebbDisplay::parse(kept);
        }
    }
    /// Starts keeping it up to date, if it wasn't being.
    pub(super) fn want(&mut self, requests: &mut alloc::vec::Vec<Request>) {
        if !core::mem::replace(&mut self.wanted, true) {
            self.load(requests);
        }
    }
    /// Asks the server again.
    pub(super) fn load(&mut self, requests: &mut alloc::vec::Vec<Request>) {
        self.wanted = true;
        self.asked.push_back(Asked::Load);
        requests.push(Request::Api(Api::WebbDisplay));
    }
    /// Changes one field. `change` is `{"internal": false}` or `{"categories": {"reports": false}}`.
    pub(super) fn save(&mut self, requests: &mut alloc::vec::Vec<Request>, change: Value) {
        self.asked.push_back(Asked::Save);
        requests.push(Request::Api(Api::SetWebbDisplay(change)));
    }
    /// Takes what's said, before the sections hear it. Something asked while a change was on its way is answered after
    /// it, so that a reload during a write comes out right by itself.
    pub(super) fn hear(&mut self, news: &News, requests: &mut alloc::vec::Vec<Request>, store: &mut Store) {
        match news {
            News::Stale if self.wanted => self.load(requests),
            News::Settings(key) if self.wanted && key != READ_KEY => self.load(requests),
            News::Answer(Answer::WebbDisplay(value)) => {
                self.asked.pop_front();
                self.value = value.clone();
                self.confirmed = true;
                store.set_pref(PREF, saved(value));
            }
            News::ApiFailed { call: Api::WebbDisplay | Api::SetWebbDisplay(_), .. } => {
                self.asked.pop_front();
            }
            _ => {}
        }
    }
}
