//! The `desktop/settings` protocol (PROTOCOL.md): a 16-byte header and a UTF-8 body, one reply per request, in
//! order, and events for a connection that asked to watch.
use alloc::{string::String, vec::Vec};

pub const REQUEST: &[u8; 4] = b"STQ1";
pub const REPLY: &[u8; 4] = b"STA1";
pub const EVENT: &[u8; 4] = b"STE1";
pub const HEADER_BYTES: usize = 16;
/// The most a body may be: every key's description fits with room to spare.
pub const MAX_BODY: usize = 8 << 10;

pub mod op {
    pub const DESCRIBE: u32 = 1;
    pub const GET: u32 = 2;
    pub const SET: u32 = 3;
    pub const RESET: u32 = 4;
    pub const WATCH: u32 = 5;
    pub const GRANTS: u32 = 6;
    pub const GRANT: u32 = 7;
    pub const APP_ACCESS: u32 = 10;
    pub const REVOKE: u32 = 8;
    pub const WALLPAPER: u32 = 9;
}

pub mod status {
    pub const DONE: i32 = 0;
    /// A connection that may only read asked to change something.
    pub const DENIED: i32 = -1;
    /// No such key on this machine.
    pub const UNKNOWN: i32 = -2;
    /// The key's owner refused the change, or isn't answering. Nothing was saved.
    pub const FAILED: i32 = -5;
    /// The value isn't one the key may hold, or the request is malformed.
    pub const INVALID: i32 = -22;
}

/// A request, a reply or an event, by its magic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub magic: [u8; 4],
    /// A request's operation, or a reply's status.
    pub word: i32,
    pub id: u64,
    pub body: String,
}

impl Message {
    pub fn request(op: u32, id: u64, body: &str) -> Self {
        Self { magic: *REQUEST, word: op as i32, id, body: String::from(body) }
    }
    pub fn reply(status: i32, id: u64, body: &str) -> Self {
        Self { magic: *REPLY, word: status, id, body: String::from(body) }
    }
    pub fn event(body: &str) -> Self {
        Self { magic: *EVENT, word: 0, id: 0, body: String::from(body) }
    }
    pub fn encode(&self) -> Vec<u8> {
        let body = &self.body.as_bytes()[..self.body.len().min(MAX_BODY)];
        let mut bytes = Vec::with_capacity(HEADER_BYTES + body.len());
        bytes.extend_from_slice(&self.magic);
        bytes.extend_from_slice(&self.word.to_le_bytes());
        bytes.extend_from_slice(&self.id.to_le_bytes());
        bytes.extend_from_slice(body);
        bytes
    }
    /// A message from its bytes and how many handles came with them. None for anything malformed.
    pub fn decode(bytes: &[u8], handles: usize) -> Option<Self> {
        if bytes.len() < HEADER_BYTES || bytes.len() > HEADER_BYTES + MAX_BODY {
            return None;
        }
        let magic: [u8; 4] = bytes[..4].try_into().ok()?;
        if ![REQUEST, REPLY, EVENT].contains(&&magic) {
            return None;
        }
        let word = i32::from_le_bytes(bytes[4..8].try_into().ok()?);
        let file = magic == *REQUEST && word as u32 == op::WALLPAPER;
        if handles != usize::from(file) || file && bytes.len() != HEADER_BYTES {return None}
        let id = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
        let body = String::from(core::str::from_utf8(&bytes[HEADER_BYTES..]).ok()?);
        Some(Self { magic, word, id, body })
    }
}

/// A key as Describe tells it: one line, `NAME<TAB>KIND<TAB>VALUE<TAB>DEFAULT`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Described {
    pub name: String,
    pub kind: crate::keys::Kind,
    pub value: String,
    pub default: String,
}
impl Described {
    pub fn line(&self) -> String {
        alloc::format!("{}\t{}\t{}\t{}", self.name, self.kind.describe(), self.value, self.default)
    }
    pub fn parse(line: &str) -> Option<Self> {
        let mut fields = line.split('\t');
        let name = String::from(fields.next()?);
        let kind = crate::keys::Kind::parse(fields.next()?)?;
        let value = String::from(fields.next()?);
        let default = String::from(fields.next()?);
        Some(Self { name, kind, value, default })
    }
    /// Whether it has been changed from its default.
    pub fn changed(&self) -> bool {
        self.value != self.default
    }
}

/// A Describe reply's keys. Lines this version can't read are left out.
pub fn described(body: &str) -> Vec<Described> {
    body.lines().filter_map(Described::parse).collect()
}

/// A `KEY VALUE` body: a Set's, and a Watch event's.
pub fn pair(body: &str) -> Option<(&str, &str)> {
    body.split_once(' ')
}
