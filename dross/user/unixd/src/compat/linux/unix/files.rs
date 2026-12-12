use super::super::fs::{self, File, Kind};
use super::*;

pub fn absolute(p: &Process, path: &str) -> String {
    if path.starts_with('/') {
        String::from(path)
    } else {
        alloc::format!("{}/{path}", state(p).cwd.lock())
    }
}
fn at(p: &Process, fd: i32, ptr: u64) -> Result<String, Errno> {
    let path = read_cstr(p, ptr, 4096)?;
    if path.is_empty() {
        return Err(ENOENT);
    }
    if path.starts_with('/') {
        return Ok(path);
    }
    if fd == -100 {
        return Ok(absolute(p, &path));
    }
    let f = linux(p).files.get(fd)?;
    match &f.kind {
        Kind::Dir(dir) => Ok(alloc::format!("/{dir}/{path}")),
        _ => Err(ENOTDIR),
    }
}
pub fn open(p: &Process, path: &str, flags: u32, mode: u32) -> Result<Arc<File>, Errno> {
    let path = absolute(p, path);
    if let Some(result) = pty::open(p, &path, flags) {
        return result;
    }
    if let Some(result) = super::tun::open(p, &path, flags) {
        return result;
    }
    // A descriptor's file again (libgpud_drm hands RADV its buffer memfd as /proc/self/fd/N); it shares the
    // offset, unlike Linux, which opens the file anew.
    if let Some(fd) = path
        .strip_prefix("/proc/self/fd/")
        .and_then(|s| s.parse::<i32>().ok())
    {
        return linux(p).files.get(fd).map_err(|_| ENOENT);
    }
    // A reach's device node: the user's session is asked, and the open file is the service connection.
    if path == "/dev/microphone" {
        return fs::granted(p, "microphone", flags);
    }
    if path == "/dev/bluetooth" {
        return fs::granted(p, "bluetooth", flags);
    }
    if path == "/dev/settings" {
        return fs::granted(p, "settings", flags);
    }
    if path == "/dev/wifi" {
        return fs::granted(p, "wifi", flags);
    }
    // init's control, for root only: the open file is a connection to init's control thread.
    if path == "/dev/initctl" {
        return fs::initctl(p, flags);
    }
    if path == "/dev/trace" {
        return fs::trace(p, "", flags);
    }
    if let Some(start) = path.strip_prefix("/dev/trace/") {
        return fs::trace(p, start, flags);
    }
    if path == "/dev/storage-survey" {
        return fs::storage_survey(p, flags);
    }
    if path == "/dev/seat-inject" {
        return fs::seat_inject(p, flags);
    }
    // The shell's `open NAME` and `close NAME`: the user's session starts the app, or closes it.
    if let Some(app) = path.strip_prefix("/dev/open/") {
        return fs::opened(p, app, flags, false);
    }
    if let Some(app) = path.strip_prefix("/dev/close/") {
        return fs::opened(p, app, flags, true);
    }
    if matches!(
        path.as_str(),
        "/dev/null" | "/dev/zero" | "/dev/random" | "/dev/urandom" | "/dev/kmsg" | "/dev/console"
    ) {
        return fs::open_path(&path, flags);
    }
    let found = vfs::lookup_as(p, &path, flags & 0x20000 == 0);
    let (resolved, node) = match found {
        Ok((path, node)) => {
            if flags & 0xc0 == 0xc0 {
                return Err(EEXIST);
            }
            if node.attr.lock().mode & 0o170000 == vfs::LINK {
                return Err(40);
            }
            (path, node)
        }
        // A name ending in a slash names a directory, which this doesn't make.
        Err(ENOENT) if flags & 0x40 != 0 && path.ends_with('/') => return Err(EISDIR),
        Err(ENOENT) if flags & 0x40 != 0 => match vfs::create(
            p,
            &path,
            vfs::REG | (mode & 0o777 & !state(p).mask.load(Ordering::Relaxed)),
            Vec::new(),
        ) {
            Ok(node) => (vfs::normalize(&path), node),
            // Made by another program while a file server was asked, as the namespace is free then: open that one.
            Err(EEXIST) if flags & 0x80 == 0 => vfs::lookup_as(p, &path, flags & 0x20000 == 0)?,
            Err(e) => return Err(e),
        },
        Err(e) => return Err(e),
    };
    let directory = node.attr.lock().mode & 0o170000 == vfs::DIR;
    if flags & 0x10000 != 0 && !directory {
        return Err(ENOTDIR);
    }
    if directory {
        if flags & 3 != 0 {
            return Err(EISDIR);
        }
        vfs::check(p, &node, 5)?;
        // A mount point whose server has never answered: EAGAIN at once, as its listing would be (a reader such as
        // busybox's ls takes a failed readdir for the end of the directory, and would show it empty).
        node.mount_answered()?;
        return Ok(File::new(
            Kind::Dir(String::from(resolved.trim_start_matches('/'))),
            flags & !0x80000,
        ));
    }
    let need = match flags & 3 {
        0 => 4,
        1 => 2,
        2 => 6,
        _ => return Err(EINVAL),
    };
    vfs::check(p, &node, need)?;
    if node.attr.lock().mode & 0o170000 == vfs::FIFO {
        return fifo::open(&node, flags);
    }
    if need & 2 != 0 && node.remote.is_some() && !node.writable_remote()? {
        return Err(30);
    }
    let node = if node.writable_remote()? {
        node.open_view()
    } else {
        node
    };
    let file = File::new(Kind::Node(node.clone()), flags & !0x80000);
    file.open_mounted()?;
    vfs::check(p, &node, need)?;
    if flags & 0x200 != 0 {
        if need & 2 == 0 {
            return Err(EACCES);
        }
        if let Some(fd) = file.mounted() {
            fd.truncate(0)?;
            file.refresh()?;
        } else {
            vfs::resize(&node, 0)?;
        }
    }
    Ok(file)
}
fn node_of(p: &Process, fd: i32) -> Result<Arc<vfs::Node>, Errno> {
    match &linux(p).files.get(fd)?.kind {
        Kind::Node(node) => Ok(node.clone()),
        Kind::Dir(path) => {
            vfs::lookup_as(p, &alloc::format!("/{path}"), true).map(|(_, node)| node)
        }
        _ => Err(EINVAL),
    }
}
fn stat(p: &Process, path: &str, follow: bool, ptr: u64, extended: bool) -> R {
    // A descriptor's file (RADV stats the render node libgpud_drm names as /proc/self/fd/N).
    if let Some(fd) = path
        .strip_prefix("/proc/self/fd/")
        .and_then(|s| s.parse::<i32>().ok())
    {
        let f = linux(p).files.get(fd).map_err(|_| ENOENT)?;
        return if extended {
            fs::statx(p, &f, ptr)
        } else {
            fs::stat(p, &f, ptr)
        };
    }
    let (_, node) = vfs::lookup_as(p, path, follow)?;
    let attr = *node.attr.lock();
    let len = node.len();
    if !extended {
        let fields = super::super::abi::Stat {
            device: node.device(),
            inode: node.inode(),
            links: node.links(),
            mode: attr.mode,
            uid: attr.uid,
            gid: attr.gid,
            size: len,
            block_size: 4096,
            blocks: len.div_ceil(512),
            times: [attr.atime, attr.mtime, attr.ctime],
            ..Default::default()
        };
        let mut bytes = [0; super::super::abi::STAT_MAX_BYTES];
        super::super::abi::TARGET.stat(&fields, &mut bytes);
        return write_user(p, ptr, &bytes[..super::super::abi::TARGET.stat_size()]).map(|_| 0);
    }
    let mut bytes = [0; 256];
    bytes[0..4].copy_from_slice(&0x7ffu32.to_le_bytes());
    bytes[4..8].copy_from_slice(&4096u32.to_le_bytes());
    bytes[16..20].copy_from_slice(&(node.links() as u32).to_le_bytes());
    bytes[20..24].copy_from_slice(&attr.uid.to_le_bytes());
    bytes[24..28].copy_from_slice(&attr.gid.to_le_bytes());
    bytes[28..30].copy_from_slice(&(attr.mode as u16).to_le_bytes());
    bytes[32..40].copy_from_slice(&node.inode().to_le_bytes());
    bytes[40..48].copy_from_slice(&len.to_le_bytes());
    bytes[48..56].copy_from_slice(&len.div_ceil(512).to_le_bytes());
    bytes[140..144].copy_from_slice(&(node.device() as u32).to_le_bytes());
    for (at, time) in [(64, attr.atime), (112, attr.mtime), (96, attr.ctime)] {
        bytes[at..at + 8].copy_from_slice(&(time / 1000000000).to_le_bytes());
        bytes[at + 8..at + 12].copy_from_slice(&((time % 1000000000) as u32).to_le_bytes());
    }
    write_user(p, ptr, &bytes).map(|_| 0)
}
fn chmod(p: &Process, node: &vfs::Node, mode: u32) -> R {
    let uid = state(p).credentials.lock().uid[1];
    let attr = node.attr.lock();
    if uid != 0 && uid != attr.uid {
        return Err(1);
    }
    let next = attr.mode & 0o170000 | (mode & 0o7777);
    drop(attr);
    node.persist_attr(next, u32::MAX, u32::MAX)?;
    let mut attr = node.attr.lock();
    attr.mode = next;
    Ok(0)
}
fn chown(p: &Process, node: &vfs::Node, uid: u32, gid: u32) -> R {
    if state(p).credentials.lock().uid[1] != 0 {
        return Err(1);
    }
    let mode = node.attr.lock().mode & !0o6000;
    node.persist_attr(mode, uid, gid)?;
    let mut attr = node.attr.lock();
    if uid != u32::MAX {
        attr.uid = uid;
    }
    if gid != u32::MAX {
        attr.gid = gid;
    }
    attr.mode &= !0o6000;
    Ok(0)
}
fn dirents(p: &Process, fd: i32, ptr: u64, size: u64) -> R {
    let file = linux(p).files.get(fd)?;
    let Kind::Dir(path) = &file.kind else {
        return Err(ENOTDIR);
    };
    let mut offset = file.pos.lock();
    // A position counts entries of what this scan began with, as removing what it has passed mustn't move what it hasn't
    // reached. A rewind begins another. What goes meanwhile isn't returned, and what comes meanwhile needn't be.
    let mut entries = file.listing.lock();
    if *offset == 0 || entries.is_empty() {
        let mut listing: Vec<(String, Option<Arc<vfs::Node>>)> = alloc::vec![
            (
                String::from("."),
                Some(vfs::lookup_as(p, &alloc::format!("/{path}"), true)?.1)
            ),
            (String::from(".."), Some(vfs::lookup_as(p, "/", true)?.1))
        ];
        match super::procfs::entries(&alloc::format!("/{path}")) {
            Some(found) => listing.extend(found.into_iter().map(|(name, node)| (name, Some(node)))),
            None => {
                vfs::ensure_listed(p, &alloc::format!("/{path}"))?;
                listing.extend(
                    vfs::entries(&alloc::format!("/{path}"))
                        .into_iter()
                        .map(|(name, _)| (name, None)),
                );
            }
        }
        *entries = listing;
    }
    let mut bytes = Vec::new();
    while let Some((name, fixed)) = usize::try_from(*offset).ok().and_then(|at| entries.get(at)) {
        let Some(node) = fixed.clone().or_else(|| vfs::entry(path, name)) else {
            *offset += 1;
            continue;
        };
        let len = super::super::abi::dirent64_size(name.len());
        if bytes.len() + len > size as usize {
            break;
        }
        let mut entry = alloc::vec![0; len];
        // A file made here has no number until the disk is asked.
        if node.inode() == 0 {
            let _ = node.refresh();
        }
        entry[..8].copy_from_slice(&node.inode().to_le_bytes());
        entry[8..16].copy_from_slice(&(*offset + 1).to_le_bytes());
        entry[16..18].copy_from_slice(&(len as u16).to_le_bytes());
        entry[18] = (node.attr.lock().mode >> 12) as u8;
        entry[19..19 + name.len()].copy_from_slice(name.as_bytes());
        bytes.extend(entry);
        *offset += 1;
    }
    if bytes.is_empty() && usize::try_from(*offset).is_ok_and(|at| at < entries.len()) {
        return Err(EINVAL);
    }
    write_user(p, ptr, &bytes)?;
    Ok(bytes.len() as u64)
}
/// `flock` holders by file: an exclusive holder, or the open files sharing it.
#[derive(Default)]
struct FileLock {
    exclusive: Option<usize>,
    shared: Vec<usize>,
}
static FLOCKS: Mutex<alloc::collections::BTreeMap<(usize, u64), FileLock>> =
    Mutex::new(alloc::collections::BTreeMap::new());

/// Ends what this open file holds. Also on its last close.
pub fn flock_release(key: (usize, u64), owner: usize) {
    let mut locks = FLOCKS.lock();
    if let Some(lock) = locks.get_mut(&key) {
        if lock.exclusive == Some(owner) {
            lock.exclusive = None;
        }
        lock.shared.retain(|o| *o != owner);
        if lock.exclusive.is_none() && lock.shared.is_empty() {
            locks.remove(&key);
        }
    }
}

/// `flock(2)`: advisory locks that belong to an open file, shared with its `dup`s and across `fork`.
fn flock(p: &Arc<Process>, fd: i32, operation: u64) -> R {
    const SHARED: u64 = 1;
    const EXCLUSIVE: u64 = 2;
    const NONBLOCK: u64 = 4;
    const UNLOCK: u64 = 8;
    let file = linux(p).files.get(fd)?;
    let operation_only = operation & !NONBLOCK;
    if !matches!(operation_only, SHARED | EXCLUSIVE | UNLOCK) {
        return Err(EINVAL);
    }
    // Only named files can be reached through another open file, so nothing else can contend.
    let super::super::fs::Kind::Node(node) = &file.kind else {
        return Ok(0);
    };
    let (key, owner) = (node.lock_key(), Arc::as_ptr(&file) as usize);
    // Changing a lock gives up the old one first, as on Linux.
    if let Some(old) = file.flocked.lock().take() {
        flock_release(old, owner);
    }
    if operation_only == UNLOCK {
        return Ok(0);
    }
    loop {
        {
            let mut locks = FLOCKS.lock();
            let lock = locks.entry(key).or_default();
            let free =
                lock.exclusive.is_none() && (operation_only == SHARED || lock.shared.is_empty());
            if free {
                if operation_only == SHARED {
                    lock.shared.push(owner);
                } else {
                    lock.exclusive = Some(owner);
                }
                *file.flocked.lock() = Some(key);
                return Ok(0);
            }
        }
        if operation & NONBLOCK != 0 {
            return Err(EAGAIN);
        }
        if interrupted(p) {
            return Err(EINTR);
        }
        sched::sleep_ns(1_000_000).map_err(|_| EINTR)?;
    }
}

/// `msync(2)`: with MS_SYNC, what the range maps is on the disk when this returns. Otherwise the server writes it back
/// within seconds, and read(2) sees it already. A mapping's memory, as the kernel hands it back, doesn't say which file
/// it holds, so this syncs every mount; on one, fsd's sync of a file is already a sync of everything mapped. A mapping
/// whose pager has gone (a crashed run of fsd) fails with EIO.
fn msync(p: &Process, addr: u64, len: u64, flags: u64) -> R {
    const MS_ASYNC: u64 = 1;
    const MS_INVALIDATE: u64 = 2;
    const MS_SYNC: u64 = 4;
    if addr % 4096 != 0
        || flags & !(MS_ASYNC | MS_INVALIDATE | MS_SYNC) != 0
        || flags & MS_ASYNC != 0 && flags & MS_SYNC != 0
    {
        return Err(EINVAL);
    }
    let end = addr
        .checked_add(len)
        .and_then(|e| e.checked_add(4095))
        .ok_or(ENOMEM)?
        & !4095;
    let mut at = addr;
    let (mut shared, mut gone) = (false, false);
    while at < end {
        let (memory, _, mapping, rest) = p.aspace.lookup_mapping(at).ok_or(ENOMEM)?;
        at = at.saturating_add(rest.max(4096));
        let mapped_shared = mapping & crate::paging::FORK_SHARED != 0;
        shared |= mapped_shared;
        // A file's memory from a run of fsd that crashed: stores in it since that run's last write-back are lost, and
        // later ones go nowhere. The program must map the file again (user/fsd/README.md, "Restarting").
        gone |= mapped_shared && memory.pager_gone();
    }
    if gone {
        return Err(EIO);
    }
    if shared && flags & MS_SYNC != 0 {
        vfs::sync_mounts()?;
    }
    Ok(0)
}
/// `fallocate(2)`: extending a mounted file. Nothing else is promised: blocks come as they are written.
fn fallocate(p: &Arc<Process>, fd: i32, mode: u64, off: u64, len: u64) -> R {
    const KEEP_SIZE: u64 = 1;
    let file = linux(p).files.get(fd)?;
    let Some(opened) = file.mounted() else {
        return fs::syscall(p, 285, [fd as u64, mode, off, len, 0, 0]);
    };
    if mode & !KEEP_SIZE != 0 {
        return Err(95);
    }
    if file.flags.load(Ordering::Relaxed) & 3 == 0 {
        return Err(EBADF);
    }
    let end = off.checked_add(len).ok_or(27)?;
    if mode & KEEP_SIZE == 0 && end > opened.info()?.size {
        opened.truncate(end)?;
        file.refresh()?;
    }
    Ok(0)
}

pub fn dispatch(p: &Arc<Process>, n: u64, a: [u64; 6]) -> Option<R> {
    if n == 26 {
        return Some(msync(p, a[0], a[1], a[2]));
    }
    if n == 285 {
        return Some(fallocate(p, a[0] as i32, a[1], a[2], a[3]));
    }
    // A flock can wait a long time, and mustn't hold up every lookup while it does.
    if n == 73 {
        return Some(flock(p, a[0] as i32, a[1]));
    }
    if !matches!(n, 2 | 4 | 6 | 21 | 74 | 75 | 86 | 265 | 162 | 306 | 137 | 138 | 76..=95 | 133 | 257 | 258 | 259 | 260..=269 | 235 | 280 | 316 | 332 | 439 | 217 | 102 | 104..=108 | 113..=120 | 122 | 123)
    {
        return None;
    }
    // A memfd has no path, and growing one zeroes its new memory: every lookup would wait for that behind the guard.
    if n == 77
        && linux(p)
            .files
            .get(a[0] as i32)
            .is_ok_and(|f| matches!(f.kind, Kind::Memfd(_)))
    {
        return Some(fs::syscall(p, n, a));
    }
    // Waiting for the disk mustn't hold up every lookup either.
    match n {
        74 | 75 | 306 => {
            return Some(
                linux(p)
                    .files
                    .get(a[0] as i32)
                    .and_then(|f| f.sync())
                    .map(|_| 0),
            );
        }
        162 => return Some(vfs::sync_mounts().map(|_| 0)),
        _ => {}
    }
    let result = match vfs::namespace_guard() {
        Ok(_guard) => inner(p, n, a),
        Err(e) => Err(e),
    };
    Some(match (n, result) {
        (2 | 257, Ok(fd)) => fifo::open_wait(p, fd),
        (_, result) => result,
    })
}
fn inner(p: &Arc<Process>, n: u64, a: [u64; 6]) -> R {
    let files = &linux(p).files;
    match n {
        86 | 265 => {
            if n == 265 && a[4] & !0x400 != 0 {
                return Err(EINVAL);
            }
            let (old, new) = if n == 86 {
                (at(p, -100, a[0])?, at(p, -100, a[1])?)
            } else {
                (at(p, a[0] as i32, a[1])?, at(p, a[2] as i32, a[3])?)
            };
            vfs::link(p, &old, &new, n == 265 && a[4] & 0x400 != 0)
        }
        2 | 85 | 257 => {
            let (path, flags, mode) = if n == 257 {
                (at(p, a[0] as i32, a[1])?, a[2] as u32, a[3] as u32)
            } else {
                (
                    at(p, -100, a[0])?,
                    if n == 85 { 0x241 } else { a[1] as u32 },
                    a[if n == 85 { 1 } else { 2 }] as u32,
                )
            };
            files.insert(open(p, &path, flags, mode)?, flags & 0x80000 != 0)
        }
        4 | 6 | 262 | 332 => {
            if (n == 262 || n == 332)
                && read_cstr(p, a[1], 4096)?.is_empty()
                && a[if n == 332 { 2 } else { 3 }] & 0x1000 != 0
            {
                return fs::syscall(p, n, a);
            }
            let (path, flags, out) = if n == 262 || n == 332 {
                (
                    at(p, a[0] as i32, a[1])?,
                    a[if n == 332 { 2 } else { 3 }],
                    a[if n == 332 { 4 } else { 2 }],
                )
            } else {
                (at(p, -100, a[0])?, if n == 6 { 0x100 } else { 0 }, a[1])
            };
            match stat(p, &path, flags & 0x100 == 0, out, n == 332) {
                Err(ENOENT) if path.starts_with("/dev/") => fs::syscall(p, n, a),
                result => result,
            }
        }
        21 | 269 | 439 => {
            let path = if n == 21 {
                at(p, -100, a[0])?
            } else {
                at(p, a[0] as i32, a[1])?
            };
            let mode = a[if n == 21 { 1 } else { 2 }] as u32;
            if mode & !7 != 0 {
                return Err(EINVAL);
            }
            match vfs::lookup_as(p, &path, true) {
                Ok((_, node)) => vfs::check(p, &node, mode).map(|_| 0),
                Err(ENOENT) if path.starts_with("/dev/") => open(p, &path, 0, 0).map(|_| 0),
                Err(e) => Err(e),
            }
        }
        79 => {
            let cwd = state(p).cwd.lock().clone();
            if a[1] < cwd.len() as u64 + 1 {
                return Err(34);
            }
            let mut bytes = cwd.into_bytes();
            bytes.push(0);
            write_user(p, a[0], &bytes)?;
            Ok(bytes.len() as u64)
        }
        80 | 81 => {
            let path = if n == 80 {
                at(p, -100, a[0])?
            } else {
                let file = files.get(a[0] as i32)?;
                let Kind::Dir(dir) = &file.kind else {
                    return Err(ENOTDIR);
                };
                alloc::format!("/{dir}")
            };
            let (path, node) = vfs::lookup_as(p, &path, true)?;
            if node.attr.lock().mode & 0o170000 != vfs::DIR {
                return Err(ENOTDIR);
            }
            vfs::check(p, &node, 1)?;
            *state(p).cwd.lock() = path;
            Ok(0)
        }
        133 | 259 => {
            let (path, mode) = if n == 133 {
                (at(p, -100, a[0])?, a[1] as u32)
            } else {
                (at(p, a[0] as i32, a[1])?, a[2] as u32)
            };
            let perm = mode & 0o7777 & !state(p).mask.load(Ordering::Relaxed);
            let kind = match mode & 0o170000 {
                0 | vfs::REG => vfs::REG,
                vfs::FIFO => vfs::FIFO,
                _ => return Err(1),
            };
            vfs::create(p, &path, kind | perm, Vec::new()).map(|_| 0)
        }
        83 | 258 => {
            let path = if n == 83 {
                at(p, -100, a[0])?
            } else {
                at(p, a[0] as i32, a[1])?
            };
            let mode = a[if n == 83 { 1 } else { 2 }] as u32;
            vfs::create(
                p,
                &path,
                vfs::DIR | (mode & 0o7777 & !state(p).mask.load(Ordering::Relaxed)),
                Vec::new(),
            )
            .map(|_| 0)
        }
        84 | 87 | 263 => {
            let path = if n == 263 {
                at(p, a[0] as i32, a[1])?
            } else {
                at(p, -100, a[0])?
            };
            vfs::remove(p, &path, n == 84 || n == 263 && a[2] & 0x200 != 0)
        }
        82 | 264 | 316 => {
            if n == 316 && a[4] != 0 {
                return Err(EINVAL);
            }
            let (old, new) = if n == 82 {
                (at(p, -100, a[0])?, at(p, -100, a[1])?)
            } else {
                (at(p, a[0] as i32, a[1])?, at(p, a[2] as i32, a[3])?)
            };
            let renamed = vfs::rename(p, &old, &new)?;
            if vfs::normalize(&new) == "/etc/resolv.conf" || vfs::normalize(&old) == "/etc/resolv.conf" {
                super::links::resolver_changed(p);
            }
            Ok(renamed)
        }
        88 | 266 => {
            let target = read_cstr(p, a[0], 4096)?;
            let path = if n == 88 {
                at(p, -100, a[1])?
            } else {
                at(p, a[1] as i32, a[2])?
            };
            vfs::create(p, &path, vfs::LINK | 0o777, target.into_bytes()).map(|_| 0)
        }
        89 | 267 => {
            let path = if n == 89 {
                at(p, -100, a[0])?
            } else {
                at(p, a[0] as i32, a[1])?
            };
            if let Some(fd) = path
                .strip_prefix("/proc/self/fd/")
                .and_then(|s| s.parse::<i32>().ok())
            {
                let file = files.get(fd)?;
                let Kind::Pty(end) = &file.kind else {
                    return Err(ENOENT);
                };
                let name = end.name();
                let count = name.len().min(a[if n == 89 { 2 } else { 3 }] as usize);
                write_user(p, a[if n == 89 { 1 } else { 2 }], &name.as_bytes()[..count])?;
                return Ok(count as u64);
            }
            let (_, node) = vfs::lookup_as(p, &path, false)?;
            if node.attr.lock().mode & 0o170000 != vfs::LINK {
                return Err(EINVAL);
            }
            let bytes = node.data.lock();
            let len = bytes.len().min(a[if n == 89 { 2 } else { 3 }] as usize);
            write_user(p, a[if n == 89 { 1 } else { 2 }], &bytes[..len])?;
            Ok(len as u64)
        }
        90 | 91 | 268 => {
            if n == 91 {
                let file = files.get(a[0] as i32)?;
                if let Some(fd) = file.mounted() {
                    file.refresh()?;
                    let node = node_of(p, a[0] as i32)?;
                    let uid = state(p).credentials.lock().uid[1];
                    let attr = *node.attr.lock();
                    if uid != 0 && uid != attr.uid {
                        return Err(1);
                    }
                    fd.setattr(
                        attr.mode & 0o170000 | a[1] as u32 & 0o7777,
                        u32::MAX,
                        u32::MAX,
                    )?;
                    file.refresh()?;
                    return Ok(0);
                }
            }
            let node = if n == 91 {
                node_of(p, a[0] as i32)?
            } else {
                let path = if n == 268 {
                    at(p, a[0] as i32, a[1])?
                } else {
                    at(p, -100, a[0])?
                };
                vfs::lookup_as(p, &path, true)?.1
            };
            chmod(p, &node, a[if n == 268 { 2 } else { 1 }] as u32)
        }
        92..=94 | 260 => {
            if n == 93 {
                let file = files.get(a[0] as i32)?;
                if let Some(fd) = file.mounted() {
                    if state(p).credentials.lock().uid[1] != 0 {
                        return Err(1);
                    }
                    file.refresh()?;
                    let node = node_of(p, a[0] as i32)?;
                    let mode = node.attr.lock().mode & !0o6000;
                    fd.setattr(mode, a[1] as u32, a[2] as u32)?;
                    file.refresh()?;
                    return Ok(0);
                }
            }
            let node = if n == 93 {
                node_of(p, a[0] as i32)?
            } else {
                let path = if n == 260 {
                    at(p, a[0] as i32, a[1])?
                } else {
                    at(p, -100, a[0])?
                };
                vfs::lookup_as(p, &path, n != 94)?.1
            };
            chown(
                p,
                &node,
                a[if n == 260 { 2 } else { 1 }] as u32,
                a[if n == 260 { 3 } else { 2 }] as u32,
            )
        }
        137 | 138 => {
            let node = if n == 137 {
                vfs::lookup_as(p, &at(p, -100, a[0])?, true)?.1
            } else {
                node_of(p, a[0] as i32)?
            };
            write_user(p, a[1], &vfs::statfs(&node)?).map(|_| 0)
        }
        95 => Ok(state(p).mask.swap(a[0] as u32 & 0o777, Ordering::Relaxed) as u64),
        76 | 77 => {
            if n == 77 {
                let file = files.get(a[0] as i32)?;
                if let Some(fd) = file.mounted() {
                    fd.truncate(a[1])?;
                    file.refresh()?;
                    return Ok(0);
                }
            }
            let node = if n == 77 {
                match node_of(p, a[0] as i32) {
                    Ok(n) => n,
                    Err(_) => return fs::syscall(p, n, a),
                }
            } else {
                vfs::lookup_as(p, &at(p, -100, a[0])?, true)?.1
            };
            vfs::check(p, &node, 2)?;
            vfs::resize(&node, usize::try_from(a[1]).map_err(|_| EINVAL)?).map(|_| 0)
        }
        235 | 280 => {
            let node = if n == 280 && a[1] == 0 {
                node_of(p, a[0] as i32)?
            } else {
                let path = if n == 235 {
                    at(p, -100, a[0])?
                } else {
                    at(p, a[0] as i32, a[1])?
                };
                vfs::lookup_as(p, &path, n != 280 || a[3] & 0x100 == 0)?.1
            };
            let ptr = a[if n == 235 { 1 } else { 2 }];
            let now = clock_ns(0);
            let values = if ptr == 0 {
                [Some(now), Some(now)]
            } else {
                let raw = read_user(p, ptr, 32)?;
                let mut values = [None; 2];
                for i in 0..2 {
                    let sec = i64::from_le_bytes(raw[i * 16..i * 16 + 8].try_into().unwrap());
                    let frac = i64::from_le_bytes(raw[i * 16 + 8..i * 16 + 16].try_into().unwrap());
                    if n == 280 && frac == 1073741822 {
                        continue;
                    }
                    if n == 280 && frac == 1073741823 {
                        values[i] = Some(now);
                        continue;
                    }
                    let unit = if n == 235 { 1000 } else { 1 };
                    if sec < 0 || frac < 0 || frac >= 1000000000 / unit {
                        return Err(EINVAL);
                    }
                    values[i] = Some(
                        (sec as u64)
                            .saturating_mul(1000000000)
                            .saturating_add(frac as u64 * unit as u64),
                    );
                }
                values
            };
            vfs::check(p, &node, 2)?;
            if n == 280 && a[1] == 0 {
                let file = files.get(a[0] as i32)?;
                if let Some(fd) = file.mounted() {
                    fd.times(values)?;
                    file.refresh()?;
                    return Ok(0);
                }
            }
            node.persist_times(values)?;
            let mut attr = node.attr.lock();
            if let Some(v) = values[0] {
                attr.atime = v;
            }
            if let Some(v) = values[1] {
                attr.mtime = v;
            }
            attr.ctime = now;
            Ok(0)
        }
        78 | 217 => dirents(p, a[0] as i32, a[1], a[2]),
        102 | 104 | 107 | 108 => {
            let c = state(p).credentials.lock();
            Ok(match n {
                102 => c.uid[0],
                107 => c.uid[1],
                104 => c.gid[0],
                _ => c.gid[1],
            } as u64)
        }
        105 | 106 | 113..=120 | 122 | 123 => credentials(p, n, a),
        _ => Err(ENOSYS),
    }
}
fn credentials(p: &Process, n: u64, a: [u64; 6]) -> R {
    let mut c = state(p).credentials.lock();
    let root = c.uid[1] == 0;
    if n == 115 {
        if a[0] == 0 {
            return Ok(c.groups.len() as u64);
        }
        if a[0] < c.groups.len() as u64 {
            return Err(EINVAL);
        }
        write_user(
            p,
            a[1],
            &c.groups
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>(),
        )?;
        return Ok(c.groups.len() as u64);
    }
    if n == 116 {
        if !root {
            return Err(1);
        }
        if a[0] > 32 {
            return Err(EINVAL);
        }
        c.groups = read_user(p, a[1], a[0] * 4)?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes(*b))
            .collect();
        return Ok(0);
    }
    let ids = if matches!(n, 105 | 113 | 117 | 118 | 122) {
        &mut c.uid
    } else {
        &mut c.gid
    };
    if n == 118 || n == 120 {
        for i in 0..3 {
            write_u32(p, a[i], ids[i])?;
        }
        return Ok(0);
    }
    if n == 122 || n == 123 {
        return Err(ENOSYS);
    }
    let mut new = *ids;
    if n == 105 || n == 106 {
        if root {
            new.fill(a[0] as u32);
        } else if ids.contains(&(a[0] as u32)) {
            new[1] = a[0] as u32;
        } else {
            return Err(1);
        }
    } else {
        let count = if n == 113 || n == 114 { 2 } else { 3 };
        for i in 0..count {
            if a[i] as u32 != u32::MAX {
                if !root && !ids.contains(&(a[i] as u32)) {
                    return Err(1);
                }
                new[i] = a[i] as u32;
            }
        }
        if count == 2 && (a[0] as u32 != u32::MAX || a[1] as u32 != u32::MAX && new[1] != ids[0]) {
            new[2] = new[1];
        }
    }
    *ids = new;
    Ok(0)
}
