//! Directory and file capabilities for native programs, beside the kernel's mount. A directory capability reaches only
//! what is below it: a path has no `..`, and no path passes through or ends at a symbolic link, so nothing can lead out.
//! The server is one thread, so nothing changes between checking a path and using it. Each request becomes one of the
//! mount's operations, so that mapped files, journaling and limits are the same for both.
use super::{close_client, file_read, handle, handle_file, lwext4, stat_mode, Client, Mapped};
use alloc::{ffi::CString, format, string::String, vec::Vec};
use dross_rt::protocol::{
    filesystem::{code, directory_ops, file_ops, open_flags, MAX_TRANSFER},
    frame::{Frame, Header},
    network::reply_message,
    schema,
};
use dross_rt::{
    deadline::{Deadline, Duration},
    owned::{self, Channel, OwnedHandle},
    protocol::directory,
    sys, Error, Handle,
};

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
}

pub struct Objects {
    directories: Vec<Directory>,
    files: Vec<(Client, bool)>,
    notify: Handle,
    /// The broker's control channels for each service, with what its clients reach and whether they may write.
    providers: Vec<(OwnedHandle, String, bool)>,
    root: String,
    read_message: Vec<u8>,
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
    /// The absolute path for `relative`, every part of which so far is no symbolic link. Empty names this directory.
    /// `Ok((path, None))` means the last part doesn't exist, which is for the caller to judge.
    fn resolve(&self, relative: &[u8]) -> Result<(CString, Option<u32>), i32> {
        let relative = core::str::from_utf8(relative).map_err(|_| code::INVALID)?;
        let mut path = self.root.clone();
        if relative.is_empty() {
            let name = if path.is_empty() { String::from("/") } else { path };
            let name = CString::new(name).map_err(|_| code::INVALID)?;
            return Ok((name, Some(S_IFDIR)));
        }
        let mut mode = None;
        for part in relative.split('/') {
            if part.is_empty() || part == "." || part == ".." || part.contains('\0') {
                return Err(code::INVALID);
            }
            // Only the last part may be missing.
            let Some(above) = mode.or(if path.len() == self.root.len() { Some(S_IFDIR) } else { None }) else {
                return Err(code::NOT_FOUND);
            };
            if above & S_IFMT != S_IFDIR {
                return Err(code::NOT_DIRECTORY);
            }
            path.push('/');
            path.push_str(part);
            let full = CString::new(path.as_str()).map_err(|_| code::INVALID)?;
            mode = match stat_mode(&full) {
                Ok(mode) if mode & S_IFMT == S_IFLNK => return Err(code::DENIED),
                Ok(mode) => Some(mode),
                Err(-2) => None,
                Err(e) => return Err(wire_code(e)),
            };
        }
        Ok((CString::new(path).map_err(|_| code::INVALID)?, mode))
    }

    fn require_writable(&self) -> Result<(), i32> {
        if self.writable { Ok(()) } else { Err(code::DENIED) }
    }
}

/// Goes up, before the reply, after anything a native program may have changed. unixd keeps what it has read and looked up
/// for as long as nothing has changed, and knows of what Linux programs do itself; this is how it learns of the rest,
/// without asking. A page of memory, op 20 on the filesystem channel.
pub static NATIVE_CHANGES: core::sync::atomic::AtomicPtr<core::sync::atomic::AtomicU64> = core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());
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
    Ok(u32::from_le_bytes(bytes.get(at..at + 4).ok_or(code::INVALID)?.try_into().unwrap()))
}
fn u64_at(bytes: &[u8], at: usize) -> Result<u64, i32> {
    Ok(u64::from_le_bytes(bytes.get(at..at + 8).ok_or(code::INVALID)?.try_into().unwrap()))
}

/// Sends a reply. False if the client can't take it, which ends the object.
fn reply(channel: Handle, protocol: u32, ordinal: u32, id: u64, result: Result<(Vec<u8>, Option<Handle>), i32>) -> bool {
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
fn read_reply(channel: Handle, id: u64, request: &[u8], fd: i32, mapped: &mut [Mapped], message: &mut [u8]) -> bool {
    // The reply's status, then the file protocol's own, as `reply` sends them.
    const STATUS: usize = schema::MAX_HEADER_BYTES;
    const WIRE: usize = STATUS + 4;
    const BODY: usize = WIRE + 4;
    let failed = |wire| reply(channel, schema::PROTOCOL_FILE, file_ops::READ, id, Err(wire));
    let (Ok(offset), Ok(count)) = (u64_at(request, 0), u32_at(request, 8)) else {
        return failed(code::INVALID);
    };
    let count = (count as usize).min(MAX_TRANSFER);
    let n = match file_read(fd, offset, &mut message[BODY..BODY + count], mapped) {
        Ok(n) => n,
        Err(errno) => return failed(wire_code(errno)),
    };
    let header = Header::new(schema::PROTOCOL_FILE, 1, schema::KIND_REPLY, file_ops::READ, id, BODY - STATUS + n, 0);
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
    Some((frame.header.ordinal, frame.header.request_id, frame.body.get(DEADLINE..)?))
}

impl Objects {
    /// `root` is what the capability on `channel` reaches.
    pub fn new(channel: Option<Handle>, root: &str, writable: bool, notify: Handle) -> Result<Self, i32> {
        let root = String::from(root.trim_end_matches('/'));
        let mut directories = Vec::new();
        if let Some(channel) = channel {
            sys::channel_bind(channel, notify, 1).map_err(|_| code::FAILED)?;
            directories.push(Directory { channel, root: root.clone(), writable });
        }
        Ok(Self { directories, files: Vec::new(), notify, providers: Vec::new(), root, read_message: alloc::vec![0; schema::MAX_MESSAGE_BYTES] })
    }

    fn count(&self) -> usize {
        self.directories.len() + self.files.len()
    }

    fn open_file(&mut self, directory: usize, request: &[u8], readonly: bool, mapped: &mut [Mapped]) -> Result<(Vec<u8>, Option<Handle>), i32> {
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
        if write || flags & open_flags::CREATE != 0 {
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
        super::check(unsafe { lwext4::oscar_open(path.as_ptr(), if write { 2 } else { 0 }, &mut fd) }).map_err(wire_code)?;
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
            let (ours, theirs) = sys::channel_create().map_err(|_| code::FAILED)?;
            if sys::channel_bind(ours, self.notify, 1).is_err() {
                let _ = sys::close(ours);
                let _ = sys::close(theirs);
                return Err(code::FAILED);
            }
            self.files.try_reserve(1).map_err(|_| code::LIMIT)?;
            self.files.push((Client { ch: ours, fd, mapped: None, bit: 1 }, write));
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

    fn open_directory(&mut self, directory: usize, request: &[u8]) -> Result<(Vec<u8>, Option<Handle>), i32> {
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
        let root = String::from(path.to_str().map_err(|_| code::INVALID)?.trim_end_matches('/'));
        let (ours, theirs) = sys::channel_create().map_err(|_| code::FAILED)?;
        if sys::channel_bind(ours, self.notify, 1).is_err() || self.directories.try_reserve(1).is_err() {
            let _ = sys::close(ours);
            let _ = sys::close(theirs);
            return Err(code::FAILED);
        }
        self.directories.push(Directory { channel: ours, root, writable });
        Ok((Vec::new(), Some(theirs)))
    }

    fn directory_request(&mut self, at: usize, ordinal: u32, request: &[u8], readonly: bool, mapped: &mut [Mapped]) -> Result<(Vec<u8>, Option<Handle>), i32> {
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
            directory_ops::INFO => {
                let (path, mode) = self.directories[at].resolve(request)?;
                mode.ok_or(code::NOT_FOUND)?;
                let mut info = 15u32.to_le_bytes().to_vec();
                info.extend_from_slice(path.as_bytes());
                done(mount_op(&info, readonly, mapped)?)
            }
            directory_ops::CREATE_DIRECTORY => {
                let dir = &self.directories[at];
                dir.require_writable()?;
                let (path, mode) = dir.resolve(request)?;
                if mode.is_some() {
                    return Err(code::EXISTS);
                }
                let mut create = 3u32.to_le_bytes().to_vec();
                create.extend_from_slice(&(S_IFDIR | 0o755).to_le_bytes());
                create.extend_from_slice(&[0; 8]);
                create.extend_from_slice(path.as_bytes());
                done(mount_op(&create, readonly, mapped)?)
            }
            directory_ops::REMOVE => {
                let dir = &self.directories[at];
                dir.require_writable()?;
                if request.is_empty() {
                    return Err(code::INVALID);
                }
                let (path, mode) = dir.resolve(request)?;
                let mode = mode.ok_or(code::NOT_FOUND)?;
                let mut remove = 6u32.to_le_bytes().to_vec();
                remove.extend_from_slice(&u32::from(mode & S_IFMT == S_IFDIR).to_le_bytes());
                remove.extend_from_slice(path.as_bytes());
                done(mount_op(&remove, readonly, mapped)?)
            }
            directory_ops::RENAME => {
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
                let (to, _) = dir.resolve(to)?;
                let mut rename = 7u32.to_le_bytes().to_vec();
                rename.extend_from_slice(&u32::from(mode & S_IFMT == S_IFDIR).to_le_bytes());
                rename.extend_from_slice(&(from.as_bytes().len() as u32).to_le_bytes());
                rename.extend_from_slice(from.as_bytes());
                rename.extend_from_slice(to.as_bytes());
                done(mount_op(&rename, readonly, mapped)?)
            }
            directory_ops::SYNC => done(mount_op(&9u32.to_le_bytes(), readonly, mapped)?),
            _ => Err(code::INVALID),
        }
    }

    /// Answers one request from each object that has one. True if anything happened.
    /// Registers with the broker on `admin`: each client it sends gets a directory of its own.
    /// `programs` is a directory that clients of `programs` can read, which `files` needn't reach. `source` is one that clients of
    /// `source` can read and write, for a code editor; on a disk without it, they get what `files` reaches.
    /// `assets` is a separate read-only directory of application data.
    fn register(&mut self, admin: Handle, writable: bool, programs: Option<&str>, source: Option<&str>, assets: Option<&str>, assets_only: bool) -> Result<(), String> {
        // SAFETY: the bootstrap's handle, which this program uses only here.
        let mut admin = directory::Client::new(unsafe { OwnedHandle::from_raw(admin) });
        let root = self.root.clone();
        let programs = programs.map(|programs| ("programs", programs.trim_end_matches('/'), false));
        let assets = assets.map(|assets| ("assets", assets.trim_end_matches('/'), false));
        let source = source.map(|source| {
            let is_directory = CString::new(source).is_ok_and(|name| stat_mode(&name).is_ok_and(|mode| mode & S_IFMT == S_IFDIR));
            ("source", if is_directory { source.trim_end_matches('/') } else { root.as_str() }, writable)
        });
        for (name, root, may_write) in [("files", root.as_str(), writable), ("files-read", root.as_str(), false)].into_iter().filter(|_| !assets_only).chain(programs.filter(|_| !assets_only)).chain(source.filter(|_| !assets_only)).chain(assets) {
            let (ours, theirs) = Channel::pair().map_err(|e| format!("services: {e:?}"))?;
            let ours = ours.into_untyped();
            sys::channel_bind(ours.as_handle().as_raw(), self.notify, 1).map_err(|e| format!("services: {e:?}"))?;
            let until = Deadline::from_now(Duration::from_secs(10));
            admin
                .register(name, schema::PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, theirs.into_untyped(), until)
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
                            let (root, writable) = (self.providers[i].1.clone(), self.providers[i].2);
                            self.directories.push(Directory { channel, root, writable });
                        } else {
                            let _ = sys::close(channel);
                        }
                        directory::offer_reply(offer.id, if room { 0 } else { schema::STATUS_UNAVAILABLE }).ok()
                    });
                    let sent = answer.is_some_and(|m| owned::try_send(self.providers[i].0.as_handle(), m).is_ok());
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

    pub fn poll(&mut self, buffer: &mut [u8], readonly: bool, mapped: &mut [Mapped]) -> bool {
        let mut progress = self.offers();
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
                        let result = self.directory_request(i, ordinal, request, readonly, mapped);
                        if !matches!(ordinal, directory_ops::LIST | directory_ops::INFO | directory_ops::SYNC) {
                            changed();
                        }
                        reply(channel, schema::PROTOCOL_FILES, ordinal, id, result)
                    });
                    if !answered {
                        let _ = sys::close(channel);
                        self.directories.swap_remove(i);
                        continue;
                    }
                }
                Err(Error::TimedOut | Error::ShouldWait) => {}
                Err(_) => {
                    progress = true;
                    let _ = sys::close(channel);
                    self.directories.swap_remove(i);
                    continue;
                }
            }
            i += 1;
        }
        let mut i = 0;
        while i < self.files.len() {
            let (channel, fd, writable) = (self.files[i].0.ch, self.files[i].0.fd, self.files[i].1);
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
                        if ordinal == file_ops::READ {
                            return read_reply(channel, id, request, fd, mapped, &mut self.read_message);
                        }
                        let result = file_request(ordinal, request, fd, writable, mapped).map(|payload| (payload, None));
                        if matches!(ordinal, file_ops::WRITE | file_ops::TRUNCATE) {
                            changed();
                        }
                        reply(channel, schema::PROTOCOL_FILE, ordinal, id, result)
                    });
                    if !answered {
                        let (client, _) = self.files.swap_remove(i);
                        close_client(client, mapped);
                        continue;
                    }
                }
                Err(Error::TimedOut | Error::ShouldWait) => {}
                Err(_) => {
                    progress = true;
                    let (client, _) = self.files.swap_remove(i);
                    close_client(client, mapped);
                    continue;
                }
            }
            i += 1;
        }
        progress
    }

    /// Closes everything, before the filesystem unmounts.
    pub fn close(self, mapped: &mut [Mapped]) {
        for directory in self.directories {
            let _ = sys::close(directory.channel);
        }
        for (client, _) in self.files {
            close_client(client, mapped);
        }
    }
}

fn file_request(ordinal: u32, request: &[u8], fd: i32, writable: bool, mapped: &mut [Mapped]) -> Result<Vec<u8>, i32> {
    let require_writable = || if writable { Ok(()) } else { Err(code::DENIED) };
    match ordinal {
        file_ops::WRITE => {
            require_writable()?;
            let mut write = 2u32.to_le_bytes().to_vec();
            write.extend_from_slice(&u64_at(request, 0)?.to_le_bytes());
            write.extend_from_slice(request.get(8..).ok_or(code::INVALID)?);
            // Only how much was written, not where that left the file.
            Ok(file_op(&write, fd, mapped)?.get(8..16).ok_or(code::FAILED)?.to_vec())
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
pub fn start(channel: Option<Handle>, services: Option<Handle>, root: &str, programs: Option<&str>, source: Option<&str>, assets: Option<&str>, assets_only: bool, writable: bool, notify: Handle) -> Result<Option<Objects>, String> {
    if channel.is_none() && services.is_none() {
        return Ok(None);
    }
    let name = CString::new(root).map_err(|_| String::from("bad files-root"))?;
    let mode = stat_mode(&name).map_err(|e| format!("files-root {root}: {e}"))?;
    if mode & S_IFMT != S_IFDIR {
        return Err(format!("files-root {root} isn't a directory"));
    }
    let mut objects = Objects::new(channel, root, writable, notify).map_err(|e| format!("files: {e}"))?;
    if let Some(admin) = services {
        if assets_only && assets.is_none() { return Err(String::from("assets-only requires assets-root")); }
        objects.register(admin, writable, programs, source, assets, assets_only)?;
    }
    Ok(Some(objects))
}
