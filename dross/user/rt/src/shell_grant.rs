//! Requests from the Unix personality for a service on behalf of a program started from a shell.
//!
//! A Linux program has no bootstrap and so no service connections. When it opens a device node that stands
//! for a reach (`/dev/microphone`), unixd asks the user's session on one init-wired channel (`unix-grants`): the
//! launcher decides, by a standing grant in the user's settings or by asking, and answers with the same
//! connection it gives an application whose catalog line has that reach. unixd holds no broker view.
//!
//! Request: `GRNT`, id u64, pid u32, reach length u8, reach, command length u8, command.
//! Reply: `GRNT`, id u64, status i32 (0 or a native Error), with the connection as its one handle when 0.
//!
//! The shell's `open NAME` (/dev/open/NAME) asks on the same channel: `OPEN`, then the same fields with the app's
//! catalog name in place of the reach. The launcher starts it in the user's session as a click would, and replies
//! `OPEN`, id, status, with no handle.
//! The id pairs a reply with its request: a reply to an abandoned request is discarded by its id.
extern crate alloc;
use alloc::{string::String, vec::Vec};

const MAGIC: &[u8; 4] = b"GRNT";
const OPEN: &[u8; 4] = b"OPEN";
/// The shell's `close NAME` (/dev/close/NAME): `CLOS`, the same fields, answered as an `OPEN` is.
const CLOSE: &[u8; 4] = b"CLOS";

/// What a request asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A reach's service connection (`reach` is the reach word).
    Grant,
    /// To start an app in the user's session (`reach` is its catalog name).
    Open,
    /// To close an app running in the user's session (`reach` is its catalog name).
    Close,
}
pub const MAX_NAME: usize = 64;
/// How long the asker waits for the user.
pub const ANSWER_MS: u64 = 30_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub kind: Kind,
    pub id: u64,
    pub pid: u32,
    /// A reach word, as in an application's catalog line.
    pub reach: String,
    /// What the program calls itself: shown to the user, never trusted.
    pub command: String,
}
impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::from(&(match self.kind { Kind::Open => OPEN, Kind::Close => CLOSE, Kind::Grant => MAGIC })[..]);
        out.extend_from_slice(&self.id.to_le_bytes());
        out.extend_from_slice(&self.pid.to_le_bytes());
        for text in [&self.reach, &self.command] {
            let bytes = &text.as_bytes()[..text.len().min(MAX_NAME)];
            out.push(bytes.len() as u8);
            out.extend_from_slice(bytes);
        }
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let kind = match bytes.get(..4) {
            Some(magic) if magic == MAGIC => Kind::Grant,
            Some(magic) if magic == OPEN => Kind::Open,
            Some(magic) if magic == CLOSE => Kind::Close,
            _ => return None,
        };
        if bytes.len() < 16 {
            return None;
        }
        let mut at = 16;
        let mut text = || {
            let length = *bytes.get(at)? as usize;
            let value = bytes.get(at + 1..at + 1 + length).filter(|_| length <= MAX_NAME)?;
            at += 1 + length;
            // Printable ASCII only: this is shown to the user.
            value.iter().all(|b| (0x20..0x7f).contains(b)).then(|| String::from_utf8_lossy(value).into_owned())
        };
        let (reach, command) = (text()?, text()?);
        (at == bytes.len() && !reach.is_empty()).then(|| Self {
            kind,
            id: u64::from_le_bytes(bytes[4..12].try_into().unwrap()),
            pid: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            reach,
            command,
        })
    }
}

pub fn reply(id: u64, status: i32) -> [u8; 16] {
    let mut out = [0; 16];
    out[..4].copy_from_slice(MAGIC);
    out[4..12].copy_from_slice(&id.to_le_bytes());
    out[12..].copy_from_slice(&status.to_le_bytes());
    out
}
/// The reply to an `OPEN` request: its id and status, with no handle.
pub fn open_reply(id: u64, status: i32) -> [u8; 16] {
    let mut out = reply(id, status);
    out[..4].copy_from_slice(OPEN);
    out
}
/// A reply's id and status, of either kind.
pub fn decode_reply(bytes: &[u8]) -> Option<(u64, i32)> {
    (bytes.len() == 16 && (&bytes[..4] == MAGIC || &bytes[..4] == OPEN)).then(|| {
        (u64::from_le_bytes(bytes[4..12].try_into().unwrap()), i32::from_le_bytes(bytes[12..].try_into().unwrap()))
    })
}

/// The user's standing answers, a line each in their settings: `shell microphone allow`.
/// Programs started from a shell all run as one user, so the grant is for the shell as a whole.
pub mod standing {
    use alloc::{format, string::String};
    pub const DIRECTORY: &str = ".oscar";
    pub const PATH: &str = ".oscar/permissions";
    pub const MAX_BYTES: usize = 16 << 10;
    pub fn allows(text: &str, reach: &str) -> bool {
        text.lines().any(|line| line.split_whitespace().eq(["shell", reach, "allow"]))
    }
    /// The file with the grant added. Other lines are kept as they are.
    pub fn allow(text: &str, reach: &str) -> String {
        if allows(text, reach) {
            return String::from(text);
        }
        let separator = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
        format!("{text}{separator}shell {reach} allow\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requests_round_trip_and_reject_what_cannot_be_shown() {
        let request = Request { kind: Kind::Grant, id: 7, pid: 412, reach: "microphone".into(), command: "mic-level".into() };
        let bytes = request.encode();
        assert_eq!(Request::decode(&bytes), Some(request.clone()));
        assert_eq!(Request::decode(&bytes[..bytes.len() - 1]), None);
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(Request::decode(&longer), None);
        let mut control = bytes.clone();
        *control.last_mut().unwrap() = b'\n';
        assert_eq!(Request::decode(&control), None);
        let long = Request { command: "x".repeat(200), ..request.clone() };
        assert_eq!(Request::decode(&long.encode()).unwrap().command.len(), MAX_NAME);
        assert_eq!(Request::decode(&Request { reach: String::new(), ..request }.encode()), None);
        assert_eq!(Request::decode(b"GRNX"), None);
    }
    #[test]
    fn open_requests_name_an_app_and_are_answered_by_id() {
        let request = Request { kind: Kind::Open, id: 3, pid: 9, reach: "quake".into(), command: "sh".into() };
        let bytes = request.encode();
        assert_eq!(&bytes[..4], b"OPEN");
        assert_eq!(Request::decode(&bytes), Some(request));
        assert_eq!(decode_reply(&open_reply(3, 0)), Some((3, 0)));
    }
    #[test]
    fn replies_carry_the_request_id() {
        assert_eq!(decode_reply(&reply(9, -4)), Some((9, -4)));
        assert_eq!(decode_reply(&reply(9, 0)[..15]), None);
    }
    #[test]
    fn a_standing_grant_is_one_exact_line() {
        assert!(!standing::allows("", "microphone"));
        assert!(!standing::allows("shell camera allow\nshell microphone deny\nshell microphone allowed\n", "microphone"));
        let text = standing::allow("timezone UTC", "microphone");
        assert_eq!(text, "timezone UTC\nshell microphone allow\n");
        assert!(standing::allows(&text, "microphone") && !standing::allows(&text, "camera"));
        assert_eq!(standing::allow(&text, "microphone"), text);
    }
}
