//! The system file picker. An app whose catalog entry has `picker` reach gets a `picker` channel to the launcher, and
//! asks on it for a file to open or to save to. The launcher starts oscar-file-chooser, which lists the user's files in
//! a modal child of the app's window and tells the launcher the path the user chose. The launcher opens that one file
//! and gives the app its endpoint: read-only for OPEN, or written from empty for SAVE. The app never sees a directory,
//! nor a path, and keeps the file only as long as it holds the endpoint.
//!
//! Wire, app to launcher: a request is `PKQ1`, the operation (u32: OPEN 1, SAVE 2), an id (u64), then text: the
//! extensions it takes, comma-separated (none for any file), and for SAVE a newline and the name to start from. CANCEL
//! (3) has only the operation and the id of this client's pending request, with no text or handles. It closes that
//! chooser and replies CANCELED; a stale id has no effect on any other request. An OPEN or SAVE request
//! carries one handle: a connection for a modal child of the app's window (window `child_connection(true, true)`),
//! which the chooser draws in. The reply is `PKR1`, the id, a status (i32: OK, CANCELED, BAD_STATE while another
//! request is open, MALFORMED, UNAVAILABLE with no files), then the file's name; with OK it carries the file's endpoint
//! (PROTOCOL_FILE). A closed channel is a launcher that restarted: the request is over, as if canceled.
//!
//! The chooser to the launcher, on its `answer` channel: `PKA1`, a status (i32), then the path it chose, relative to
//! the user's files.
#![no_std]
extern crate alloc;
use alloc::{string::String, vec::Vec};

#[cfg(feature = "client")]
pub mod client;

pub const REQUEST: &[u8; 4] = b"PKQ1";
pub const REPLY: &[u8; 4] = b"PKR1";
pub const ANSWER: &[u8; 4] = b"PKA1";
pub const OPEN: u32 = 1;
pub const SAVE: u32 = 2;
pub const CANCEL: u32 = 3;
/// Statuses, as the schema's (protocol/schema.def STATUS).
pub const OK: i32 = 0;
pub const UNAVAILABLE: i32 = -3;
pub const MALFORMED: i32 = -5;
pub const CANCELED: i32 = -6;
pub const BAD_STATE: i32 = -7;
/// The bootstrap name of an app's channel.
pub const BOOTSTRAP: &str = "picker";
/// The program the launcher starts to show the files.
pub const CHOOSER: &str = "oscar-file-chooser";
/// At most this many extensions, each of 1 to 16 lower-case letters and digits.
pub const MAX_EXTENSIONS: usize = 16;
pub const MAX_NAME: usize = 255;
pub const MAX_PATH: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: u32,
    pub id: u64,
    pub extensions: Vec<String>,
    /// For SAVE: the name to start from (it may be empty).
    pub name: String,
}
impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::from(&REQUEST[..]);
        out.extend_from_slice(&self.op.to_le_bytes());
        out.extend_from_slice(&self.id.to_le_bytes());
        out.extend_from_slice(self.extensions.join(",").as_bytes());
        if self.op == SAVE {
            out.push(b'\n');
            out.extend_from_slice(self.name.as_bytes());
        }
        out
    }
    /// None for anything but a well-formed request: a known operation, valid extensions, and for SAVE a name that is
    /// one file name (or empty).
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.get(..4)? != REQUEST || bytes.len() < 16 || bytes.len() - 16 > MAX_NAME + 1 + MAX_EXTENSIONS * 17 {
            return None;
        }
        let op = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        let id = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let text = core::str::from_utf8(&bytes[16..]).ok()?;
        let (extensions, name) = match op {
            OPEN => (text, ""),
            SAVE => text.split_once('\n')?,
            CANCEL if text.is_empty() => ("", ""),
            _ => return None,
        };
        let extensions: Vec<String> = extensions.split(',').filter(|e| !e.is_empty()).map(String::from).collect();
        if extensions.len() > MAX_EXTENSIONS || !extensions.iter().all(|e| extension(e)) {
            return None;
        }
        if !name.is_empty() && !file_name(name) {
            return None;
        }
        Some(Self { op, id, extensions, name: String::from(name) })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub id: u64,
    pub status: i32,
    pub name: String,
}
impl Reply {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::from(&REPLY[..]);
        out.extend_from_slice(&self.id.to_le_bytes());
        out.extend_from_slice(&self.status.to_le_bytes());
        out.extend_from_slice(self.name.as_bytes());
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.get(..4)? != REPLY || bytes.len() < 16 || bytes.len() - 16 > MAX_NAME {
            return None;
        }
        let name = core::str::from_utf8(&bytes[16..]).ok()?;
        if !name.is_empty() && !file_name(name) {
            return None;
        }
        Some(Self {
            id: u64::from_le_bytes(bytes[4..12].try_into().unwrap()),
            status: i32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            name: String::from(name),
        })
    }
}

/// What the chooser tells the launcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub status: i32,
    pub path: String,
}
impl Answer {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::from(&ANSWER[..]);
        out.extend_from_slice(&self.status.to_le_bytes());
        out.extend_from_slice(self.path.as_bytes());
        out
    }
    /// None unless OK comes with a path `chosen` accepts, or another status with none.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.get(..4)? != ANSWER || bytes.len() < 8 || bytes.len() - 8 > MAX_PATH {
            return None;
        }
        let status = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
        let path = core::str::from_utf8(&bytes[8..]).ok()?;
        if (status == OK) != chosen(path) || (status != OK && !path.is_empty()) {
            return None;
        }
        Some(Self { status, path: String::from(path) })
    }
}

/// An extension a request may name: 1 to 16 lower-case ASCII letters and digits.
pub fn extension(text: &str) -> bool {
    (1..=16).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// One name in a folder that the picker may show: not hidden (no leading dot, so never `.` or `..`), no `/`, no control
/// characters, at most MAX_NAME bytes.
pub fn file_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_NAME && !name.starts_with('.') && !name.contains('/') && !name.chars().any(char::is_control)
}

/// A path the chooser may answer with: names `file_name` accepts, joined by `/`, relative to the user's files. Hidden
/// folders (an app's own, `.apps`) and `..` are refused, so the one file is always one the user could see.
pub fn chosen(path: &str) -> bool {
    !path.is_empty() && path.len() <= MAX_PATH && path.split('/').all(file_name)
}

/// The last name of a chosen path.
pub fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn requests_replies_and_answers_round_trip() {
        let open = Request { op: OPEN, id: 3, extensions: vec!["png".into(), "jpg".into()], name: String::new() };
        assert_eq!(Request::decode(&open.encode()), Some(open));
        let any = Request { op: OPEN, id: 4, extensions: vec![], name: String::new() };
        assert_eq!(Request::decode(&any.encode()), Some(any));
        let save = Request { op: SAVE, id: 5, extensions: vec!["txt".into()], name: "notes.txt".into() };
        assert_eq!(Request::decode(&save.encode()), Some(save));
        let reply = Reply { id: 5, status: OK, name: "notes.txt".into() };
        assert_eq!(Reply::decode(&reply.encode()), Some(reply));
        let answer = Answer { status: OK, path: "Documents/notes.txt".into() };
        assert_eq!(Answer::decode(&answer.encode()), Some(answer));
        let canceled = Answer { status: CANCELED, path: String::new() };
        assert_eq!(Answer::decode(&canceled.encode()), Some(canceled));
    }

    #[test]
    fn paths_outside_what_the_user_sees_are_refused() {
        for path in ["..", "a/../b", "./a", ".apps/oscar-browser-window/profile", "a/.hidden", "/etc/passwd", "a//b", "a/", "", "a\nb"] {
            assert!(!chosen(path), "{path:?}");
            assert_eq!(Answer::decode(&Answer { status: OK, path: path.into() }.encode()), None, "{path:?}");
        }
        assert!(chosen("a"));
        assert!(chosen("Pictures/2026/cat.png"));
        // A cancel names no path; OK must.
        assert_eq!(Answer::decode(&Answer { status: CANCELED, path: "a".into() }.encode()), None);
    }

    #[test]
    fn odd_requests_are_refused() {
        let save = Request { op: SAVE, id: 1, extensions: vec![], name: "a.txt".into() };
        assert_eq!(Request::decode(&Request { name: "../a".into(), ..save.clone() }.encode()), None);
        assert_eq!(Request::decode(&Request { name: ".profile".into(), ..save.clone() }.encode()), None);
        assert_eq!(Request::decode(&Request { extensions: vec!["PNG".into()], ..save.clone() }.encode()), None);
        assert_eq!(Request::decode(&Request { op: 9, ..save.clone() }.encode()), None);
        // SAVE without its newline.
        let mut bytes = save.encode();
        bytes.truncate(16);
        assert_eq!(Request::decode(&bytes), None);
    }

    #[test]
    fn cancel_names_only_its_request() {
        let cancel = Request { op: CANCEL, id: 19, extensions: vec![], name: String::new() };
        assert_eq!(Request::decode(&cancel.encode()), Some(cancel.clone()));
        let mut trailing = cancel.encode();
        trailing.push(b'x');
        assert_eq!(Request::decode(&trailing), None);
        trailing.truncate(15);
        assert_eq!(Request::decode(&trailing), None);
    }
}
