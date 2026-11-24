//! Directory and file capabilities for native programs, beside the kernel's mount. A directory capability reaches only
//! what is below it: a path has no `..`, and no path passes through or ends at a symbolic link, so nothing can lead out.
//! The server is one thread, so nothing changes between checking a path and using it. Each request becomes one of the
//! mount's operations, so that mapped files, journaling and limits are the same for both.
use super::{Client, Mapped, close_client, file_read, handle, handle_file, lwext4, stat_mode};
use alloc::{ffi::CString, format, string::String, vec::Vec};
use dross_rt::protocol::{
    filesystem::{MAX_TRANSFER, code, directory_ops, file_ops, open_flags},
    frame::{Frame, Header},
    rpc::reply_message,
    schema,
};
use dross_rt::{
    Error, Handle,
    deadline::{Deadline, Duration},
    owned::{self, Channel, OwnedHandle},
    protocol::directory,
    sys,
};
mod cleanup;
mod coordination;
mod stream;
use coordination::Coordination;
use stream::FileConnection;

const MAX_OBJECTS: usize = 1000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
const S_IFMT: u32 = 0o170000;
const S_IFLNK: u32 = 0o120000;
/// A request's deadline, which every request starts with. This server answers each in turn.
const DEADLINE: usize = 8;

struct Directory {
    channel: Handle,
    /// Absolute, with no trailing slash; empty for the filesystem's root.
    root: String,
    writable: bool,
    /// Pins the granted inode so a removed/replaced path cannot rebind it.
    fd: i32,
    closed_watch: u64,
    close_key: u64,
}
impl Drop for Directory {
    fn drop(&mut self) {
        if self.channel.0 != 0 {
            let _ = sys::close(self.channel);
        }
        if self.fd != 0 {
            let _ = unsafe { lwext4::oscar_close(self.fd) };
        }
    }
}

pub struct Objects {
    directories: Vec<Directory>,
    files: Vec<(Client, FileConnection, u64, u64)>,
    listeners: Vec<(u64, Handle, Channel)>,
    notify: Handle,
    /// The broker's control channels for each service, with what its clients reach and whether they may write.
    providers: Vec<(OwnedHandle, String, bool)>,
    read_message: Vec<u8>,
    coordination: Coordination,
    closures: dross_rt::events::Events,
    next_close_key: u64,
    close_error: i64,
}

/// What a filesystem error is called on this interface.
fn wire_code(errno: i64) -> i32 {
    match errno {
        -2 => code::NOT_FOUND,
        -17 => code::EXISTS,
        -13 | -1 | -30 => code::DENIED,
        -20 => code::NOT_DIRECTORY,
        -21 => code::IS_DIRECTORY,
        -39 => code::NOT_EMPTY,
        -28 | -27 | -122 => code::NO_SPACE,
        -22 | -36 => code::INVALID,
        -12 | -24 => code::LIMIT,
        _ => code::FAILED,
    }
}

impl Directory {
    fn finish(mut self) -> i64 {
        let channel = core::mem::replace(&mut self.channel, Handle(0));
        let fd = core::mem::replace(&mut self.fd, 0);
        let _ = sys::close(channel);
        super::check(unsafe { lwext4::oscar_close(fd) })
            .err()
            .unwrap_or(0)
    }
    fn new(
        channel: Handle,
        root: String,
        writable: bool,
        closures: &mut dross_rt::events::Events,
        close_key: u64,
    ) -> Result<Self, i32> {
        Self::check_prefix(&root)?;
        let path =
            CString::new(if root.is_empty() { "/" } else { &root }).map_err(|_| code::INVALID)?;
        let mut fd = 0;
        super::check(unsafe { lwext4::oscar_open(path.as_ptr(), 0, &mut fd) })
            .map_err(wire_code)?;
        let closed_watch = match closures.watch(
            unsafe { owned::BorrowedHandle::<owned::Untyped>::from_raw(channel) },
            dross_rt::abi::event::PEER_CLOSED,
            close_key,
        ) {
            Ok(watch) => watch,
            Err(_) => {
                let _ = unsafe { lwext4::oscar_close(fd) };
                return Err(code::LIMIT);
            }
        };
        Ok(Self {
            channel,
            root,
            writable,
            fd,
            closed_watch,
            close_key,
        })
    }
    fn check_prefix(root: &str) -> Result<(), i32> {
        if !root.is_empty() && !root.starts_with('/') || root.len() > 4096 {
            return Err(code::INVALID);
        }
        let mut prefix = String::new();
        for part in root
            .trim_start_matches('/')
            .split('/')
            .filter(|part| !part.is_empty())
        {
            if part == "." || part == ".." {
                return Err(code::INVALID);
            }
            prefix.push('/');
            prefix.push_str(part);
            let path = CString::new(prefix.as_str()).map_err(|_| code::INVALID)?;
            if stat_mode(&path).map_err(wire_code)? & S_IFMT != S_IFDIR {
                return Err(code::DENIED);
            }
        }
        Ok(())
    }
    fn validate_root(&self) -> Result<(), i32> {
        Self::check_prefix(&self.root)?;
        let path = CString::new(if self.root.is_empty() {
            "/"
        } else {
            &self.root
        })
        .map_err(|_| code::INVALID)?;
        let mut current = lwext4::Info::default();
        super::check(unsafe { lwext4::oscar_info(path.as_ptr(), &mut current) })
            .map_err(wire_code)?;
        if current.inode != super::file_info(self.fd).map_err(wire_code)?.inode {
            return Err(code::DENIED);
        }
        Ok(())
    }
    /// True if `path` is a private root or inside one, seen from a directory
    /// that is not itself within that root.
    fn hidden(&self, path: &str) -> bool {
        let roots = PRIVATE_ROOTS.load(core::sync::atomic::Ordering::Acquire);
        if roots.is_null() {
            return false;
        }
        // SAFETY: set once from a leaked Vec and never freed.
        let roots: &Vec<String> = unsafe { &*roots };
        roots.iter().any(|private| {
            let inside = |p: &str| p == private || p.strip_prefix(private.as_str()).is_some_and(|rest| rest.starts_with('/'));
            !inside(&self.root) && inside(path)
        })
    }
    /// The absolute path for `relative`, every part of which so far is no symbolic link. Empty names this directory.
    /// `Ok((path, None))` means the last part doesn't exist, which is for the caller to judge.
    fn resolve(&self, relative: &[u8]) -> Result<(CString, Option<u32>), i32> {
        self.resolve_leaf(relative, false)
    }
    fn resolve_leaf(
        &self,
        relative: &[u8],
        allow_link: bool,
    ) -> Result<(CString, Option<u32>), i32> {
        self.validate_root()?;
        if relative.len() > 4096 {
            return Err(code::INVALID);
        }
        let relative = core::str::from_utf8(relative).map_err(|_| code::INVALID)?;
        let mut path = self.root.clone();
        if relative.is_empty() {
            let name = if path.is_empty() {
                String::from("/")
            } else {
                path
            };
            let name = CString::new(name).map_err(|_| code::INVALID)?;
            return Ok((name, Some(S_IFDIR)));
        }
        let mut mode = None;
        let mut parts = relative.split('/').peekable();
        while let Some(part) = parts.next() {
            if part.is_empty() || part == "." || part == ".." || part.contains('\0') {
                return Err(code::INVALID);
            }
            // Only the last part may be missing.
            let Some(above) = mode.or(if path.len() == self.root.len() {
                Some(S_IFDIR)
            } else {
                None
            }) else {
                return Err(code::NOT_FOUND);
            };
            if above & S_IFMT != S_IFDIR {
                return Err(code::NOT_DIRECTORY);
            }
            path.push('/');
            path.push_str(part);
            if self.hidden(&path) {
                return Err(code::NOT_FOUND);
            }
            let full = CString::new(path.as_str()).map_err(|_| code::INVALID)?;
            mode = match stat_mode(&full) {
                Ok(mode) if mode & S_IFMT == S_IFLNK && !(allow_link && parts.peek().is_none()) => {
                    return Err(code::DENIED);
                }
                Ok(mode) => Some(mode),
                Err(-2) => None,
                Err(e) => return Err(wire_code(e)),
            };
        }
        Ok((CString::new(path).map_err(|_| code::INVALID)?, mode))
    }

    fn require_writable(&self) -> Result<(), i32> {
        if self.writable {
            Ok(())
        } else {
            Err(code::DENIED)
        }
    }
}

/// Goes up, before the reply, after anything a native program may have changed. unixd keeps what it has read and looked up
/// for as long as nothing has changed, and knows of what Linux programs do itself; this is how it learns of the rest,
/// without asking. A page of memory, op 20 on the filesystem channel.
/// The private roots (Wi-Fi's, Bluetooth's), if any: each hidden from every other Files service.
static PRIVATE_ROOTS: core::sync::atomic::AtomicPtr<Vec<String>> = core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());
/// Whether `path` is a private root or inside one: hidden from the Linux side too (main.rs).
pub fn private(path: &str) -> bool {
    let roots = PRIVATE_ROOTS.load(core::sync::atomic::Ordering::Acquire);
    if roots.is_null() {
        return false;
    }
    // SAFETY: set once from a leaked Vec and never freed.
    let roots: &Vec<String> = unsafe { &*roots };
    let path = path.trim_end_matches('/');
    roots.iter().any(|root| path == root || path.strip_prefix(root.as_str()).is_some_and(|rest| rest.starts_with('/')))
}

pub static NATIVE_CHANGES: core::sync::atomic::AtomicPtr<core::sync::atomic::AtomicU64> =
    core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());
fn changed() {
    let page = NATIVE_CHANGES.load(core::sync::atomic::Ordering::Relaxed);
    if !page.is_null() {
        // SAFETY: a mapping that stays for the life of the program, of a page for this.
        unsafe { (*page).fetch_add(1, core::sync::atomic::Ordering::Release) };
    }
}
/// Runs one of the mount's operations, whose reply starts with 8 bytes of status. The rest is the result.
fn mount_op(request: &[u8], readonly: bool, mapped: &mut [Mapped]) -> Result<Vec<u8>, i32> {
    // As for the kernel's requests: only writes to open files may share a transaction.
    let _ = unsafe { lwext4::oscar_end_run() };
    let (out, _) = handle(request, readonly, mapped).map_err(wire_code)?;
    Ok(out[8..].to_vec())
}

fn file_op(request: &[u8], fd: i32, mapped: &mut [Mapped]) -> Result<Vec<u8>, i32> {
    let (out, _) = handle_file(request, fd, mapped).map_err(wire_code)?;
    Ok(out[8..].to_vec())
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, i32> {
    Ok(u32::from_le_bytes(
        bytes
            .get(at..at + 4)
            .ok_or(code::INVALID)?
            .try_into()
            .unwrap(),
    ))
}
fn u64_at(bytes: &[u8], at: usize) -> Result<u64, i32> {
    Ok(u64::from_le_bytes(
        bytes
            .get(at..at + 8)
            .ok_or(code::INVALID)?
            .try_into()
            .unwrap(),
    ))
}

/// Sends a reply. False if the client can't take it, which ends the object.
fn reply(
    channel: Handle,
    protocol: u32,
    ordinal: u32,
    id: u64,
    result: Result<(Vec<u8>, Option<Handle>), i32>,
) -> bool {
    let (wire, payload, handle) = match result {
        Ok((payload, handle)) => (code::OK, payload, handle),
        Err(wire) => (wire, Vec::new(), None),
    };
    let mut body = wire.to_le_bytes().to_vec();
    body.extend_from_slice(&payload);
    let attached = usize::from(handle.is_some());
    let Ok(message) = reply_message(protocol, ordinal, id, 0, &body, attached) else {
        if let Some(handle) = handle {
            let _ = sys::close(handle);
        }
        return false;
    };
    if sys::channel_write(channel, message.bytes(), handle.as_slice()).is_err() {
        if let Some(handle) = handle {
            let _ = sys::close(handle);
        }
        return false;
    }
    true
}

/// Answers a read in one message built where the file's bytes land, since every large read pays for any copy here: a U74
/// spends about 200 of a 60 KiB call's 787 us on three of them (results/rv64-nvme-20261106/fsd-analysis). `message` holds
/// whatever the last reply left, and only what this read wrote goes out. False if the client can't take the reply.
fn read_reply(
    channel: Handle,
    id: u64,
    request: &[u8],
    fd: i32,
    mapped: &mut [Mapped],
    message: &mut [u8],
) -> bool {
    // The reply's status, then the file protocol's own, as `reply` sends them.
    const STATUS: usize = schema::MAX_HEADER_BYTES;
    const WIRE: usize = STATUS + 4;
    const BODY: usize = WIRE + 4;
    let failed = |wire| {
        reply(
            channel,
            schema::PROTOCOL_FILE,
            file_ops::READ,
            id,
            Err(wire),
        )
    };
    let (Ok(offset), Ok(count)) = (u64_at(request, 0), u32_at(request, 8)) else {
        return failed(code::INVALID);
    };
    let count = (count as usize).min(MAX_TRANSFER);
    let n = match file_read(fd, offset, &mut message[BODY..BODY + count], mapped) {
        Ok(n) => n,
        Err(errno) => return failed(wire_code(errno)),
    };
    let header = Header::new(
        schema::PROTOCOL_FILE,
        1,
        schema::KIND_REPLY,
        file_ops::READ,
        id,
        BODY - STATUS + n,
        0,
    );
    if header.and_then(|header| header.encode(message)).is_err() {
        return false;
    }
    message[STATUS..WIRE].fill(0);
    message[WIRE..BODY].copy_from_slice(&code::OK.to_le_bytes());
    sys::channel_write(channel, &message[..BODY + n], &[]).is_ok()
}

/// A request's ordinal, ID and what follows its deadline, for a request of `protocol`. `None` ends the object.
fn parse(bytes: &[u8], handles: usize, protocol: u32) -> Option<(u32, u64, &[u8])> {
    if handles != 0 {
        return None;
    }
    let frame = Frame::parse(bytes, 0).ok()?;
    if !frame.header.supported(protocol, 1) || frame.header.kind != schema::KIND_REQUEST {
        return None;
    }
    Some((
        frame.header.ordinal,
        frame.header.request_id,
        frame.body.get(DEADLINE..)?,
    ))
}

impl Objects {
    /// `root` is what the capability on `channel` reaches.
    pub fn new(
        channel: Option<Handle>,
        root: &str,
        writable: bool,
        notify: Handle,
    ) -> Result<Self, i32> {
        let root = String::from(root.trim_end_matches('/'));
        let mut directories = Vec::new();
        let mut closures = dross_rt::events::Events::new(MAX_OBJECTS).map_err(|_| code::LIMIT)?;
        if let Some(channel) = channel {
            sys::channel_bind(channel, notify, 1).map_err(|_| code::FAILED)?;
            directories.push(Directory::new(
                channel,
                root.clone(),
                writable,
                &mut closures,
                1,
            )?);
        }
        Ok(Self {
            directories,
            files: Vec::new(),
            listeners: Vec::new(),
            notify,
            providers: Vec::new(),
            read_message: alloc::vec![0; schema::MAX_MESSAGE_BYTES],
            coordination: Coordination::new(),
            closures,
            next_close_key: 2,
            close_error: 0,
        })
    }

    fn count(&self) -> usize {
        self.directories.len() + self.files.len()
    }

    fn open_file(
        &mut self,
        directory: usize,
        request: &[u8],
        readonly: bool,
        mapped: &mut [Mapped],
    ) -> Result<(Vec<u8>, Option<Handle>), i32> {
        let flags = u32_at(request, 0)?;
        if flags & !open_flags::ALL != 0 || flags & (open_flags::READ | open_flags::WRITE) == 0 {
            return Err(code::INVALID);
        }
        if self.count() >= MAX_OBJECTS {
            return Err(code::LIMIT);
        }
        let write = flags & open_flags::WRITE != 0;
        if flags & open_flags::TRUNCATE != 0 && !write {
            return Err(code::INVALID);
        }
        let dir = &self.directories[directory];
        if write || flags & (open_flags::CREATE | open_flags::SHARED_WRITE) != 0 {
            dir.require_writable()?;
        }
        let (path, mode) = dir.resolve(request.get(4..).ok_or(code::INVALID)?)?;
        if request.len() == 4 {
            return Err(code::INVALID);
        }
        match mode {
            None if flags & open_flags::CREATE == 0 => return Err(code::NOT_FOUND),
            None => {
                let mut create = alloc::vec![];
                create.extend_from_slice(&3u32.to_le_bytes());
                create.extend_from_slice(&(S_IFREG | 0o644).to_le_bytes());
                create.extend_from_slice(&[0; 8]);
                create.extend_from_slice(path.as_bytes());
                mount_op(&create, readonly, mapped)?;
            }
            Some(_) if flags & open_flags::EXCLUSIVE != 0 => return Err(code::EXISTS),
            Some(mode) if mode & S_IFMT == S_IFDIR => return Err(code::IS_DIRECTORY),
            Some(_) => {}
        }
        let mut fd = 0;
        // SAFETY: a NUL-terminated path, and somewhere to put the result.
        super::check(unsafe {
            lwext4::oscar_open(path.as_ptr(), if write { 2 } else { 0 }, &mut fd)
        })
        .map_err(wire_code)?;
        if flags & open_flags::TRUNCATE != 0 {
            let mut truncate = 4u32.to_le_bytes().to_vec();
            truncate.extend_from_slice(&0u64.to_le_bytes());
            if let Err(e) = file_op(&truncate, fd, mapped) {
                // SAFETY: opened above.
                let _ = unsafe { lwext4::oscar_close(fd) };
                return Err(e);
            }
        }
        let opened = (|| {
            let close_key = self.next_key()?;
            let (ours, theirs) = sys::channel_create().map_err(|_| code::FAILED)?;
            if sys::channel_bind(ours, self.notify, 1).is_err() {
                let _ = sys::close(ours);
                let _ = sys::close(theirs);
                return Err(code::FAILED);
            }
            if self.files.try_reserve(1).is_err() {
                let _ = sys::close(ours);
                let _ = sys::close(theirs);
                return Err(code::LIMIT);
            }
            let inode = match super::file_info(fd) {
                Ok(info) => info.inode,
                Err(error) => {
                    let _ = sys::close(ours);
                    let _ = sys::close(theirs);
                    return Err(wire_code(error));
                }
            };
            if let Err(error) = self.coordination.open(
                fd,
                inode,
                flags & open_flags::READ != 0,
                write,
                flags & open_flags::SHARED_WRITE != 0,
            ) {
                let _ = sys::close(ours);
                let _ = sys::close(theirs);
                return Err(error);
            }
            let watch = match self.closures.watch(
                unsafe { owned::BorrowedHandle::<owned::Untyped>::from_raw(ours) },
                dross_rt::abi::event::PEER_CLOSED,
                close_key,
            ) {
                Ok(watch) => watch,
                Err(_) => {
                    self.coordination.close(fd);
                    let _ = sys::close(ours);
                    let _ = sys::close(theirs);
                    return Err(code::LIMIT);
                }
            };
            self.files.push((
                Client {
                    ch: ours,
                    fd,
                    mapped: None,
                    bit: 1,
                    flags: if write { 2 } else { 0 },
                },
                FileConnection::File { writable: write },
                watch,
                close_key,
            ));
            Ok(theirs)
        })();
        match opened {
            Ok(theirs) => Ok((Vec::new(), Some(theirs))),
            Err(e) => {
                // SAFETY: opened above.
                let _ = unsafe { lwext4::oscar_close(fd) };
                Err(e)
            }
        }
    }

    fn open_directory(
        &mut self,
        directory: usize,
        request: &[u8],
    ) -> Result<(Vec<u8>, Option<Handle>), i32> {
        if self.count() >= MAX_OBJECTS {
            return Err(code::LIMIT);
        }
        let dir = &self.directories[directory];
        // Writing can only be kept or given up.
        let writable = u32_at(request, 0)? != 0 && dir.writable;
        let (path, mode) = dir.resolve(request.get(4..).ok_or(code::INVALID)?)?;
        match mode {
            None => return Err(code::NOT_FOUND),
            Some(mode) if mode & S_IFMT != S_IFDIR => return Err(code::NOT_DIRECTORY),
            Some(_) => {}
        }
        let root = String::from(
            path.to_str()
                .map_err(|_| code::INVALID)?
                .trim_end_matches('/'),
        );
        let close_key = self.next_key()?;
        let (ours, theirs) = sys::channel_create().map_err(|_| code::FAILED)?;
        if sys::channel_bind(ours, self.notify, 1).is_err()
            || self.directories.try_reserve(1).is_err()
        {
            let _ = sys::close(ours);
            let _ = sys::close(theirs);
            return Err(code::FAILED);
        }
        match Directory::new(ours, root, writable, &mut self.closures, close_key) {
            Ok(directory) => self.directories.push(directory),
            Err(error) => {
                let _ = sys::close(ours);
                let _ = sys::close(theirs);
                return Err(error);
            }
        }
        Ok((Vec::new(), Some(theirs)))
    }

    fn coordinate(
        &mut self,
        ordinal: u32,
        request: &[u8],
        fd: i32,
    ) -> Result<(Vec<u8>, Option<Handle>), i32> {
        use dross_rt::protocol::filesystem::{LockMode, LockRange, MAX_LOCK_RANGES};
        match ordinal {
            file_ops::SET_LOCKS | file_ops::HAS_CONFLICT => {
                let domain = u32_at(request, 0)?;
                let count = u32_at(request, 4)? as usize;
                if count > MAX_LOCK_RANGES || request.len() != 8 + count * 24 {
                    return Err(code::INVALID);
                }
                let mut ranges = Vec::new();
                ranges.try_reserve_exact(count).map_err(|_| code::LIMIT)?;
                for row in request[8..].chunks_exact(24) {
                    if u32_at(row, 20)? != 0 {
                        return Err(code::INVALID);
                    }
                    let mode = match u32_at(row, 16)? {
                        1 => LockMode::Shared,
                        2 => LockMode::Exclusive,
                        _ => return Err(code::INVALID),
                    };
                    ranges.push(LockRange {
                        offset: u64_at(row, 0)?,
                        length: u64_at(row, 8)?,
                        mode,
                    });
                }
                if ordinal == file_ops::SET_LOCKS {
                    self.coordination.set(fd, domain, &ranges)?;
                    Ok((Vec::new(), None))
                } else {
                    let conflict = self.coordination.conflict(fd, domain, &ranges)?;
                    Ok((u32::from(conflict).to_le_bytes().to_vec(), None))
                }
            }
            file_ops::SHARED_REGION => {
                if request.len() != 16 || u32_at(request, 12)? != 0 || u32_at(request, 8)? > 1 {
                    return Err(code::INVALID);
                }
                let (memory, generation, writable) = self.coordination.region(
                    fd,
                    u32_at(request, 0)?,
                    u32_at(request, 4)?,
                    u32_at(request, 8)? != 0,
                )?;
                let mut out = generation.to_le_bytes().to_vec();
                out.extend_from_slice(&u32::from(writable).to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
                Ok((out, Some(memory.into_raw())))
            }
            file_ops::RELEASE_SHARED if request.is_empty() => {
                self.coordination.release_shared(fd)?;
                Ok((Vec::new(), None))
            }
            _ => Err(code::INVALID),
        }
    }

    fn directory_request(
        &mut self,
        at: usize,
        ordinal: u32,
        request: &[u8],
        deadline: Deadline,
        readonly: bool,
        mapped: &mut [Mapped],
    ) -> Result<(Vec<u8>, Option<Handle>), i32> {
        let done = |payload: Vec<u8>| Ok((payload, None));
        match ordinal {
            directory_ops::OPEN_FILE => self.open_file(at, request, readonly, mapped),
            directory_ops::OPEN_DIRECTORY => self.open_directory(at, request),
            directory_ops::LIST => {
                let dir = &self.directories[at];
                let (path, _) = dir.resolve(b"")?;
                let mut list = 1u32.to_le_bytes().to_vec();
                list.extend_from_slice(&u64_at(request, 0)?.to_le_bytes());
                list.extend_from_slice(path.as_bytes());
                done(mount_op(&list, readonly, mapped)?)
            }
            schema::FILES_READ_LINK => {
                let (path, mode) = self.directories[at].resolve_leaf(request, true)?;
                if mode.ok_or(code::NOT_FOUND)? & S_IFMT != S_IFLNK {
                    return Err(code::INVALID);
                }
                let mut target = alloc::vec![0; 4097];
                let mut size = 0;
                super::check(unsafe {
                    lwext4::oscar_readlink(
                        path.as_ptr(),
                        target.as_mut_ptr().cast(),
                        target.len(),
                        &mut size,
                    )
                })
                .map_err(wire_code)?;
                if size >= target.len() {
                    return Err(code::LIMIT);
                }
                target.truncate(size);
                done(target)
            }
            directory_ops::INFO | schema::FILES_LINK_INFO => {
                let (path, mode) = self.directories[at]
                    .resolve_leaf(request, ordinal == schema::FILES_LINK_INFO)?;
                mode.ok_or(code::NOT_FOUND)?;
                let mut info = 15u32.to_le_bytes().to_vec();
                info.extend_from_slice(path.as_bytes());
                done(mount_op(&info, readonly, mapped)?)
            }
            schema::FILES_SPACE => {
                // Resolve under the pinned root before revealing metadata. The
                // service owns one mounted volume; capacity grants no access
                // to any other directory or file on that volume.
                let (_, mode) = self.directories[at].resolve(request)?;
                mode.ok_or(code::NOT_FOUND)?;
                let mut stats = [0u64; 5];
                super::check(unsafe { lwext4::oscar_statfs(stats.as_mut_ptr()) }).map_err(wire_code)?;
                let total = stats[0].checked_mul(stats[4]).ok_or(code::LIMIT)?;
                let free = stats[1].checked_mul(stats[4]).ok_or(code::LIMIT)?;
                if stats[4] == 0 || free > total { return Err(code::FAILED); }
                let mut bytes = total.to_le_bytes().to_vec();
                bytes.extend_from_slice(&free.to_le_bytes());
                done(bytes)
            }
            directory_ops::CREATE_DIRECTORY | schema::FILES_CREATE_DIRECTORY_MODE => {
                let dir = &self.directories[at];
                dir.require_writable()?;
                let (permissions, path) = if ordinal == schema::FILES_CREATE_DIRECTORY_MODE {
                    let permissions = u32_at(request, 0)?;
                    if permissions & !0o777 != 0 { return Err(code::INVALID); }
                    (permissions, request.get(4..).ok_or(code::INVALID)?)
                } else { (0o755, request) };
                let (path, mode) = dir.resolve(path)?;
                if mode.is_some() {
                    return Err(code::EXISTS);
                }
                let mut create = 3u32.to_le_bytes().to_vec();
                create.extend_from_slice(&(S_IFDIR | permissions).to_le_bytes());
                create.extend_from_slice(&[0; 8]);
                create.extend_from_slice(path.as_bytes());
                done(mount_op(&create, readonly, mapped)?)
            }
            schema::FILES_SET_TIMES => {
                let dir = &self.directories[at];
                dir.require_writable()?;
                let flags = u32_at(request, 0)?;
                if flags & !7 != 0 {
                    return Err(code::INVALID);
                }
                let times = request.get(4..20).ok_or(code::INVALID)?;
                let (path, mode) = dir.resolve_leaf(&request[20..], flags & 4 != 0)?;
                mode.ok_or(code::NOT_FOUND)?;
                let mut update = 13u32.to_le_bytes().to_vec();
                update.extend_from_slice(&(flags & 3).to_le_bytes());
                update.extend_from_slice(times);
                update.extend_from_slice(path.as_bytes());
                done(mount_op(&update, readonly, mapped)?)
            }
            schema::FILES_SYMLINK => {
                let dir = &self.directories[at];
                dir.require_writable()?;
                let name_end = 4 + u32_at(request, 0)? as usize;
                let name = request.get(4..name_end).ok_or(code::INVALID)?;
                let target = request.get(name_end..).ok_or(code::INVALID)?;
                if name.is_empty()
                    || target.is_empty()
                    || target.len() > 4096
                    || target.contains(&0)
                {
                    return Err(code::INVALID);
                }
                let (path, mode) = dir.resolve_leaf(name, true)?;
                if mode.is_some() {
                    return Err(code::EXISTS);
                }
                // Only the new directory entry is resolved. The target is stored literally.
                let mut create = 8u32.to_le_bytes().to_vec();
                create.extend_from_slice(&(path.as_bytes().len() as u32).to_le_bytes());
                create.extend_from_slice(path.as_bytes());
                create.extend_from_slice(target);
                done(mount_op(&create, readonly, mapped)?)
            }
            directory_ops::REMOVE | schema::FILES_UNLINK_FILE | schema::FILES_REMOVE_DIRECTORY => {
                let dir = &self.directories[at];
                dir.require_writable()?;
                if request.is_empty() {
                    return Err(code::INVALID);
                }
                let (path, mode) = dir.resolve_leaf(request, ordinal != directory_ops::REMOVE)?;
                let mode = mode.ok_or(code::NOT_FOUND)?;
                let is_dir = mode & S_IFMT == S_IFDIR;
                if ordinal == schema::FILES_UNLINK_FILE && is_dir {
                    return Err(code::IS_DIRECTORY);
                }
                if ordinal == schema::FILES_REMOVE_DIRECTORY && !is_dir {
                    return Err(code::NOT_DIRECTORY);
                }
                let mut remove = 6u32.to_le_bytes().to_vec();
                remove.extend_from_slice(&u32::from(mode & S_IFMT == S_IFDIR).to_le_bytes());
                remove.extend_from_slice(path.as_bytes());
                done(mount_op(&remove, readonly, mapped)?)
            }
            directory_ops::RENAME | schema::FILES_HARD_LINK => {
                let dir = &self.directories[at];
                dir.require_writable()?;
                let length = u32_at(request, 0)? as usize;
                let from = request.get(4..4 + length).ok_or(code::INVALID)?;
                let to = request.get(4 + length..).ok_or(code::INVALID)?;
                if from.is_empty() || to.is_empty() {
                    return Err(code::INVALID);
                }
                let (from, mode) = dir.resolve(from)?;
                let mode = mode.ok_or(code::NOT_FOUND)?;
                let (to, dest_mode) = dir.resolve(to)?;
                if ordinal == schema::FILES_HARD_LINK {
                    if mode & S_IFMT != S_IFREG {
                        return Err(code::DENIED);
                    }
                    if dest_mode.is_some() {
                        return Err(code::EXISTS);
                    }
                    let mut link = 16u32.to_le_bytes().to_vec();
                    link.extend_from_slice(&(from.as_bytes().len() as u32).to_le_bytes());
                    link.extend_from_slice(from.as_bytes());
                    link.extend_from_slice(to.as_bytes());
                    return done(mount_op(&link, readonly, mapped)?);
                }
                let mut rename = 7u32.to_le_bytes().to_vec();
                rename.extend_from_slice(&u32::from(mode & S_IFMT == S_IFDIR).to_le_bytes());
                rename.extend_from_slice(&(from.as_bytes().len() as u32).to_le_bytes());
                rename.extend_from_slice(from.as_bytes());
                rename.extend_from_slice(to.as_bytes());
                done(mount_op(&rename, readonly, mapped)?)
            }
            directory_ops::SYNC => {
                let flushed = mount_op(&9u32.to_le_bytes(), readonly, mapped)?;
                if self.close_error != 0 {
                    return Err(wire_code(self.close_error));
                }
                done(flushed)
            }
            directory_ops::REMOVE_TREE => {
                self.directories[at].require_writable()?;
                cleanup::remove_tree(&self.directories[at], request, deadline, readonly, mapped)?;
                done(Vec::new())
            }
            _ => Err(code::INVALID),
        }
    }

    /// Answers one request from each object that has one. True if anything happened.
    /// Registers with the broker on `admin`: each client it sends gets a directory of its own.
    /// `programs` is a directory that clients of `programs` can read, which `files` needn't reach. `source` is one that clients of
    /// `source` can read and write, for a code editor; on a disk without it, they get what `files` reaches.
    fn register(
        &mut self,
        admin: Handle,
        public_root: &str,
        writable: bool,
        programs: Option<&str>,
        source: Option<&str>,
        private: &[(&'static str, &str)],
        private_only: bool,
        resumed: bool,
    ) -> Result<(), String> {
        // SAFETY: the bootstrap's handle, which this program uses only here.
        let admin = unsafe { OwnedHandle::from_raw(admin) };
        // A later run of fsd as an init service registers again on the admin channel init kept: the broker replaces
        // the run before's names, and request numbers must not repeat that run's.
        let mut admin = if resumed { directory::Client::resumed(admin) } else { directory::Client::new(admin) };
        let root = String::from(public_root.trim_end_matches('/'));
        let programs = programs.map(|programs| ("programs", programs.trim_end_matches('/'), false));
        // Private stores (Wi-Fi's saved networks, Bluetooth's paired devices),
        // outside the Files root; only their owner's broker rules name them. A
        // writable disk gets each created (0700); on a read-only disk an absent
        // directory means no service.
        for &(_, path) in private.iter().filter(|_| writable) {
            if CString::new(path).is_ok_and(|name| stat_mode(&name).is_err()) {
                let mut create = 3u32.to_le_bytes().to_vec();
                create.extend_from_slice(&(S_IFDIR | 0o700).to_le_bytes());
                create.extend_from_slice(&[0; 8]);
                create.extend_from_slice(path.as_bytes());
                let _ = mount_op(&create, false, &mut []);
            }
        }
        if !private.is_empty() {
            let roots: Vec<String> = private.iter().map(|(_, path)| String::from(path.trim_end_matches('/'))).collect();
            PRIVATE_ROOTS.store(alloc::boxed::Box::leak(alloc::boxed::Box::new(roots)), core::sync::atomic::Ordering::Release);
        }
        let private: Vec<(&str, &str, bool)> = private
            .iter()
            .filter(|(_, path)| CString::new(*path).is_ok_and(|name| stat_mode(&name).is_ok_and(|mode| mode & S_IFMT == S_IFDIR)))
            .map(|&(service, path)| (service, path.trim_end_matches('/'), writable))
            .collect();
        let source = source.map(|source| {
            let is_directory = CString::new(source)
                .is_ok_and(|name| stat_mode(&name).is_ok_and(|mode| mode & S_IFMT == S_IFDIR));
            (
                "source",
                if is_directory {
                    source.trim_end_matches('/')
                } else {
                    root.as_str()
                },
                writable,
            )
        });
        for (name, root, may_write) in [
            ("files", root.as_str(), writable),
            ("files-read", root.as_str(), false),
        ]
        .into_iter()
        .filter(|_| !private_only)
        .chain(programs.filter(|_| !private_only))
        .chain(source.filter(|_| !private_only))
        .chain(private)
        {
            let (ours, theirs) = Channel::pair().map_err(|e| format!("services: {e:?}"))?;
            let ours = ours.into_untyped();
            sys::channel_bind(ours.as_handle().as_raw(), self.notify, 1)
                .map_err(|e| format!("services: {e:?}"))?;
            let until = Deadline::from_now(Duration::from_secs(10));
            admin
                .register(
                    name,
                    schema::PROTOCOL_FILES,
                    directory::ENDPOINT_RIGHTS,
                    theirs.into_untyped(),
                    until,
                )
                .map_err(|e| format!("services: {name}: {e:?}"))?;
            self.providers.push((ours, String::from(root), may_write));
        }
        Ok(())
    }

    /// Takes the broker's offers. A provider that can't answer is finished, as the broker sees it too.
    fn offers(&mut self) -> bool {
        let mut progress = false;
        let mut i = 0;
        while i < self.providers.len() {
            match owned::receive(self.providers[i].0.as_handle(), Deadline::IMMEDIATE) {
                Ok(message) => {
                    progress = true;
                    let answer = directory::decode_offer(message).ok().and_then(|offer| {
                        let channel = offer.endpoint.into_raw();
                        let room = self.count() < MAX_OBJECTS
                            && self.directories.try_reserve(1).is_ok()
                            && sys::channel_bind(channel, self.notify, 1).is_ok();
                        if room {
                            let (root, writable) =
                                (self.providers[i].1.clone(), self.providers[i].2);
                            let close_key = match self.next_key() {
                                Ok(key) => key,
                                Err(_) => {
                                    let _ = sys::close(channel);
                                    return directory::offer_reply(offer.id, schema::STATUS_LIMIT)
                                        .ok();
                                }
                            };
                            match Directory::new(
                                channel,
                                root,
                                writable,
                                &mut self.closures,
                                close_key,
                            ) {
                                Ok(directory) => self.directories.push(directory),
                                Err(_) => {
                                    let _ = sys::close(channel);
                                    return directory::offer_reply(
                                        offer.id,
                                        schema::STATUS_UNAVAILABLE,
                                    )
                                    .ok();
                                }
                            }
                        } else {
                            let _ = sys::close(channel);
                        }
                        directory::offer_reply(
                            offer.id,
                            if room { 0 } else { schema::STATUS_UNAVAILABLE },
                        )
                        .ok()
                    });
                    let sent = answer.is_some_and(|m| {
                        owned::try_send(self.providers[i].0.as_handle(), m).is_ok()
                    });
                    if !sent {
                        self.providers.remove(i);
                    }
                }
                Err(Error::TimedOut | Error::ShouldWait) => i += 1,
                Err(_) => {
                    self.providers.remove(i);
                }
            }
        }
        progress
    }

    fn next_key(&mut self) -> Result<u64, i32> {
        let key = self.next_close_key;
        self.next_close_key = key.checked_add(1).ok_or(code::LIMIT)?;
        Ok(key)
    }
    fn drop_directory(&mut self, at: usize) {
        let directory = self.directories.swap_remove(at);
        let _ = self.closures.forget(directory.closed_watch);
        let error = directory.finish();
        if self.close_error == 0 {
            self.close_error = error;
        }
    }
    /// The inode gives the rendezvous its name even after a rename. The
    /// registering file connection pins it and owns its entire lifetime.
    fn local_connection(
        &mut self,
        fd: i32,
        owner: Handle,
        ordinal: u32,
    ) -> Result<(Vec<u8>, Option<Handle>), i32> {
        let inode = super::file_info(fd).map_err(wire_code)?.inode;
        let at = self.listeners.iter().position(|(i, _, _)| *i == inode);
        if ordinal == schema::FILE_LISTEN_LOCAL {
            if at.is_some() {
                return Err(code::EXISTS);
            }
            self.listeners.try_reserve(1).map_err(|_| code::LIMIT)?;
            let (send, receive) = Channel::pair().map_err(|_| code::LIMIT)?;
            self.listeners.push((inode, owner, send));
            return Ok((Vec::new(), Some(receive.into_raw())));
        }
        let at = at.ok_or(code::NOT_FOUND)?;
        let (client, server) = Channel::pair().map_err(|_| code::LIMIT)?;
        let mut message = owned::Message::new();
        message
            .try_push_handle(server.into_untyped())
            .map_err(|_| code::LIMIT)?;
        self.listeners[at].2.try_send(message).map_err(|e| match e.error {
            Error::ShouldWait => code::BUSY,
            Error::PeerClosed => code::NOT_FOUND,
            _ => code::FAILED,
        })?;
        Ok((Vec::new(), Some(client.into_raw())))
    }

    fn drop_file(&mut self, at: usize, mapped: &mut [Mapped]) {
        let (client, _, watch, _) = self.files.swap_remove(at);
        self.listeners.retain(|(_, owner, _)| *owner != client.ch);
        let _ = self.closures.forget(watch);
        // Stream clones have their own channel but pin this same open owner.
        if self
            .files
            .iter()
            .any(|(other, _, _, _)| other.fd == client.fd)
        {
            let _ = sys::close(client.ch);
            return;
        }
        self.coordination.close(client.fd);
        let error = close_client(client, mapped);
        if self.close_error == 0 {
            self.close_error = error;
        }
    }
    /// Closing a pinned unlinked inode can dirty the journal. Observe final
    /// peer departures before servicing a later request (especially SYNC), so
    /// its real flush includes those close-triggered orphan updates. No scan of
    /// every endpoint or arbitrary delay substitutes for the kernel signal.
    fn reap_closed(&mut self, mapped: &mut [Mapped]) -> bool {
        let mut progress = false;
        for _ in 0..MAX_OBJECTS.div_ceil(dross_rt::abi::EVENT_BATCH_LIMIT) + 1 {
            let mut taken =
                [dross_rt::abi::event::Event::default(); dross_rt::abi::EVENT_BATCH_LIMIT];
            let count = match self.closures.wait(Deadline::IMMEDIATE) {
                Ok(events) => {
                    taken[..events.len()].copy_from_slice(events);
                    events.len()
                }
                Err(_) => break,
            };
            for event in &taken[..count] {
                if event.observed & dross_rt::abi::event::PEER_CLOSED == 0 {
                    continue;
                }
                if let Some(at) = self
                    .directories
                    .iter()
                    .position(|d| d.close_key == event.key && d.closed_watch == event.subscription)
                {
                    self.drop_directory(at);
                    progress = true;
                } else if let Some(at) = self.files.iter().position(|(_, _, watch, key)| {
                    *key == event.key && *watch == event.subscription
                }) {
                    self.drop_file(at, mapped);
                    progress = true;
                }
            }
        }
        progress
    }

    pub fn poll(&mut self, buffer: &mut [u8], readonly: bool, mapped: &mut [Mapped]) -> bool {
        let mut progress = self.offers();
        progress |= self.reap_closed(mapped);
        let mut i = 0;
        while i < self.directories.len() {
            let channel = self.directories[i].channel;
            let mut handles = [Handle(0); 1];
            match sys::channel_read(channel, buffer, &mut handles, 0) {
                Ok((length, attached)) => {
                    progress = true;
                    let _ = unsafe { lwext4::oscar_maintain() };
                    for handle in handles.into_iter().take(attached) {
                        let _ = sys::close(handle);
                    }
                    let parsed = parse(&buffer[..length], attached, schema::PROTOCOL_FILES);
                    let answered = parsed.is_some_and(|(ordinal, id, request)| {
                        self.reap_closed(mapped);
                        let Some(at) = self.directories.iter().position(|d| d.channel == channel)
                        else {
                            return false;
                        };
                        let deadline = Deadline::at_monotonic_ns(
                            u64_at(&buffer[schema::MAX_HEADER_BYTES..length], 0).unwrap_or(0),
                        );
                        let result = self
                            .directory_request(at, ordinal, request, deadline, readonly, mapped);
                        if !matches!(
                            ordinal,
                            directory_ops::LIST
                                | directory_ops::INFO
                                | directory_ops::SYNC
                                | schema::FILES_LINK_INFO
                                | schema::FILES_READ_LINK
                                | schema::FILES_SPACE
                        ) {
                            changed();
                        }
                        reply(channel, schema::PROTOCOL_FILES, ordinal, id, result)
                    });
                    if !answered {
                        if let Some(at) = self.directories.iter().position(|d| d.channel == channel)
                        {
                            self.drop_directory(at);
                        }
                        continue;
                    }
                }
                Err(Error::TimedOut | Error::ShouldWait) => {}
                Err(_) => {
                    progress = true;
                    if let Some(at) = self.directories.iter().position(|d| d.channel == channel) {
                        self.drop_directory(at);
                    }
                    continue;
                }
            }
            i = self
                .directories
                .iter()
                .position(|d| d.channel == channel)
                .map_or(i, |at| at + 1);
        }
        let mut i = 0;
        while i < self.files.len() {
            let (channel, fd) = (self.files[i].0.ch, self.files[i].0.fd);
            let mut handles = [Handle(0); 1];
            match sys::channel_read(channel, buffer, &mut handles, 0) {
                Ok((length, attached)) => {
                    progress = true;
                    let _ = unsafe { lwext4::oscar_maintain() };
                    for handle in handles.into_iter().take(attached) {
                        let _ = sys::close(handle);
                    }
                    let parsed = parse(&buffer[..length], attached, schema::PROTOCOL_FILE);
                    let answered = parsed.is_some_and(|(ordinal, id, request)| {
                        self.reap_closed(mapped);
                        let Some((_, connection, _, _)) = self
                            .files
                            .iter()
                            .find(|(client, _, _, _)| client.ch == channel)
                        else {
                            return false;
                        };
                        let writable = match connection.clone() {
                            FileConnection::File { writable }
                                if ordinal != schema::FILE_OPEN_STREAM =>
                            {
                                writable
                            }
                            FileConnection::Stream { access, .. }
                                if matches!(ordinal,
                                    file_ops::READ | file_ops::WRITE | file_ops::APPEND
                                    | file_ops::INFO | file_ops::TRUNCATE | file_ops::SYNC
                                    | file_ops::SET_PERMISSIONS | schema::FILE_SET_TIMES) =>
                            {
                                // A stream is still a file capability. Metadata and
                                // positional I/O leave its shared sequential cursor
                                // unchanged, and must honor this endpoint's attenuated
                                // access rather than the backing open owner's access.
                                if ordinal == file_ops::READ && access & open_flags::READ == 0 {
                                    return reply(channel, schema::PROTOCOL_FILE, ordinal, id, Err(code::DENIED));
                                }
                                access & open_flags::WRITE != 0
                            }
                            connection => {
                                let deadline = Deadline::at_monotonic_ns(
                                    u64_at(&buffer[schema::MAX_HEADER_BYTES..length], 0)
                                        .unwrap_or(0),
                                );
                                let result = if deadline.has_elapsed() {
                                    Err(code::TIMED_OUT)
                                } else {
                                    self.stream_request(connection, fd, ordinal, request, mapped)
                                };
                                if ordinal == schema::FILE_WRITE_STREAM && result.is_ok() {
                                    changed();
                                }
                                return reply(channel, schema::PROTOCOL_FILE, ordinal, id, result);
                            }
                        };
                        if matches!(ordinal, schema::FILE_LISTEN_LOCAL | schema::FILE_CONNECT_LOCAL) {
                            let deadline = Deadline::at_monotonic_ns(
                                u64_at(&buffer[schema::MAX_HEADER_BYTES..length], 0).unwrap_or(0),
                            );
                            let result = if !writable {
                                Err(code::DENIED)
                            } else if !request.is_empty() {
                                Err(code::INVALID)
                            } else if deadline.has_elapsed() {
                                Err(code::TIMED_OUT)
                            } else {
                                self.local_connection(fd, channel, ordinal)
                            };
                            return reply(channel, schema::PROTOCOL_FILE, ordinal, id, result);
                        }
                        if ordinal == file_ops::READ {
                            if !self.coordination.readable(fd) {
                                return reply(
                                    channel,
                                    schema::PROTOCOL_FILE,
                                    ordinal,
                                    id,
                                    Err(code::DENIED),
                                );
                            }
                            return read_reply(
                                channel,
                                id,
                                request,
                                fd,
                                mapped,
                                &mut self.read_message,
                            );
                        }
                        let mut result = if (file_ops::SET_LOCKS..=file_ops::RELEASE_SHARED)
                            .contains(&ordinal)
                        {
                            let deadline = Deadline::at_monotonic_ns(
                                u64_at(&buffer[schema::MAX_HEADER_BYTES..length], 0).unwrap_or(0),
                            );
                            if deadline.has_elapsed() {
                                Err(code::TIMED_OUT)
                            } else {
                                self.coordinate(ordinal, request, fd)
                            }
                        } else {
                            file_request(ordinal, request, fd, writable, mapped)
                                .map(|payload| (payload, None))
                        };
                        if ordinal == file_ops::SYNC && self.close_error != 0 {
                            result = Err(wire_code(self.close_error));
                        }
                        if matches!(
                            ordinal,
                            file_ops::WRITE
                                | file_ops::APPEND
                                | file_ops::TRUNCATE
                                | file_ops::SET_PERMISSIONS
                                | schema::FILE_SET_TIMES
                        ) {
                            changed();
                        }
                        reply(channel, schema::PROTOCOL_FILE, ordinal, id, result)
                    });
                    if !answered {
                        if let Some(at) = self
                            .files
                            .iter()
                            .position(|(client, _, _, _)| client.ch == channel)
                        {
                            self.drop_file(at, mapped);
                        }
                        continue;
                    }
                }
                Err(Error::TimedOut | Error::ShouldWait) => {}
                Err(_) => {
                    progress = true;
                    if let Some(at) = self
                        .files
                        .iter()
                        .position(|(client, _, _, _)| client.ch == channel)
                    {
                        self.drop_file(at, mapped);
                    }
                    continue;
                }
            }
            i = self
                .files
                .iter()
                .position(|(client, _, _, _)| client.ch == channel)
                .map_or(i, |at| at + 1);
        }
        progress
    }

    /// Closes everything, before the filesystem unmounts.
    pub fn close(mut self, mapped: &mut [Mapped]) -> i64 {
        while !self.directories.is_empty() {
            self.drop_directory(0);
        }
        while !self.files.is_empty() {
            self.drop_file(0, mapped);
        }
        self.close_error
    }
}

fn file_request(
    ordinal: u32,
    request: &[u8],
    fd: i32,
    writable: bool,
    mapped: &mut [Mapped],
) -> Result<Vec<u8>, i32> {
    let require_writable = || if writable { Ok(()) } else { Err(code::DENIED) };
    match ordinal {
        schema::FILE_SET_TIMES => {
            require_writable()?;
            if request.len() != 20 || u32_at(request, 0)? & !3 != 0 {
                return Err(code::INVALID);
            }
            let mut set = 6u32.to_le_bytes().to_vec();
            set.extend_from_slice(request);
            file_op(&set, fd, mapped)
        }
        file_ops::APPEND => {
            require_writable()?;
            let mut write = 2u32.to_le_bytes().to_vec();
            write.extend_from_slice(&u64::MAX.to_le_bytes());
            write.extend_from_slice(request);
            file_op(&write, fd, mapped)
        }
        file_ops::WRITE => {
            require_writable()?;
            let mut write = 2u32.to_le_bytes().to_vec();
            write.extend_from_slice(&u64_at(request, 0)?.to_le_bytes());
            write.extend_from_slice(request.get(8..).ok_or(code::INVALID)?);
            // Only how much was written, not where that left the file.
            Ok(file_op(&write, fd, mapped)?
                .get(8..16)
                .ok_or(code::FAILED)?
                .to_vec())
        }
        file_ops::INFO => file_op(&3u32.to_le_bytes(), fd, mapped),
        file_ops::TRUNCATE => {
            require_writable()?;
            let mut truncate = 4u32.to_le_bytes().to_vec();
            truncate.extend_from_slice(&u64_at(request, 0)?.to_le_bytes());
            file_op(&truncate, fd, mapped)
        }
        file_ops::SYNC => file_op(&7u32.to_le_bytes(), fd, mapped),
        file_ops::SET_PERMISSIONS => {
            require_writable()?;
            let bits = u32_at(request, 0)?;
            if bits & !0o777 != 0 {
                return Err(code::INVALID);
            }
            // Only regular files are opened here. Owner and group stay as they are.
            let mut set = 5u32.to_le_bytes().to_vec();
            set.extend_from_slice(&(S_IFREG | bits).to_le_bytes());
            set.extend_from_slice(&u32::MAX.to_le_bytes());
            set.extend_from_slice(&u32::MAX.to_le_bytes());
            file_op(&set, fd, mapped)
        }
        _ => Err(code::INVALID),
    }
}

/// Starts from the capability on `channel` and the broker's admin connection on `services`, if the bootstrap has
/// them, each reaching `root`. A root that isn't a directory is an error for the boot's log.
pub fn start(
    channel: Option<Handle>,
    services: Option<Handle>,
    root: &str,
    channel_root: Option<&str>,
    programs: Option<&str>,
    source: Option<&str>,
    writable: bool,
    private: &[(&'static str, &str)],
    private_only: bool,
    notify: Handle,
    resumed: bool,
) -> Result<Option<Objects>, String> {
    if channel.is_none() && services.is_none() {
        return Ok(None);
    }
    // A disk that was just formatted has neither directory. On a writable one they are made, so the same line
    // serves a new disk and one that has been in use; a read-only disk without them is still refused.
    if writable {
        for path in [Some(root), programs].into_iter().flatten().filter(|path| path.trim_matches('/') != "") {
            if CString::new(path).is_ok_and(|name| stat_mode(&name).is_err()) {
                let mut create = 3u32.to_le_bytes().to_vec();
                create.extend_from_slice(&(S_IFDIR | 0o755).to_le_bytes());
                create.extend_from_slice(&[0; 8]);
                create.extend_from_slice(path.as_bytes());
                if mount_op(&create, false, &mut []).is_ok() {
                    dross_rt::println!("new directory {path}");
                }
            }
        }
    }
    let name = CString::new(root).map_err(|_| String::from("bad files-root"))?;
    let mode = stat_mode(&name).map_err(|e| format!("files-root {root}: {e}"))?;
    if mode & S_IFMT != S_IFDIR {
        return Err(format!("files-root {root} isn't a directory"));
    }
    let mut objects =
        Objects::new(channel, channel_root.unwrap_or(root), writable, notify).map_err(|e| format!("files: {e}"))?;
    if let Some(admin) = services {
        objects.register(admin, root, writable, programs, source, private, private_only, resumed)?;
    }
    Ok(Some(objects))
}
