//! Filesystem RPC for userspace fsd. The wire format and writable limits are
//! documented in user/fsd/README.md. Requests are serialized per mount.
//!
//! fsd runs as an init `service`, and init keeps the mount channel open across its runs. A run that stops hands its
//! open files and mapped memory to the next, so nothing here notices. A run that starts without that handoff (the one
//! before crashed) writes RESET on the mount channel first: what was kept from the old run is dropped, and BARRIER
//! tells whether the request outstanding then was answered or lost with the run that read it (EIO). An open file or a
//! mapping from a run that has gone answers ESTALE.
//!
//! Changes the dead run answered but hadn't committed may be gone, as at a power cut, but the programs that made them
//! are still running and must hear of it, as fsync tells of a failed write-back: each process with such a change gets
//! EIO from its next sync on the mount, and a sync whose answer comes from a run after a RESET it waited across gets EIO
//! too (`Changed`). Otherwise a sync answered by the next run, which has nothing of the dead run's to write, would say
//! all was on the disk (#2121: renamed records lost, test-restart-vm.py `phone`).
use super::*;
use crate::{
    ipc::{ChannelEnd, Message},
    memory::Memory,
    object::{Entry, Object},
};
use dross_abi::{Error, personality::UnmountError};

#[derive(Clone, Copy)]
enum Unmount {
    Unsent,
    Pending,
    Finished(Result<(), UnmountError>),
}

static NEXT_DEVICE: AtomicU64 = AtomicU64::new(2);
pub struct Mount {
    pub device: u64,
    endpoint: Arc<ChannelEnd>,
    busy: WaitCell<bool>,
    // Once shutdown takes the mount channel, only shutdown can read its replies.
    draining: core::sync::atomic::AtomicBool,
    unmount: Mutex<Unmount>,
    mode: core::sync::atomic::AtomicU8,
    /// Each mapped inode's memory, and whether the server has been told it may be written. A live view keeps its
    /// inode open, so its number can't have been reused.
    views: Mutex<alloc::collections::BTreeMap<u64, (Weak<Memory>, bool)>>,
    /// Inodes ever mapped writable. A live mapping holds the memory where this server can't see it, so a view gone from
    /// here says nothing about whether some program can still store in the file.
    mapped_writable: Mutex<alloc::collections::BTreeSet<u64>>,
    /// Goes up after anything that may have changed the filesystem. All changes pass through here: what was looked up
    /// since is still true, and needn't wait behind a program's large read to be asked again.
    changes: Arc<AtomicU64>,
    /// Goes up after a name goes, by removing or renaming: a listing asked for meanwhile may name what is gone.
    removals: AtomicU64,
    contents: Arc<Contents>,
    asked_native: core::sync::atomic::AtomicBool,
    /// Whether the server has answered. init registers a `mount` line long before its server starts.
    served: core::sync::atomic::AtomicBool,
    /// BARRIER's numbers, never repeated on this mount.
    barriers: AtomicU64,
    /// Changes not yet synced, and who made them (`Changed`); shared with the mount's open files.
    changed: Arc<Mutex<Changed>>,
}
/// fsd's RESET (user/fsd/src/restart.rs), first on the mount channel from a run that started without the last one's
/// handoff, and BARRIER's answer: `i64` marker (a reply's status is never positive), `u64`.
const RESET: i64 = i64::from_le_bytes(*b"fsdreset");
const BARRIER: i64 = i64::from_le_bytes(*b"barrier!");
const BARRIER_OP: u32 = 22;
fn marker(reply: &Message) -> Option<(i64, u64)> {
    let b = reply.bytes.get(..16).filter(|_| reply.bytes.len() == 16)?;
    let status = i64::from_le_bytes(b[..8].try_into().unwrap());
    (status > 0).then(|| (status, u64::from_le_bytes(b[8..].try_into().unwrap())))
}
/// A channel's peer gone means the server's run has: the request (and the file it named) is stale.
fn write_error(error: (dross_abi::Error, Message)) -> Errno {
    if error.0 == dross_abi::Error::PeerClosed { ESTALE } else { EIO }
}
fn read_error(error: crate::ipc::ReadError) -> Errno {
    match error {
        crate::ipc::ReadError::PeerClosed => ESTALE,
        crate::ipc::ReadError::Wait(crate::sched::WaitError::TimedOut) => EAGAIN,
        _ => EIO,
    }
}
fn status(reply: Message) -> Result<Message, Errno> {
    let status = reply.bytes.get(..8).map(|b| i64::from_le_bytes(b.try_into().unwrap())).ok_or(EIO)?;
    if status < 0 { Err(-status) } else { Ok(reply) }
}
/// How long a request waits for the first answer from a server. A server that has started has long answered the
/// question `Mount::new` left it; one that hasn't may not start for minutes, and its caller couldn't even be killed
/// while it waits (`rpc` reads the reply uninterruptibly). Anything looking at the mount point, as `ls /` does, gets
/// EAGAIN until then.
const FIRST_ANSWER_NS: u64 = 50_000_000;
/// What the mount's current run of fsd has answered as changed and not yet synced, and who changed it, so a RESET can
/// tell each of those processes that their changes may be lost. fsd's sync is of the whole filesystem, so a sync covers
/// every change answered before it was asked.
#[derive(Default)]
struct Changed {
    /// Changes answered, numbered on this mount from 1.
    count: u64,
    /// The changes the last successful sync covered.
    synced: u64,
    /// Each process's last change, while it isn't covered by a sync.
    by: alloc::collections::BTreeMap<u32, u64>,
    /// Processes whose unsynced changes a dead run took with it: their next sync fails with EIO.
    lost: alloc::collections::BTreeSet<u32>,
    /// RESETs settled on this mount, so a sync can tell that its answer came from a later run than the one asked.
    runs: u64,
}
impl Changed {
    fn caller() -> Option<u32> {
        crate::sched::try_current().and_then(|t| t.process.as_ref().map(|p| p.pid()))
    }
    /// A change the current run answered, made by process `pid` (None: not a Unix process's).
    fn changed(&mut self, pid: Option<u32>) {
        self.count += 1;
        if let Some(pid) = pid {
            self.by.insert(pid, self.count);
        }
    }
    /// What a sync asked now must cover: (changes so far, runs so far).
    fn asking(&self) -> (u64, u64) {
        (self.count, self.runs)
    }
    /// A sync asked at `asked` succeeded. EIO if a RESET came between asking and the answer (the answer is the next
    /// run's, which had nothing of the dead one's to write) or the caller's changes went with a run.
    fn synced(&mut self, asked: (u64, u64), caller: Option<u32>) -> Result<(), Errno> {
        if self.runs != asked.1 {
            if let Some(pid) = caller {
                self.lost.remove(&pid);
            }
            return Err(EIO);
        }
        self.synced = self.synced.max(asked.0);
        let synced = self.synced;
        self.by.retain(|_, last| *last > synced);
        if caller.is_some_and(|pid| self.lost.remove(&pid)) {
            return Err(EIO);
        }
        Ok(())
    }
    /// A run went without handing over: whoever had a change it hadn't synced may have lost it.
    fn reset(&mut self) {
        let synced = self.synced;
        for (pid, last) in core::mem::take(&mut self.by) {
            if last > synced {
                self.lost.insert(pid);
            }
        }
        self.synced = self.count;
        self.runs += 1;
    }
}
/// Goes up after anything that may have changed a file's bytes: its inode's count (some share one), or for a change
/// that doesn't say which, all of them.
struct Contents {
    any: AtomicU64,
    inode: [AtomicU64; 64],
    /// The server's count of what native programs changed, a page it updates (null until it has been asked for it).
    native: core::sync::atomic::AtomicPtr<AtomicU64>,
    /// A file's channel was found closed: fsd's run may have gone, and the mount is asked once before more is kept.
    suspect: core::sync::atomic::AtomicBool,
}
impl Contents {
    fn of(&self, inode: u64) -> u64 {
        self.any
            .load(Ordering::Acquire)
            .wrapping_add(self.inode[inode as usize % 64].load(Ordering::Acquire))
            .wrapping_add(self.native())
    }
    fn native(&self) -> u64 {
        let page = self.native.load(Ordering::Acquire);
        // SAFETY: a mapping that stays for the life of this server, of a page holding this count.
        if page.is_null() { 0 } else { unsafe { (*page).load(Ordering::Acquire) } }
    }
    fn changed(&self, inode: u64) {
        let count = if inode == 0 { &self.any } else { &self.inode[inode as usize % 64] };
        count.fetch_add(1, Ordering::Release);
    }
}

#[derive(Clone, Copy)]
pub struct Info {
    pub inode: u64,
    pub size: u64,
    pub atime: u64,
    pub mtime: u64,
    pub ctime: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub links: u32,
}
impl Info {
    fn decode(bytes: &[u8]) -> Result<Self, Errno> {
        let bytes = bytes.get(..56).ok_or(5)?;
        let q = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let d = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        Ok(Self {
            inode: q(0),
            size: q(8),
            atime: q(16),
            mtime: q(24),
            ctime: q(32),
            mode: d(40),
            uid: d(44),
            gid: d(48),
            links: d(52),
        })
    }
}
/// One capability per open description. Closing its last endpoint tells fsd to
/// release the inode; destructors never wait for a filesystem response.
pub struct OpenFile {
    endpoint: Arc<ChannelEnd>,
    busy: WaitCell<bool>,
    changes: Arc<AtomicU64>,
    changed: Arc<Mutex<Changed>>,
    contents: Arc<Contents>,
    /// Known from the first `info`, which opening asks.
    inode: AtomicU64,
    ahead: Mutex<ReadAhead>,
}
/// What the last small read also brought. Linkers read through stdio, 1 KiB at a time, and each of those going to the
/// server was most of a compile's system calls (results/selfhost-perf/hello8b). It stays true until the count for the
/// file's contents moves; a file mapped writable can change without that, so it isn't kept. A file read all over, as
/// a linker reads an archive, is read through its memory instead, which is the same for everyone and needs no server.
#[derive(Default)]
struct ReadAhead {
    contents: u64,
    start: u64,
    bytes: Vec<u8>,
    misses: u32,
    view: Option<Arc<Memory>>,
    /// The file's size, as of this count for its contents.
    size: Option<(u64, u64)>,
}
/// After this many reads outside the last one's bytes: most files are read along once, and need no memory object.
const VIEW_AFTER_MISSES: u32 = 8;
/// What's loaded stays until the last user goes, so a file much larger than this isn't worth keeping.
const VIEW_LARGEST: u64 = 256 << 20;
const READ_AHEAD: usize = 32 << 10;
impl OpenFile {
    /// Native memory views retain this lease while a client maps the inode.
    pub fn endpoint(&self) -> Arc<ChannelEnd> {
        self.endpoint.clone()
    }
    /// Whether the run of fsd that opened this still serves it. A stop hands it to the next run; a crash doesn't.
    pub fn alive(&self) -> bool {
        self.endpoint.readiness() & 16 == 0
    }

    fn rpc(&self, request: Vec<u8>) -> Result<Message, Errno> {
        let change = !matches!(request.get(..4), Some([1 | 3, 0, 0, 0]));
        let contents = matches!(request.get(..4), Some([2 | 4, 0, 0, 0]));
        let reply = rpc(&self.endpoint, &self.busy, request, Vec::new());
        if reply.as_ref().err() == Some(&ESTALE) {
            self.contents.suspect.store(true, Ordering::Release);
        }
        if change && reply.is_ok() {
            self.changed.lock().changed(Changed::caller());
        }
        if change {
            self.changes.fetch_add(1, Ordering::Release);
        }
        if contents {
            self.contents.changed(self.inode.load(Ordering::Acquire));
        }
        reply
    }
    pub fn info(&self) -> Result<Info, Errno> {
        let info = Info::decode(
            self.rpc(3u32.to_le_bytes().to_vec())?
                .bytes
                .get(8..)
                .ok_or(5)?,
        )?;
        self.inode.store(info.inode, Ordering::Release);
        Ok(info)
    }
    pub fn read(&self, offset: u64, len: usize) -> Result<Vec<u8>, Errno> {
        let mut out = Vec::new();
        out.try_reserve_exact(len).map_err(|_| ENOMEM)?;
        while out.len() < len {
            let count = (len - out.len()).min(60 * 1024);
            let mut req = 1u32.to_le_bytes().to_vec();
            req.extend_from_slice(&(offset + out.len() as u64).to_le_bytes());
            req.extend_from_slice(&(count as u32).to_le_bytes());
            let reply = self.rpc(req)?;
            let data = reply.bytes.get(8..).ok_or(5)?;
            if data.len() > count {
                return Err(5);
            }
            out.extend_from_slice(data);
            if data.len() < count {
                break;
            }
        }
        Ok(out)
    }
    /// As `read`, keeping the bytes around a small read for the next, unless `mapped_writable` says not to. `view` gives
    /// the file's memory, of at least that many bytes.
    pub fn read_along(
        &self,
        offset: u64,
        len: usize,
        mapped_writable: impl FnOnce() -> bool,
        view: impl FnOnce(u64) -> Option<Arc<Memory>>,
    ) -> Result<Vec<u8>, Errno> {
        let inode = self.inode.load(Ordering::Acquire);
        if len > READ_AHEAD / 2 || inode == 0 {
            return self.read(offset, len);
        }
        // Before the read: a change that races with it must make what it brought stale.
        let contents = self.contents.of(inode);
        let mut out = Vec::new();
        out.try_reserve_exact(len).map_err(|_| ENOMEM)?;
        let (mut memory, misses, known) = {
            let mut ahead = self.ahead.lock();
            let inner = offset.wrapping_sub(ahead.start);
            if ahead.contents == contents && inner < ahead.bytes.len() as u64 && inner + len as u64 <= ahead.bytes.len() as u64 {
                out.extend_from_slice(&ahead.bytes[inner as usize..inner as usize + len]);
                return Ok(out);
            }
            ahead.misses = ahead.misses.saturating_add(1);
            (ahead.view.clone(), ahead.misses, ahead.size.filter(|known| known.0 == contents).map(|known| known.1))
        };
        if mapped_writable() {
            return self.read(offset, len);
        }
        if misses > VIEW_AFTER_MISSES {
            let size = match known {
                Some(size) => size,
                None => self.info()?.size,
            };
            if memory.is_none() && size <= VIEW_LARGEST {
                memory = view(size);
                self.ahead.lock().view = memory.clone();
            }
            self.ahead.lock().size = Some((contents, size));
            let n = len.min(size.saturating_sub(offset) as usize);
            if let Some(memory) = memory.filter(|m| offset.checked_add(n as u64).is_some_and(|end| end <= m.size())) {
                out.resize(n, 0);
                // A page that can't be read is for the server to report.
                if memory.read(offset, &mut out).is_ok() {
                    return Ok(out);
                }
                out.clear();
            }
        }
        let start = offset & !4095;
        let bytes = self.read(start, READ_AHEAD)?;
        let from = ((offset - start) as usize).min(bytes.len());
        out.extend_from_slice(&bytes[from..(from + len).min(bytes.len())]);
        let mut ahead = self.ahead.lock();
        ahead.contents = contents;
        ahead.start = start;
        ahead.bytes = bytes;
        Ok(out)
    }
    pub fn write(&self, offset: u64, bytes: &[u8], append: bool) -> Result<(usize, u64), Errno> {
        let (mut at, mut written) = (offset, 0);
        for data in bytes.chunks(48 * 1024) {
            let mut req = 2u32.to_le_bytes().to_vec();
            req.extend_from_slice(&(if append { u64::MAX } else { at }).to_le_bytes());
            req.extend_from_slice(data);
            let reply = match self.rpc(req) {
                Ok(r) => r,
                Err(_) if written != 0 => return Ok((written, at)),
                Err(e) => return Err(e),
            };
            let end = reply
                .bytes
                .get(8..16)
                .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
                .ok_or(5)?;
            let count = reply
                .bytes
                .get(16..24)
                .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
                .ok_or(5)?;
            if count > data.len() as u64
                || end < count
                || (!append && at.checked_add(count) != Some(end))
            {
                return Err(5);
            }
            at = end;
            written += count as usize;
            if count < data.len() as u64 {
                break;
            }
        }
        Ok((written, at))
    }
    pub fn truncate(&self, size: u64) -> Result<(), Errno> {
        let mut r = 4u32.to_le_bytes().to_vec();
        r.extend_from_slice(&size.to_le_bytes());
        self.rpc(r).map(|_| ())
    }
    pub fn setattr(&self, mode: u32, uid: u32, gid: u32) -> Result<(), Errno> {
        let mut r = 5u32.to_le_bytes().to_vec();
        for v in [mode, uid, gid] {
            r.extend_from_slice(&v.to_le_bytes());
        }
        self.rpc(r).map(|_| ())
    }
    pub fn times(&self, times: [Option<u64>; 2]) -> Result<(), Errno> {
        let mut r = 6u32.to_le_bytes().to_vec();
        let flags = times[0].is_some() as u32 | (times[1].is_some() as u32) << 1;
        r.extend_from_slice(&flags.to_le_bytes());
        for v in times {
            r.extend_from_slice(&v.unwrap_or(0).to_le_bytes());
        }
        self.rpc(r).map(|_| ())
    }
    pub fn sync(&self) -> Result<(), Errno> {
        let asked = self.changed.lock().asking();
        self.rpc(7u32.to_le_bytes().to_vec())?;
        self.changed.lock().synced(asked, Changed::caller())
    }
    /// This file's memory, of at least `need` bytes. Reading a large file takes as long as the disk does, so the reply
    /// comes on a channel of its own, which stays open as long as anything uses the memory.
    fn map(&self, need: u64, write: bool) -> Result<Arc<Memory>, Errno> {
        super::vfs::outside_namespace(|| {
            let (endpoint, server) = ChannelEnd::try_pair().map_err(|_| 12)?;
            let mut req = 9u32.to_le_bytes().to_vec();
            req.extend_from_slice(&(write as u32).to_le_bytes());
            req.extend_from_slice(&need.to_le_bytes());
            rpc(
                &self.endpoint,
                &self.busy,
                req,
                alloc::vec![Entry::new(Object::Channel(server))],
            )?;
            self.changes.fetch_add(1, Ordering::Release);
            if write {
                self.contents.changed(self.inode.load(Ordering::Acquire));
            }
            let mut parts = Vec::new();
            loop {
                let mut reply = endpoint
                    .read_transaction(dross_abi::MSG_BYTES, 1, u64::MAX)
                    .map_err(read_error)?;
                let status = reply
                    .bytes
                    .get(..8)
                    .map(|b| i64::from_le_bytes(b.try_into().unwrap()))
                    .ok_or(5)?;
                if status < 0 {
                    return Err(-status);
                }
                let count = reply
                    .bytes
                    .get(8..12)
                    .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                    .ok_or(5)? as usize;
                let entry = reply.handles.pop().ok_or(5)?;
                let Object::Memory(part) = entry.object else {
                    return Err(5);
                };
                parts.try_reserve(1).map_err(|_| ENOMEM)?;
                parts.push(part);
                if parts.len() >= count {
                    break;
                }
            }
            let memory = Memory::file_view(
                parts,
                Arc::new(OpenFile {
                    endpoint,
                    busy: WaitCell::new(false),
                    changes: self.changes.clone(),
                    changed: self.changed.clone(),
                    contents: self.contents.clone(),
                    inode: AtomicU64::new(0),
                    ahead: Mutex::new(ReadAhead::default()),
                }),
            )
            .map_err(|_| ENOMEM)?;
            Ok(Arc::new(memory))
        })
    }
}
// The server must not keep a way to change it.
fn memory_reply(mut reply: Message) -> Result<Arc<Memory>, Errno> {
    let entry = reply.handles.pop().ok_or(5)?;
    let Object::Memory(m) = entry.object else {
        return Err(5);
    };
    let m = Arc::try_unwrap(m).map_err(|_| 5)?;
    Ok(Arc::new(m.read_only().map_err(|_| ENOMEM)?))
}
fn rpc(
    endpoint: &Arc<ChannelEnd>,
    busy: &WaitCell<bool>,
    request: Vec<u8>,
    handles: Vec<Entry>,
) -> Result<Message, Errno> {
    super::vfs::outside_namespace(|| {
        busy.wait_uninterruptible(u64::MAX, |v| (!*v).then(|| *v = true))
            .map_err(|_| EINTR)?;
        let _guard = Guard(busy);
        endpoint
            .write(Message::new(request, handles))
            .map_err(write_error)?;
        status(endpoint.read_reply(dross_abi::MSG_BYTES, 1, u64::MAX).map_err(read_error)?)
    })
}

pub struct Listed {
    pub name: String,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub mtime: u64,
    pub inode: u64,
    pub target: Vec<u8>,
}

struct Guard<'a>(&'a WaitCell<bool>);
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.update(|v| *v = false);
    }
}

impl Mount {
    pub fn new(endpoint: Arc<ChannelEnd>) -> Arc<Mount> {
        let mount = Arc::new(Mount {
            device: NEXT_DEVICE.fetch_add(1, Ordering::Relaxed),
            endpoint,
            busy: WaitCell::new(false),
            draining: false.into(),
            unmount: Mutex::new(Unmount::Unsent),
            mode: core::sync::atomic::AtomicU8::new(0),
            changes: Arc::new(AtomicU64::new(0)),
            removals: AtomicU64::new(0),
            contents: Arc::new(Contents {
                any: AtomicU64::new(0),
                inode: [const { AtomicU64::new(0) }; 64],
                native: core::sync::atomic::AtomicPtr::new(core::ptr::null_mut()),
                suspect: core::sync::atomic::AtomicBool::new(false),
            }),
            asked_native: core::sync::atomic::AtomicBool::new(false),
            views: Mutex::new(alloc::collections::BTreeMap::new()),
            mapped_writable: Mutex::new(alloc::collections::BTreeSet::new()),
            served: core::sync::atomic::AtomicBool::new(false),
            barriers: AtomicU64::new(1),
            changed: Arc::new(Mutex::new(Changed::default())),
        });
        // Asked now, whether it writes, so the answer is waiting by the time anything looks. Unasked, requests report
        // the channel's error as they always have.
        if mount.endpoint.write(Message::new(11u32.to_le_bytes().to_vec(), Vec::new())).is_err() {
            mount.served.store(true, Ordering::Release);
        }
        mount
    }
    /// Whether the server has answered by `deadline` (EAGAIN if not: it may not have started).
    pub fn ready(&self, deadline: u64) -> Result<(), Errno> {
        if self.served.load(Ordering::Acquire) {
            return Ok(());
        }
        super::vfs::outside_namespace(|| {
            self.busy
                .wait_uninterruptible(deadline, |v| (!*v).then(|| *v = true))
                .map_err(|_| EAGAIN)?;
            let _guard = Guard(&self.busy);
            if self.draining.load(Ordering::Acquire) {
                return Err(ESTALE);
            }
            if self.served.load(Ordering::Acquire) {
                return Ok(());
            }
            let reply = match self.answer(deadline, u64::MAX) {
                Ok(reply) => reply,
                Err(EAGAIN) => return Err(EAGAIN),
                Err(e) => return Err(e),
            };
            // None: the question went with a run of fsd that had read it; `writable` asks again.
            if let Some(reply) = reply
                && reply.bytes.get(..8).is_some_and(|b| i64::from_le_bytes(b.try_into().unwrap()) >= 0)
            {
                self.mode
                    .store(if reply.bytes.get(8) == Some(&1) { 2 } else { 1 }, Ordering::Release);
            }
            self.served.store(true, Ordering::Release);
            Ok(())
        })
    }
    /// One request on the mount channel and its reply, one at a time.
    fn call(&self, request: Vec<u8>, handles: Vec<Entry>) -> Result<Message, Errno> {
        super::vfs::outside_namespace(|| {
            self.busy
                .wait_uninterruptible(u64::MAX, |v| (!*v).then(|| *v = true))
                .map_err(|_| EINTR)?;
            let _guard = Guard(&self.busy);
            if self.draining.load(Ordering::Acquire) {
                return Err(ESTALE);
            }
            self.endpoint.write(Message::new(request, handles)).map_err(write_error)?;
            // Lost with the run of fsd that read it: whether it was done, nobody can say.
            status(self.answer(u64::MAX, u64::MAX)?.ok_or(EIO)?)
        })
    }
    /// The reply to the request outstanding on the mount channel, by `deadline` (EAGAIN), with `busy` held. None if
    /// it went with a run of fsd that read it and never answered.
    fn answer(&self, deadline: u64, settle_deadline: u64) -> Result<Option<Message>, Errno> {
        loop {
            if deadline != u64::MAX && time::now_ns() >= deadline {
                return Err(EAGAIN);
            }
            let reply = self.endpoint.read_reply(dross_abi::MSG_BYTES, 1, deadline).map_err(read_error)?;
            match marker(&reply) {
                Some((RESET, generation)) => return self.settle(generation, settle_deadline),
                // An earlier BARRIER's answer, after its run went: nothing waits for it.
                Some(_) => continue,
                None => return Ok(Some(reply)),
            }
        }
    }
    /// A run of fsd started without the last one's handoff (RESET, with its generation). Nothing kept from the server
    /// is trusted again, and BARRIER, answered after everything read before it, shows whether the request outstanding
    /// has an answer coming: Some if it came, None if it was lost. Another RESET meanwhile starts this again.
    fn settle(&self, mut generation: u64, deadline: u64) -> Result<Option<Message>, Errno> {
        let mut answer = None;
        'run: loop {
            crate::println!("vfs: device {}: fsd run {} started without the last one's handoff; dropping what it served", self.device, generation >> 32);
            self.changed.lock().reset();
            self.forget();
            let nonce = self.barriers.fetch_add(1, Ordering::Relaxed);
            let mut request = BARRIER_OP.to_le_bytes().to_vec();
            request.extend_from_slice(&nonce.to_le_bytes());
            self.endpoint.write(Message::new(request, Vec::new())).map_err(write_error)?;
            loop {
                if deadline != u64::MAX && time::now_ns() >= deadline {
                    return Err(EAGAIN);
                }
                let reply = self.endpoint.read_reply(dross_abi::MSG_BYTES, 1, deadline).map_err(read_error)?;
                match marker(&reply) {
                    Some((RESET, next)) => {
                        generation = next;
                        continue 'run;
                    }
                    Some((BARRIER, n)) if n == nonce => return Ok(answer),
                    Some(_) => {}
                    None => answer = answer.or(Some(reply)),
                }
            }
        }
    }
    /// What was kept from a run of fsd that has gone: counts move on, views and names go, the native count is asked
    /// for again (the dead run's page stays mapped and counts no more).
    fn forget(&self) {
        self.changes.fetch_add(1, Ordering::Release);
        self.removals.fetch_add(1, Ordering::Release);
        self.contents.changed(0);
        self.asked_native.store(false, Ordering::Release);
        self.views.lock().clear();
        // And every name: the dead run's last changes may not have reached the disk (vfs `forget_mount`).
        super::vfs::forget_mount(self);
    }
    /// After a file's channel was found closed: one question on the mount, which finds a RESET if there is one.
    fn check_run(&self) {
        if self.contents.suspect.swap(false, Ordering::AcqRel) && self.served.load(Ordering::Acquire) {
            let _ = self.call(11u32.to_le_bytes().to_vec(), Vec::new());
        }
    }
    fn ready_soon(&self) -> Result<(), Errno> {
        self.ready(time::now_ns().saturating_add(FIRST_ANSWER_NS))
    }
    /// Whether the server has answered its first question, waiting no longer than FIRST_ANSWER_NS (EAGAIN). A server
    /// that answered and later stopped is answered: only what asks it waits.
    pub fn answered(&self) -> Result<(), Errno> {
        self.ready_soon()
    }

    /// One request and its reply; one at a time per mount, and never holding the namespace.
    fn rpc(&self, request: Vec<u8>) -> Result<Message, Errno> {
        // What only asks: listing, reading, a file's details and the filesystem's, and whether it can write.
        let change = !matches!(request.get(..4), Some([1 | 2 | 10 | 11 | 15 | 18, 0, 0, 0]));
        // A file's bytes, by its path.
        let contents = matches!(request.get(..4), Some([4 | 5, 0, 0, 0]));
        let removal = matches!(request.get(..4), Some([6 | 7, 0, 0, 0]));
        self.ready_soon()?;
        let reply = self.call(request, Vec::new());
        if change && reply.is_ok() {
            self.changed.lock().changed(Changed::caller());
        }
        if change {
            self.changes.fetch_add(1, Ordering::Release);
        }
        if removal {
            self.removals.fetch_add(1, Ordering::Release);
        }
        if contents {
            self.contents.changed(0);
        }
        reply
    }
    pub fn changes(&self) -> u64 {
        self.check_run();
        self.ask_native();
        self.changes.load(Ordering::Acquire).wrapping_add(self.contents.native())
    }
    pub fn removals(&self) -> u64 {
        self.removals.load(Ordering::Acquire)
    }
    /// What native programs have changed so far.
    pub fn native_changes(&self) -> u64 {
        self.contents.native()
    }
    /// Once, the first time anything is about to be kept: a server without the page has no native programs to count.
    fn ask_native(&self) {
        // Not yet, without waiting: what is kept before the first answer is asked about again.
        if !self.served.load(Ordering::Acquire) || self.asked_native.swap(true, Ordering::AcqRel) {
            return;
        }
        let Ok(reply) = self.rpc(20u32.to_le_bytes().to_vec()) else { return };
        let Ok(memory) = memory_reply(reply) else { return };
        let Ok(handle) = memory.handle() else { return };
        // Stays mapped for the life of this server, which may read it after the mount has gone.
        if let Ok(at) = dross_rt::sys::vm_map(handle, 0, 4096, 0, dross_abi::vm::READ) {
            self.contents.native.store(at as *mut AtomicU64, Ordering::Release);
        }
    }
    pub fn open_file(&self, path: &str, flags: u32) -> Result<Arc<OpenFile>, Errno> {
        self.ready_soon()?;
        self.ask_native();
        let (endpoint, b) = ChannelEnd::try_pair().map_err(|_| 12)?;
        let mut req = 14u32.to_le_bytes().to_vec();
        req.extend_from_slice(&(flags & 3).to_le_bytes());
        req.extend_from_slice(path.as_bytes());
        self.call(req, alloc::vec![Entry::new(Object::Channel(b))])?;
        Ok(Arc::new(OpenFile {
            endpoint,
            busy: WaitCell::new(false),
            changes: self.changes.clone(),
            changed: self.changed.clone(),
            contents: self.contents.clone(),
            inode: AtomicU64::new(0),
            ahead: Mutex::new(ReadAhead::default()),
        }))
    }
    /// The one memory object of a file open as `file`. While it lives the server keeps it equal to the file, so mapping
    /// the file again needs no request.
    pub fn view(
        &self,
        inode: u64,
        need: u64,
        write: bool,
        file: &OpenFile,
    ) -> Result<Arc<Memory>, Errno> {
        // A view whose run of fsd has gone is not used again: its memory is no longer the file's.
        let told = match self.views.lock().get(&inode) {
            Some((view, told)) => match view.upgrade().filter(|m| m.file().is_none_or(|f| f.alive())) {
                Some(m) if m.size() >= need && (*told || !write) => return Ok(m),
                Some(_) => *told,
                None => false,
            },
            None => false,
        };
        if write {
            // Before the server may hand out the memory, so a read that races with this sees it or asks the server.
            self.mapped_writable.lock().insert(inode);
        }
        let m = file.map(need, write)?;
        let mut views = self.views.lock();
        if views.len() >= 256 {
            views.retain(|_, (view, _)| view.strong_count() != 0);
        }
        views.insert(inode, (Arc::downgrade(&m), write || told));
        Ok(m)
    }
    pub fn mapped_writable(&self, inode: u64) -> bool {
        self.mapped_writable.lock().contains(&inode)
    }
    pub fn cached_view(&self, inode: u64, need: u64) -> Option<(Arc<Memory>, bool)> {
        let views = self.views.lock();
        let (view, told) = views.get(&inode)?;
        view.upgrade()
            .filter(|m| m.size() >= need && m.file().is_none_or(|f| f.alive()))
            .map(|m| (m, *told))
    }
    pub fn info(&self, path: &str) -> Result<Info, Errno> {
        let mut r = 15u32.to_le_bytes().to_vec();
        r.extend_from_slice(path.as_bytes());
        Info::decode(self.rpc(r)?.bytes.get(8..).ok_or(5)?)
    }
    pub fn link(&self, old: &str, new: &str) -> Result<(), Errno> {
        let mut r = 16u32.to_le_bytes().to_vec();
        r.extend_from_slice(&(old.len() as u32).to_le_bytes());
        r.extend_from_slice(old.as_bytes());
        r.extend_from_slice(new.as_bytes());
        self.rpc(r).map(|_| ())
    }

    pub fn writable(&self) -> Result<bool, Errno> {
        let mode = self.mode.load(Ordering::Acquire);
        if mode != 0 {
            return Ok(mode == 2);
        }
        let reply = self.rpc(11u32.to_le_bytes().to_vec())?;
        let writable = reply.bytes.get(8) == Some(&1);
        self.mode
            .store(if writable { 2 } else { 1 }, Ordering::Release);
        Ok(writable)
    }
    pub fn create(
        &self,
        path: &str,
        mode: u32,
        uid: u32,
        gid: u32,
        target: &[u8],
    ) -> Result<(), Errno> {
        let mut req = if mode & 0o170000 == 0o120000 {
            let mut req = 8u32.to_le_bytes().to_vec();
            req.extend_from_slice(&(path.len() as u32).to_le_bytes());
            req.extend_from_slice(path.as_bytes());
            req.extend_from_slice(target);
            req
        } else {
            let mut req = 3u32.to_le_bytes().to_vec();
            req.extend_from_slice(&mode.to_le_bytes());
            req.extend_from_slice(&uid.to_le_bytes());
            req.extend_from_slice(&gid.to_le_bytes());
            req.extend_from_slice(path.as_bytes());
            req
        };
        self.rpc(core::mem::take(&mut req)).map(|_| ())
    }
    pub fn truncate(&self, path: &str, size: u64) -> Result<(), Errno> {
        let mut req = 4u32.to_le_bytes().to_vec();
        req.extend_from_slice(&size.to_le_bytes());
        req.extend_from_slice(path.as_bytes());
        self.rpc(req).map(|_| ())
    }
    /// Returns bytes written and the end offset, including server-selected append placement.
    pub fn write(
        &self,
        path: &str,
        offset: u64,
        bytes: &[u8],
        append: bool,
    ) -> Result<(usize, u64), Errno> {
        let mut at = offset;
        let mut written = 0;
        for data in bytes.chunks(48 * 1024) {
            let mut req = 5u32.to_le_bytes().to_vec();
            req.extend_from_slice(&(if append { u64::MAX } else { at }).to_le_bytes());
            req.extend_from_slice(&(path.len() as u32).to_le_bytes());
            req.extend_from_slice(path.as_bytes());
            req.extend_from_slice(data);
            let reply = match self.rpc(req) {
                Ok(reply) => reply,
                Err(_) if written != 0 => return Ok((written, at)),
                Err(e) => return Err(e),
            };
            let end = reply
                .bytes
                .get(8..16)
                .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
                .ok_or(5)?;
            let count = reply
                .bytes
                .get(16..24)
                .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
                .ok_or(5)?;
            if count > data.len() as u64
                || end < count
                || (!append && at.checked_add(count) != Some(end))
            {
                return Err(5);
            }
            at = end;
            written += count as usize;
            if count < data.len() as u64 {
                break;
            }
        }
        Ok((written, at))
    }
    pub fn read(&self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, Errno> {
        let mut out = Vec::new();
        out.try_reserve_exact(len).map_err(|_| ENOMEM)?;
        while out.len() < len {
            let count = (len - out.len()).min(60 * 1024);
            let mut req = 10u32.to_le_bytes().to_vec();
            req.extend_from_slice(&(offset + out.len() as u64).to_le_bytes());
            req.extend_from_slice(&(count as u32).to_le_bytes());
            req.extend_from_slice(path.as_bytes());
            let reply = self.rpc(req)?;
            let data = reply.bytes.get(8..).ok_or(5)?;
            if data.len() > count {
                return Err(5);
            }
            out.extend_from_slice(data);
            if data.len() < count {
                break;
            }
        }
        Ok(out)
    }
    pub fn remove(&self, path: &str, directory: bool) -> Result<(), Errno> {
        let mut req = 6u32.to_le_bytes().to_vec();
        req.extend_from_slice(&(directory as u32).to_le_bytes());
        req.extend_from_slice(path.as_bytes());
        self.rpc(req).map(|_| ())
    }
    pub fn rename(&self, old: &str, new: &str, directory: bool) -> Result<(), Errno> {
        let mut req = 7u32.to_le_bytes().to_vec();
        req.extend_from_slice(&(directory as u32).to_le_bytes());
        req.extend_from_slice(&(old.len() as u32).to_le_bytes());
        req.extend_from_slice(old.as_bytes());
        req.extend_from_slice(new.as_bytes());
        self.rpc(req).map(|_| ())
    }
    pub fn setattr(&self, path: &str, mode: u32, uid: u32, gid: u32) -> Result<(), Errno> {
        let mut req = 12u32.to_le_bytes().to_vec();
        req.extend_from_slice(&mode.to_le_bytes());
        req.extend_from_slice(&uid.to_le_bytes());
        req.extend_from_slice(&gid.to_le_bytes());
        req.extend_from_slice(path.as_bytes());
        self.rpc(req).map(|_| ())
    }
    pub fn times(&self, path: &str, times: [Option<u64>; 2]) -> Result<(), Errno> {
        let flags = times[0].is_some() as u32 | (times[1].is_some() as u32) << 1;
        let mut req = 13u32.to_le_bytes().to_vec();
        req.extend_from_slice(&flags.to_le_bytes());
        for t in times {
            req.extend_from_slice(&t.unwrap_or(0).to_le_bytes());
        }
        req.extend_from_slice(path.as_bytes());
        self.rpc(req).map(|_| ())
    }
    /// The answer comes on a channel of its own, so lookups on this mount go on while the disk flushes.
    pub fn sync(&self) -> Result<(), Errno> {
        super::vfs::outside_namespace(|| {
            // Nothing has been written through a server that hasn't answered.
            if !self.served.load(Ordering::Acquire) {
                return Ok(());
            }
            let (endpoint, server) = ChannelEnd::try_pair().map_err(|_| 12)?;
            let asked = self.changed.lock().asking();
            match self.call(21u32.to_le_bytes().to_vec(), alloc::vec![Entry::new(Object::Channel(server))]) {
                // As SYNC did, through rpc.
                Ok(_) => self.changes.fetch_add(1, Ordering::Release),
                // An fsd from before this request: the sync holds up the mount.
                Err(22) => {
                    self.rpc(9u32.to_le_bytes().to_vec())?;
                    return self.changed.lock().synced(asked, Changed::caller());
                }
                Err(e) => return Err(e),
            };
            let reply = endpoint
                .read_transaction(dross_abi::MSG_BYTES, 0, u64::MAX)
                .map_err(read_error)?;
            let status = reply
                .bytes
                .get(..8)
                .map(|b| i64::from_le_bytes(b.try_into().unwrap()))
                .ok_or(5)?;
            if status < 0 {
                return Err(-status);
            }
            self.changed.lock().synced(asked, Changed::caller())
        })
    }
    /// Finish the filesystem by the monotonic deadline, retaining the result or in-flight request.
    pub fn unmount(&self, deadline: u64) -> Result<(), UnmountError> {
        use UnmountError::{Filesystem, Transport};
        super::vfs::outside_namespace(|| {
            if let Unmount::Finished(result) = *self.unmount.lock() {
                return result;
            }
            self.busy
                .wait_uninterruptible(deadline, |v| (!*v).then(|| *v = true))
                .map_err(|_| Transport(Error::TimedOut))?;
            let _guard = Guard(&self.busy);
            let state = *self.unmount.lock();
            match state {
                Unmount::Finished(result) => return result,
                Unmount::Pending => {}
                Unmount::Unsent => {
                    self.draining.store(true, Ordering::Release);
                    // Retire the startup MODE request before issuing UNMOUNT on the same channel.
                    if !self.served.load(Ordering::Acquire) {
                        let ready_deadline = deadline.min(time::now_ns().saturating_add(FIRST_ANSWER_NS));
                        self.answer(ready_deadline, ready_deadline).map_err(|error| Transport(match error {
                            EAGAIN => Error::TimedOut,
                            ESTALE => Error::PeerClosed,
                            _ => Error::Io,
                        }))?;
                        self.served.store(true, Ordering::Release);
                    }
                    if time::now_ns() >= deadline {
                        return Err(Transport(Error::TimedOut));
                    }
                    self.endpoint
                        .write(Message::new(19u32.to_le_bytes().to_vec(), Vec::new()))
                        .map_err(|(error, _)| Transport(error))?;
                    *self.unmount.lock() = Unmount::Pending;
                }
            }
            // On timeout a later attempt may collect the original reply. A replacement fsd cannot
            // vouch for a run that disappeared with an outstanding UNMOUNT.
            let result = loop {
                if time::now_ns() >= deadline {
                    return Err(Transport(Error::TimedOut));
                }
                let reply = match self.endpoint.read_reply(dross_abi::MSG_BYTES, 1, deadline) {
                    Ok(reply) => reply,
                    Err(crate::ipc::ReadError::Wait(crate::sched::WaitError::TimedOut)) => {
                        return Err(Transport(Error::TimedOut));
                    }
                    Err(crate::ipc::ReadError::PeerClosed) => break Err(Transport(Error::PeerClosed)),
                    Err(_) => break Err(Transport(Error::InvalidArgs)),
                };
                match marker(&reply) {
                    Some((RESET, _)) => break Err(Transport(Error::PeerClosed)),
                    Some(_) => continue,
                    None => {}
                }
                let Ok(bytes) = reply.bytes.as_slice().try_into() else {
                    break Err(Transport(Error::InvalidArgs));
                };
                if !reply.handles.is_empty() {
                    break Err(Transport(Error::InvalidArgs));
                }
                break match i64::from_le_bytes(bytes) {
                    0 => Ok(()),
                    status if status < 0 => Err(Filesystem(status)),
                    _ => Err(Transport(Error::InvalidArgs)),
                };
            };
            *self.unmount.lock() = Unmount::Finished(result);
            result
        })
    }

    pub fn unmounted(&self) -> bool {
        matches!(*self.unmount.lock(), Unmount::Finished(Ok(())))
    }
    /// Blocks, free blocks, inodes, free inodes, block size.
    pub fn statfs(&self) -> Result<[u64; 5], Errno> {
        let reply = self.rpc(18u32.to_le_bytes().to_vec())?;
        let mut out = [0; 5];
        for (i, v) in out.iter_mut().enumerate() {
            *v = reply
                .bytes
                .get(8 + i * 8..16 + i * 8)
                .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
                .ok_or(5)?;
        }
        Ok(out)
    }

    /// Everything in the directory at `path` (below the mount root).
    pub fn list(&self, path: &str) -> Result<Vec<Listed>, Errno> {
        let mut out = Vec::new();
        let mut cookie = 0u64;
        loop {
            let mut req = 1u32.to_le_bytes().to_vec();
            req.extend_from_slice(&cookie.to_le_bytes());
            req.extend_from_slice(path.as_bytes());
            let reply = self.rpc(req)?;
            let b = &reply.bytes;
            let u16_at = |at: usize| {
                b.get(at..at + 2)
                    .map(|v| u16::from_le_bytes(v.try_into().unwrap()) as usize)
            };
            let u32_at = |at: usize| {
                b.get(at..at + 4)
                    .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
            };
            let u64_at = |at: usize| {
                b.get(at..at + 8)
                    .map(|v| u64::from_le_bytes(v.try_into().unwrap()))
            };
            cookie = u64_at(8).ok_or(5)?;
            let mut at = 16;
            while at < b.len() {
                let (Some(mode), Some(uid), Some(gid), Some(size), Some(mtime), Some(nl), Some(tl)) = (
                    u32_at(at),
                    u32_at(at + 4),
                    u32_at(at + 8),
                    u64_at(at + 12),
                    u64_at(at + 20),
                    u16_at(at + 36),
                    u16_at(at + 38),
                ) else {
                    return Err(5);
                };
                let name = b.get(at + 40..at + 40 + nl).ok_or(5)?;
                let target = b.get(at + 40 + nl..at + 40 + nl + tl).ok_or(5)?;
                let name = core::str::from_utf8(name).map_err(|_| 5)?;
                if !name.is_empty() && !name.contains('/') && name != "." && name != ".." {
                    out.push(Listed {
                        name: String::from(name),
                        mode,
                        uid,
                        gid,
                        size,
                        mtime,
                        inode: u64_at(at + 28).ok_or(5)?,
                        target: target.to_vec(),
                    });
                }
                at += 40 + nl + tl;
            }
            if cookie == 0 {
                return Ok(out);
            }
        }
    }

    /// The file at `path`, whole, read-only. Reading a large file takes as long as the disk does, so the reply comes
    /// on a channel of its own and the mount serves other requests meanwhile.
    pub fn open(&self, path: &str) -> Result<Arc<Memory>, Errno> {
        super::vfs::outside_namespace(|| {
            self.ready_soon()?;
            let (endpoint, server) = ChannelEnd::try_pair().map_err(|_| 12)?;
            let mut req = 17u32.to_le_bytes().to_vec();
            req.extend_from_slice(path.as_bytes());
            match self.call(req, alloc::vec![Entry::new(Object::Channel(server))]) {
                Ok(_) => {}
                // An fsd from before this request: one read, holding up the mount.
                Err(22) => {
                    let mut req = 2u32.to_le_bytes().to_vec();
                    req.extend_from_slice(path.as_bytes());
                    return memory_reply(self.rpc(req)?);
                }
                Err(e) => return Err(e),
            }
            let reply = endpoint
                .read_transaction(dross_abi::MSG_BYTES, 1, u64::MAX)
                .map_err(read_error)?;
            let status = reply
                .bytes
                .get(..8)
                .map(|b| i64::from_le_bytes(b.try_into().unwrap()))
                .ok_or(5)?;
            if status < 0 {
                Err(-status)
            } else {
                memory_reply(reply)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_reset_reports_each_process_unsynced_changes_once_at_its_next_sync() {
        let (writer, logger, reader) = (Some(10), Some(11), Some(12));
        let mut c = Changed::default();
        // The writer's changes are synced; the logger's last one isn't.
        c.changed(writer);
        c.changed(logger);
        let asked = c.asking();
        assert_eq!(c.synced(asked, writer), Ok(()));
        c.changed(logger);
        c.changed(writer);
        // A run dies: both had unsynced changes (the writer's last rename, the logger's last write).
        c.reset();
        // Each learns at its next sync, once, even a sync asked and answered wholly on the next run.
        let asked = c.asking();
        assert_eq!(c.synced(asked, writer), Err(EIO));
        let asked = c.asking();
        assert_eq!(c.synced(asked, writer), Ok(()));
        let asked = c.asking();
        assert_eq!(c.synced(asked, logger), Err(EIO));
        // A process that changed nothing, or whose changes were synced, hears nothing.
        let asked = c.asking();
        assert_eq!(c.synced(asked, reader), Ok(()));
        let asked = c.asking();
        assert_eq!(c.synced(asked, logger), Ok(()));
    }
    #[test]
    fn a_sync_answered_after_a_reset_it_waited_across_fails() {
        let mut c = Changed::default();
        // Nothing changed at all: still, the answer is the next run's, which says nothing of the run that was asked.
        let asked = c.asking();
        c.reset();
        assert_eq!(c.synced(asked, Some(1)), Err(EIO));
        let asked = c.asking();
        assert_eq!(c.synced(asked, Some(1)), Ok(()));
    }
    #[test]
    fn synced_changes_are_not_reported_and_later_ones_are() {
        let mut c = Changed::default();
        c.changed(Some(5));
        let asked = c.asking();
        // A change after the sync was asked isn't covered by it.
        c.changed(Some(5));
        assert_eq!(c.synced(asked, Some(5)), Ok(()));
        c.reset();
        let asked = c.asking();
        assert_eq!(c.synced(asked, Some(5)), Err(EIO));
        // Covered by a sync before the reset: nothing to report.
        c.changed(Some(6));
        let asked = c.asking();
        assert_eq!(c.synced(asked, Some(6)), Ok(()));
        c.reset();
        let asked = c.asking();
        assert_eq!(c.synced(asked, Some(6)), Ok(()));
    }
}
