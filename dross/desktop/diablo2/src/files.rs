//! The game's open files and directories, for `platform/posix.c`: the folder the launcher grants as `files`, through
//! std::fs. A negative answer is an errno.
use dross_rt::deadline::Deadline;
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    fs::{File, FileTimes, OpenOptions},
    io::{Error, ErrorKind, Seek, SeekFrom, Write},
    os::dross::fs::FileExt,
    path::Path,
    sync::{Arc, Mutex, RwLock},
    time::{Duration, UNIX_EPOCH},
};

const EBADF: i64 = 9;
const EINVAL: i64 = 22;
/// 0 to 2 are the standard streams.
const FIRST: usize = 3;

/// An open file. Its cursor is here, so that a read at an offset and one at the cursor don't disturb each other.
struct Open {
    file: File,
    cursor: Mutex<u64>,
    append: bool,
}

static FILES: RwLock<Vec<Option<Arc<Open>>>> = RwLock::new(Vec::new());

fn errno(error: Error) -> i64 {
    -match error.kind() {
        ErrorKind::NotFound => 2,
        ErrorKind::OutOfMemory => 12,
        ErrorKind::PermissionDenied => 13,
        ErrorKind::AlreadyExists => 17,
        ErrorKind::NotADirectory => 20,
        ErrorKind::IsADirectory => 21,
        ErrorKind::InvalidInput => 22,
        ErrorKind::StorageFull => 28,
        ErrorKind::ReadOnlyFilesystem => 30,
        ErrorKind::DirectoryNotEmpty => 39,
        _ => 5,
    }
}

fn answer(result: std::io::Result<()>) -> c_int {
    result.map_or_else(|e| errno(e) as c_int, |()| 0)
}

fn insert(open: Arc<Open>) -> c_int {
    let mut files = FILES.write().unwrap();
    let slot = files.iter().position(Option::is_none).unwrap_or_else(|| {
        files.push(None);
        files.len() - 1
    });
    files[slot] = Some(open);
    (FIRST + slot) as c_int
}

fn get(fd: c_int) -> Option<Arc<Open>> {
    let slot = usize::try_from(fd).ok()?.checked_sub(FIRST)?;
    FILES.read().unwrap().get(slot)?.clone()
}

fn with(fd: c_int, f: impl FnOnce(&Open) -> std::io::Result<u64>) -> i64 {
    match get(fd) {
        Some(open) => f(&open).map_or_else(errno, |n| n as i64),
        None => -EBADF,
    }
}

/// # Safety
/// `path` is a C string.
unsafe fn path<'a>(path: *const c_char) -> &'a Path {
    // SAFETY: the caller's.
    Path::new(unsafe { CStr::from_ptr(path) }.to_str().unwrap_or(""))
}

#[repr(C)]
pub struct Stat {
    size: u64,
    seconds: i64,
    nanoseconds: u32,
    directory: i32,
}

impl From<std::fs::Metadata> for Stat {
    fn from(metadata: std::fs::Metadata) -> Self {
        let modified = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .unwrap_or_default();
        Self {
            size: metadata.len(),
            seconds: modified.as_secs() as i64,
            nanoseconds: modified.subsec_nanos(),
            directory: metadata.is_dir() as i32,
        }
    }
}

/// # Safety
/// `at` is a C string.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_open(at: *const c_char, flags: c_int) -> c_int {
    let has = |flag: c_int| flags & flag != 0;
    // Reading is always allowed, as a write at the cursor is all a write-only file differs in.
    // SAFETY: the caller's.
    let opened = OpenOptions::new()
        .read(true)
        .write(has(2))
        .create(has(4) && has(2))
        .create_new(has(8) && has(2))
        .truncate(has(16) && has(2))
        .open(unsafe { path(at) });
    match opened {
        Ok(file) => insert(Arc::new(Open {
            file,
            cursor: Mutex::new(0),
            append: has(32),
        })),
        Err(error) => errno(error) as c_int,
    }
}

#[unsafe(no_mangle)]
extern "C" fn od_close(fd: c_int) -> c_int {
    let slot = usize::try_from(fd)
        .ok()
        .and_then(|fd| fd.checked_sub(FIRST));
    // Dropped after the lock is let go: closing asks the file service.
    let open = slot.and_then(|slot| FILES.write().unwrap().get_mut(slot).and_then(Option::take));
    if open.is_some() { 0 } else { -EBADF as c_int }
}

#[unsafe(no_mangle)]
extern "C" fn od_dup(fd: c_int) -> c_int {
    get(fd).map_or(-EBADF as c_int, insert)
}

fn read_at(open: &Open, out: &mut [u8], offset: u64) -> std::io::Result<u64> {
    let mut done = 0;
    while done < out.len() {
        match open.file.read_at(&mut out[done..], offset + done as u64)? {
            0 => break,
            n => done += n,
        }
    }
    Ok(done as u64)
}

fn write_at(open: &Open, data: &[u8], offset: u64) -> std::io::Result<u64> {
    let mut file = &open.file;
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(data)?;
    Ok(data.len() as u64)
}

/// # Safety
/// `out` has room for `size` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_read(fd: c_int, out: *mut u8, size: usize) -> i64 {
    with(fd, |open| {
        let mut cursor = open.cursor.lock().unwrap();
        // SAFETY: the caller's.
        let n = read_at(
            open,
            unsafe { core::slice::from_raw_parts_mut(out, size) },
            *cursor,
        )?;
        *cursor += n;
        Ok(n)
    })
}

/// # Safety
/// `out` has room for `size` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_read_at(fd: c_int, out: *mut u8, size: usize, offset: u64) -> i64 {
    // SAFETY: the caller's.
    with(fd, |open| {
        read_at(
            open,
            unsafe { core::slice::from_raw_parts_mut(out, size) },
            offset,
        )
    })
}

/// # Safety
/// `data` holds `size` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_write(fd: c_int, data: *const u8, size: usize) -> i64 {
    with(fd, |open| {
        let mut cursor = open.cursor.lock().unwrap();
        if open.append {
            *cursor = open.file.metadata()?.len();
        }
        // SAFETY: the caller's.
        let n = write_at(
            open,
            unsafe { core::slice::from_raw_parts(data, size) },
            *cursor,
        )?;
        *cursor += n;
        Ok(n)
    })
}

/// # Safety
/// `data` holds `size` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_write_at(fd: c_int, data: *const u8, size: usize, offset: u64) -> i64 {
    with(fd, |open| {
        // The seek and the write are two steps, so only one writer at a time.
        let _cursor = open.cursor.lock().unwrap();
        // SAFETY: the caller's.
        write_at(
            open,
            unsafe { core::slice::from_raw_parts(data, size) },
            offset,
        )
    })
}

#[unsafe(no_mangle)]
extern "C" fn od_seek(fd: c_int, offset: i64, whence: c_int) -> i64 {
    let Some(open) = get(fd) else { return -EBADF };
    let mut cursor = open.cursor.lock().unwrap();
    let from = match whence {
        0 => 0,
        1 => *cursor,
        2 => match open.file.metadata() {
            Ok(metadata) => metadata.len(),
            Err(error) => return errno(error),
        },
        _ => return -EINVAL,
    };
    match from.checked_add_signed(offset) {
        Some(to) => {
            *cursor = to;
            to as i64
        }
        None => -EINVAL,
    }
}

#[unsafe(no_mangle)]
extern "C" fn od_truncate(fd: c_int, size: u64) -> c_int {
    with(fd, |open| open.file.set_len(size).map(|()| 0)) as c_int
}

#[unsafe(no_mangle)]
extern "C" fn od_sync(fd: c_int) -> c_int {
    with(fd, |open| open.file.sync_all().map(|()| 0)) as c_int
}

/// # Safety
/// `out` is writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_fstat(fd: c_int, out: *mut Stat) -> c_int {
    with(fd, |open| {
        // SAFETY: the caller's.
        unsafe { out.write(open.file.metadata()?.into()) };
        Ok(0)
    }) as c_int
}

/// # Safety
/// `at` is a C string and `out` is writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_stat(at: *const c_char, out: *mut Stat) -> c_int {
    // SAFETY: the caller's.
    answer(
        std::fs::metadata(unsafe { path(at) })
            .map(|metadata| unsafe { out.write(metadata.into()) }),
    )
}

/// # Safety
/// `at` is a C string.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_mkdir(at: *const c_char) -> c_int {
    // SAFETY: the caller's.
    answer(std::fs::create_dir(unsafe { path(at) }))
}

/// # Safety
/// `at` is a C string.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_rmdir(at: *const c_char) -> c_int {
    // SAFETY: the caller's.
    answer(std::fs::remove_dir(unsafe { path(at) }))
}

/// # Safety
/// `at` is a C string.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_unlink(at: *const c_char) -> c_int {
    // SAFETY: the caller's.
    answer(std::fs::remove_file(unsafe { path(at) }))
}

#[unsafe(no_mangle)]
extern "C" fn od_modified(fd: c_int, seconds: i64, nanoseconds: u32) -> c_int {
    let modified = UNIX_EPOCH + Duration::new(seconds.max(0) as u64, nanoseconds.min(999_999_999));
    with(fd, |open| {
        open.file
            .set_times(FileTimes::new().set_modified(modified))
            .map(|()| 0)
    }) as c_int
}

/// Calls `emit` with each name in the directory at `at`.
///
/// # Safety
/// `at` is a C string; `emit` may be called with `context` for each entry, before this returns.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_list(
    at: *const c_char,
    context: *mut c_void,
    emit: unsafe extern "C" fn(*mut c_void, *const c_char, usize, c_int),
) -> c_int {
    // SAFETY: the caller's.
    let entries = match std::fs::read_dir(unsafe { path(at) }) {
        Ok(entries) => entries,
        Err(error) => return errno(error) as c_int,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let bytes = name.as_encoded_bytes();
        let directory = entry.file_type().is_ok_and(|t| t.is_dir());
        // SAFETY: the caller's callback, with a name it copies before this returns.
        unsafe {
            emit(
                context,
                bytes.as_ptr().cast(),
                bytes.len(),
                directory as c_int,
            )
        };
    }
    0
}

/// The size of the volume the folder is on, and how much of it is free, in bytes.
///
/// # Safety
/// The pointers are writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_space(total: *mut u64, free: *mut u64) -> c_int {
    let deadline = Deadline::from_now(dross_rt::deadline::Duration::from_secs(30));
    match dross_host::files(deadline).and_then(|mut folder| folder.space("", deadline)) {
        Ok(space) => {
            // SAFETY: the caller's.
            unsafe { (*total, *free) = (space.total_bytes, space.free_bytes) };
            0
        }
        Err(_) => -5,
    }
}
