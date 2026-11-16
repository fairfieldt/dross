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
//! `OPEN`, id, status, with no handle. `open NAME ARGUMENT` adds, after the command, a u16 length and the argument (an
//! app that takes one: the browser's start page); a request without one ends at the command, as before. A close may
//! carry one too: `force` (the shell's `close -f`), to end the app at once rather than ask its windows.
//! A grant may carry one too: where the program came from, for the question put to the user, as `KIND ADDRESS CHAIN`:
//! KIND `ssh` (an SSH login; ADDRESS is where it came from), `terminal` (the desktop's terminal) or `other`, ADDRESS `-`
//! when there is none, and CHAIN the program's name and its parents', nearest first, joined by commas
//! (`ssh 192.168.0.12 wifi,sh,dropbear`). unixd says this from what it knows of its processes; it is shown, never
//! trusted. A grant without one ends at the command, as before.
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
/// The longest argument an `open` can carry.
pub const MAX_ARGUMENT: usize = 1024;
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
    /// For an `open`: what the app is given to start with; for a `close`, `force`; for a grant, where the program came
    /// from (`Origin`); or empty.
    pub argument: String,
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
        if !self.argument.is_empty() {
            let bytes = &self.argument.as_bytes()[..self.argument.len().min(MAX_ARGUMENT)];
            out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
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
        let mut argument = String::new();
        if at < bytes.len() {
            let length = u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().unwrap()) as usize;
            let value = bytes.get(at + 2..at + 2 + length).filter(|_| (1..=MAX_ARGUMENT).contains(&length))?;
            // An origin has its three words; an argument has no spaces.
            let first = if kind == Kind::Grant { 0x20 } else { 0x21 };
            argument = value.iter().all(|b| (first..0x7f).contains(b)).then(|| String::from_utf8_lossy(value).into_owned())?;
            if kind == Kind::Grant && Origin::parse(&argument).is_none() {
                return None;
            }
            at += 2 + length;
        }
        (at == bytes.len() && !reach.is_empty()).then(|| Self {
            kind,
            id: u64::from_le_bytes(bytes[4..12].try_into().unwrap()),
            pid: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            reach,
            command,
            argument,
        })
    }
}

/// Where a program asking for a grant came from, as unixd says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub kind: OriginKind,
    /// Where an SSH login came from.
    pub address: Option<String>,
    /// The program's name and its parents', nearest first.
    pub chain: Vec<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OriginKind {
    Ssh,
    Terminal,
    Other,
}
impl Origin {
    pub fn parse(text: &str) -> Option<Self> {
        let mut words = text.split(' ');
        let kind = match words.next()? {
            "ssh" => OriginKind::Ssh,
            "terminal" => OriginKind::Terminal,
            "other" => OriginKind::Other,
            _ => return None,
        };
        let address = match words.next()? {
            "-" => None,
            address => Some(String::from(address)),
        };
        let chain: Vec<String> = words.next()?.split(',').map(String::from).collect();
        (words.next().is_none() && chain.iter().all(|name| !name.is_empty())).then_some(Self { kind, address, chain })
    }
    pub fn text(&self) -> String {
        let kind = match self.kind {
            OriginKind::Ssh => "ssh",
            OriginKind::Terminal => "terminal",
            OriginKind::Other => "other",
        };
        alloc::format!("{kind} {} {}", self.address.as_deref().unwrap_or("-"), self.chain.join(","))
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

/// The user's standing answers, a line each, kept by settingsd: `shell microphone allow`.
/// Programs started from a shell all run as one user, so the grant is for the shell as a whole.
pub mod standing {
    use alloc::{format, string::String};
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
    use alloc::vec;
    #[test]
    fn requests_round_trip_and_reject_what_cannot_be_shown() {
        let request = Request { kind: Kind::Grant, id: 7, pid: 412, reach: "microphone".into(), command: "mic-level".into(), argument: String::new() };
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
        let request = Request { kind: Kind::Open, id: 3, pid: 9, reach: "quake".into(), command: "sh".into(), argument: String::new() };
        let bytes = request.encode();
        assert_eq!(&bytes[..4], b"OPEN");
        assert_eq!(Request::decode(&bytes), Some(request));
        assert_eq!(decode_reply(&open_reply(3, 0)), Some((3, 0)));
    }

    #[test]
    fn an_open_may_carry_an_argument_and_nothing_else_may() {
        let url = String::from("https://example.com/a?b=c");
        let request = Request { kind: Kind::Open, id: 4, pid: 9, reach: "browser".into(), command: "sh".into(), argument: url.clone() };
        let bytes = request.encode();
        assert_eq!(Request::decode(&bytes).map(|r| r.argument), Some(url));
        // Without one the request is as before, so a launcher that doesn't know arguments still reads it.
        let plain = Request { argument: String::new(), ..request.clone() }.encode();
        assert_eq!(&bytes[..plain.len()], &plain[..]);
        // A close carries one too (`force`); a grant only its origin; spaces, controls, an empty or cut-off argument are
        // refused.
        let close = Request { kind: Kind::Close, argument: "force".into(), ..request.clone() };
        assert_eq!(Request::decode(&close.encode()), Some(close));
        let grant = Request { kind: Kind::Grant, ..request.clone() }.encode();
        assert_eq!(Request::decode(&grant), None);
        for bad in ["a b", "a\nb"] {
            assert_eq!(Request::decode(&Request { argument: bad.into(), ..request.clone() }.encode()), None);
        }
        let mut empty = plain.clone();
        empty.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(Request::decode(&empty), None);
        assert_eq!(Request::decode(&bytes[..bytes.len() - 1]), None);
    }
    #[test]
    fn a_grant_may_say_where_it_came_from() {
        let origin = Origin { kind: OriginKind::Ssh, address: Some("192.168.0.12".into()), chain: vec!["wifi".into(), "sh".into(), "dropbear".into()] };
        assert_eq!(origin.text(), "ssh 192.168.0.12 wifi,sh,dropbear");
        assert_eq!(Origin::parse(&origin.text()), Some(origin.clone()));
        let request = Request { kind: Kind::Grant, id: 5, pid: 9, reach: "wifi".into(), command: "wifi".into(), argument: origin.text() };
        let decoded = Request::decode(&request.encode()).unwrap();
        assert_eq!(Origin::parse(&decoded.argument), Some(origin));
        let terminal = Origin::parse("terminal - mic-level,sh").unwrap();
        assert_eq!((terminal.kind, terminal.address, terminal.chain.len()), (OriginKind::Terminal, None, 2));
        for bad in ["", "ssh", "ssh -", "web - a", "ssh - a,,b", "ssh - a b", "other - a\nb"] {
            let request = Request { argument: bad.into(), ..request.clone() };
            assert_eq!(Request::decode(&request.encode()).filter(|r| !r.argument.is_empty()), None, "{bad:?}");
        }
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
