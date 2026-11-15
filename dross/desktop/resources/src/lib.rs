//! The read-only resource service (oscar-resourced): one copy of the files apps share and only read, which they ask
//! for by name through a `resources` reach instead of being given them as boot-image Memory. Names are paths:
//! `ca/roots.pem` (the one CA bundle, desktop/resources/ca-roots.pem), `fonts/NAME` (the image's fonts),
//! `scrawl/en-words.txt`. A file comes back as a read-only memory, mapped, so every program shares its pages.
//!
//! Wire: a request is `RSQ1`, the operation (u32: GET 1, LIST 2), an id (u64) and the name, or for LIST the prefix;
//! the reply is `RSP1`, the id, a status (i32: 0, or a native Error), the length (u64: the file's bytes for GET, the
//! names' for LIST), then for LIST the names, one to a line. A GET's reply carries the memory as its one handle.
#![no_std]
extern crate alloc;
use alloc::{string::String, vec::Vec};

#[cfg(feature = "client")]
pub mod client;

/// What oscar-resourced registers with the broker.
pub const SERVICE: &str = "desktop/resources";
pub const REQUEST: &[u8; 4] = b"RSQ1";
pub const REPLY: &[u8; 4] = b"RSP1";
pub const GET: u32 = 1;
pub const LIST: u32 = 2;
/// The certificate authorities apps trust, as PEM: one bundle for every app (desktop/resources/ca/roots.pem).
pub const CA_ROOTS: &str = "ca/roots.pem";
/// English words, one a line, sorted: Scrawl's spelling.
pub const EN_WORDS: &str = "words/en.txt";
/// The longest name; names are printable ASCII without spaces.
pub const MAX_NAME: usize = 255;
/// Room for a reply's names.
pub const MAX_LIST: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: u32,
    pub id: u64,
    pub name: String,
}
impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::from(&REQUEST[..]);
        out.extend_from_slice(&self.op.to_le_bytes());
        out.extend_from_slice(&self.id.to_le_bytes());
        out.extend_from_slice(self.name.as_bytes());
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.get(..4)? != REQUEST || bytes.len() < 16 || bytes.len() - 16 > MAX_NAME {
            return None;
        }
        let op = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        let name = &bytes[16..];
        if !matches!(op, GET | LIST) || !name.iter().all(|b| (0x21..0x7f).contains(b)) || (op == GET && name.is_empty()) {
            return None;
        }
        Some(Self { op, id: u64::from_le_bytes(bytes[8..16].try_into().unwrap()), name: String::from_utf8_lossy(name).into_owned() })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub id: u64,
    pub status: i32,
    pub length: u64,
    /// For LIST: the names, one to a line.
    pub names: Vec<u8>,
}
impl Reply {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::from(&REPLY[..]);
        out.extend_from_slice(&self.id.to_le_bytes());
        out.extend_from_slice(&self.status.to_le_bytes());
        out.extend_from_slice(&self.length.to_le_bytes());
        out.extend_from_slice(&self.names);
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.get(..4)? != REPLY || bytes.len() < 24 || bytes.len() - 24 > MAX_LIST {
            return None;
        }
        Some(Self {
            id: u64::from_le_bytes(bytes[4..12].try_into().unwrap()),
            status: i32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            length: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
            names: bytes[24..].to_vec(),
        })
    }
    /// A LIST reply's names.
    pub fn listed(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.names).split('\n').filter(|n| !n.is_empty()).map(String::from).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn requests_and_replies_round_trip_and_odd_ones_are_refused() {
        let request = Request { op: GET, id: 7, name: "ca/roots.pem".into() };
        assert_eq!(Request::decode(&request.encode()), Some(request.clone()));
        let list = Request { op: LIST, id: 8, name: "fonts/".into() };
        assert_eq!(Request::decode(&list.encode()), Some(list));
        // No name to get, spaces, an unknown operation, another magic.
        assert_eq!(Request::decode(&Request { name: String::new(), ..request.clone() }.encode()), None);
        assert_eq!(Request::decode(&Request { name: "a b".into(), ..request.clone() }.encode()), None);
        assert_eq!(Request::decode(&Request { op: 9, ..request.clone() }.encode()), None);
        assert_eq!(Request::decode(b"RSQ0\x01\0\0\0\0\0\0\0\0\0\0\0a"), None);
        let reply = Reply { id: 8, status: 0, length: 26, names: b"fonts/A.ttf\nfonts/B.otf\n".to_vec() };
        let back = Reply::decode(&reply.encode()).unwrap();
        assert_eq!(back, reply);
        assert_eq!(back.listed(), vec![String::from("fonts/A.ttf"), String::from("fonts/B.otf")]);
    }
}
