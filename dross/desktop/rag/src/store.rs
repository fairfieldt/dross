//! What the program keeps between runs (2.6).
//!
//! Two things come back from one run to the next: what was read, which is `read.rs`, and
//! what the window was doing, which is here. Both are bytes in and bytes out — where the
//! bytes live, under `.rag/` in the files directory, written whole to a temporary name and
//! renamed, is the program's business rather than this one's. A test can restart a model
//! against a directory of its own making without any file being opened.
//!
//! A file that doesn't parse is ignored, and replaced at the next save (2.6). Nothing here
//! says so to a person: a window that opens as if it had been opened before is the only
//! answer anyone wants.

use crate::{
    api,
    request::{Sort, Top},
};
use alloc::{
    collections::BTreeMap,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use serde_json::{Value, json};

/// The program's own folder, under the files directory (2.6).
pub const DIR: &str = ".rag";
/// Where the window says what it was doing (2.6).
pub const SETTINGS: &str = "settings.json";
/// Where what has been read is kept (2.6).
pub const READ: &str = "read.json";
/// Where what hasn't been written yet is kept (2.6).
pub const DRAFTS: &str = "drafts.json";

/// How wide the groups pane is when nothing says otherwise (1.3).
pub const GROUPS_WIDTH: u32 = 170;
/// How tall the list is when nothing says otherwise (1.3).
pub const LIST_HEIGHT: u32 = 220;
/// What a pane can be dragged to, which is what a saved width is kept inside of. Anything
/// past it is a file that has been edited by hand, and the split would refuse it anyway.
const WIDEST: u32 = 4096;

/// What the window was doing when it last closed (2.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Where to ask. Without it the person is asked, before anything is (1.11).
    pub server: Option<String>,
    /// The group or person the window was reading, as the name a person would type.
    pub group: Option<String>,
    /// How each group was last being read, by name. A group that isn't here is read the
    /// way it starts by itself (1.5).
    pub sorts: BTreeMap<String, (Sort, Top)>,
    /// Whether read posts are hidden (1.9).
    pub hide_read: bool,
    pub groups_width: u32,
    pub list_height: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            server: None,
            group: None,
            sorts: BTreeMap::new(),
            hide_read: false,
            groups_width: GROUPS_WIDTH,
            list_height: LIST_HEIGHT,
        }
    }
}

impl Settings {
    /// What the file says. A file that isn't JSON says nothing at all, and one that is
    /// JSON keeps only the parts of it that make sense; the rest is left as it would have
    /// been (2.6).
    pub fn parse(bytes: &[u8]) -> Self {
        let Ok(value) = api::parse(bytes) else {
            return Self::default();
        };
        let said = |key: &str| value.get(key).and_then(Value::as_str).map(String::from);
        // An address is only worth keeping if it could be asked at.
        let server = said("server").filter(|at| is_host(at));
        // And a group only if it's a name.
        let group = said("group").filter(|name| api::group_ok(name).is_some());
        let sorts = value
            .get("sorts")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|every| every.iter())
            .filter_map(|(name, pair)| {
                api::group_ok(name)?;
                let pair = pair.as_array()?;
                let sort = Sort::from_param(pair.first()?.as_str()?)?;
                // A sort that isn't Top has no period, and one that says something else
                // keeps the whole line rather than half of it.
                let top = match sort {
                    Sort::Top => Top::from_param(pair.get(1)?.as_str()?)?,
                    _ => Top::All,
                };
                Some((name.clone(), (sort, top)))
            })
            .collect();
        let width = |key: &str, or: u32| {
            value
                .get(key)
                .and_then(api::count_of)
                .map(|at| (at.min(WIDEST as u64)) as u32)
                .unwrap_or(or)
        };
        Self {
            server,
            group,
            sorts,
            hide_read: value
                .get("hide_read")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            groups_width: width("groups_width", GROUPS_WIDTH),
            list_height: width("list_height", LIST_HEIGHT),
        }
    }

    /// What to write (2.6). This is the whole file, written whole to a temporary name and
    /// renamed by whoever writes it.
    pub fn bytes(&self) -> Vec<u8> {
        let sorts: BTreeMap<String, Vec<&str>> = self
            .sorts
            .iter()
            .map(|(name, (sort, top))| {
                let pair = match sort {
                    Sort::Top => vec![sort.param(), top.param()],
                    _ => vec![sort.param()],
                };
                (name.clone(), pair)
            })
            .collect();
        json!({
            "server": self.server.as_deref().map(Value::from).unwrap_or(Value::Null),
            "group": self.group.as_deref().map(Value::from).unwrap_or(Value::Null),
            "sorts": sorts,
            "hide_read": self.hide_read,
            "groups_width": self.groups_width,
            "list_height": self.list_height,
        })
        .to_string()
        .into_bytes()
    }

    /// Where a group was last being read, if it was.
    pub fn sort_of(&self, group: &str) -> Option<(Sort, Top)> {
        self.sorts.get(group).copied()
    }

    /// What to remember about how a group is being read now (1.5).
    pub fn set_sort_of(&mut self, group: &str, sort: Sort, t: Top) {
        if self.group.as_deref() != Some(group) {
            return;
        }
        self.sorts.insert(group.to_string(), (sort, t));
    }
}

/// An address is a host and nothing else, which is what the Server dialog takes (1.11).
/// Nothing that isn't a printable ASCII byte is in one, so this is asked of the bytes.
pub fn is_host(words: &str) -> bool {
    words.len() <= 255
        && words.contains('.')
        && words
            .bytes()
            .all(|at| at.is_ascii_graphic() && !matches!(at, b'/' | b':' | b'@' | b'[' | b']'))
}
