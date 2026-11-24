//! Directory and file capabilities from a filesystem service. A directory reaches only what is below it: paths are
//! relative, with no `..`, and none passes through or ends at a symbolic link. A narrowed directory or file can be
//! handed to another program. Each object has one request/reply reader.
use super::rpc::{Rpc, RpcError};
use super::schema::{PROTOCOL_FILE, PROTOCOL_FILES};
use crate::deadline::Deadline;
use crate::owned::{Memory, Message, OwnedHandle};
use alloc::{string::String, vec::Vec};

/// Results on this interface. They aren't system call errors or Linux error numbers.
pub mod code {
    pub const OK: i32 = 0;
    pub const NOT_FOUND: i32 = 1;
    pub const EXISTS: i32 = 2;
    pub const DENIED: i32 = 3;
    pub const NOT_DIRECTORY: i32 = 4;
    pub const IS_DIRECTORY: i32 = 5;
    pub const NOT_EMPTY: i32 = 6;
    pub const NO_SPACE: i32 = 7;
    pub const INVALID: i32 = 8;
    pub const LIMIT: i32 = 9;
    pub const FAILED: i32 = 10;
    pub const BUSY: i32 = 11;
    pub const TIMED_OUT: i32 = 12;
}
pub mod open_flags {
    pub const READ: u32 = 1;
    pub const WRITE: u32 = 2;
    pub const CREATE: u32 = 4;
    pub const TRUNCATE: u32 = 8;
    pub const EXCLUSIVE: u32 = 16;
    /// Writable volatile coordination memory, separate from file data WRITE.
    /// Only a writable Directory may grant this authority.
    pub const SHARED_WRITE: u32 = 32;
    pub const ALL: u32 = 63;
}
pub mod directory_ops {
    pub const OPEN_FILE: u32 = 1;
    pub const OPEN_DIRECTORY: u32 = 2;
    pub const LIST: u32 = 3;
    pub const INFO: u32 = 4;
    pub const CREATE_DIRECTORY: u32 = 5;
    pub const REMOVE: u32 = 6;
    pub const RENAME: u32 = 7;
    pub const SYNC: u32 = 8;
    pub const REMOVE_TREE: u32 = super::super::schema::FILES_REMOVE_TREE;
}
pub mod file_ops {
    pub const READ: u32 = 1;
    pub const WRITE: u32 = 2;
    pub const INFO: u32 = 3;
    pub const TRUNCATE: u32 = 4;
    pub const SYNC: u32 = 5;
    pub const SET_PERMISSIONS: u32 = 6;
    pub const APPEND: u32 = super::super::schema::FILE_APPEND;
    pub const SET_LOCKS: u32 = super::super::schema::FILE_SET_LOCKS;
    pub const HAS_CONFLICT: u32 = super::super::schema::FILE_HAS_CONFLICT;
    pub const SHARED_REGION: u32 = super::super::schema::FILE_SHARED_REGION;
    pub const RELEASE_SHARED: u32 = super::super::schema::FILE_RELEASE_SHARED;
}

pub mod lock_domain {
    pub const FILE: u32 = 0;
    pub const SHARED: u32 = 1;
}
pub const MAX_LOCK_RANGES: usize = 32;
pub const MAX_SHARED_REGION_BYTES: u32 = 1 << 20;
pub const MAX_SHARED_REGIONS: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockMode {
    Shared,
    Exclusive,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockRange {
    pub offset: u64,
    pub length: u64,
    pub mode: LockMode,
}
impl LockRange {
    pub fn end(self) -> Option<u64> {
        (self.length != 0)
            .then(|| self.offset.checked_add(self.length))
            .flatten()
    }
    pub fn overlaps(self, other: Self) -> bool {
        self.offset < other.end().unwrap_or(0) && other.offset < self.end().unwrap_or(0)
    }
}
/// Actual shared backing. Access requires external synchronization and raw
/// pointers; never form aliased Rust references to mapped participant memory.
#[derive(Debug)]
pub struct SharedRegion {
    pub memory: Memory,
    pub generation: u64,
    pub writable: bool,
}

/// The most bytes one read or write carries.
pub const MAX_TRANSFER: usize = 60 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileError {
    NotFound,
    Exists,
    Denied,
    NotDirectory,
    IsDirectory,
    NotEmpty,
    NoSpace,
    Invalid,
    Limit,
    Failed,
    Busy,
    TimedOut,
    /// More than the caller's limit, or too little memory for it.
    TooLarge,
    /// The service couldn't be asked, or its answer made no sense.
    Service(RpcError),
}
impl From<RpcError> for FileError {
    fn from(error: RpcError) -> Self {
        Self::Service(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub inode: u64,
    pub size: u64,
    pub modified: u64,
    pub accessed: u64,
    pub mode: u32,
}
impl Info {
    pub fn is_directory(&self) -> bool {
        self.mode & 0o170000 == 0o040000
    }
    fn decode(bytes: &[u8]) -> Result<Self, FileError> {
        let bytes = bytes.get(..56).ok_or(FileError::Failed)?;
        let long = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        Ok(Self {
            inode: long(0),
            size: long(8),
            modified: long(24),
            accessed: long(16),
            mode: u32::from_le_bytes(bytes[40..44].try_into().unwrap()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub mode: u32,
    pub size: u64,
    pub inode: u64,
}

/// Current capacity of the mounted volume containing a delegated path.
/// Free space is shared by the volume's writers, not reserved for this caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub total_bytes: u64,
    pub free_bytes: u64,
}

/// The result after a reply's status, and what it attached.
fn result(mut message: Message) -> Result<(Vec<u8>, Option<OwnedHandle>), FileError> {
    let body = message.bytes().get(36..).ok_or(FileError::Failed)?;
    let wire = i32::from_le_bytes(body.get(..4).ok_or(FileError::Failed)?.try_into().unwrap());
    let payload = body[4..].to_vec();
    match wire {
        code::OK => Ok((payload, message.take_handle(0))),
        code::NOT_FOUND => Err(FileError::NotFound),
        code::EXISTS => Err(FileError::Exists),
        code::DENIED => Err(FileError::Denied),
        code::NOT_DIRECTORY => Err(FileError::NotDirectory),
        code::IS_DIRECTORY => Err(FileError::IsDirectory),
        code::NOT_EMPTY => Err(FileError::NotEmpty),
        code::NO_SPACE => Err(FileError::NoSpace),
        code::INVALID => Err(FileError::Invalid),
        code::LIMIT => Err(FileError::Limit),
        code::BUSY => Err(FileError::Busy),
        code::TIMED_OUT => Err(FileError::TimedOut),
        _ => Err(FileError::Failed),
    }
}

#[derive(Debug)]
pub struct Directory {
    rpc: Rpc,
    /// The broker view to connect again through when the service's run has gone (fsd restarted).
    again: Option<Again>,
}

/// A directory's way back to its service (DRIVER-RESTART.md, "Clients reconnect").
struct Again(crate::reconnect::Provider);
// SAFETY: as Rpc's: a Directory is the only owner of its view, and its `&mut self` calls keep one reader; moving it
// to another thread doesn't add one.
unsafe impl Send for Again {}
impl core::fmt::Debug for Again {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Again")
    }
}

/// Whether a call failed because the service's run has gone, so the directory can connect again.
fn lost(error: &RpcError) -> bool {
    match error {
        RpcError::NotSent(e) | RpcError::OutcomeUnknown(e) => crate::reconnect::lost(*e),
        RpcError::Retired => true,
        _ => false,
    }
}

impl Directory {
    /// Consumes a fresh capability, which no other client has used.
    pub fn new(endpoint: OwnedHandle) -> Result<Self, FileError> {
        Ok(Self {
            rpc: Rpc::new(endpoint, PROTOCOL_FILES)?,
            again: None,
        })
    }

    /// The directory a program was given as `name` (its launcher's `files`, say). With `NAME-view` beside it (a
    /// broker view whose rules name the service, `NAME-service` or NAME), it connects again when the service restarts:
    /// a call whose request never went is sent again to the new run; one whose answer was lost fails, and the next
    /// call works. Files opened through the old run are gone; the program opens them again.
    pub fn from_bootstrap(b: &crate::bootstrap::Bootstrap, name: &str) -> Option<Self> {
        let view = b.handle(&alloc::format!("{name}-view"));
        let again = view.map(|view| {
            // SAFETY: the bootstrap gave this program the handle; this takes it once.
            let view = super::directory::Client::new(unsafe { OwnedHandle::from_raw(view) });
            let service = b.value(&alloc::format!("{name}-service")).unwrap_or(name);
            Again(crate::reconnect::Provider::new(view, service, PROTOCOL_FILES, super::directory::ENDPOINT_RIGHTS,
                crate::reconnect::Policy::default()))
        });
        let rpc = match b.handle(name) {
            // SAFETY: as above.
            Some(endpoint) => Rpc::new(unsafe { OwnedHandle::from_raw(endpoint) }, PROTOCOL_FILES).ok()?,
            None => {
                let mut again = again?;
                let reached = again.0.connect().ok()?;
                return Some(Self { rpc: Rpc::new(reached.endpoint, PROTOCOL_FILES).ok()?, again: Some(again) });
            }
        };
        Some(Self { rpc, again })
    }

    fn call(
        &mut self,
        ordinal: u32,
        parts: &[&[u8]],
        deadline: Deadline,
    ) -> Result<(Vec<u8>, Option<OwnedHandle>), FileError> {
        match self.rpc.call(ordinal, parts, None, deadline) {
            Err(error) if self.again.is_some() && lost(&error) => {
                let unsent = matches!(error, RpcError::NotSent(_) | RpcError::Retired);
                let reached = self.again.as_mut().unwrap().0.connect().map_err(|_| FileError::Service(error))?;
                crate::sys::log("files: connected again to a new run of the service");
                self.rpc = Rpc::new(reached.endpoint, PROTOCOL_FILES)?;
                if unsent {
                    result(self.rpc.call(ordinal, parts, None, deadline)?)
                } else {
                    Err(FileError::Service(error))
                }
            }
            other => result(other?),
        }
    }

    pub fn open(&mut self, path: &str, flags: u32, deadline: Deadline) -> Result<File, FileError> {
        let (_, handle) = self.call(
            directory_ops::OPEN_FILE,
            &[&flags.to_le_bytes(), path.as_bytes()],
            deadline,
        )?;
        Ok(File {
            rpc: Rpc::new(handle.ok_or(FileError::Failed)?, PROTOCOL_FILE)?,
        })
    }

    /// A capability for a directory below this one, read-only unless `writable` and this one is writable.
    pub fn open_directory(
        &mut self,
        path: &str,
        writable: bool,
        deadline: Deadline,
    ) -> Result<Directory, FileError> {
        Directory::new(self.open_directory_endpoint(path, writable, deadline)?)
    }

    /// A fresh, unused directory connection for delegation to another process.
    pub fn open_directory_endpoint(
        &mut self,
        path: &str,
        writable: bool,
        deadline: Deadline,
    ) -> Result<OwnedHandle, FileError> {
        let flag = u32::from(writable).to_le_bytes();
        let (_, handle) = self.call(
            directory_ops::OPEN_DIRECTORY,
            &[&flag, path.as_bytes()],
            deadline,
        )?;
        handle.ok_or(FileError::Failed)
    }

    /// What is in this directory, from `cursor` (0 to start). The second value is the next cursor, or 0 at the end.
    pub fn list(
        &mut self,
        cursor: u64,
        deadline: Deadline,
    ) -> Result<(Vec<Entry>, u64), FileError> {
        let (bytes, _) = self.call(directory_ops::LIST, &[&cursor.to_le_bytes()], deadline)?;
        let next = u64::from_le_bytes(bytes.get(..8).ok_or(FileError::Failed)?.try_into().unwrap());
        let mut at = 8;
        let mut entries = Vec::new();
        while at < bytes.len() {
            let row = bytes.get(at..at + 40).ok_or(FileError::Failed)?;
            let mode = u32::from_le_bytes(row[0..4].try_into().unwrap());
            let size = u64::from_le_bytes(row[12..20].try_into().unwrap());
            let name_length = usize::from(u16::from_le_bytes(row[36..38].try_into().unwrap()));
            let target_length = usize::from(u16::from_le_bytes(row[38..40].try_into().unwrap()));
            let name = bytes
                .get(at + 40..at + 40 + name_length)
                .ok_or(FileError::Failed)?;
            entries.push(Entry {
                name: String::from_utf8_lossy(name).into_owned(),
                mode,
                size,
                inode: u64::from_le_bytes(row[28..36].try_into().unwrap()),
            });
            at += 40 + name_length + target_length;
        }
        Ok((entries, next))
    }

    pub fn info(&mut self, path: &str, deadline: Deadline) -> Result<Info, FileError> {
        Info::decode(
            &self
                .call(directory_ops::INFO, &[path.as_bytes()], deadline)?
                .0,
        )
    }

    pub fn space(&mut self, path: &str, deadline: Deadline) -> Result<Space, FileError> {
        let (bytes, handle) = self.call(super::schema::FILES_SPACE, &[path.as_bytes()], deadline)?;
        if bytes.len() != 16 || handle.is_some() { return Err(FileError::Failed); }
        let total_bytes = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        let free_bytes = u64::from_le_bytes(bytes[8..].try_into().unwrap());
        if free_bytes > total_bytes { return Err(FileError::Failed); }
        Ok(Space { total_bytes, free_bytes })
    }

    pub fn read_link(&mut self, path: &str, deadline: Deadline) -> Result<Vec<u8>, FileError> {
        self.call(super::schema::FILES_READ_LINK, &[path.as_bytes()], deadline)
            .map(|(target, _)| target)
    }

    pub fn link_info(&mut self, path: &str, deadline: Deadline) -> Result<Info, FileError> {
        Info::decode(
            &self
                .call(super::schema::FILES_LINK_INFO, &[path.as_bytes()], deadline)?
                .0,
        )
    }

    pub fn create_directory(&mut self, path: &str, deadline: Deadline) -> Result<(), FileError> {
        self.call(
            directory_ops::CREATE_DIRECTORY,
            &[path.as_bytes()],
            deadline,
        )
        .map(|_| ())
    }

    /// Creates with these permission bits atomically, relative to this grant.
    /// The caller applies its process creation mask before making the request.
    pub fn create_directory_with_permissions(&mut self, path: &str, permissions: u32, deadline: Deadline) -> Result<(), FileError> {
        if permissions & !0o777 != 0 { return Err(FileError::Invalid); }
        self.call(super::schema::FILES_CREATE_DIRECTORY_MODE,
            &[&permissions.to_le_bytes(), path.as_bytes()], deadline).map(|_| ())
    }

    /// Removes a file or an empty directory.
    pub fn remove(&mut self, path: &str, deadline: Deadline) -> Result<(), FileError> {
        self.call(directory_ops::REMOVE, &[path.as_bytes()], deadline)
            .map(|_| ())
    }

    pub fn unlink(
        &mut self,
        path: &str,
        directory: bool,
        deadline: Deadline,
    ) -> Result<(), FileError> {
        let ordinal = if directory {
            super::schema::FILES_REMOVE_DIRECTORY
        } else {
            super::schema::FILES_UNLINK_FILE
        };
        self.call(ordinal, &[path.as_bytes()], deadline).map(|_| ())
    }

    pub fn symlink(
        &mut self,
        name: &str,
        target: &[u8],
        deadline: Deadline,
    ) -> Result<(), FileError> {
        let name_len = (name.len() as u32).to_le_bytes();
        self.call(
            super::schema::FILES_SYMLINK,
            &[&name_len, name.as_bytes(), target],
            deadline,
        )
        .map(|_| ())
    }

    pub fn set_times(
        &mut self,
        path: &str,
        flags: u32,
        accessed: u64,
        modified: u64,
        deadline: Deadline,
    ) -> Result<(), FileError> {
        self.call(
            super::schema::FILES_SET_TIMES,
            &[
                &flags.to_le_bytes(),
                &accessed.to_le_bytes(),
                &modified.to_le_bytes(),
                path.as_bytes(),
            ],
            deadline,
        )
        .map(|_| ())
    }

    pub fn remove_tree(&mut self, path: &str, deadline: Deadline) -> Result<(), FileError> {
        self.call(directory_ops::REMOVE_TREE, &[path.as_bytes()], deadline)
            .map(|_| ())
    }

    /// Moves within this directory, replacing what `to` names.
    pub fn rename(&mut self, from: &str, to: &str, deadline: Deadline) -> Result<(), FileError> {
        self.two_paths(directory_ops::RENAME, from, to, deadline)
    }

    pub fn hard_link(&mut self, from: &str, to: &str, deadline: Deadline) -> Result<(), FileError> {
        self.two_paths(super::schema::FILES_HARD_LINK, from, to, deadline)
    }

    fn two_paths(
        &mut self,
        ordinal: u32,
        from: &str,
        to: &str,
        deadline: Deadline,
    ) -> Result<(), FileError> {
        let length = (from.len() as u32).to_le_bytes();
        self.call(
            ordinal,
            &[&length, from.as_bytes(), to.as_bytes()],
            deadline,
        )
        .map(|_| ())
    }

    /// Everything written so far is on the disk when this returns.
    pub fn sync(&mut self, deadline: Deadline) -> Result<(), FileError> {
        self.call(directory_ops::SYNC, &[], deadline).map(|_| ())
    }
}

/// An open file. Closing the last handle closes it on the service.
#[derive(Debug)]
pub struct File {
    rpc: Rpc,
}

impl File {
    /// Adopt a fresh or quiesced file endpoint. All duplicates share one server
    /// open owner; exactly one client may read replies at a time.
    pub fn new(endpoint: OwnedHandle) -> Result<Self, FileError> {
        Ok(Self {
            rpc: Rpc::new(endpoint, PROTOCOL_FILE)?,
        })
    }
    fn stream_endpoint(
        &mut self,
        ordinal: u32,
        parts: &[&[u8]],
        deadline: Deadline,
    ) -> Result<OwnedHandle, FileError> {
        let (body, handle) = result(self.rpc.call(ordinal, parts, None, deadline)?)?;
        if !body.is_empty() {
            return Err(FileError::Failed);
        }
        handle.ok_or(FileError::Failed)
    }

    /// Register a local rendezvous on this pinned file. Keep the file open
    /// while accepting. Each empty listener message carries one client channel.
    pub fn listen_local(&mut self, deadline: Deadline) -> Result<OwnedHandle, FileError> {
        self.stream_endpoint(super::schema::FILE_LISTEN_LOCAL, &[], deadline)
    }

    /// Open a fresh duplex channel to the listener on this writable file.
    pub fn connect_local(&mut self, deadline: Deadline) -> Result<OwnedHandle, FileError> {
        self.stream_endpoint(super::schema::FILE_CONNECT_LOCAL, &[], deadline)
    }

    /// A fresh sequential cursor on this pinned file. Only the requested access is delegated.
    pub fn open_stream(
        &mut self,
        access: u32,
        offset: u64,
        append: bool,
        deadline: Deadline,
    ) -> Result<File, FileError> {
        let endpoint = self.stream_endpoint(
            super::schema::FILE_OPEN_STREAM,
            &[
                &access.to_le_bytes(),
                &u32::from(append).to_le_bytes(),
                &offset.to_le_bytes(),
            ],
            deadline,
        )?;
        Self::new(endpoint)
    }

    /// An independent request/reply channel for the same cursor. Rights may only decrease.
    pub fn clone_stream(
        &mut self,
        access: u32,
        deadline: Deadline,
    ) -> Result<OwnedHandle, FileError> {
        self.stream_endpoint(
            super::schema::FILE_CLONE_STREAM,
            &[&access.to_le_bytes()],
            deadline,
        )
    }

    pub fn read_stream(&mut self, length: usize, deadline: Deadline) -> Result<Vec<u8>, FileError> {
        let count = length.min(MAX_TRANSFER) as u32;
        let data = self.call(
            super::schema::FILE_READ_STREAM,
            &[&count.to_le_bytes()],
            deadline,
        )?;
        if data.len() > count as usize {
            return Err(FileError::Failed);
        }
        Ok(data)
    }

    pub fn write_stream(&mut self, bytes: &[u8], deadline: Deadline) -> Result<usize, FileError> {
        let piece = &bytes[..bytes.len().min(MAX_TRANSFER)];
        let reply = self.call(super::schema::FILE_WRITE_STREAM, &[piece], deadline)?;
        let written =
            u64::from_le_bytes(reply.as_slice().try_into().map_err(|_| FileError::Failed)?);
        if written > piece.len() as u64 {
            return Err(FileError::Failed);
        }
        Ok(written as usize)
    }

    pub fn seek_stream(
        &mut self,
        kind: u32,
        offset: i64,
        deadline: Deadline,
    ) -> Result<u64, FileError> {
        let reply = self.call(
            super::schema::FILE_SEEK_STREAM,
            &[&kind.to_le_bytes(), &offset.to_le_bytes()],
            deadline,
        )?;
        Ok(u64::from_le_bytes(
            reply.as_slice().try_into().map_err(|_| FileError::Failed)?,
        ))
    }

    /// Duplicate the same open-owner endpoint for delegation or lease retention.
    /// This does not create a second independent RPC reader or lock owner.
    pub fn duplicate_endpoint(&self) -> Result<OwnedHandle, FileError> {
        self.rpc
            .as_handle()
            .ok_or(FileError::Failed)?
            .try_duplicate(
                crate::abi::rights::READ
                    | crate::abi::rights::WRITE
                    | crate::abi::rights::WAIT
                    | crate::abi::rights::DUPLICATE
                    | crate::abi::rights::TRANSFER,
            )
            .map_err(|_| FileError::Limit)
    }
    fn locks(
        &mut self,
        ordinal: u32,
        domain: u32,
        ranges: &[LockRange],
        deadline: Deadline,
    ) -> Result<Vec<u8>, FileError> {
        if domain > lock_domain::SHARED || ranges.len() > MAX_LOCK_RANGES {
            return Err(FileError::Invalid);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve(8 + 24 * ranges.len())
            .map_err(|_| FileError::Limit)?;
        bytes.extend_from_slice(&domain.to_le_bytes());
        bytes.extend_from_slice(&(ranges.len() as u32).to_le_bytes());
        for range in ranges {
            if range.end().is_none() {
                return Err(FileError::Invalid);
            }
            bytes.extend_from_slice(&range.offset.to_le_bytes());
            bytes.extend_from_slice(&range.length.to_le_bytes());
            bytes.extend_from_slice(
                &(if range.mode == LockMode::Shared {
                    1u32
                } else {
                    2
                })
                .to_le_bytes(),
            );
            bytes.extend_from_slice(&0u32.to_le_bytes());
        }
        self.call(ordinal, &[&bytes], deadline)
    }
    /// Atomically replace this open owner's complete domain lock set. Busy,
    /// denial and resource errors preserve the prior set. Empty means unlock.
    pub fn set_locks(
        &mut self,
        domain: u32,
        ranges: &[LockRange],
        deadline: Deadline,
    ) -> Result<(), FileError> {
        if !self
            .locks(file_ops::SET_LOCKS, domain, ranges, deadline)?
            .is_empty()
        {
            return Err(FileError::Failed);
        }
        Ok(())
    }
    /// Query foreign owners; this open owner's locks never conflict with itself.
    pub fn has_conflict(
        &mut self,
        domain: u32,
        ranges: &[LockRange],
        deadline: Deadline,
    ) -> Result<bool, FileError> {
        match self
            .locks(file_ops::HAS_CONFLICT, domain, ranges, deadline)?
            .as_slice()
        {
            [0, 0, 0, 0] => Ok(false),
            [1, 0, 0, 0] => Ok(true),
            _ => Err(FileError::Failed),
        }
    }
    /// Attach to this inode's fixed-region-size volatile generation. A writable
    /// owner may establish an empty generation even with extend=false. A READ
    /// owner may establish empty coordination metadata, returning Denied, so
    /// readonly WAL recovery can still hold shared checkpoint locks. NotFound
    /// for a missing page also leaves the owner attached; call release_shared
    /// after either result. Only SHARED_WRITE can create actual index backing.
    pub fn shared_region(
        &mut self,
        index: u32,
        bytes: u32,
        extend: bool,
        deadline: Deadline,
    ) -> Result<SharedRegion, FileError> {
        let mut request = [0; 16];
        request[..4].copy_from_slice(&index.to_le_bytes());
        request[4..8].copy_from_slice(&bytes.to_le_bytes());
        request[8..12].copy_from_slice(&u32::from(extend).to_le_bytes());
        let (reply, handle) =
            result(
                self.rpc
                    .call(file_ops::SHARED_REGION, &[&request], None, deadline)?,
            )?;
        if reply.len() != 16 || reply[12..] != [0; 4] {
            return Err(FileError::Failed);
        }
        let writable = u32::from_le_bytes(reply[8..12].try_into().unwrap());
        let generation = u64::from_le_bytes(reply[..8].try_into().unwrap());
        if writable > 1 || generation == 0 {
            return Err(FileError::Failed);
        }
        let memory = handle
            .ok_or(FileError::Failed)?
            .try_into_memory()
            .map_err(|_| FileError::Failed)?;
        if memory.size().map_err(|_| FileError::Failed)? != u64::from(bytes) {
            return Err(FileError::Failed);
        }
        Ok(SharedRegion {
            memory,
            generation,
            writable: writable != 0,
        })
    }
    /// Drop the generation attachment and all index locks. Final owner departure
    /// destroys the whole generation; stale mappings remain isolated backing.
    pub fn release_shared(&mut self, deadline: Deadline) -> Result<(), FileError> {
        if !self
            .call(file_ops::RELEASE_SHARED, &[], deadline)?
            .is_empty()
        {
            return Err(FileError::Failed);
        }
        Ok(())
    }
    fn call(
        &mut self,
        ordinal: u32,
        parts: &[&[u8]],
        deadline: Deadline,
    ) -> Result<Vec<u8>, FileError> {
        Ok(result(self.rpc.call(ordinal, parts, None, deadline)?)?.0)
    }

    /// Up to `length` bytes, at most `MAX_TRANSFER`. Fewer only at the end of the file.
    pub fn read(
        &mut self,
        offset: u64,
        length: usize,
        deadline: Deadline,
    ) -> Result<Vec<u8>, FileError> {
        let count = length.min(MAX_TRANSFER) as u32;
        self.call(
            file_ops::READ,
            &[&offset.to_le_bytes(), &count.to_le_bytes()],
            deadline,
        )
    }

    /// Fills `out` from `offset`, using one deadline across the whole read.
    /// EOF before the requested count or a reply larger than requested is an error.
    pub fn read_exact_at(
        &mut self,
        mut offset: u64,
        mut out: &mut [u8],
        deadline: Deadline,
    ) -> Result<(), FileError> {
        while !out.is_empty() {
            let count = out.len().min(MAX_TRANSFER);
            let piece = self.read(offset, count, deadline)?;
            if piece.is_empty() || piece.len() > count {
                return Err(FileError::Failed);
            }
            out[..piece.len()].copy_from_slice(&piece);
            offset = offset.checked_add(piece.len() as u64).ok_or(FileError::Invalid)?;
            out = &mut out[piece.len()..];
        }
        Ok(())
    }

    /// The whole file, which must be no more than `maximum` bytes.
    pub fn read_to_end(
        &mut self,
        maximum: usize,
        deadline: Deadline,
    ) -> Result<Vec<u8>, FileError> {
        let mut all = Vec::new();
        loop {
            let piece = self.read(all.len() as u64, MAX_TRANSFER, deadline)?;
            if piece.is_empty() {
                return Ok(all);
            }
            if all.len() + piece.len() > maximum {
                return Err(FileError::TooLarge);
            }
            all.try_reserve(piece.len())
                .map_err(|_| FileError::TooLarge)?;
            all.extend_from_slice(&piece);
        }
    }

    /// How much of `bytes` was written, at most `MAX_TRANSFER`.
    pub fn write(
        &mut self,
        offset: u64,
        bytes: &[u8],
        deadline: Deadline,
    ) -> Result<usize, FileError> {
        let piece = &bytes[..bytes.len().min(MAX_TRANSFER)];
        let reply = self.call(file_ops::WRITE, &[&offset.to_le_bytes(), piece], deadline)?;
        let written =
            u64::from_le_bytes(reply.get(..8).ok_or(FileError::Failed)?.try_into().unwrap());
        Ok(written as usize)
    }

    /// Append in one service operation and return the count and resulting cursor.
    pub fn append(&mut self, bytes: &[u8], deadline: Deadline) -> Result<(usize, u64), FileError> {
        let piece = &bytes[..bytes.len().min(MAX_TRANSFER)];
        let reply = self.call(file_ops::APPEND, &[piece], deadline)?;
        if reply.len() != 16 {
            return Err(FileError::Failed);
        }
        let end = u64::from_le_bytes(reply[..8].try_into().unwrap());
        let n = u64::from_le_bytes(reply[8..].try_into().unwrap());
        if n > piece.len() as u64 || end < n {
            return Err(FileError::Failed);
        }
        Ok((n as usize, end))
    }

    pub fn write_all(
        &mut self,
        mut offset: u64,
        mut bytes: &[u8],
        deadline: Deadline,
    ) -> Result<(), FileError> {
        while !bytes.is_empty() {
            let written = self.write(offset, bytes, deadline)?;
            if written == 0 || written > bytes.len() {
                return Err(FileError::Failed);
            }
            offset += written as u64;
            bytes = &bytes[written..];
        }
        Ok(())
    }

    pub fn info(&mut self, deadline: Deadline) -> Result<Info, FileError> {
        Info::decode(&self.call(file_ops::INFO, &[], deadline)?)
    }

    pub fn truncate(&mut self, size: u64, deadline: Deadline) -> Result<(), FileError> {
        self.call(file_ops::TRUNCATE, &[&size.to_le_bytes()], deadline)
            .map(|_| ())
    }

    /// Everything written so far is on the disk when this returns.
    pub fn sync(&mut self, deadline: Deadline) -> Result<(), FileError> {
        self.call(file_ops::SYNC, &[], deadline).map(|_| ())
    }

    pub fn set_times(
        &mut self,
        flags: u32,
        accessed: u64,
        modified: u64,
        deadline: Deadline,
    ) -> Result<(), FileError> {
        self.call(
            super::schema::FILE_SET_TIMES,
            &[
                &flags.to_le_bytes(),
                &accessed.to_le_bytes(),
                &modified.to_le_bytes(),
            ],
            deadline,
        )
        .map(|_| ())
    }

    /// Sets the read, write and execute bits for owner, group and others, as `Info::mode`'s low bits. For a new file that takes
    /// the place of another, so that replacing a script leaves it a script. The file must be open for writing.
    pub fn set_permissions(&mut self, bits: u32, deadline: Deadline) -> Result<(), FileError> {
        self.call(file_ops::SET_PERMISSIONS, &[&bits.to_le_bytes()], deadline)
            .map(|_| ())
    }
}
