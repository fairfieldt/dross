//! Init's in-memory deployment store (`files-image` in init.conf): uploaded programs and the small files
//! beside them survive the transport's restart. Each path keeps its current bytes and one previous build for
//! rollback, with the `.source` build record carried by the upload. Paths are only accepted below one of the
//! configured prefixes (the same rules as `files-directory`), and a put is verified before it replaces anything.
use crate::files::Image;
use alloc::{string::String, vec::Vec};
use dross_abi::{rights, vm};
use dross_rt::{
    Handle,
    deploy::{self, Op, Request, Reply, status},
    owned::{Memory, OwnedHandle},
    sync::Mutex,
    sys,
};
use sha2::Digest;

/// One accepted file: image bytes in a page-rounded Memory object, the exact byte length, and its record.
struct Stored {
    memory: Memory,
    length: u64,
    sha256: [u8; 32],
    record: Option<Vec<u8>>,
}

struct Entry {
    path: String,
    current: Stored,
    previous: Option<Stored>,
    touched: u64,
}

struct Table {
    prefixes: Vec<String>,
    entries: Vec<Entry>,
    sequence: u64,
}

static TABLE: Mutex<Table> = Mutex::new(Table { prefixes: Vec::new(), entries: Vec::new(), sequence: 1 });

/// `files-image CHANNEL PREFIX...`: saves the store's routes and starts the channel's receiver thread.
pub fn add(channel: Handle, prefixes: &[&str]) -> bool {
    if prefixes.is_empty() || !prefixes.iter().all(|p| deploy::valid_prefix(p)) {
        return false;
    }
    {
        let mut table = TABLE.lock();
        if prefixes.iter().any(|p| {
            table.prefixes.iter().any(|existing| {
                existing == p
                    || existing.strip_prefix(*p).is_some_and(|rest| rest.starts_with('/'))
                    || p.strip_prefix(existing.as_str()).is_some_and(|rest| rest.starts_with('/'))
            })
        }) {
            return false;
        }
        for p in prefixes {
            table.prefixes.push(String::from(*p));
        }
    }
    match dross_rt::thread::spawn(u64::MAX, move || serve(channel)) {
        Ok(thread) => {
            let _ = sys::close(thread);
            true
        }
        Err(_) => false,
    }
}

/// Whether a path belongs to the store's prefixes, for `files::Source`.
pub fn covers_path(path: &str) -> bool {
    deploy::allowed_path(&TABLE.lock().prefixes, path)
}

/// Whether a files provider rooted at `prefix` has a matching store route.
pub fn serves_prefix(prefix: &str) -> bool {
    TABLE.lock().prefixes.iter().any(|p| p == prefix)
}

/// A current uploaded image, duplicated for one launch.
pub fn image(path: &str) -> Option<Image> {
    let table = TABLE.lock();
    let entry = table.entries.iter().find(|e| e.path == path)?;
    let memory = entry.current.memory.try_duplicate(rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE).ok()?;
    Some(Image::from_memory(memory, entry.current.length))
}

/// A stored file served to a read-only files provider: image bytes stay in a Memory object,
/// while a tiny build record is served from memory as bytes.
pub enum Content {
    Memory(Memory, u64),
    Bytes(Vec<u8>),
}

impl Content {
    pub fn len(&self) -> u64 {
        match self {
            Self::Memory(_, length) => *length,
            Self::Bytes(bytes) => bytes.len() as u64,
        }
    }

    /// Copies at most `count` bytes from `offset`; an offset past the end is an empty read.
    pub fn read(&self, offset: u64, count: usize) -> Option<Vec<u8>> {
        let length = self.len();
        if offset >= length || count == 0 {
            return Some(Vec::new());
        }
        let start = usize::try_from(offset).ok()?;
        let end = usize::try_from(offset.checked_add(count as u64)?.min(length)).ok()?;
        let mut out = Vec::new();
        out.try_reserve_exact(end - start).ok()?;
        match self {
            Self::Bytes(bytes) => out.extend_from_slice(&bytes[start..end]),
            Self::Memory(memory, length) => {
                let backing = length.checked_next_multiple_of(4096)?;
                let map = memory.map(0, backing, vm::READ).ok()?;
                // SAFETY: `backing` covers the whole file, and `end <= length`.
                out.extend_from_slice(unsafe { &core::slice::from_raw_parts(map.as_ptr(), end as usize)[start..end] });
                map.unmap().ok()?;
            }
        }
        Some(out)
    }
}

/// A read-only file below the store's prefixes. `path.source` is the record carried beside `path`.
pub fn content(path: &str) -> Option<Content> {
    let table = TABLE.lock();
    if let Some(base) = path.strip_suffix(".source") {
        if !deploy::allowed_path(&table.prefixes, base) {
            return None;
        }
        let entry = table.entries.iter().find(|e| e.path == base)?;
        let record = entry.current.record.clone()?;
        return Some(Content::Bytes(record));
    }
    if !deploy::allowed_path(&table.prefixes, path) {
        return None;
    }
    let entry = table.entries.iter().find(|e| e.path == path)?;
    let memory = entry.current.memory.try_duplicate(rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE).ok()?;
    Some(Content::Memory(memory, entry.current.length))
}

/// The record sent beside the current image, in `NAME.source`'s format.
pub fn source_record(path: &str) -> Option<(String, u64)> {
    let table = TABLE.lock();
    let entry = table.entries.iter().find(|e| e.path == path)?;
    deploy::parse_record(entry.current.record.as_deref()?)
}

fn serve(channel: Handle) {
    let mut bytes = alloc::vec![0u8; 1024];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    loop {
        let (n, count) = match sys::channel_read(channel, &mut bytes, &mut handles, dross_rt::FOREVER) {
            Ok(result) => result,
            Err(dross_rt::Error::PeerClosed) => return,
            Err(_) => continue,
        };
        // Every published attachment is owned here, including on malformed requests; dropping
        // the slots closes whichever the request did not adopt.
        let mut owned: [Option<OwnedHandle>; dross_abi::MSG_HANDLES] =
            core::array::from_fn(|i| (i < count).then(|| unsafe { OwnedHandle::from_raw(handles[i]) }));
        let reply = handle(&bytes[..n], &mut owned[..count]);
        drop(owned);
        let _ = sys::channel_write(channel, &reply.encode(), &[]);
    }
}

fn handle(bytes: &[u8], raw: &mut [Option<OwnedHandle>]) -> Reply {
    let Some(request) = Request::decode(bytes) else {
        return Reply { id: 0, status: status::INVALID, changed: false };
    };
    let id = request.id;
    let (code, changed) = match request.op {
        Op::Put => {
            if raw.len() != 1 {
                (status::INVALID, false)
            } else if let Some(owned) = raw[0].take() {
                match owned.try_into_memory() {
                    Ok(memory) => match put(&request, memory) {
                        Ok(changed) => (status::OK, changed),
                        Err(code) => (code, false),
                    },
                    Err(_) => (status::INVALID, false),
                }
            } else {
                (status::INVALID, false)
            }
        }
        Op::Rollback => {
            if raw.iter().any(|h| h.is_some()) {
                (status::INVALID, false)
            } else {
                match rollback(&request.path) {
                    Ok(()) => (status::OK, true),
                    Err(code) => (code, false),
                }
            }
        }
        Op::Remove => {
            if raw.iter().any(|h| h.is_some()) {
                (status::INVALID, false)
            } else {
                match remove(&request.path) {
                    Ok(changed) => (status::OK, changed),
                    Err(code) => (code, false),
                }
            }
        }
    };
    Reply { id, status: code, changed: if code == status::OK { changed } else { false } }
}

fn put(request: &Request, memory: Memory) -> Result<bool, i32> {
    if request.image_len == 0 || request.image_len > deploy::MAX_IMAGE {
        return Err(status::TOO_LARGE);
    }
    let record = match request.record.as_deref() {
        Some(bytes) => {
            if deploy::parse_record(bytes).is_none() {
                return Err(status::INVALID);
            }
            Some(bytes.to_vec())
        }
        None => None,
    };
    // Validate before mapping or storing.
    if !deploy::allowed_path(&TABLE.lock().prefixes, &request.path) {
        return Err(status::INVALID);
    }
    let backing = request.image_len.checked_next_multiple_of(4096).ok_or(status::TOO_LARGE)?;
    let size = memory.size().map_err(|_| status::INVALID)?;
    if size != backing {
        return Err(status::INVALID);
    }
    let len = usize::try_from(request.image_len).map_err(|_| status::TOO_LARGE)?;
    let map = memory.map(0, backing, vm::READ).map_err(|_| status::FAILED)?;
    // SAFETY: the private mapping is exactly `backing` bytes and stays live across the hash.
    let digest: [u8; 32] = sha2::Sha256::digest(unsafe { core::slice::from_raw_parts(map.as_ptr(), len) }).into();
    map.unmap().map_err(|_| status::FAILED)?;
    if digest != request.sha256 {
        return Err(status::BAD_HASH);
    }
    let mut table = TABLE.lock();
    if !deploy::allowed_path(&table.prefixes, &request.path) {
        return Err(status::INVALID);
    }
    let seq = table.sequence;
    if let Some(index) = table.entries.iter().position(|e| e.path == request.path) {
        if table.entries[index].current.length == request.image_len
            && table.entries[index].current.sha256 == request.sha256
        {
            // Same bytes: only a newer record changes what the path says about them.
            if let Some(record) = record {
                table.entries[index].current.record = Some(record);
            }
            return Ok(false);
        }
        let old_previous = table.entries[index].previous.as_ref().map_or(0, |p| p.length);
        let total = total_bytes(&table);
        let projected = total.saturating_sub(old_previous).saturating_add(request.image_len);
        if projected > deploy::MAX_TOTAL_BYTES {
            let previous: Vec<Option<(u64, u64)>> = table.entries.iter()
                .map(|e| e.previous.as_ref().map(|p| (e.touched, p.length))).collect();
            let Some(plan) = deploy::trim_plan(&previous, Some(index), projected - deploy::MAX_TOTAL_BYTES) else {
                return Err(status::FULL);
            };
            for dropped in plan {
                table.entries[dropped].previous = None;
            }
        }
        let new = Stored { memory, length: request.image_len, sha256: request.sha256, record };
        let old = core::mem::replace(&mut table.entries[index].current, new);
        table.entries[index].previous = Some(old);
        table.entries[index].touched = seq;
        table.sequence = seq.saturating_add(1);
        Ok(true)
    } else {
        if table.entries.len() >= deploy::MAX_ENTRIES {
            return Err(status::FULL);
        }
        let total = total_bytes(&table);
        let projected = total.saturating_add(request.image_len);
        if projected > deploy::MAX_TOTAL_BYTES {
            let previous: Vec<Option<(u64, u64)>> = table.entries.iter()
                .map(|e| e.previous.as_ref().map(|p| (e.touched, p.length))).collect();
            let Some(plan) = deploy::trim_plan(&previous, None, projected - deploy::MAX_TOTAL_BYTES) else {
                return Err(status::FULL);
            };
            for dropped in plan {
                table.entries[dropped].previous = None;
            }
        }
        let stored = Stored { memory, length: request.image_len, sha256: request.sha256, record };
        table.entries.push(Entry { path: request.path.clone(), current: stored, previous: None, touched: seq });
        table.sequence = seq.saturating_add(1);
        Ok(true)
    }
}

fn total_bytes(table: &Table) -> u64 {
    table
        .entries
        .iter()
        .map(|e| e.current.length + e.previous.as_ref().map_or(0, |p| p.length))
        .sum()
}

fn rollback(path: &str) -> Result<(), i32> {
    let mut table = TABLE.lock();
    if !deploy::allowed_path(&table.prefixes, path) {
        return Err(status::INVALID);
    }
    let seq = table.sequence;
    {
        let Some(entry) = table.entries.iter_mut().find(|e| e.path == path) else {
            return Err(status::NOT_FOUND);
        };
        let Some(previous) = entry.previous.take() else {
            return Err(status::NOT_FOUND);
        };
        entry.current = previous;
        entry.touched = seq;
    }
    table.sequence = seq.saturating_add(1);
    Ok(())
}

fn remove(path: &str) -> Result<bool, i32> {
    let mut table = TABLE.lock();
    if !deploy::allowed_path(&table.prefixes, path) {
        return Err(status::INVALID);
    }
    let before = table.entries.len();
    table.entries.retain(|e| e.path != path);
    Ok(table.entries.len() != before)
}
