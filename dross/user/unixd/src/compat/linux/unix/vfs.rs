//! Bounded RAM filesystem and imported boot files. Open descriptions hold node Arcs,
//! so unlink/rename never invalidate an open fd. Symlinks resolve component by component.
use super::*;
use alloc::borrow::Cow;
use alloc::collections::BTreeMap;
use super::ramfs_quota::{Charge, Quota};

pub const REG: u32 = 0o100000;
pub const DIR: u32 = 0o040000;
pub const LINK: u32 = 0o120000;
pub const FIFO: u32 = 0o010000;
use core::sync::atomic::AtomicUsize;
static BYTES: AtomicUsize = AtomicUsize::new(0);
const MAX_FILE: usize = 8 << 20;
const MAX_TOTAL: usize = 24 << 20;
// With this much RAM, what a test's large file needs: CPython's sendfile and mmap cases want more than 8 MiB
// (results/rv64-linuxprog-20261106/qemu2/). RV64's 2 GiB user range bounds what the server can hold.
const ROOMY_RAM: u64 = 8 << 30;
const ROOMY_FILE: usize = 64 << 20;
const ROOMY_TOTAL: usize = 512 << 20;
static FILE_LIMIT: AtomicUsize = AtomicUsize::new(MAX_FILE);
static TOTAL_LIMIT: AtomicUsize = AtomicUsize::new(MAX_TOTAL);
fn file_limit() -> usize {
    FILE_LIMIT.load(Ordering::Relaxed)
}
fn total_limit() -> usize {
    TOTAL_LIMIT.load(Ordering::Relaxed)
}
/// Sizes the RAM filesystem for the machine's memory.
pub fn set_physical_memory(bytes: u64) {
    if bytes >= ROOMY_RAM {
        FILE_LIMIT.store(ROOMY_FILE, Ordering::Relaxed);
        TOTAL_LIMIT.store(ROOMY_TOTAL, Ordering::Relaxed);
    }
}
const MAX_NODES: usize = 4096;
// Directory scans cache mounted metadata in TREE too. It must not consume the
// RAM-inode budget needed by files and PTYs (results/continuing-work-20261107/release-6t/VFS-2964-RESULT.md).
static RAM_NODES: Quota = Quota::new(MAX_NODES);
const EBUSY: Errno = 16;
const EROFS: Errno = 30;
#[derive(Clone, Copy)]
pub struct Attr {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub atime: u64,
    pub mtime: u64,
    pub ctime: u64,
}
pub struct Node {
    /// Once a RAM file has been mapped shared, its contents and length are these rather than `data`.
    shared: Mutex<Option<Arc<crate::memory::Memory>>>,
    shared_len: AtomicU64,
    pub attr: Mutex<Attr>,
    /// A file's contents, a symlink's target.
    pub data: Mutex<Cow<'static, [u8]>>,
    pub ino: u64,
    links: AtomicU64,
    /// A node served by a userspace filesystem (`mount.rs`).
    pub remote: Option<Remote>,
    _ram_charge: Option<Charge<'static>>,
}
pub struct Remote {
    mount: Arc<super::mount::Mount>,
    /// Below the mount's root.
    path: Mutex<String>,
    size: AtomicU64,
    inode: AtomicU64,
    links: AtomicU64,
    /// A directory whose entries are in the tree.
    listed: core::sync::atomic::AtomicBool,
    /// The server's count of native programs' changes when it was listed.
    listed_at: AtomicU64,
    /// A raced listing must retry stale-entry removal before a later readdir.
    needs_prune: core::sync::atomic::AtomicBool,
    /// The mount's count of changes when this was last asked about.
    asked: AtomicU64,
    /// Active users retain backing; the node alone must not pin the file in RAM.
    content: Mutex<Weak<crate::memory::Memory>>,
}
// Cache-owned references are separate from open descriptions and mappings.
// An oversized file remains usable but is never retained just for caching.
const CONTENT_CACHE_BYTES: u64 = 32 << 20;
const CONTENT_CACHE_ENTRIES: usize = 64;
struct CachedContent {
    ino: u64,
    memory: Arc<crate::memory::Memory>,
}
struct ContentCache {
    entries: [Option<CachedContent>; CONTENT_CACHE_ENTRIES],
    next: usize,
    bytes: u64,
    limit: u64,
}
impl ContentCache {
    const fn new(limit: u64) -> Self {
        Self {
            entries: [const { None }; CONTENT_CACHE_ENTRIES],
            next: 0,
            bytes: 0,
            limit,
        }
    }
    fn forget(&mut self, ino: u64) -> Option<Arc<crate::memory::Memory>> {
        let entry = self
            .entries
            .iter_mut()
            .find(|e| e.as_ref().is_some_and(|e| e.ino == ino))?
            .take()?;
        self.bytes -= entry.memory.size();
        Some(entry.memory)
    }
    fn retain(&mut self, ino: u64, memory: Arc<crate::memory::Memory>) {
        let size = memory.size();
        if self
            .entries
            .iter()
            .flatten()
            .any(|e| e.ino == ino && Arc::ptr_eq(&e.memory, &memory))
        {
            return;
        }
        let _old = self.forget(ino);
        if size > self.limit {
            return;
        }
        // FIFO bounds both bytes and metadata without allocating cache metadata.
        loop {
            if let Some(old) = self.entries[self.next].take() {
                self.bytes -= old.memory.size();
            }
            if self.bytes + size <= self.limit {
                break;
            }
            self.next = (self.next + 1) % CONTENT_CACHE_ENTRIES;
        }
        self.entries[self.next] = Some(CachedContent { ino, memory });
        self.bytes += size;
        self.next = (self.next + 1) % CONTENT_CACHE_ENTRIES;
    }
}
static CONTENT_CACHE: Mutex<ContentCache> = Mutex::new(ContentCache::new(CONTENT_CACHE_BYTES));

/// What the content cache holds, which a need for memory can have back.
pub fn content_cache_bytes() -> u64 {
    CONTENT_CACHE.lock().bytes
}
/// Drops cache ownership; open descriptions and mappings remain valid.
pub fn reclaim_content_cache() -> u64 {
    let (entries, bytes) = {
        let mut cache = CONTENT_CACHE.lock();
        let entries =
            core::mem::replace(&mut cache.entries, [const { None }; CONTENT_CACHE_ENTRIES]);
        let bytes = cache.bytes;
        cache.bytes = 0;
        cache.next = 0;
        (entries, bytes)
    };
    // Freeing many pages must not hold the cache registry lock.
    drop(entries);
    bytes
}

#[cfg(feature = "audit-test")]
pub fn audit_content_cache() {
    use crate::memory::Memory;
    let mut cache = ContentCache::new(8192);
    let a = Arc::new(Memory::anonymous(4096, false, false).unwrap());
    let weak = Arc::downgrade(&a);
    cache.retain(1, a);
    cache.retain(2, Arc::new(Memory::anonymous(4096, false, false).unwrap()));
    let live = Arc::new(Memory::anonymous(4096, false, false).unwrap());
    cache.retain(3, live.clone());
    assert!(weak.upgrade().is_none());
    assert_eq!(cache.bytes, 8192);
    cache.retain(4, Arc::new(Memory::anonymous(12288, false, false).unwrap()));
    assert_eq!(cache.bytes, 8192);
    drop(cache);
    assert_eq!(live.size(), 4096);
    crate::println!("vfs: bounded content cache tests passed");
}
impl Node {
    pub fn open_view(&self) -> Arc<Self> {
        let remote = self.remote.as_ref().map(|r| Remote {
            mount: r.mount.clone(),
            path: Mutex::new(r.path.lock().clone()),
            size: AtomicU64::new(r.size.load(Ordering::Acquire)),
            inode: AtomicU64::new(r.inode.load(Ordering::Acquire)),
            links: AtomicU64::new(r.links.load(Ordering::Acquire)),
            listed: false.into(),
            listed_at: AtomicU64::new(0),
            needs_prune: false.into(),
            content: Mutex::new(Weak::new()),
            asked: AtomicU64::new(u64::MAX),
        });
        // Writable regular files keep no bytes in Node.data; this detached view
        // prevents an old open target's metadata from changing its replacement.
        Arc::new(Self {
            attr: Mutex::new(*self.attr.lock()),
            data: Mutex::new(Cow::Owned(Vec::new())),
            shared: Mutex::new(None),
            shared_len: AtomicU64::new(0),
            ino: self.ino,
            links: AtomicU64::new(self.links()),
            remote,
            _ram_charge: None,
        })
    }
    /// A RAM file's memory once something has mapped it shared.
    pub fn shared(&self) -> Option<Arc<crate::memory::Memory>> {
        self.shared.lock().clone()
    }
    /// Moves a RAM file into a memory object of at least `end` bytes, so that shared mappings, read and write all see one
    /// thing. It can't grow after that: its mappings hold this object.
    pub fn share(&self, end: u64) -> Result<Arc<crate::memory::Memory>, Errno> {
        let _tree = TREE.lock();
        let mut shared = self.shared.lock();
        if let Some(m) = shared.as_ref() {
            return if end <= m.size() {
                Ok(m.clone())
            } else {
                Err(ENOMEM)
            };
        }
        let mut data = self.data.lock();
        let size = end
            .max(data.len() as u64)
            .max(1)
            .checked_add(4095)
            .ok_or(ENOMEM)?
            & !4095;
        if size > file_limit() as u64 {
            return Err(ENOMEM);
        }
        // TREE and the backing locks serialize the move with reads and writes.
        let m = Arc::new(crate::memory::Memory::anonymous_paged(size).map_err(|_| ENOMEM)?);
        m.write(0, &data).map_err(|_| EFAULT)?;
        self.shared_len.store(data.len() as u64, Ordering::Release);
        let charged = match &*data {
            Cow::Owned(v) => v.len(),
            Cow::Borrowed(_) => 0,
        };
        BYTES.fetch_sub(charged, Ordering::Relaxed);
        *data = Cow::Owned(Vec::new());
        *shared = Some(m.clone());
        Ok(m)
    }
    pub fn mount_root(&self) -> bool {
        self.remote.as_ref().is_some_and(|r| *r.path.lock() == "/")
    }
    pub fn device(&self) -> u64 {
        self.remote.as_ref().map_or(1, |r| r.mount.device)
    }
    /// What identifies this file for `flock`: its mount, if any, and its inode.
    pub fn lock_key(&self) -> (usize, u64) {
        (
            self.remote
                .as_ref()
                .map_or(0, |r| Arc::as_ptr(&r.mount) as *const () as usize),
            self.inode(),
        )
    }
    pub fn inode(&self) -> u64 {
        self.remote
            .as_ref()
            .map_or(self.ino, |r| r.inode.load(Ordering::Acquire))
    }
    pub fn links(&self) -> u64 {
        self.remote.as_ref().map_or_else(
            || self.links.load(Ordering::Acquire),
            |r| r.links.load(Ordering::Acquire),
        )
    }
    pub fn apply_info(&self, info: super::mount::Info) {
        if let Some(r) = &self.remote {
            r.inode.store(info.inode, Ordering::Release);
            r.size.store(info.size, Ordering::Release);
            r.links.store(info.links as u64, Ordering::Release);
        }
        *self.attr.lock() = Attr {
            mode: info.mode,
            uid: info.uid,
            gid: info.gid,
            atime: info.atime,
            mtime: info.mtime,
            ctime: info.ctime,
        };
    }
    /// For a mount's own root: whether its server has answered yet, waiting a moment (EAGAIN if not: it may not have
    /// started). Anything else is answered: Ok.
    pub fn mount_answered(&self) -> Result<(), Errno> {
        match &self.remote {
            Some(r) if r.path.lock().as_str() == "/" => r.mount.answered(),
            _ => Ok(()),
        }
    }
    pub fn refresh(&self) -> Result<(), Errno> {
        let Some(r) = &self.remote else { return Ok(()) };
        // A mount's own root keeps the details it was mounted with: a stat of a mount point, as `ls /` and a login
        // do, must not wait on the mount's server, which may be stuck (#296: apple-ans hung serving /system, and SSH
        // logins with it). Looking inside the mount still asks the server, and only its callers wait.
        if r.path.lock().as_str() == "/" {
            return Ok(());
        }
        // Read before asking: a change finishing during the question is asked about again next time.
        let changes = r.mount.changes();
        if r.asked.load(Ordering::Acquire) == changes {
            return Ok(());
        }
        let path = r.path.lock().clone();
        let info = r.mount.info(&path)?;
        // Renamed while the server was asked: the answer may be another file's. What is known stays, and is asked
        // about again next time.
        if *r.path.lock() != path {
            return Ok(());
        }
        self.apply_info(info);
        r.asked.store(changes, Ordering::Release);
        Ok(())
    }
    pub fn open_file(&self, flags: u32) -> Result<Option<Arc<super::mount::OpenFile>>, Errno> {
        let Some(r) = &self.remote else {
            return Ok(None);
        };
        if !r.mount.writable()? {
            return Ok(None);
        }
        let path = r.path.lock().clone();
        r.mount.open_file(&path, flags).map(Some)
    }
    /// A file's size.
    pub fn len(&self) -> u64 {
        match &self.remote {
            Some(r) if self.attr.lock().mode & 0o170000 != LINK => r.size.load(Ordering::Acquire),
            _ if self.shared.lock().is_some() => self.shared_len.load(Ordering::Acquire),
            _ => self.data.lock().len() as u64,
        }
    }
    pub fn writable_remote(&self) -> Result<bool, Errno> {
        self.remote
            .as_ref()
            .map_or(Ok(false), |r| r.mount.writable())
    }
    pub fn persist_attr(&self, mode: u32, uid: u32, gid: u32) -> Result<(), Errno> {
        if let Some(r) = &self.remote {
            let path = r.path.lock().clone();
            r.mount.setattr(&path, mode, uid, gid)?;
        }
        Ok(())
    }
    pub fn persist_times(&self, times: [Option<u64>; 2]) -> Result<(), Errno> {
        if let Some(r) = &self.remote {
            let path = r.path.lock().clone();
            r.mount.times(&path, times)?;
        }
        Ok(())
    }
    pub fn sync(&self) -> Result<(), Errno> {
        self.remote.as_ref().map_or(Ok(()), |r| r.mount.sync())
    }
    /// What names this file in the content cache, on a writable mount.
    fn cache_key(&self, r: &Remote) -> u64 {
        1 << 63 | r.mount.device << 48 | r.inode.load(Ordering::Acquire)
    }
    /// A file's memory on a writable mount, of at least `end` bytes and all of the file. `write`: mappings may change it.
    pub fn mapped(
        &self,
        file: &super::mount::OpenFile,
        end: u64,
        write: bool,
    ) -> Result<Arc<crate::memory::Memory>, Errno> {
        let r = self.remote.as_ref().ok_or(EINVAL)?;
        let need = end.max(self.len()).max(1).checked_add(4095).ok_or(ENOMEM)? & !4095;
        let m = r.mount.view(self.inode(), need, write, file)?;
        // What programs may write isn't kept: the server stops looking at it when the last mapping goes.
        if write {
            drop(CONTENT_CACHE.lock().forget(self.cache_key(r)));
        } else {
            CONTENT_CACHE.lock().retain(self.cache_key(r), m.clone());
        }
        Ok(m)
    }
    /// Whether a mapping may write to this file behind reads.
    pub fn mapped_writable(&self) -> bool {
        self.remote.as_ref().is_some_and(|r| r.mount.mapped_writable(self.inode()))
    }
    /// Whatever cache entry keeps this file open, once it has lost a name.
    fn forget_content(&self) {
        if let Some(r) = &self.remote {
            drop(CONTENT_CACHE.lock().forget(self.cache_key(r)));
        }
    }
    /// A file's whole contents as memory, to load a program from: a root file's own pages where they can be
    /// (`root_pages`), or else a copy.
    pub fn image(&self) -> Result<Arc<crate::memory::Memory>, Errno> {
        if let Some(m) = self.content()? {
            return Ok(m);
        }
        if let Some(m) = self.shared() {
            return Ok(m);
        }
        let data = self.data.lock();
        if let Cow::Borrowed(bytes) = &*data
            && let Some(pages) = root_pages(bytes)
        {
            return Ok(pages);
        }
        let m = crate::memory::Memory::anonymous(
            (data.len() as u64).next_multiple_of(4096).max(4096),
            false,
            false,
        )
        .map_err(|_| ENOMEM)?;
        m.write(0, &data).map_err(|_| EFAULT)?;
        Ok(Arc::new(m))
    }
    /// A mounted file's contents, shared with active readers and the bounded cache.
    pub fn content(&self) -> Result<Option<Arc<crate::memory::Memory>>, Errno> {
        let Some(r) = self
            .remote
            .as_ref()
            .filter(|_| self.attr.lock().mode & 0o170000 == REG)
        else {
            return Ok(None);
        };
        if r.mount.writable()? {
            let path = r.path.lock().clone();
            let need = self.len().max(1).checked_add(4095).ok_or(ENOMEM)? & !4095;
            if let Some((view, _)) = r.mount.cached_view(self.inode(), need) {
                return Ok(Some(view));
            }
            let file = r.mount.open_file(&path, 0)?;
            return self.mapped(&file, 0, false).map(Some);
        }
        if let Some(m) = r.content.lock().upgrade() {
            return Ok(Some(m));
        }
        // RPC can block: do not hold a spinlock across it. Concurrent opens may
        // load twice, but all subsequent users share the first published backing.
        let path = r.path.lock().clone();
        let loaded = r.mount.open(&path)?;
        let m = {
            let mut content = r.content.lock();
            if let Some(m) = content.upgrade() {
                m
            } else {
                *content = Arc::downgrade(&loaded);
                loaded
            }
        };
        CONTENT_CACHE.lock().retain(self.ino, m.clone());
        Ok(Some(m))
    }
    /// `len` bytes of a file from `offset`.
    pub fn read_at(&self, offset: u64, len: usize) -> Result<Vec<u8>, Errno> {
        if let Some(r) = self
            .remote
            .as_ref()
            .filter(|_| self.attr.lock().mode & 0o170000 == REG)
        {
            if r.mount.writable()? {
                let path = r.path.lock().clone();
                return r.mount.read(&path, offset, len);
            }
        }
        if let Some(m) = self.content()? {
            let from = offset.min(self.len());
            let n = len.min((self.len() - from) as usize);
            let mut out = Vec::new();
            out.try_reserve_exact(n).map_err(|_| ENOMEM)?;
            out.resize(n, 0);
            m.read(from, &mut out).map_err(|_| 5)?;
            return Ok(out);
        }
        if let Some(m) = self.shared() {
            let from = offset.min(self.len());
            let mut out = alloc::vec![0; len.min((self.len() - from) as usize)];
            m.read(from, &mut out).map_err(|_| 5)?;
            return Ok(out);
        }
        let data = self.data.lock();
        let from = usize::try_from(offset).map_or(data.len(), |offset| offset.min(data.len()));
        Ok(data[from..from + len.min(data.len() - from)].to_vec())
    }
}
/// The root archive's memory and the address its bytes are mapped at, where it is immutable (a boot module): a file
/// of the root that starts on one of its pages is handed to the program loader as those pages (`Node::image`).
static ROOT_IMAGE: Mutex<Option<(usize, Arc<crate::memory::Memory>)>> = Mutex::new(None);

/// Records the root archive's immutable memory, mapped at `base` (the bytes `archive` was given).
pub fn root_image(base: usize, memory: Arc<crate::memory::Memory>) {
    if memory.is_immutable() {
        *ROOT_IMAGE.lock() = Some((base, memory));
    }
}

/// The root archive's own pages holding `bytes` (a file's contents, borrowed from the archive), where they start on a
/// page of it and the rest of their last page holds no other file's contents: only zeroes, tar headers and extended
/// header records (i586/build-graph.py aligns the root's programs so).
fn root_pages(bytes: &[u8]) -> Option<Arc<crate::memory::Memory>> {
    const PAGE: usize = 4096;
    let (base, memory) = ROOT_IMAGE.lock().clone()?;
    let size = usize::try_from(memory.size()).ok()?;
    let offset = (bytes.as_ptr() as usize).checked_sub(base)?;
    let pages = bytes.len().max(1).div_ceil(PAGE) * PAGE;
    if offset % PAGE != 0 || offset.checked_add(pages)? > size {
        return None;
    }
    // SAFETY: the archive's memory stays mapped at `base` for the server's life (Environment::rootfs).
    let archive = unsafe { core::slice::from_raw_parts(base as *const u8, size) };
    let end = offset + pages;
    let mut at = (offset + bytes.len()).next_multiple_of(512);
    while at < end {
        let header = &archive[at..at + 512];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let digits = &header[124..136];
        let digits = &digits[..digits.iter().position(|&b| b == 0 || b == b' ').unwrap_or(digits.len())];
        let length = usize::from_str_radix(core::str::from_utf8(digits).ok()?, 8).ok()?;
        // A file's or a link's contents, or anything this doesn't know, in the page: not this file's to show.
        if length != 0 && !matches!(header[156], b'x' | b'g') && at + 512 < end {
            return None;
        }
        at = (at + 512).checked_add(length.next_multiple_of(512))?;
    }
    memory.slice(offset as u64, pages as u64).ok().flatten().map(Arc::new)
}

struct Tree {
    nodes: BTreeMap<String, Arc<Node>>,
    next: u64,
}
static TREE: Mutex<Tree> = Mutex::new(Tree {
    nodes: BTreeMap::new(),
    next: 1,
});

/// The thread (`caller`) holding the namespace, or 0. A path call holds it from its lookup to what it changes in
/// the tree, but never while a file server has its request: `outside_namespace` lets it go for that.
static NAMESPACE: WaitCell<u64> = WaitCell::new(0);
pub struct NamespaceGuard(u64);
impl Drop for NamespaceGuard {
    fn drop(&mut self) {
        NAMESPACE.update(|owner| {
            if *owner == self.0 {
                *owner = 0
            }
        });
    }
}
/// Who is calling: the Linux thread whose call this is, or else the native thread (asking the kernel costs more).
fn caller() -> u64 {
    crate::sched::try_current().map_or_else(dross_rt::sys::thread_self, |t| 1 << 63 | Arc::as_ptr(&t) as *const () as u64)
}
pub fn namespace_guard() -> Result<NamespaceGuard, Errno> {
    let me = caller();
    NAMESPACE
        .wait_uninterruptible(u64::MAX, |owner| (*owner == 0).then(|| *owner = me))
        .map_err(|_| EINTR)?;
    Ok(NamespaceGuard(me))
}
/// `call`, which waits for a file server, without the namespace if this thread holds it: a server that doesn't answer
/// holds up only its own callers. The namespace is this thread's again afterwards, but may have changed meanwhile, so
/// what was looked up before is checked again before the tree changes (`list`, `create`, `remove`, `rename`, `link`,
/// `Node::refresh`).
pub fn outside_namespace<R>(call: impl FnOnce() -> R) -> R {
    let me = caller();
    let held = NAMESPACE.update(|owner| {
        let mine = *owner == me;
        if mine {
            *owner = 0;
        }
        mine
    });
    let result = call();
    if held {
        // Not even a kill may leave the caller without it: its guard would let it go again.
        static NONE: Mutex<()> = Mutex::new(());
        let _ = NAMESPACE.wait_message(u64::MAX, false, &NONE, |owner| (*owner == 0).then(|| *owner = me));
    }
    result
}

pub fn normalize(path: &str) -> String {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    alloc::format!("/{}", parts.join("/"))
}
fn parent(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some(("", _)) => "/",
        Some((p, _)) => p,
        _ => "/",
    }
}
fn insert(
    tree: &mut Tree,
    path: String,
    mode: u32,
    uid: u32,
    gid: u32,
    data: Vec<u8>,
) -> Result<Arc<Node>, Errno> {
    if BYTES.load(Ordering::Relaxed) + data.len() > total_limit()
        || data.len() > file_limit()
    {
        return Err(28);
    }
    let charge = RAM_NODES.acquire().ok_or(28)?;
    let now = clock_ns(0);
    let node = new_node_with_charge(
        tree,
        Attr {
            mode,
            uid,
            gid,
            atime: now,
            mtime: now,
            ctime: now,
        },
        data,
        None,
        Some(charge),
    );
    tree.nodes.insert(path, node.clone());
    Ok(node)
}
fn new_node(tree: &mut Tree, attr: Attr, data: Vec<u8>, remote: Option<Remote>) -> Arc<Node> {
    new_node_with_charge(tree, attr, data, remote, None)
}
fn new_node_with_charge(
    tree: &mut Tree,
    attr: Attr,
    data: Vec<u8>,
    remote: Option<Remote>,
    ram_charge: Option<Charge<'static>>,
) -> Arc<Node> {
    BYTES.fetch_add(data.len(), Ordering::Relaxed);
    let ino = tree.next;
    tree.next += 1;
    Arc::new(Node {
        attr: Mutex::new(attr),
        data: Mutex::new(Cow::Owned(data)),
        shared: Mutex::new(None),
        shared_len: AtomicU64::new(0),
        ino,
        links: AtomicU64::new(if attr.mode & 0o170000 == DIR { 2 } else { 1 }),
        remote,
        _ram_charge: ram_charge,
    })
}
/// The boot module already retains these bytes. Borrow them instead of charging
/// a second copy to the writable RAM filesystem's much smaller quota. A later
/// write must first copy the file within the normal per-file and total limits.
fn import_boot_file(path: &str, mode: u32, bytes: &'static [u8]) {
    import(path, mode, &[]);
    let tree = TREE.lock();
    if let Some(node) = tree.nodes.get(&normalize(path)) {
        *node.data.lock() = Cow::Borrowed(bytes);
    }
}
#[cfg(feature = "audit-test")]
pub fn audit_boot_files() {
    static LARGE: [u8; MAX_FILE + 1] = [0x6d; MAX_FILE + 1];
    // It needs a file over the limit, which is only this one's size at the smaller limits.
    if file_limit() != MAX_FILE {
        return;
    }
    let before = BYTES.load(Ordering::Relaxed);
    let path = "/tmp/archive-audit";
    import_boot_file(path, REG | 0o644, &LARGE);
    let node = TREE.lock().nodes.get(path).unwrap().clone();
    assert_eq!(node.len(), LARGE.len() as u64);
    assert_eq!(node.read_at(MAX_FILE as u64, 16).unwrap(), [0x6d]);
    assert!(matches!(&*node.data.lock(), Cow::Borrowed(_)));
    assert_eq!(BYTES.load(Ordering::Relaxed), before);
    assert_eq!(write(&node, 0, b"x", false), Err(28));
    assert_eq!(resize(&node, MAX_FILE + 1), Err(28));
    assert_eq!(BYTES.load(Ordering::Relaxed), before);
    resize(&node, 4).unwrap();
    assert_eq!(BYTES.load(Ordering::Relaxed), before + 4);
    write(&node, 1, b"ab", false).unwrap();
    assert_eq!(node.read_at(0, 8).unwrap(), b"mabm");
    assert_eq!(&LARGE[..4], b"mmmm");
    let retained = TREE.lock().nodes.remove(path).unwrap();
    drop(node);
    assert_eq!(retained.read_at(0, 4).unwrap(), b"mabm");
    drop(retained);
    assert_eq!(BYTES.load(Ordering::Relaxed), before);
    // A small archive file can become writable without first truncating it.
    import_boot_file(path, REG | 0o644, b"boot");
    let node = TREE.lock().nodes.remove(path).unwrap();
    write(&node, 4, b"!", false).unwrap();
    assert_eq!(node.read_at(0, 8).unwrap(), b"boot!");
    assert_eq!(BYTES.load(Ordering::Relaxed), before + 5);
    drop(node);
    assert_eq!(BYTES.load(Ordering::Relaxed), before);
    // A shared mapping copies archive bytes without subtracting uncharged backing.
    import_boot_file(path, REG | 0o644, b"shared");
    let node = TREE.lock().nodes.remove(path).unwrap();
    let memory = node.share(4096).unwrap();
    assert_eq!(BYTES.load(Ordering::Relaxed), before);
    write(&node, 1, b"X", false).unwrap();
    assert_eq!(node.read_at(0, 6).unwrap(), b"sXared");
    memory.write(2, b"Y").unwrap();
    assert_eq!(node.read_at(0, 6).unwrap(), b"sXYred");
    resize(&node, 3).unwrap();
    assert_eq!(node.read_at(0, 6).unwrap(), b"sXY");
    drop(node);
    drop(memory);
    assert_eq!(BYTES.load(Ordering::Relaxed), before);
    crate::println!("vfs: archive backing and writable quota tests passed");
}
/// What this Unix environment provides, whatever is on a root disk with the same names. /tmp isn't among them: with a disk
/// there is no reason to hold it in memory, with a limit per file and no shared mappings, so it is a directory on the disk.
const SERVICE_DIRS: [&str; 4] = ["/dev", "/proc", "/sys", "/run"];
struct Mounts {
    entries: Vec<(String, Arc<super::mount::Mount>)>,
    draining: bool,
}
static MOUNTS: Mutex<Mounts> = Mutex::new(Mounts { entries: Vec::new(), draining: false });
/// Makes the filesystem `mount` serves the root. The tree from a boot archive goes; what the kernel provides stays.
fn mount_root(mount: Arc<super::mount::Mount>) -> Result<(), Errno> {
    // init moves the root once its server says it is ready, so this one is worth waiting for.
    mount.ready(u64::MAX)?;
    for dir in SERVICE_DIRS {
        import_dir(dir);
    }
    // A disk that can't be written has no use for /tmp: that stays in memory.
    let tmp_on_disk = mount.writable()?;
    if tmp_on_disk {
        match mount.create("/tmp", DIR | 0o1777, 0, 0, &[]) {
            Ok(()) | Err(EEXIST) => mount.setattr("/tmp", DIR | 0o1777, 0, 0)?,
            Err(e) => return Err(e),
        }
        clear_directory(&mount, "/tmp");
    } else {
        import_dir("/tmp");
    }
    let now = clock_ns(0);
    let remote = Remote {
        mount,
        path: Mutex::new(String::from("/")),
        size: AtomicU64::new(0),
        inode: AtomicU64::new(2),
        links: AtomicU64::new(2),
        listed: false.into(),
            listed_at: AtomicU64::new(0),
            needs_prune: false.into(),
        content: Mutex::new(Weak::new()),
        asked: AtomicU64::new(u64::MAX),
    };
    let mut tree = TREE.lock();
    let keep = |path: &str, node: &Node| {
        node.remote.is_some()
            || SERVICE_DIRS
                .iter()
                .chain(if tmp_on_disk { None } else { Some(&"/tmp") })
                .any(|d| {
                    path == *d
                        || path
                            .strip_prefix(*d)
                            .is_some_and(|rest| rest.starts_with('/'))
                })
    };
    let archive: Vec<String> = tree
        .nodes
        .iter()
        .filter(|(path, node)| !keep(path, node))
        .map(|(path, _)| path.clone())
        .collect();
    let mut gone = Vec::new();
    for path in archive {
        gone.extend(tree.nodes.remove(&path));
    }
    let node = new_node(
        &mut tree,
        Attr {
            mode: DIR | 0o755,
            uid: 0,
            gid: 0,
            atime: now,
            mtime: now,
            ctime: now,
        },
        Vec::new(),
        Some(remote),
    );
    tree.nodes.insert(String::from("/"), node);
    drop(tree);
    drop(gone);
    Ok(())
}
/// Empties a directory, as /tmp is at each boot. What can't go stays: it is only a directory of leftovers.
fn clear_directory(mount: &super::mount::Mount, top: &str) {
    let mut pending = alloc::vec![(String::from(top), false)];
    while let Some((path, listed)) = pending.pop() {
        if listed {
            if path != top {
                let _ = mount.remove(&path, true);
            }
            continue;
        }
        pending.push((path.clone(), true));
        let Ok(entries) = mount.list(&path) else {
            continue;
        };
        for entry in entries {
            let child = alloc::format!("{path}/{}", entry.name);
            if entry.mode & 0o170000 == DIR {
                pending.push((child, false));
            } else {
                let _ = mount.remove(&child, false);
            }
        }
    }
}
fn import_dir(path: &str) {
    let mut tree = TREE.lock();
    if !tree.nodes.contains_key(path) {
        let _ = insert(
            &mut tree,
            String::from(path),
            DIR | if path == "/tmp" { 0o1777 } else { 0o755 },
            0,
            0,
            Vec::new(),
        );
    }
}
/// A file with these contents and no name, such as /proc/mounts.
pub fn text_file(text: String) -> Arc<Node> {
    special(REG | 0o444, text.into_bytes(), 0, 0)
}
/// A node that isn't in the tree, made as it is looked up.
pub fn special(mode: u32, data: Vec<u8>, uid: u32, gid: u32) -> Arc<Node> {
    let mut tree = TREE.lock();
    let now = clock_ns(0);
    new_node(
        &mut tree,
        Attr {
            mode,
            uid,
            gid,
            atime: now,
            mtime: now,
            ctime: now,
        },
        data,
        None,
    )
}
/// Keep the mount list and its results for a bounded retry. Outstanding mounts
/// must never disappear from the next shutdown attempt.
pub fn unmount_all(deadline: u64) -> Result<(), dross_abi::personality::UnmountError> {
    let mut mounts = {
        let mut mounts = MOUNTS.lock();
        mounts.draining = true;
        mounts.entries.clone()
    };
    mounts.retain(|(_, mount)| !mount.unmounted());
    let count = mounts.len() as u64;
    let mut first_error = Ok(());
    for (index, (path, mount)) in mounts.into_iter().rev().enumerate() {
        // Leave time to drain later mounts even when this provider never replies.
        let now = time::now_ns();
        let until = now + deadline.saturating_sub(now) / (count - index as u64);
        match mount.unmount(until) {
            Ok(()) => crate::println!("vfs: {path} unmounted"),
            Err(error) => {
                crate::println!("vfs: {path}: unmount incomplete ({error:?})");
                first_error = first_error.and(Err(error));
            }
        }
    }
    first_error
}
/// /proc/mounts.
pub fn mounts_text() -> String {
    // Asking each server whether it writes mustn't hold the list.
    let mut mounts = MOUNTS.lock().entries.clone();
    mounts.retain(|(_, mount)| !mount.unmounted());
    let mut out = String::new();
    for (path, mount) in mounts.iter() {
        let options = if mount.writable().unwrap_or(false) {
            "rw"
        } else {
            "ro"
        };
        out.push_str(&alloc::format!(
            "fsd{} {path} ext4 {options} 0 0\n",
            mount.device
        ));
    }
    let tmp_on_disk = mounts
        .iter()
        .any(|(path, mount)| path == "/" && mount.writable().unwrap_or(false));
    for (dir, kind) in [
        ("/dev", "devtmpfs"),
        ("/proc", "proc"),
        ("/sys", "sysfs"),
        ("/tmp", "tmpfs"),
        ("/run", "tmpfs"),
    ] {
        if tmp_on_disk && dir == "/tmp" {
            continue;
        }
        out.push_str(&alloc::format!("{kind} {dir} {kind} rw 0 0\n"));
    }
    out
}
/// `statfs(2)`'s fields: a mounted filesystem's, or the bounds of the kernel's own tree.
pub fn statfs(node: &Node) -> Result<[u8; 120], Errno> {
    let (kind, stats) = match &node.remote {
        Some(r) => (0xef53u64, r.mount.statfs()?),
        None => {
            let (total, used) = (
                total_limit() as u64 / 4096,
                (BYTES.load(Ordering::Relaxed) as u64).div_ceil(4096),
            );
            let nodes = RAM_NODES.used() as u64;
            (
                0x0102_1994,
                [
                    total,
                    total.saturating_sub(used),
                    MAX_NODES as u64,
                    (MAX_NODES as u64).saturating_sub(nodes),
                    4096,
                ],
            )
        }
    };
    let [blocks, free, files, free_files, block_size] = stats;
    let mut out = super::super::abi::statfs(
        kind,
        block_size,
        [blocks, free, files, free_files],
        node.device(),
    );
    // f_flags: ST_RDONLY for a filesystem served read-only, so a program can tell before it writes.
    if let Some(r) = &node.remote {
        if !r.mount.writable()? {
            out[80..88].copy_from_slice(&1u64.to_le_bytes());
        }
    }
    Ok(out)
}
/// Puts the filesystem `mount` serves at `path` (an empty directory, made if missing).
pub fn mount(path: &str, mount: Arc<super::mount::Mount>) -> Result<(), Errno> {
    let _namespace = namespace_guard()?;
    let path = normalize(path);
    {
        let mut mounts = MOUNTS.lock();
        if mounts.draining {
            return Err(EBUSY);
        }
        mounts.entries.push((path.clone(), mount.clone()));
    }
    if path == "/" {
        return mount_root(mount);
    }
    import(&path, DIR | 0o755, &[]);
    let mut tree = TREE.lock();
    if tree
        .nodes
        .keys()
        .any(|k| k.starts_with(&alloc::format!("{path}/")))
    {
        return Err(EBUSY);
    }
    let now = clock_ns(0);
    let remote = Remote {
        mount,
        path: Mutex::new(String::from("/")),
        size: AtomicU64::new(0),
        inode: AtomicU64::new(2),
        links: AtomicU64::new(2),
        listed: false.into(),
            listed_at: AtomicU64::new(0),
            needs_prune: false.into(),
        content: Mutex::new(Weak::new()),
        asked: AtomicU64::new(u64::MAX),
    };
    let node = new_node(
        &mut tree,
        Attr {
            mode: DIR | 0o755,
            uid: 0,
            gid: 0,
            atime: now,
            mtime: now,
            ctime: now,
        },
        Vec::new(),
        Some(remote),
    );
    tree.nodes.insert(path, node);
    Ok(())
}
/// Whether a directory's entries are in the tree, and nothing a native program did since could have changed them.
fn listed(r: &Remote) -> bool {
    r.listed.load(Ordering::Acquire) && r.listed_at.load(Ordering::Acquire) == r.mount.native_changes()
}
/// Brings a mounted directory's entries into the tree, and takes out what a native program removed. False if the
/// namespace changed while the server listed, so nothing was kept.
fn list(dir: &Arc<Node>, at: &str) -> Result<bool, Errno> {
    let Some(r) = dir.remote.as_ref().filter(|r| !listed(r) || r.needs_prune.load(Ordering::Acquire)) else {
        return Ok(true);
    };
    let again = r.listed.load(Ordering::Acquire);
    let native = r.mount.native_changes();
    let changes = r.mount.changes();
    let removals = r.mount.removals();
    let path = r.path.lock().clone();
    let entries = r.mount.list(&path)?;
    // Whether anything here changed during the question, asked before the tree's lock: `changes` may ask the server
    // (`ask_native`), which lets the namespace go and waits for it again, and a thread holding the namespace may be
    // spinning on the tree's lock meanwhile; held across it, the two wait on each other for good (x86 QEMU, 1 boot in
    // 10-20 under load: every Linux path call stopped). The namespace is this thread's again here, so nothing Unix-side
    // changes before the lock; a native change after it is caught by `listed_at` on the next lookup.
    let current = r.mount.changes() == changes;
    let mut tree = TREE.lock();
    // The namespace was free while the server listed. A name removed or renamed meanwhile may be in the listing, and
    // the directory itself may have moved: then nothing is kept, and the lookup that asked lists it again.
    if r.mount.removals() != removals
        || *r.path.lock() != path
        || !tree.nodes.get(at).is_some_and(|d| Arc::ptr_eq(d, dir))
    {
        return Ok(false);
    }
    let prefix = if at == "/" { String::from("/") } else { alloc::format!("{at}/") };
    // Only if nothing here changed during the question, or a file created since would look removed; next time, if so.
    if again && current {
        let gone: Vec<String> = tree
            .nodes
            .range(prefix.clone()..)
            .take_while(|(name, _)| name.starts_with(&prefix))
            .filter(|(name, node)| {
                let leaf = &name[prefix.len()..];
                !leaf.is_empty()
                    && !leaf.contains('/')
                    && node.remote.as_ref().is_some_and(|c| Arc::ptr_eq(&c.mount, &r.mount))
                    && !entries.iter().any(|e| e.name == leaf && e.inode == node.inode())
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in gone {
            let below = alloc::format!("{name}/");
            let inside: Vec<String> = tree.nodes.range(below.clone()..).take_while(|(n, _)| n.starts_with(&below)).map(|(n, _)| n.clone()).collect();
            for name in inside {
                tree.nodes.remove(&name);
            }
            if let Some(node) = tree.nodes.remove(&name) {
                node.forget_content();
            }
        }
    }
    for e in entries {
        let path = if at == "/" {
            alloc::format!("/{}", e.name)
        } else {
            alloc::format!("{at}/{}", e.name)
        };
        if tree.nodes.contains_key(&path) {
            continue;
        }
        let base = r.path.lock();
        let remote_path = if *base == "/" {
            alloc::format!("/{}", e.name)
        } else {
            alloc::format!("{}/{}", *base, e.name)
        };
        let remote = Remote {
            mount: r.mount.clone(),
            path: Mutex::new(remote_path),
            size: AtomicU64::new(e.size),
            inode: AtomicU64::new(e.inode),
            links: AtomicU64::new(1),
            listed: false.into(),
            listed_at: AtomicU64::new(0),
            needs_prune: false.into(),
            content: Mutex::new(Weak::new()),
            asked: AtomicU64::new(u64::MAX),
        };
        let attr = Attr {
            mode: e.mode,
            uid: e.uid,
            gid: e.gid,
            atime: e.mtime,
            mtime: e.mtime,
            ctime: e.mtime,
        };
        let node = new_node(&mut tree, attr, e.target, Some(remote));
        tree.nodes.insert(path, node);
    }
    // A completed listing can answer a missing-name lookup despite concurrent
    // local writes, avoiding repeated listings until lookup returns ELOOP.
    // If those writes prevented pruning, readdir must refresh again: otherwise
    // a removed native name could remain cached after the writers stop.
    r.needs_prune.store(!current, Ordering::Release);
    r.listed_at.store(native, Ordering::Release);
    r.listed.store(true, Ordering::Release);
    Ok(true)
}
/// Lists a mounted directory before its entries are read.
pub fn ensure_listed(p: &Process, path: &str) -> Result<(), Errno> {
    listed_dir(p, path).map(|_| ())
}
/// The directory at `path`, its entries in the tree: looked up again each time the namespace changed under a listing.
fn listed_dir(p: &Process, path: &str) -> Result<(String, Arc<Node>), Errno> {
    for _ in 0..256 {
        let (at, node) = lookup_as(p, path, true)?;
        if list(&node, &at)? {
            return Ok((at, node));
        }
    }
    Err(40)
}
pub fn init() {
    let mut tree = TREE.lock();
    for path in [
        "/",
        "/bin",
        "/sbin",
        "/usr",
        "/usr/bin",
        "/usr/sbin",
        "/etc",
        "/etc/dropbear",
        "/dev",
        "/dev/pts",
        "/dev/shm",
        "/tmp",
        "/root",
        "/root/.ssh",
        "/proc",
        "/run",
    ] {
        if !tree.nodes.contains_key(path) {
            let _ = insert(
                &mut tree,
                String::from(path),
                DIR | if path == "/tmp" { 0o1777 } else { 0o755 },
                0,
                0,
                Vec::new(),
            );
        }
    }
}
pub fn import(path: &str, mode: u32, bytes: &[u8]) {
    let path = normalize(path);
    let mut tree = TREE.lock();
    let mut parents = Vec::new();
    let mut p = parent(&path);
    while p != "/" {
        parents.push(String::from(p));
        p = parent(p);
    }
    for p in parents.into_iter().rev() {
        if !tree.nodes.contains_key(&p) {
            let _ = insert(&mut tree, p, DIR | 0o755, 0, 0, Vec::new());
        }
    }
    tree.nodes.remove(&path);
    // Over MAX_FILE, or past the tree's limits: a file a boot archive promised shouldn't just be missing.
    if insert(&mut tree, path.clone(), mode, 0, 0, bytes.to_vec()).is_err() {
        crate::println!(
            "vfs: {path}: {} bytes doesn't fit in the RAM tree: dropped",
            bytes.len()
        );
    }
}
pub fn archive(bytes: &'static [u8]) {
    init();
    let mut at = 0;
    while at + 512 <= bytes.len() {
        let header = &bytes[at..at + 512];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let field = |raw: &[u8]| {
            String::from_utf8_lossy(&raw[..raw.iter().position(|&b| b == 0).unwrap_or(raw.len())])
                .into_owned()
        };
        let size = usize::from_str_radix(field(&header[124..136]).trim(), 8).unwrap_or(0);
        let mode =
            u32::from_str_radix(field(&header[100..108]).trim(), 8).unwrap_or(0o644) & 0o7777;
        let name = field(&header[..100]);
        let prefix = field(&header[345..500]);
        let path = if prefix.is_empty() {
            name
        } else {
            alloc::format!("{prefix}/{name}")
        };
        let start = at + 512;
        if size > bytes.len() - start {
            break;
        }
        match header[156] {
            0 | b'0' => import_boot_file(&path, REG | mode, &bytes[start..start + size]),
            b'5' => import(&path, DIR | mode, &[]),
            b'2' => import(&path, LINK | 0o777, field(&header[157..257]).as_bytes()),
            b'1' => {
                let target = normalize(&field(&header[157..257]));
                let mut tree = TREE.lock();
                if let Some(node) = tree.nodes.get(&target).cloned() {
                    tree.nodes.insert(normalize(&path), node);
                }
            }
            _ => {}
        }
        at = start + size.next_multiple_of(512);
    }
}
pub fn lookup(path: &str, follow: bool) -> Result<(String, Arc<Node>), Errno> {
    lookup_listing(None, path, follow)
}
pub fn lookup_as(p: &Process, path: &str, follow: bool) -> Result<(String, Arc<Node>), Errno> {
    if path.starts_with("/proc") {
        // /proc/self as the last part of a path is a link; otherwise only what's here is here.
        if let Some(found) = super::procfs::lookup(p, path) {
            if follow && found.1.attr.lock().mode & 0o170000 == LINK {
                let target = String::from_utf8_lossy(&found.1.data.lock()).into_owned();
                return lookup_as(
                    p,
                    &if target.starts_with('/') {
                        target
                    } else {
                        alloc::format!("/proc/{target}")
                    },
                    true,
                );
            }
            return Ok(found);
        }
        if normalize(path).starts_with("/proc/") {
            return Err(ENOENT);
        }
    }
    let found = match lookup_listing(Some(p), path, follow) {
        Ok(found) => found,
        // A link into /proc, which isn't in the tree, such as /etc/resolv.conf to /proc/net/resolv.conf.
        Err(ENOENT) if follow => match lookup_listing(Some(p), path, false) {
            Ok((_, node)) if node.attr.lock().mode & 0o170000 == LINK => {
                let target = String::from_utf8_lossy(&node.data.lock()).into_owned();
                if !normalize(&target).starts_with("/proc/") {
                    return Err(ENOENT);
                }
                return lookup_as(p, &target, true);
            }
            _ => return Err(ENOENT),
        },
        Err(e) => return Err(e),
    };
    found.1.refresh()?;
    Ok(found)
}
/// Why a lookup stopped: an error, or a mounted directory whose entries aren't in the tree yet.
enum Miss {
    Error(Errno),
    List(Arc<Node>, String),
}
impl From<Errno> for Miss {
    fn from(e: Errno) -> Miss {
        Miss::Error(e)
    }
}
fn lookup_listing(
    process: Option<&Process>,
    path: &str,
    follow: bool,
) -> Result<(String, Arc<Node>), Errno> {
    // Each listing adds a directory's entries, so a path needs at most one per component.
    for _ in 0..256 {
        match resolve(process, path, follow) {
            Ok(found) => return Ok(found),
            Err(Miss::Error(e)) => return Err(e),
            Err(Miss::List(dir, at)) => {
                list(&dir, &at)?;
            }
        }
    }
    Err(40)
}
/// A path's missing entry: ENOENT, or the listing its directory still needs.
fn missing(tree: &Tree, path: &str) -> Miss {
    let dir = parent(path);
    match tree.nodes.get(dir).filter(|d| {
        d.remote.as_ref().is_some_and(|r| !listed(r))
    }) {
        Some(d) => Miss::List(d.clone(), String::from(dir)),
        None => Miss::Error(ENOENT),
    }
}
fn resolve(
    process: Option<&Process>,
    path: &str,
    follow: bool,
) -> Result<(String, Arc<Node>), Miss> {
    let mut path = String::from(path);
    let tree = TREE.lock();
    for _ in 0..40 {
        if let Some(p) = process
            && let Some(root) = tree.nodes.get("/")
        {
            check(p, root, 1)?;
        }
        let components: Vec<&str> = path
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .collect();
        let mut built = String::new();
        let mut restart = None;
        for (i, part) in components.iter().enumerate() {
            if *part == ".." {
                built = String::from(parent(if built.is_empty() { "/" } else { &built }));
                if built == "/" {
                    built.clear();
                }
                continue;
            }
            built.push('/');
            built.push_str(part);
            let Some(node) = tree.nodes.get(&built) else {
                return Err(missing(&tree, &built));
            };
            let mode = node.attr.lock().mode;
            if mode & 0o170000 == LINK && (follow || i + 1 != components.len()) {
                let data = node.data.lock();
                let target = core::str::from_utf8(&data).map_err(|_| Miss::Error(EINVAL))?;
                let rest = components[i + 1..].join("/");
                restart = Some(if target.starts_with('/') {
                    alloc::format!("{target}/{rest}")
                } else {
                    alloc::format!("{}/{target}/{rest}", parent(&built))
                });
                break;
            }
            if i + 1 != components.len() {
                if mode & 0o170000 != DIR {
                    return Err(Miss::Error(ENOTDIR));
                }
                if let Some(p) = process {
                    check(p, node, 1)?;
                }
            }
        }
        if let Some(next) = restart {
            path = next;
            continue;
        }
        if built.is_empty() {
            built.push('/');
        }
        return match tree.nodes.get(&built) {
            Some(n) => Ok((built, n.clone())),
            None => Err(missing(&tree, &built)),
        };
    }
    Err(Miss::Error(40))
}
pub fn check(p: &Process, node: &Node, need: u32) -> Result<(), Errno> {
    let credentials = state(p).credentials.lock();
    let attr = node.attr.lock();
    if permitted(&credentials, &attr, need) {
        Ok(())
    } else {
        Err(EACCES)
    }
}
fn permitted(credentials: &Credentials, attr: &Attr, need: u32) -> bool {
    if credentials.uid[1] == 0 {
        return need & 1 == 0 || attr.mode & 0o170000 == DIR || attr.mode & 0o111 != 0;
    }
    let shift = if credentials.uid[1] == attr.uid {
        6
    } else if credentials.gid[1] == attr.gid || credentials.groups.contains(&attr.gid) {
        3
    } else {
        0
    };
    (attr.mode >> shift) & need == need
}
fn writable_parent(p: &Process, path: &str) -> Result<(), Errno> {
    let (_, node) = lookup_as(p, parent(path), true)?;
    if node.attr.lock().mode & 0o170000 != DIR {
        return Err(ENOTDIR);
    }
    if let Some(r) = &node.remote {
        if !r.mount.writable()? {
            return Err(EROFS);
        }
    }
    check(p, &node, 3)
}
pub fn create(p: &Process, path: &str, mode: u32, data: Vec<u8>) -> Result<Arc<Node>, Errno> {
    if normalize(path).starts_with("/proc/") {
        return Err(ENOENT);
    }
    let path = destination(p, path)?;
    writable_parent(p, &path)?;
    let (uid, gid) = {
        let credentials = state(p).credentials.lock();
        (credentials.uid[1], credentials.gid[1])
    };
    // ext4_dir_mk succeeds on a directory that exists, and the tree doesn't know of entries it hasn't listed.
    let (at, parent_node) = listed_dir(p, parent(&path))?;
    if let Some(r) = &parent_node.remote {
        if TREE.lock().nodes.contains_key(&path) {
            return Err(EEXIST);
        }
        let name = path.rsplit('/').next().ok_or(EINVAL)?;
        let remote_path = alloc::format!("{}/{}", r.path.lock().trim_end_matches('/'), name);
        r.mount.create(&remote_path, mode, uid, gid, &data)?;
        let now = clock_ns(0);
        let remote = Remote {
            mount: r.mount.clone(),
            path: Mutex::new(remote_path),
            size: AtomicU64::new(data.len() as u64),
            inode: AtomicU64::new(0),
            links: AtomicU64::new(1),
            listed: false.into(),
            listed_at: AtomicU64::new(0),
            needs_prune: false.into(),
            content: Mutex::new(Weak::new()),
            asked: AtomicU64::new(u64::MAX),
        };
        let mut tree = TREE.lock();
        let node = new_node(
            &mut tree,
            Attr {
                mode,
                uid,
                gid,
                atime: now,
                mtime: now,
                ctime: now,
            },
            data,
            Some(remote),
        );
        // The namespace was free while the server made the file. A listing since has named it already; with its
        // directory gone or moved meanwhile it has no name in the tree, and a listing finds it where it is.
        if let Some(listed) = tree.nodes.get(&path) {
            return Ok(listed.clone());
        }
        if tree.nodes.get(&at).is_some_and(|d| Arc::ptr_eq(d, &parent_node)) {
            tree.nodes.insert(path, node.clone());
        }
        return Ok(node);
    }
    let mut tree = TREE.lock();
    if tree.nodes.contains_key(&path) {
        return Err(EEXIST);
    }
    insert(&mut tree, path, mode, uid, gid, data)
}
pub fn resize(node: &Node, size: usize) -> Result<(), Errno> {
    if let Some(r) = &node.remote {
        if !r.mount.writable()? {
            return Err(EROFS);
        }
        let path = r.path.lock().clone();
        r.mount.truncate(&path, size as u64)?;
        r.size.store(size as u64, Ordering::Release);
        return Ok(());
    }
    if size > file_limit() {
        return Err(28);
    }
    // share() chooses and migrates the backing under this same lock.
    let _tree = TREE.lock();
    if let Some(m) = node.shared() {
        // Mappings hold this memory, so it can't be replaced by a larger one.
        if size as u64 > m.size() {
            return Err(28);
        }
        let old = node.shared_len.swap(size as u64, Ordering::AcqRel);
        if (size as u64) < old {
            m.write(size as u64, &alloc::vec![0; (old - size as u64) as usize])
                .map_err(|_| EFAULT)?;
        }
        return Ok(());
    }
    let mut data = node.data.lock();
    let charged = match &*data {
        Cow::Owned(v) => v.len(),
        Cow::Borrowed(_) => 0,
    };
    let total = BYTES
        .load(Ordering::Relaxed)
        .saturating_sub(charged)
        .checked_add(size)
        .ok_or(28)?;
    if total > total_limit() {
        return Err(28);
    }
    let old = data.len();
    if matches!(&*data, Cow::Borrowed(_)) {
        let mut owned = Vec::new();
        owned.try_reserve_exact(size).map_err(|_| ENOMEM)?;
        owned.extend_from_slice(&data[..old.min(size)]);
        *data = Cow::Owned(owned);
    }
    let data = data.to_mut();
    let extra = size.saturating_sub(old);
    data.try_reserve_exact(extra).map_err(|_| ENOMEM)?;
    data.resize(size, 0);
    data.shrink_to_fit();
    if size >= charged {
        BYTES.fetch_add(size - charged, Ordering::Relaxed);
    } else {
        BYTES.fetch_sub(charged - size, Ordering::Relaxed);
    }
    Ok(())
}
pub fn write(
    node: &Node,
    offset: usize,
    bytes: &[u8],
    append: bool,
) -> Result<(usize, usize), Errno> {
    if let Some(r) = &node.remote {
        if !r.mount.writable()? {
            return Err(EROFS);
        }
        let path = r.path.lock().clone();
        let (written, end) = r.mount.write(&path, offset as u64, bytes, append)?;
        if written != 0 {
            r.size.fetch_max(end, Ordering::AcqRel);
        }
        return Ok((written, usize::try_from(end).map_err(|_| EINVAL)?));
    }
    // Keep backing selection and an append's length update atomic with share().
    let _tree = TREE.lock();
    if let Some(m) = node.shared() {
        let offset = if append {
            node.shared_len.load(Ordering::Acquire) as usize
        } else {
            offset
        };
        let end = offset.checked_add(bytes.len()).ok_or(28)?;
        if end as u64 > m.size() {
            return Err(28);
        }
        m.write(offset as u64, bytes).map_err(|_| EFAULT)?;
        node.shared_len.fetch_max(end as u64, Ordering::AcqRel);
        return Ok((bytes.len(), end));
    }
    let mut data = node.data.lock();
    let offset = if append { data.len() } else { offset };
    let end = offset.checked_add(bytes.len()).ok_or(28)?;
    if end.max(data.len()) > file_limit() {
        return Err(28);
    }
    if matches!(&*data, Cow::Borrowed(_)) {
        if BYTES.load(Ordering::Relaxed) + end.max(data.len()) > total_limit() {
            return Err(28);
        }
        let mut owned = Vec::new();
        owned
            .try_reserve_exact(end.max(data.len()))
            .map_err(|_| ENOMEM)?;
        owned.extend_from_slice(&data);
        BYTES.fetch_add(owned.len(), Ordering::Relaxed);
        *data = Cow::Owned(owned);
    }
    let data = data.to_mut();
    if end > data.len() {
        let total = BYTES.load(Ordering::Relaxed) + end - data.len();
        if total > total_limit() {
            return Err(28);
        }
        let extra = end - data.len();
        // Exact stream-write reservations repeatedly copy the entire file while
        // TREE is locked (results/stability/overnight-gate-full-20261103/).
        // Grow geometrically, still bounded by the power-of-two file limit.
        let reserve = end.next_power_of_two() - data.len();
        data.try_reserve_exact(reserve).map_err(|_| ENOMEM)?;
        data.resize(end, 0);
        BYTES.fetch_add(extra, Ordering::Relaxed);
    }
    data[offset..end].copy_from_slice(bytes);
    Ok((bytes.len(), end))
}
pub fn entries(path: &str) -> Vec<(String, Arc<Node>)> {
    let prefix = if path == "/" {
        String::from("/")
    } else {
        alloc::format!("{path}/")
    };
    TREE.lock()
        .nodes
        .range(prefix.clone()..)
        .take_while(|(name, _)| name.starts_with(&prefix))
        .filter_map(|(name, node)| {
            name.strip_prefix(&prefix)
                .filter(|name| !name.is_empty() && !name.contains('/'))
                .map(|name| (String::from(name), node.clone()))
        })
        .collect()
}
/// What the name `name` in the directory `dir` (without its leading slash) is now.
pub fn entry(dir: &str, name: &str) -> Option<Arc<Node>> {
    let path = if dir.is_empty() {
        alloc::format!("/{name}")
    } else {
        alloc::format!("/{dir}/{name}")
    };
    TREE.lock().nodes.get(&path).cloned()
}
pub fn remove(p: &Process, path: &str, directory: bool) -> R {
    let (path, node) = lookup_as(p, path, false)?;
    if path == "/" || node.mount_root() {
        return Err(EBUSY);
    }
    writable_parent(p, &path)?;
    if directory {
        if node.attr.lock().mode & 0o170000 != DIR {
            return Err(ENOTDIR);
        }
        if !entries(&path).is_empty() {
            return Err(39);
        }
    } else if node.attr.lock().mode & 0o170000 == DIR {
        return Err(EISDIR);
    }
    // Sticky directories allow only the owner of the directory or file (or root).
    let (_, parent) = lookup(parent(&path), true)?;
    let uid = state(p).credentials.lock().uid[1];
    if parent.attr.lock().mode & 0o1000 != 0
        && uid != 0
        && uid != node.attr.lock().uid
        && uid != parent.attr.lock().uid
    {
        return Err(1);
    }
    let mut removed = None;
    if let Some(r) = &node.remote {
        let path = r.path.lock().clone();
        r.mount.remove(&path, directory)?;
        node.forget_content();
        removed = Some((r.mount.clone(), path));
    }
    // The namespace was free while the server removed it: the name goes only if it is still this file, or a listing's
    // node for it since.
    let mut tree = TREE.lock();
    let same = tree.nodes.get(&path).is_some_and(|n| {
        Arc::ptr_eq(n, &node)
            || removed.as_ref().is_some_and(|(mount, removed)| {
                n.remote.as_ref().is_some_and(|r| Arc::ptr_eq(&r.mount, mount) && *r.path.lock() == *removed)
            })
    });
    if same {
        tree.nodes.remove(&path);
    }
    drop(tree);
    if node.remote.is_none() {
        node.links.fetch_sub(1, Ordering::AcqRel);
    }
    Ok(0)
}
pub fn rename(p: &Process, old: &str, new: &str) -> R {
    let (old, node) = lookup_as(p, old, false)?;
    let new = destination(p, new)?;
    if node.mount_root() {
        return Err(EBUSY);
    }
    if old == "/" || new.starts_with(&alloc::format!("{old}/")) {
        return Err(EINVAL);
    }
    writable_parent(p, &old)?;
    writable_parent(p, &new)?;
    if old == new {
        return Ok(0);
    }
    if let Ok((_, existing)) = lookup(&new, false) {
        if existing.mount_root() {
            return Err(EBUSY);
        }
        if existing.device() == node.device() && existing.inode() == node.inode() {
            return Ok(0);
        }
        let isdir = node.attr.lock().mode & 0o170000 == DIR;
        if isdir != (existing.attr.lock().mode & 0o170000 == DIR) {
            return Err(if isdir { ENOTDIR } else { EISDIR });
        }
        if isdir {
            ensure_listed(p, &new)?;
            if !entries(&new).is_empty() {
                return Err(39);
            }
        }
    }
    let (_, new_parent) = lookup_as(p, parent(&new), true)?;
    match (&node.remote, &new_parent.remote) {
        (Some(src), Some(dst)) if Arc::ptr_eq(&src.mount, &dst.mount) => {
            if lookup(&new, false).is_ok_and(|(_, target)| target.inode() == node.inode()) {
                return Ok(0);
            }
            let next = alloc::format!(
                "{}/{}",
                dst.path.lock().trim_end_matches('/'),
                new.rsplit('/').next().ok_or(EINVAL)?
            );
            let path = src.path.lock().clone();
            let directory = node.attr.lock().mode & 0o170000 == DIR;
            src.mount.rename(&path, &next, directory)?;
            if let Ok((_, replaced)) = lookup(&new, false) {
                replaced.forget_content();
            }
        }
        (None, None) => {}
        _ => return Err(18),
    }
    let mut tree = TREE.lock();
    // The namespace was free while the server renamed. If the old name is no longer this file, or the new name's
    // directory has moved, the tree can't be brought along: both names go from it, and their directories are listed
    // again.
    if node.remote.is_some()
        && !(tree.nodes.get(&old).is_some_and(|n| Arc::ptr_eq(n, &node))
            && tree.nodes.get(parent(&new)).is_some_and(|d| Arc::ptr_eq(d, &new_parent)))
    {
        let names: Vec<String> =
            tree.nodes.iter().filter(|(_, n)| Arc::ptr_eq(n, &node)).map(|(name, _)| name.clone()).collect();
        let mount = &node.remote.as_ref().unwrap().mount;
        for name in names.iter().chain([&new]) {
            forget_name(&mut tree, name, mount);
        }
        if let Some(r) = &new_parent.remote {
            r.listed.store(false, Ordering::Release);
        }
        return Ok(0);
    }
    if let Some(replaced) = tree.nodes.remove(&new) {
        if replaced.remote.is_none() {
            replaced.links.fetch_sub(1, Ordering::AcqRel);
        }
    }
    let prefix = alloc::format!("{old}/");
    let names: Vec<_> = tree
        .nodes
        .keys()
        .filter(|k| **k == old || k.starts_with(&prefix))
        .cloned()
        .collect();
    for name in names {
        let n = tree.nodes.remove(&name).unwrap();
        if let (Some(r), Some(dst)) = (&n.remote, &new_parent.remote) {
            *r.path.lock() = alloc::format!(
                "{}/{}{}",
                dst.path.lock().trim_end_matches('/'),
                new.rsplit('/').next().unwrap(),
                &name[old.len()..]
            );
        }
        tree.nodes
            .insert(alloc::format!("{new}{}", &name[old.len()..]), n);
    }
    Ok(0)
}
/// Takes a name on `mount` and what is below it on the same mount out of the tree, for a listing of its directory to
/// bring back: for when the tree may no longer say what the server holds there.
/// A run of the file server behind `mount` went without handing over (fsd's RESET): its last writes and namespace
/// changes since its last commit may be gone, so no name it served is known any more. Every name of the mount but its
/// root leaves the tree, and the root is listed again from the new run. Kept, a name the dead run had renamed a file
/// to would still resolve, to the inode the file now has under its old name, and renaming it there again would look
/// done and send nothing (test-restart-vm.py `rename`).
pub fn forget_mount(mount: &super::mount::Mount) {
    let ours = |node: &Node| node.remote.as_ref().is_some_and(|r| core::ptr::eq(Arc::as_ptr(&r.mount), mount));
    let mut tree = TREE.lock();
    tree.nodes.retain(|_, node| !ours(node) || node.mount_root());
    for node in tree.nodes.values().filter(|n| ours(n)) {
        if let Some(r) = &node.remote {
            r.listed.store(false, Ordering::Release);
        }
    }
}
fn forget_name(tree: &mut Tree, name: &str, mount: &Arc<super::mount::Mount>) {
    let below = alloc::format!("{name}/");
    let ours = |node: &Node| node.remote.as_ref().is_some_and(|r| Arc::ptr_eq(&r.mount, mount));
    let gone: Vec<String> = tree
        .nodes
        .get_key_value(name)
        .into_iter()
        .chain(tree.nodes.range(below.clone()..).take_while(|(n, _)| n.starts_with(&below)))
        .filter(|(_, node)| ours(node))
        .map(|(n, _)| n.clone())
        .collect();
    for name in gone {
        tree.nodes.remove(&name);
    }
    if let Some(r) = tree.nodes.get(parent(name)).and_then(|d| d.remote.as_ref()) {
        r.listed.store(false, Ordering::Release);
    }
}
pub fn link(p: &Process, old: &str, new: &str, follow: bool) -> R {
    let (_, source) = lookup_as(p, old, follow)?;
    if source.attr.lock().mode & 0o170000 == DIR {
        return Err(1);
    }
    let new = destination(p, new)?;
    writable_parent(p, &new)?;
    if lookup(&new, false).is_ok() {
        return Err(EEXIST);
    }
    let (_, parent_node) = lookup_as(p, parent(&new), true)?;
    match (&source.remote, &parent_node.remote) {
        (Some(src), Some(dst)) if Arc::ptr_eq(&src.mount, &dst.mount) => {
            let old = src.path.lock().clone();
            let next = alloc::format!(
                "{}/{}",
                dst.path.lock().trim_end_matches('/'),
                new.rsplit('/').next().ok_or(EINVAL)?
            );
            src.mount.link(&old, &next)?;
            let remote = Remote {
                mount: src.mount.clone(),
                path: Mutex::new(next),
                size: AtomicU64::new(source.len()),
                inode: AtomicU64::new(source.inode()),
                links: AtomicU64::new(source.links() + 1),
                listed: false.into(),
            listed_at: AtomicU64::new(0),
            needs_prune: false.into(),
                content: Mutex::new(Weak::new()),
                asked: AtomicU64::new(u64::MAX),
            };
            let attr = *source.attr.lock();
            let mut tree = TREE.lock();
            let node = new_node(&mut tree, attr, source.data.lock().to_vec(), Some(remote));
            // As `create`: a listing may have named it while the server linked, or its directory moved.
            if !tree.nodes.contains_key(&new)
                && tree.nodes.get(parent(&new)).is_some_and(|d| Arc::ptr_eq(d, &parent_node))
            {
                tree.nodes.insert(new, node);
            }
            drop(tree);
            source.refresh()?;
        }
        (None, None) => {
            source.links.fetch_add(1, Ordering::AcqRel);
            TREE.lock().nodes.insert(new, source);
        }
        _ => return Err(18),
    }
    Ok(0)
}
/// A file's memory, to start a program from outside any process, and its length (the memory is whole pages).
pub fn program(path: &str) -> Result<(Arc<crate::memory::Memory>, u64), Errno> {
    let node = {
        let _namespace = namespace_guard()?;
        let (_, node) = lookup(path, true)?;
        node.refresh()?;
        if node.attr.lock().mode & 0o170000 != REG {
            return Err(EACCES);
        }
        node
    };
    Ok((node.image()?, node.len()))
}
/// A program's file and its length. Reading a large one takes a while, so only the lookup holds up the namespace.
pub fn executable(p: &Process, path: &str) -> Result<(Arc<crate::memory::Memory>, u64), Errno> {
    let node = {
        let _namespace = namespace_guard()?;
        let (_, node) = lookup_as(p, path, true)?;
        if node.attr.lock().mode & 0o170000 != REG {
            return Err(EACCES);
        }
        check(p, &node, 1)?;
        node
    };
    Ok((node.image()?, node.len()))
}

pub fn device_node(path: &str, uid: u32) -> Result<Arc<Node>, Errno> {
    insert(
        &mut TREE.lock(),
        String::from(path),
        0o020600,
        uid,
        0,
        Vec::new(),
    )
}
pub fn remove_device(path: &str) {
    TREE.lock().nodes.remove(path);
}

impl Drop for Node {
    fn drop(&mut self) {
        if let Cow::Owned(data) = self.data.get_mut() {
            BYTES.fetch_sub(data.len(), Ordering::Relaxed);
        }
    }
}

pub(crate) fn destination(p: &Process, path: &str) -> Result<String, Errno> {
    let trimmed = path.trim_end_matches('/');
    let name = trimmed.rsplit('/').next().ok_or(EINVAL)?;
    if matches!(name, "" | "." | "..") {
        return Err(EEXIST);
    }
    let (parent, node) = lookup_as(p, parent(trimmed), true)?;
    if node.attr.lock().mode & 0o170000 != DIR {
        return Err(ENOTDIR);
    }
    Ok(if parent == "/" {
        alloc::format!("/{name}")
    } else {
        alloc::format!("{parent}/{name}")
    })
}

pub fn sync_mounts() -> Result<(), Errno> {
    let mounts = {
        let tree = TREE.lock();
        let mut mounts: Vec<Arc<super::mount::Mount>> = Vec::new();
        for node in tree.nodes.values() {
            if let Some(r) = &node.remote {
                if !mounts.iter().any(|m| Arc::ptr_eq(m, &r.mount)) {
                    mounts.push(r.mount.clone());
                }
            }
        }
        mounts
    };
    for mount in mounts {
        mount.sync()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn attr(mode: u32, uid: u32, gid: u32) -> Attr {
        Attr {
            mode,
            uid,
            gid,
            atime: 0,
            mtime: 0,
            ctime: 0,
        }
    }
    #[test]
    fn permission_class_uses_effective_ids_and_supplementary_groups() {
        let mut credentials = Credentials {
            uid: [1000, 1001, 1000],
            gid: [10, 10, 10],
            groups: alloc::vec![20],
        };
        let shared = attr(REG | 0o640, 1002, 20);
        assert!(permitted(&credentials, &shared, 4));
        assert!(!permitted(&credentials, &shared, 2));
        credentials.groups.clear();
        assert!(!permitted(&credentials, &shared, 4));
        let owned = attr(REG | 0o240, 1001, 10);
        assert!(permitted(&credentials, &owned, 2));
        assert!(!permitted(&credentials, &owned, 4));
    }
    #[test]
    fn root_execution_still_requires_a_regular_file_execute_bit() {
        let root = Credentials {
            uid: [0; 3],
            gid: [0; 3],
            groups: Vec::new(),
        };
        assert!(permitted(&root, &attr(REG | 0o000, 1, 1), 6));
        assert!(!permitted(&root, &attr(REG | 0o644, 1, 1), 1));
        assert!(permitted(&root, &attr(REG | 0o645, 1, 1), 1));
        assert!(permitted(&root, &attr(DIR, 1, 1), 1));
    }
    #[test]
    fn path_normalization_cannot_walk_above_root() {
        assert_eq!(normalize("../../a//./b/../c"), "/a/c");
        assert_eq!(normalize("a/../.."), "/");
        assert_eq!(normalize("/.hidden/.../.."), "/.hidden");
    }
}
