//! Wire protocol for init's in-memory deployment store (`files-image`): the transport service
//! sends uploaded images and small files with their build record, or rolls one back or removes it.
//! Requests are one channel message; an image's bytes arrive as one attached `Memory` handle.
//! The same fixed status values are carried back to the host transport.
use alloc::{string::String, vec::Vec};

pub const MAGIC: &[u8; 4] = b"DQUP";
pub const REPLY_MAGIC: &[u8; 4] = b"DQUI";
pub const HEADER_BYTES: usize = 56;
pub const REPLY_BYTES: usize = 16;
/// One uploaded image or file's largest accepted length. The 68040 desktop programs are larger
/// than 4 MiB and the guest has 128 MiB; current plus one previous per path stay under the total.
pub const MAX_IMAGE: u64 = 8 << 20;
pub const MAX_PATH: usize = 255;
pub const MAX_RECORD: usize = 256;
pub const MAX_TOTAL_BYTES: u64 = 48 << 20;
pub const MAX_ENTRIES: usize = 16;

pub mod status {
    pub const OK: i32 = 0;
    pub const INVALID: i32 = -1;
    pub const TOO_LARGE: i32 = -2;
    pub const BAD_HASH: i32 = -3;
    pub const NOT_FOUND: i32 = -4;
    pub const FULL: i32 = -5;
    pub const FAILED: i32 = -6;
}

/// A `files-image` prefix: absolute, no trailing slash, and no empty, dot or parent component.
pub fn valid_prefix(prefix: &str) -> bool {
    prefix.starts_with('/')
        && prefix.len() > 1
        && !prefix.ends_with('/')
        && !prefix[1..].split('/').any(|part| matches!(part, "" | "." | "..") || part.contains('\0'))
}

/// Whether `path` is below one of the configured prefixes with only ordinary relative components.
/// A `.source` suffix is reserved for the record carried beside an image, never uploaded as a file.
pub fn allowed_path(prefixes: &[String], path: &str) -> bool {
    if path.is_empty() || path.len() > MAX_PATH || path.ends_with(".source") || path.contains('\0') {
        return false;
    }
    prefixes.iter().any(|prefix| {
        path.strip_prefix(prefix.as_str()).is_some_and(|rest| {
            rest.starts_with('/')
                && rest.len() > 1
                && rest[1..]
                    .split('/')
                    .all(|part| !part.is_empty() && !matches!(part, "." | "..") && !part.contains('\0'))
        })
    })
}

/// A `NAME.source` record's commit and shipped seconds (the format tools/ship.py writes).
pub fn parse_record(bytes: &[u8]) -> Option<(String, u64)> {
    let text = core::str::from_utf8(bytes).ok()?;
    let (sha, time) = text.trim().split_once(' ')?;
    if sha.is_empty() || !sha.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    Some((String::from(sha), time.parse().ok()?))
}

/// Indices of previous builds to drop, oldest first, to free at least `need` bytes. `previous`
/// holds `(touched, length)` for each entry that still has a previous build; `exclude` is the
/// entry being replaced, whose old previous is already discarded. None if even dropping every
/// other previous is not enough; current images are never chosen.
pub fn trim_plan(previous: &[Option<(u64, u64)>], exclude: Option<usize>, need: u64) -> Option<Vec<usize>> {
    let mut candidates: Vec<(u64, usize, u64)> = Vec::new();
    for (index, item) in previous.iter().enumerate() {
        if Some(index) != exclude && let Some((touched, length)) = item {
            candidates.push((*touched, index, *length));
        }
    }
    candidates.sort_by_key(|&(touched, index, _)| (touched, index));
    let mut plan = Vec::new();
    let mut freed = 0u64;
    for (_, index, length) in candidates {
        if freed >= need {
            break;
        }
        plan.push(index);
        freed = freed.saturating_add(length);
    }
    (freed >= need).then_some(plan)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Put = 1,
    Rollback = 2,
    Remove = 3,
}

impl Op {
    fn from_byte(b: u8) -> Option<Self> {
        match b {
            1 => Some(Self::Put),
            2 => Some(Self::Rollback),
            3 => Some(Self::Remove),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: u32,
    pub op: Op,
    pub path: String,
    pub record: Option<Vec<u8>>,
    pub image_len: u64,
    pub sha256: [u8; 32],
}

impl Request {
    /// Encodes a put with bytes, or a rollback/remove with an empty image description.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let path = self.path.as_bytes();
        let record = self.record.as_deref().filter(|r| !r.is_empty()).unwrap_or(&[]);
        if path.is_empty()
            || path.len() > MAX_PATH
            || path.contains(&0)
            || record.len() > MAX_RECORD
            || self.image_len > MAX_IMAGE
            || core::str::from_utf8(path).is_err()
        {
            return None;
        }
        let total = HEADER_BYTES + path.len() + record.len();
        let mut out = Vec::new();
        out.try_reserve_exact(total).ok()?;
        out.resize(total, 0);
        out[..4].copy_from_slice(MAGIC);
        out[4..8].copy_from_slice(&self.id.to_le_bytes());
        out[8] = self.op as u8;
        out[9] = u8::from(!record.is_empty());
        out[10..12].copy_from_slice(&(path.len() as u16).to_le_bytes());
        out[12..14].copy_from_slice(&(record.len() as u16).to_le_bytes());
        out[16..24].copy_from_slice(&self.image_len.to_le_bytes());
        out[24..56].copy_from_slice(&self.sha256);
        out[HEADER_BYTES..HEADER_BYTES + path.len()].copy_from_slice(path);
        out[HEADER_BYTES + path.len()..].copy_from_slice(record);
        Some(out)
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < HEADER_BYTES || &bytes[..4] != MAGIC || bytes[14..16] != [0, 0] {
            return None;
        }
        let id = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
        let op = Op::from_byte(bytes[8])?;
        let flags = bytes[9];
        if flags & !1 != 0 {
            return None;
        }
        let path_len = usize::from(u16::from_le_bytes(bytes[10..12].try_into().ok()?));
        let record_len = usize::from(u16::from_le_bytes(bytes[12..14].try_into().ok()?));
        if path_len == 0 || path_len > MAX_PATH || record_len > MAX_RECORD || (flags == 0) != (record_len == 0) {
            return None;
        }
        if bytes.len() != HEADER_BYTES + path_len + record_len {
            return None;
        }
        let image_len = u64::from_le_bytes(bytes[16..24].try_into().ok()?);
        if image_len > MAX_IMAGE {
            return None;
        }
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(&bytes[24..56]);
        let path = core::str::from_utf8(&bytes[HEADER_BYTES..HEADER_BYTES + path_len]).ok()?;
        if path.as_bytes().contains(&0) || path.ends_with(".source") {
            return None;
        }
        let record = if record_len == 0 {
            None
        } else {
            Some(bytes[HEADER_BYTES + path_len..].to_vec())
        };
        if op != Op::Put && (image_len != 0 || format_has_sha(&sha256) || record.is_some()) {
            return None;
        }
        Some(Self { id, op, path: String::from(path), record, image_len, sha256 })
    }
}

fn format_has_sha(sha: &[u8; 32]) -> bool {
    sha.iter().any(|&b| b != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub id: u32,
    pub status: i32,
    /// The put changed the stored bytes (rather than matching what was current).
    pub changed: bool,
}

impl Reply {
    pub fn encode(&self) -> [u8; REPLY_BYTES] {
        let mut out = [0u8; REPLY_BYTES];
        out[..4].copy_from_slice(REPLY_MAGIC);
        out[4..8].copy_from_slice(&self.id.to_le_bytes());
        out[8..12].copy_from_slice(&self.status.to_le_bytes());
        out[12] = u8::from(self.changed);
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != REPLY_BYTES || &bytes[..4] != REPLY_MAGIC || bytes[13..16] != [0, 0, 0] {
            return None;
        }
        Some(Self {
            id: u32::from_le_bytes(bytes[4..8].try_into().ok()?),
            status: i32::from_le_bytes(bytes[8..12].try_into().ok()?),
            changed: match bytes[12] {
                0 => false,
                1 => true,
                _ => return None,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn paths_and_prefixes_refuse_traversal_and_reserved_records() {
        for prefix in ["/tmp/services", "/oscar"] {
            assert!(valid_prefix(prefix));
        }
        for prefix in ["", "/", "relative", "/tmp/../x", "/tmp//x", "/tmp/x/", "/tmp/./x"] {
            assert!(!valid_prefix(prefix), "{prefix}");
        }
        let prefixes = vec![String::from("/tmp/services"), String::from("/oscar")];
        assert!(allowed_path(&prefixes, "/tmp/services/q800-console"));
        assert!(allowed_path(&prefixes, "/oscar/bin/3/oscar-launcher"));
        for bad in [
            "/tmp/services/../oscar",
            "/tmp/services/./x",
            "/tmp/services/",
            "/tmp/services//x",
            "/tmp/services/x.source",
            "/tmp/services",
            "/etc/passwd",
            "/oscar/../etc/passwd",
            "/tmp/services/a\0b",
        ] {
            assert!(!allowed_path(&prefixes, bad), "{bad:?}");
        }
        assert_eq!(parse_record(b"abc123-dirty 456\n").map(|v| v.1), Some(456));
        assert_eq!(parse_record(b"abc 12\nextra"), None);
        assert_eq!(parse_record(b"abc"), None);
        assert_eq!(parse_record(b"abc nope"), None);
    }

    #[test]
    fn memory_caps_and_previous_trimming_keep_current_images() {
        assert_eq!(MAX_IMAGE, 8 << 20);
        assert_eq!(MAX_TOTAL_BYTES, 48 << 20);
        assert_eq!(MAX_ENTRIES, 16);
        assert!(MAX_IMAGE < MAX_TOTAL_BYTES);
        // Two previous builds: oldest (touched 1) goes first, entry 2 is excluded (being replaced).
        let previous = [Some((5, 10)), Some((1, 20)), Some((3, 30)), None];
        assert_eq!(trim_plan(&previous, Some(2), 15), Some(vec![1]));
        assert_eq!(trim_plan(&previous, Some(2), 25), Some(vec![1, 0]));
        // Only previous builds count; asking for more than they hold fails without a plan.
        assert_eq!(trim_plan(&previous, Some(2), 31), None);
        assert_eq!(trim_plan(&previous, None, 60), Some(vec![1, 2, 0]));
        assert_eq!(trim_plan(&[None, None], None, 1), None);
    }

    #[test]
    fn initctl_request_encode_round_trips() {
        use crate::initctl::{Op as InitOp, Request as InitRequest};
        let list = InitRequest { op: InitOp::List, power_off: false, name: String::new() };
        let bytes = list.encode().unwrap();
        assert_eq!(InitRequest::decode(&bytes), Some(list));
        let restart = InitRequest { op: InitOp::Restart, power_off: false, name: String::from("q800-console") };
        assert_eq!(InitRequest::decode(&restart.encode().unwrap()), Some(restart));
        assert_eq!(InitRequest { op: InitOp::List, power_off: false, name: String::from("x") }.encode(), None);
        assert_eq!(InitRequest { op: InitOp::Restart, power_off: true, name: String::from("x") }.encode(), None);
        assert_eq!(InitRequest { op: InitOp::Restart, power_off: false, name: "a b".into() }.encode(), None);
    }

    #[test]
    fn requests_round_trip_and_reject_damage() {
        let put = Request {
            id: 7,
            op: Op::Put,
            path: String::from("/tmp/services/q800-console"),
            record: Some(b"abc123 456\n".to_vec()),
            image_len: 1234,
            sha256: [9; 32],
        };
        let bytes = put.encode().unwrap();
        assert_eq!(Request::decode(&bytes), Some(put.clone()));
        let rollback = Request { id: 8, op: Op::Rollback, path: String::from("/tmp/services/q800-console"),
            record: None, image_len: 0, sha256: [0; 32] };
        assert_eq!(Request::decode(&rollback.encode().unwrap()), Some(rollback));
        // Wrong magic/length/flag/name/op, trailing bytes and an over-limit image all fail.
        let mut bad = bytes.clone();
        bad[0] = b'X';
        assert_eq!(Request::decode(&bad), None);
        assert_eq!(Request::decode(&bytes[..bytes.len() - 1]), None);
        let mut bad = bytes.clone();
        bad.push(0);
        assert_eq!(Request::decode(&bad), None);
        let mut bad = bytes.clone();
        bad[9] = 2;
        assert_eq!(Request::decode(&bad), None);
        let mut bad = bytes.clone();
        bad[8] = 9;
        assert_eq!(Request::decode(&bad), None);
        let bad_path = Request { path: String::from("/tmp/services/a.source"), record: None, image_len: 0,
            sha256: [0; 32], ..put.clone() };
        assert_eq!(bad_path.encode().and_then(|b| Request::decode(&b)), None);
        let too_large = Request { image_len: MAX_IMAGE + 1, ..put };
        assert_eq!(too_large.encode(), None);
    }

    #[test]
    fn replies_round_trip() {
        let reply = Reply { id: 42, status: status::FULL, changed: false };
        assert_eq!(Reply::decode(&reply.encode()), Some(reply));
        let changed = Reply { id: 1, status: status::OK, changed: true };
        assert_eq!(Reply::decode(&changed.encode()), Some(changed));
        let mut bad = changed.encode();
        bad[12] = 2;
        assert_eq!(Reply::decode(&bad), None);
        assert_eq!(Reply::decode(&bad[..15]), None);
    }
}
