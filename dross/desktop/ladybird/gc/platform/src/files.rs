//! Process-local file descriptions. Each directory is a native delegated root;
//! openat never rejoins a stored host pathname or widens that root.
use core::slice;
use dross_rt::{
    deadline::Deadline,
    protocol::filesystem::{self as fs, FileError},
};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    sync::atomic::{AtomicI32, Ordering},
    sync::{Arc, Mutex},
};
const ROOT: i32 = -100;
const DIRECTORY: u32 = 1 << 8;
const APPEND: u32 = 1 << 9;
fn deadline() -> Deadline {
    Deadline::at_monotonic_ns(dross_rt::sys::after_ms(30_000))
}
fn error(e: FileError) -> i32 {
    match e {
        FileError::NotFound => 2,
        FileError::Exists => 17,
        FileError::Denied => 13,
        FileError::NotDirectory => 20,
        FileError::IsDirectory => 21,
        FileError::NotEmpty => 39,
        FileError::NoSpace => 28,
        FileError::Invalid => 22,
        FileError::Limit | FileError::TooLarge => 75,
        FileError::Busy => 16,
        FileError::TimedOut => 110,
        _ => 5,
    }
}
struct OpenFile {
    file: fs::File,
    readable: bool,
    writable: bool,
}
enum Description {
    File(OpenFile),
    Directory(fs::Directory),
}
struct DirectoryIterator {
    directory: Arc<Mutex<Description>>,
    cursor: u64,
    started: bool,
    entries: std::collections::VecDeque<fs::Entry>,
    name: std::ffi::CString,
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_directory_open(fd: i32) -> i64 {
    (|| {
        let directory = get(fd)?;
        if !matches!(*directory.lock().unwrap(), Description::Directory(_)) {
            return Err(20);
        }
        let state = DirectoryIterator {
            directory,
            cursor: 0,
            started: false,
            entries: Default::default(),
            name: Default::default(),
        };
        Ok(Box::into_raw(Box::new(state)) as i64)
    })()
    .unwrap_or_else(|e: i32| -i64::from(e))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_directory_next(
    state: *mut DirectoryIterator,
    name: *mut *const u8,
    mode: *mut u32,
    inode: *mut u64,
) -> i32 {
    if state.is_null() || name.is_null() || mode.is_null() || inode.is_null() {
        return -22;
    }
    let state = unsafe { &mut *state };
    (|| {
        while state.entries.is_empty() {
            if state.started && state.cursor == 0 {
                return Ok(0);
            }
            let mut guard = state.directory.lock().unwrap();
            let Description::Directory(dir) = &mut *guard else {
                return Err(20);
            };
            let (entries, next) = dir.list(state.cursor, deadline()).map_err(error)?;
            state.started = true;
            state.cursor = next;
            state.entries.extend(entries);
        }
        let entry = state.entries.pop_front().unwrap();
        state.name = std::ffi::CString::new(entry.name).map_err(|_| 5)?;
        unsafe {
            name.write(state.name.as_ptr().cast());
            mode.write(entry.mode);
            inode.write(entry.inode);
        }
        Ok(1)
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_directory_close(state: *mut DirectoryIterator) {
    if !state.is_null() {
        drop(unsafe { Box::from_raw(state) });
    }
}
static TABLE: Mutex<BTreeMap<i32, Arc<Mutex<Description>>>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicI32 = AtomicI32::new(3);
static CREATION_MASK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0o022);
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_umask(mask: u32) -> u32 {
    CREATION_MASK.swap(mask & 0o777, Ordering::Relaxed)
}
fn insert(value: Arc<Mutex<Description>>) -> Result<i32, i32> {
    let id = NEXT
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| 24)?;
    TABLE.lock().unwrap().insert(id, value);
    Ok(id)
}
fn get(fd: i32) -> Result<Arc<Mutex<Description>>, i32> {
    TABLE.lock().unwrap().get(&fd).cloned().ok_or(9)
}
unsafe fn path<'a>(pointer: *const u8, length: usize) -> Result<&'a str, i32> {
    if length > 4096 || (length != 0 && pointer.is_null()) {
        return Err(22);
    }
    let bytes = if length == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(pointer, length) }
    };
    let text = std::str::from_utf8(bytes).map_err(|_| 84)?;
    if text.contains('\0') || text.split('/').any(|p| p == "..") {
        return Err(13);
    }
    Ok(text)
}
fn with_directory<T>(
    base: i32,
    path: &str,
    action: impl FnOnce(&mut fs::Directory, &str) -> Result<T, i32>,
) -> Result<T, i32> {
    let clean = path
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect::<Vec<_>>()
        .join("/");
    if base == ROOT || path.starts_with('/') {
        let mut root = dross_host::files(deadline()).map_err(error)?;
        action(&mut root, &clean)
    } else {
        let description = get(base)?;
        let mut guard = description.lock().unwrap();
        match &mut *guard {
            Description::Directory(dir) => action(dir, &clean),
            _ => Err(20),
        }
    }
}
#[repr(C)]
pub struct Stat {
    inode: u64,
    size: u64,
    modified: u64,
    accessed: u64,
    mode: u32,
}
impl From<fs::Info> for Stat {
    fn from(i: fs::Info) -> Self {
        Self {
            inode: i.inode,
            size: i.size,
            modified: i.modified,
            accessed: i.accessed,
            mode: i.mode,
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_file_open(
    base: i32,
    name: *const u8,
    length: usize,
    flags: u32,
    mode: u32,
) -> i32 {
    (|| {
        let path = unsafe { path(name, length) }?;
        let description = with_directory(base, path, |dir, name| {
            if flags & DIRECTORY != 0 {
                return dir
                    .open_directory(name, true, deadline())
                    .map(Description::Directory)
                    .map_err(error);
            }
            if flags & (fs::open_flags::WRITE | fs::open_flags::CREATE | fs::open_flags::TRUNCATE)
                == 0
            {
                if dir
                    .info(name, deadline())
                    .is_ok_and(|info| info.is_directory())
                {
                    return dir
                        .open_directory(name, true, deadline())
                        .map(Description::Directory)
                        .map_err(error);
                }
            }
            let native_flags = flags & fs::open_flags::ALL;
            let mut created = false;
            let mut file = if native_flags & fs::open_flags::CREATE != 0 {
                match dir.open(name, native_flags | fs::open_flags::EXCLUSIVE, deadline()) {
                    Ok(file) => {
                        created = true;
                        file
                    }
                    Err(FileError::Exists) if native_flags & fs::open_flags::EXCLUSIVE == 0 => dir
                        .open(name, native_flags & !fs::open_flags::CREATE, deadline())
                        .map_err(error)?,
                    Err(e) => return Err(error(e)),
                }
            } else {
                dir.open(name, native_flags, deadline()).map_err(error)?
            };
            if created {
                file.set_permissions(
                    mode & 0o777 & !CREATION_MASK.load(Ordering::Relaxed),
                    deadline(),
                )
                .map_err(error)?;
            }
            let file = file
                .open_stream(flags & 3, 0, flags & APPEND != 0, deadline())
                .map_err(error)?;
            Ok(Description::File(OpenFile {
                file,
                readable: flags & 1 != 0,
                writable: flags & 2 != 0,
            }))
        })?;
        insert(Arc::new(Mutex::new(description)))
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_file_close(fd: i32) -> i32 {
    if TABLE.lock().unwrap().remove(&fd).is_some() {
        0
    } else {
        -9
    }
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_file_dup(fd: i32) -> i32 {
    get(fd).and_then(insert).unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_file_pread(
    fd: i32,
    output: *mut u8,
    length: usize,
    offset: u64,
) -> isize {
    if length == 0 {
        return 0;
    }
    if output.is_null() {
        return -22;
    }
    (|| {
        let file = get(fd)?;
        let mut guard = file.lock().unwrap();
        let Description::File(open) = &mut *guard else {
            return Err(21);
        };
        if !open.readable {
            return Err(9);
        }
        let bytes = open.file.read(offset, length, deadline()).map_err(error)?;
        if bytes.len() > length {
            return Err(5);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
        }
        Ok(bytes.len() as isize)
    })()
    .unwrap_or_else(|e: i32| -(e as isize))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_file_read(fd: i32, output: *mut u8, length: usize) -> isize {
    if length == 0 {
        return 0;
    }
    if output.is_null() {
        return -22;
    }
    let output = unsafe { slice::from_raw_parts_mut(output, length) };
    (|| {
        if fd == 0 {
            return std::io::stdin().read(output).map_err(|_| 5);
        }
        let file = get(fd)?;
        let mut guard = file.lock().unwrap();
        let Description::File(open) = &mut *guard else {
            return Err(21);
        };
        if !open.readable {
            return Err(9);
        }
        let bytes = open
            .file
            .read_stream(output.len(), deadline())
            .map_err(error)?;
        if bytes.len() > output.len() {
            return Err(5);
        }
        output[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    })()
    .map(|n| n as isize)
    .unwrap_or_else(|e| -(e as isize))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_file_write(fd: i32, input: *const u8, length: usize) -> isize {
    if length == 0 {
        return 0;
    }
    if input.is_null() {
        return -22;
    }
    let input = unsafe { slice::from_raw_parts(input, length) };
    (|| {
        if fd == 1 {
            return std::io::stdout().write(input).map_err(|_| 5);
        }
        if fd == 2 {
            return std::io::stderr().write(input).map_err(|_| 5);
        }
        let file = get(fd)?;
        let mut guard = file.lock().unwrap();
        let Description::File(open) = &mut *guard else {
            return Err(21);
        };
        if !open.writable {
            return Err(9);
        }
        open.file.write_stream(input, deadline()).map_err(error)
    })()
    .map(|n| n as isize)
    .unwrap_or_else(|e| -(e as isize))
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_file_seek(fd: i32, offset: i64, kind: i32) -> i64 {
    (|| {
        let file = get(fd)?;
        let mut guard = file.lock().unwrap();
        let Description::File(open) = &mut *guard else {
            return Err(21);
        };
        if !(0..=2).contains(&kind) {
            return Err(22);
        }
        let next = open
            .file
            .seek_stream(kind as u32, offset, deadline())
            .map_err(error)?;
        i64::try_from(next).map_err(|_| 75)
    })()
    .unwrap_or_else(|e| -(e as i64))
}

/// Export an independent RPC endpoint for the same service-managed cursor.
/// This is the explicit transition from Core file IDs to transferable handles.
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_file_export(fd: i32) -> i64 {
    (|| {
        let file = get(fd)?;
        let mut guard = file.lock().unwrap();
        let Description::File(open) = &mut *guard else {
            return Err(21);
        };
        let access = u32::from(open.readable) | (u32::from(open.writable) << 1);
        let handle = open.file.clone_stream(access, deadline()).map_err(error)?;
        Ok(i64::from(handle.into_raw().0))
    })()
    .unwrap_or_else(|error: i32| -i64::from(error))
}

/// Adopt a transferred file capability. Existing streams retain their shared
/// cursor; a pinned File (for example a picker result) gets a fresh cursor.
/// The server's grant remains the access ceiling; local flags cannot grant
/// operations that endpoint lacks.
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_file_import(raw: u32, access: u32) -> i32 {
    let handle = unsafe { dross_rt::owned::OwnedHandle::from_raw(dross_rt::Handle(raw)) };
    (|| {
        if access == 0 || access & !3 != 0 {
            return Err(22);
        }
        let mut file = fs::File::new(handle).map_err(error)?;
        file.info(deadline()).map_err(error)?;
        // A zero relative seek leaves an existing cursor unchanged. A pinned
        // File rejects stream operations with Invalid, and only that response
        // permits opening a new cursor. Do not hide denial, timeout, or protocol
        // errors, or reset the cursor shared by Core/IPC file descriptions.
        match file.seek_stream(1, 0, deadline()) {
            Ok(_) => {}
            Err(FileError::Invalid) => {
                file = file.open_stream(access, 0, false, deadline()).map_err(error)?;
            }
            Err(e) => return Err(error(e)),
        }
        insert(Arc::new(Mutex::new(Description::File(OpenFile {
            file,
            readable: access & 1 != 0,
            writable: access & 2 != 0,
        }))))
    })()
    .unwrap_or_else(|error: i32| -error)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_file_stat(fd: i32, out: *mut Stat) -> i32 {
    if out.is_null() {
        return -22;
    }
    (|| {
        if (0..=2).contains(&fd) {
            unsafe {
                out.write(Stat {
                    inode: fd as u64,
                    size: 0,
                    modified: 0,
                    accessed: 0,
                    mode: 0o020600,
                })
            };
            return Ok(0);
        }
        let file = get(fd)?;
        let mut guard = file.lock().unwrap();
        let info = match &mut *guard {
            Description::File(open) => open.file.info(deadline()),
            Description::Directory(dir) => dir.info("", deadline()),
        }
        .map_err(error)?;
        unsafe { out.write(info.into()) };
        Ok(0)
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_path_stat(
    base: i32,
    name: *const u8,
    length: usize,
    nofollow: i32,
    out: *mut Stat,
) -> i32 {
    if out.is_null() {
        return -22;
    }
    (|| {
        let path = unsafe { path(name, length) }?;
        let info = with_directory(base, path, |dir, name| {
            if nofollow != 0 {
                dir.link_info(name, deadline()).map_err(error)
            } else {
                dir.info(name, deadline()).map_err(error)
            }
        })?;
        unsafe { out.write(info.into()) };
        Ok(0)
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_file_op(fd: i32, operation: u32, value: u64) -> i32 {
    (|| {
        let file = get(fd)?;
        let mut guard = file.lock().unwrap();
        let Description::File(open) = &mut *guard else {
            return Err(21);
        };
        match operation {
            0 => open.file.sync(deadline()).map_err(error)?,
            1 if open.writable => open.file.truncate(value, deadline()).map_err(error)?,
            2 if open.writable => open
                .file
                .set_permissions(value as u32, deadline())
                .map_err(error)?,
            1 | 2 => return Err(13),
            _ => return Err(22),
        };
        Ok(0)
    })()
    .unwrap_or_else(|e: i32| -e)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_directory_create(name: *const u8, length: usize, permissions: u32) -> i32 {
    (|| {
        if permissions & !0o777 != 0 { return Err(22); }
        let path = unsafe { path(name, length) }?;
        let permissions = permissions & !CREATION_MASK.load(Ordering::Relaxed);
        with_directory(ROOT, path, |dir, name| {
            dir.create_directory_with_permissions(name, permissions, deadline()).map_err(error)
        })?;
        Ok(0)
    })().unwrap_or_else(|e: i32| -e)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_disk_space(name: *const u8, length: usize, total: *mut u64, free: *mut u64) -> i32 {
    if total.is_null() || free.is_null() { return -22; }
    (|| {
        let path = unsafe { path(name, length) }?;
        let space = with_directory(ROOT, path, |dir, name| dir.space(name, deadline()).map_err(error))?;
        unsafe { total.write(space.total_bytes); free.write(space.free_bytes); }
        Ok(0)
    })().unwrap_or_else(|e: i32| -e)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_path_op(
    operation: u32,
    name: *const u8,
    length: usize,
    to: *const u8,
    to_length: usize,
) -> i32 {
    (|| {
        let to = unsafe { path(to, to_length) }?;
        let path = unsafe { path(name, length) }?;
        with_directory(ROOT, path, |dir, name| {
            match operation {
                0 => dir.create_directory(name, deadline()),
                1 => dir.unlink(name, false, deadline()),
                2 => dir.unlink(name, true, deadline()),
                3 => dir.rename(name, to.trim_start_matches('/'), deadline()),
                4 => dir.hard_link(name, to.trim_start_matches('/'), deadline()),
                _ => return Err(22),
            }
            .map_err(error)
        })?;
        Ok(0)
    })()
    .unwrap_or_else(|e: i32| -e)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_readlink(
    name: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> isize {
    (|| {
        let name = unsafe { path(name, length) }?;
        let value = with_directory(ROOT, name, |dir, name| {
            dir.read_link(name, deadline()).map_err(error)
        })?;
        if value.len() > capacity {
            return Err(36);
        }
        if !value.is_empty() {
            if output.is_null() {
                return Err(22);
            }
            unsafe { core::ptr::copy_nonoverlapping(value.as_ptr(), output, value.len()) };
        }
        Ok(value.len() as isize)
    })()
    .unwrap_or_else(|e: i32| -(e as isize))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_symlink(
    target: *const u8,
    target_length: usize,
    name: *const u8,
    name_length: usize,
) -> i32 {
    (|| {
        let target = unsafe { path(target, target_length) }?;
        let name = unsafe { path(name, name_length) }?;
        with_directory(ROOT, name, |dir, name| {
            dir.symlink(name, target.as_bytes(), deadline())
                .map_err(error)
        })?;
        Ok(0)
    })()
    .unwrap_or_else(|e: i32| -e)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_path_times(
    base: i32,
    name: *const u8,
    length: usize,
    flags: u32,
    accessed: u64,
    modified: u64,
) -> i32 {
    (|| {
        let name = unsafe { path(name, length) }?;
        with_directory(base, name, |dir, name| {
            dir.set_times(name, flags, accessed, modified, deadline())
                .map_err(error)
        })?;
        Ok(0)
    })()
    .unwrap_or_else(|e: i32| -e)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_realpath(
    name: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> isize {
    (|| {
        let name = unsafe { path(name, length) }?;
        let mut directory = dross_host::files(deadline()).map_err(error)?;
        let mut pending: std::collections::VecDeque<String> =
            name.split('/').map(str::to_owned).collect();
        let mut resolved: Vec<String> = Vec::new();
        let mut links = 0;
        while let Some(component) = pending.pop_front() {
            match component.as_str() {
                "" | "." => continue,
                ".." => {
                    if resolved.pop().is_none() {
                        return Err(13);
                    }
                    continue;
                }
                _ => {}
            }
            resolved.push(component);
            let current = resolved.join("/");
            let info = directory.link_info(&current, deadline()).map_err(error)?;
            if info.mode & 0o170000 == 0o120000 {
                links += 1;
                if links > 40 {
                    return Err(40);
                }
                let target = directory.read_link(&current, deadline()).map_err(error)?;
                let target = std::str::from_utf8(&target).map_err(|_| 84)?;
                if target.contains('\0') {
                    return Err(22);
                }
                resolved.pop();
                if target.starts_with('/') {
                    resolved.clear();
                }
                for piece in target.split('/').rev() {
                    pending.push_front(piece.to_owned());
                }
            } else if !pending.is_empty() && !info.is_directory() {
                return Err(20);
            }
        }
        // Even '/' must name a valid delegated root.
        directory
            .info(&resolved.join("/"), deadline())
            .map_err(error)?;
        let canonical = format!("/{}", resolved.join("/"));
        if canonical.len() > capacity {
            return Err(36);
        }
        if output.is_null() {
            return Err(22);
        }
        unsafe { core::ptr::copy_nonoverlapping(canonical.as_ptr(), output, canonical.len()) };
        Ok(canonical.len() as isize)
    })()
    .unwrap_or_else(|e: i32| -(e as isize))
}
