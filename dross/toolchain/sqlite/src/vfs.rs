//! C callbacks own capabilities behind serialized Rust state. Shared pages are
//! exposed only as raw pointers; their synchronization is SQLite's WAL protocol.
use crate::{Config, InitError, ffi, locks, paths};
use dross_rt::abi::vm;
use dross_rt::deadline::Deadline;
use dross_rt::owned::{Mapping, Memory};
use dross_rt::protocol::filesystem::{self as fs, Directory, File, FileError, LockMode};
use dross_rt::sys;
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;
use std::sync::atomic::{Ordering, fence};
use std::sync::{Mutex, MutexGuard, OnceLock};

const VFS_NAME: &[u8] = b"dross\0";
const JULIAN_UNIX_MILLIS: u64 = 210_866_760_000_000;

struct Namespace {
    root: Mutex<Directory>,
    cwd: String,
    temporary: String,
}
enum Backend {
    Files(Namespace),
    Ephemeral,
}
static BACKEND: OnceLock<Backend> = OnceLock::new();

unsafe extern "C" {
    fn dross_host_walltime(seconds: *mut u64, nanos: *mut u32) -> bool;
    fn dross_random_bytes(output: *mut c_void, length: usize) -> c_int;
}

/// As dross_host's file calls: as long as the file service is there. A lock that another holds is BUSY at once, so
/// this waits only for the disk, not for another program.
fn deadline() -> Deadline {
    Deadline::FOREVER
}
fn namespace() -> Result<&'static Namespace, c_int> {
    match BACKEND.get() {
        Some(Backend::Files(namespace)) => Ok(namespace),
        _ => Err(ffi::SQLITE_CANTOPEN),
    }
}
fn root() -> Result<MutexGuard<'static, Directory>, c_int> {
    namespace()?.root.lock().map_err(|_| ffi::SQLITE_IOERR)
}
fn canonical(name: &CStr) -> Result<String, c_int> {
    let text = name.to_str().map_err(|_| ffi::SQLITE_CANTOPEN)?;
    paths::canonical(text, &namespace()?.cwd).ok_or(ffi::SQLITE_CANTOPEN)
}
fn julian_millis() -> Option<i64> {
    let mut seconds = 0;
    let mut nanos = 0;
    if !unsafe { dross_host_walltime(&mut seconds, &mut nanos) } || nanos >= 1_000_000_000 {
        return None;
    }
    seconds
        .checked_mul(1000)?
        .checked_add(u64::from(nanos / 1_000_000))?
        .checked_add(JULIAN_UNIX_MILLIS)?
        .try_into()
        .ok()
}

pub(crate) fn initialize(mut config: Config) -> Result<(), InitError> {
    if BACKEND.get().is_some() {
        return Err(InitError::AlreadyInitialized);
    }
    let cwd = config
        .working_directory
        .to_str()
        .filter(|s| s.starts_with('/'))
        .and_then(|s| paths::canonical(s, "/"))
        .ok_or(InitError::InvalidPath)?;
    let temporary = config
        .temporary_directory
        .to_str()
        .and_then(|s| paths::canonical(s, &cwd))
        .ok_or(InitError::InvalidPath)?;
    for path in [&cwd, &temporary] {
        if !config
            .files
            .info(paths::relative(path), deadline())
            .map_err(InitError::Files)?
            .is_directory()
        {
            return Err(InitError::Files(FileError::NotDirectory));
        }
    }
    check_environment()?;
    BACKEND
        .set(Backend::Files(Namespace {
            root: Mutex::new(config.files),
            cwd,
            temporary,
        }))
        .map_err(|_| InitError::AlreadyInitialized)?;
    let result = unsafe { ffi::sqlite3_initialize() };
    if result != ffi::SQLITE_OK {
        return Err(InitError::Sqlite(result));
    }
    Ok(())
}

fn check_environment() -> Result<(), InitError> {
    if !dross_host::has_wall_clock() || julian_millis().is_none() {
        return Err(InitError::NoWallClock);
    }
    let mut entropy = [0; 16];
    sys::random(&mut entropy).map_err(InitError::Entropy)?;
    // OS_OTHER by itself silently chooses no-op mutexes. Verify the actual
    // linked amalgamation, in addition to the native source compile guard.
    if unsafe { ffi::sqlite3_threadsafe() } != 1
        || unsafe { ffi::sqlite3_compileoption_used(c"MUTEX_PTHREADS".as_ptr()) } == 0
    {
        return Err(InitError::WrongSqliteConfiguration);
    }
    Ok(())
}

pub(crate) fn initialize_ephemeral() -> Result<(), InitError> {
    if BACKEND.get().is_some() { return Err(InitError::AlreadyInitialized); }
    check_environment()?;
    BACKEND.set(Backend::Ephemeral).map_err(|_| InitError::AlreadyInitialized)?;
    let result = unsafe { ffi::sqlite3_initialize() };
    if result != ffi::SQLITE_OK { return Err(InitError::Sqlite(result)); }
    Ok(())
}

fn file_error(error: FileError, operation: c_int) -> c_int {
    match error {
        FileError::Busy
            if [ffi::SQLITE_IOERR_LOCK, ffi::SQLITE_IOERR_SHMLOCK].contains(&operation) =>
        {
            ffi::SQLITE_BUSY
        }
        FileError::NoSpace => ffi::SQLITE_FULL,
        FileError::Limit | FileError::TooLarge => ffi::SQLITE_IOERR_NOMEM,
        _ => operation,
    }
}

struct SharedPage {
    index: u32,
    mapping: Mapping,
    _memory: Memory,
}
// SAFETY: these native mappings belong to the process address space, not a
// thread. The wrapper only moves mapping ownership; SQLite synchronizes all raw
// memory accesses with its WAL locks/barriers. No Rust reference aliases pages.
unsafe impl Send for SharedPage {}

struct OpenFile {
    file: File,
    path: String,
    inode: u64,
    deleted: bool,
    writable: bool,
    shared_write: bool,
    sync_directory: bool,
    state: c_int,
    persist_wal: bool,
    shm_attached: bool,
    shm_readonly: bool,
    shm_size: Option<u32>,
    shm_generation: Option<u64>,
    shm_locks: [Option<LockMode>; locks::WAL_SLOTS],
    pages: Vec<SharedPage>,
}

#[repr(C)]
struct NativeFile {
    base: ffi::sqlite3_file,
    state: *mut Mutex<OpenFile>,
}

unsafe fn open_state<'a>(file: *mut ffi::sqlite3_file) -> Result<MutexGuard<'a, OpenFile>, c_int> {
    let native = unsafe { (file as *mut NativeFile).as_ref() }.ok_or(ffi::SQLITE_IOERR)?;
    let state = unsafe { native.state.as_ref() }.ok_or(ffi::SQLITE_IOERR)?;
    state.lock().map_err(|_| ffi::SQLITE_IOERR)
}

fn temp_name() -> Result<String, c_int> {
    use std::fmt::Write;
    let mut bytes = [0; 16];
    if sys::random(&mut bytes).is_err() {
        return Err(ffi::SQLITE_IOERR);
    }
    let mut name = namespace()?.temporary.trim_end_matches('/').to_owned();
    name.push_str("/sqlite-");
    for byte in bytes {
        // Writing into String is infallible apart from the process allocator.
        let _ = write!(name, "{byte:02x}");
    }
    if name.len() > paths::MAX_PATH {
        return Err(ffi::SQLITE_CANTOPEN);
    }
    Ok(name)
}

fn open_capability(
    root: &mut Directory,
    path: &str,
    flags: u32,
    index: bool,
) -> Result<(File, bool), FileError> {
    if index {
        match root.open(
            paths::relative(path),
            flags | fs::open_flags::SHARED_WRITE,
            deadline(),
        ) {
            Ok(file) => return Ok((file, true)),
            Err(FileError::Denied) => {}
            Err(error) => return Err(error),
        }
    }
    root.open(paths::relative(path), flags, deadline())
        .map(|file| (file, false))
}

unsafe extern "C" fn vfs_open(
    _: *mut ffi::sqlite3_vfs,
    name: *const c_char,
    output: *mut ffi::sqlite3_file,
    flags: c_int,
    out_flags: *mut c_int,
) -> c_int {
    if output.is_null() {
        return ffi::SQLITE_CANTOPEN;
    }
    unsafe {
        (*output).pMethods = ptr::null();
        (*(output as *mut NativeFile)).state = ptr::null_mut();
    }
    let result = (|| {
        let unnamed = name.is_null();
        let mut path = if unnamed {
            temp_name()?
        } else {
            canonical(unsafe { CStr::from_ptr(name) })?
        };
        let requested_write = flags & ffi::SQLITE_OPEN_READWRITE != 0;
        if (!requested_write && flags & ffi::SQLITE_OPEN_READONLY == 0)
            || (unnamed && !requested_write)
        {
            return Err(ffi::SQLITE_CANTOPEN);
        }
        let mut native_flags = fs::open_flags::READ;
        if requested_write {
            native_flags |= fs::open_flags::WRITE;
        }
        if flags & ffi::SQLITE_OPEN_CREATE != 0 {
            native_flags |= fs::open_flags::CREATE;
        }
        if unnamed || flags & ffi::SQLITE_OPEN_EXCLUSIVE != 0 {
            native_flags |= fs::open_flags::CREATE | fs::open_flags::EXCLUSIVE;
        }
        let main_db = flags & ffi::SQLITE_OPEN_MAIN_DB != 0;
        let mut directory = root()?;
        let mut opened = open_capability(&mut directory, &path, native_flags, main_db);
        // Genuine atomic exclusive creation, with a bounded collision retry.
        for _ in 0..15 {
            if !unnamed || !matches!(opened, Err(FileError::Exists)) {
                break;
            }
            path = temp_name()?;
            opened = open_capability(&mut directory, &path, native_flags, main_db);
        }
        let mut writable = requested_write;
        if matches!(opened, Err(FileError::Denied))
            && requested_write
            && flags & ffi::SQLITE_OPEN_EXCLUSIVE == 0
            && !unnamed
        {
            opened = open_capability(&mut directory, &path, fs::open_flags::READ, main_db);
            writable = false;
        }
        let (mut file, shared_write) = opened.map_err(|e| file_error(e, ffi::SQLITE_CANTOPEN))?;
        let deleted = unnamed || flags & ffi::SQLITE_OPEN_DELETEONCLOSE != 0;
        if deleted {
            // fsd retains the genuine inode/open description until final close.
            directory
                .remove(paths::relative(&path), deadline())
                .map_err(|e| file_error(e, ffi::SQLITE_IOERR_DELETE))?;
        }
        let info = file
            .info(deadline())
            .map_err(|e| file_error(e, ffi::SQLITE_IOERR_FSTAT))?;
        if info.mode & 0o170000 != 0o100000 {
            return Err(ffi::SQLITE_CANTOPEN);
        }
        drop(directory);
        let value = Box::new(Mutex::new(OpenFile {
            file,
            path,
            inode: info.inode,
            deleted,
            writable,
            shared_write,
            sync_directory: native_flags & fs::open_flags::CREATE != 0,
            state: ffi::SQLITE_LOCK_NONE,
            persist_wal: false,
            shm_attached: false,
            shm_readonly: !shared_write,
            shm_size: None,
            shm_generation: None,
            shm_locks: [None; locks::WAL_SLOTS],
            pages: Vec::new(),
        }));
        unsafe {
            (*(output as *mut NativeFile)).state = Box::into_raw(value);
            (*output).pMethods = &IO_METHODS;
            if !out_flags.is_null() {
                *out_flags = if writable {
                    flags
                } else {
                    (flags & !(ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE))
                        | ffi::SQLITE_OPEN_READONLY
                };
            }
        }
        Ok(())
    })();
    result.err().unwrap_or(ffi::SQLITE_OK)
}

fn unmap_shared(file: &mut OpenFile) -> c_int {
    let mut result = ffi::SQLITE_OK;
    let mut retained = Vec::new();
    for page in file.pages.drain(..) {
        let SharedPage {
            index,
            mapping,
            _memory,
        } = page;
        match mapping.unmap() {
            Ok(()) => {}
            Err(error) => {
                retained.push(SharedPage {
                    index,
                    mapping: error.mapping,
                    _memory,
                });
                result = ffi::SQLITE_IOERR_SHMMAP;
            }
        }
    }
    file.pages = retained;
    if result != ffi::SQLITE_OK {
        return result;
    }
    if file.shm_attached {
        if let Err(error) = file.file.release_shared(deadline()) {
            return file_error(error, ffi::SQLITE_IOERR_SHMLOCK);
        }
    }
    file.shm_attached = false;
    file.shm_size = None;
    file.shm_generation = None;
    file.shm_readonly = !file.shared_write;
    file.shm_locks = [None; locks::WAL_SLOTS];
    ffi::SQLITE_OK
}

unsafe extern "C" fn file_close(file: *mut ffi::sqlite3_file) -> c_int {
    if file.is_null() {
        return ffi::SQLITE_IOERR_CLOSE;
    }
    let native = unsafe { &mut *(file as *mut NativeFile) };
    native.base.pMethods = ptr::null();
    let pointer = std::mem::replace(&mut native.state, ptr::null_mut());
    if pointer.is_null() {
        return ffi::SQLITE_OK;
    }
    let state = unsafe { Box::from_raw(pointer) };
    let mut file = state
        .into_inner()
        .unwrap_or_else(|poison| poison.into_inner());
    let mut result = unmap_shared(&mut file);
    if let Err(error) = file.file.set_locks(fs::lock_domain::FILE, &[], deadline()) {
        if result == ffi::SQLITE_OK {
            result = file_error(error, ffi::SQLITE_IOERR_UNLOCK);
        }
    }
    // Dropping File closes the endpoint and is the authoritative final-owner
    // cleanup even after a transport error. Mapping ownership is dropped too.
    drop(file);
    result
}

fn valid_range(amount: c_int, offset: i64) -> Option<(usize, u64)> {
    let length = usize::try_from(amount).ok()?;
    let offset = u64::try_from(offset).ok()?;
    offset
        .checked_add(length as u64)
        .filter(|&end| end <= i64::MAX as u64)?;
    Some((length, offset))
}

unsafe extern "C" fn file_read(
    file: *mut ffi::sqlite3_file,
    output: *mut c_void,
    amount: c_int,
    offset: i64,
) -> c_int {
    let Some((length, mut offset)) = valid_range(amount, offset) else {
        return ffi::SQLITE_IOERR_READ;
    };
    if length == 0 {
        return ffi::SQLITE_OK;
    }
    if output.is_null() {
        return ffi::SQLITE_IOERR_READ;
    }
    let mut file = match unsafe { open_state(file) } {
        Ok(file) => file,
        Err(e) => return e,
    };
    let mut done = 0;
    while done < length {
        let requested = (length - done).min(fs::MAX_TRANSFER);
        match file.file.read(offset, requested, deadline()) {
            Ok(bytes) if !bytes.is_empty() && bytes.len() <= requested => {
                unsafe {
                    ptr::copy_nonoverlapping(
                        bytes.as_ptr(),
                        (output as *mut u8).add(done),
                        bytes.len(),
                    );
                }
                done += bytes.len();
                offset += bytes.len() as u64;
            }
            Ok(bytes) if bytes.is_empty() => {
                unsafe {
                    ptr::write_bytes((output as *mut u8).add(done), 0, length - done);
                }
                return ffi::SQLITE_IOERR_SHORT_READ;
            }
            Ok(_) => return ffi::SQLITE_IOERR_READ,
            Err(error) => return file_error(error, ffi::SQLITE_IOERR_READ),
        }
    }
    ffi::SQLITE_OK
}

unsafe extern "C" fn file_write(
    file: *mut ffi::sqlite3_file,
    input: *const c_void,
    amount: c_int,
    offset: i64,
) -> c_int {
    let Some((length, mut offset)) = valid_range(amount, offset) else {
        return ffi::SQLITE_IOERR_WRITE;
    };
    if length == 0 {
        return ffi::SQLITE_OK;
    }
    if input.is_null() {
        return ffi::SQLITE_IOERR_WRITE;
    }
    let bytes = unsafe { std::slice::from_raw_parts(input as *const u8, length) };
    let mut file = match unsafe { open_state(file) } {
        Ok(file) => file,
        Err(e) => return e,
    };
    if !file.writable {
        return ffi::SQLITE_READONLY;
    }
    let mut done = 0;
    while done < length {
        let end = (done + fs::MAX_TRANSFER).min(length);
        match file.file.write(offset, &bytes[done..end], deadline()) {
            Ok(n) if n > 0 && n <= end - done => {
                done += n;
                offset += n as u64;
            }
            Ok(_) => return ffi::SQLITE_IOERR_WRITE,
            Err(error) => return file_error(error, ffi::SQLITE_IOERR_WRITE),
        }
    }
    ffi::SQLITE_OK
}

unsafe extern "C" fn file_truncate(file: *mut ffi::sqlite3_file, size: i64) -> c_int {
    let Ok(size) = u64::try_from(size) else {
        return ffi::SQLITE_IOERR_TRUNCATE;
    };
    let mut file = match unsafe { open_state(file) } {
        Ok(file) => file,
        Err(e) => return e,
    };
    if !file.writable {
        return ffi::SQLITE_READONLY;
    }
    file.file
        .truncate(size, deadline())
        .err()
        .map(|e| file_error(e, ffi::SQLITE_IOERR_TRUNCATE))
        .unwrap_or(ffi::SQLITE_OK)
}
unsafe extern "C" fn file_size(file: *mut ffi::sqlite3_file, output: *mut i64) -> c_int {
    if output.is_null() {
        return ffi::SQLITE_IOERR_FSTAT;
    }
    let mut file = match unsafe { open_state(file) } {
        Ok(file) => file,
        Err(e) => return e,
    };
    match file.file.info(deadline()) {
        Ok(info) if info.size <= i64::MAX as u64 => {
            unsafe {
                *output = info.size as i64;
            }
            ffi::SQLITE_OK
        }
        Ok(_) => ffi::SQLITE_IOERR_FSTAT,
        Err(e) => file_error(e, ffi::SQLITE_IOERR_FSTAT),
    }
}
unsafe extern "C" fn file_sync(file: *mut ffi::sqlite3_file, flags: c_int) -> c_int {
    if ![ffi::SQLITE_SYNC_NORMAL, ffi::SQLITE_SYNC_FULL]
        .contains(&(flags & !ffi::SQLITE_SYNC_DATAONLY))
    {
        return ffi::SQLITE_IOERR_FSYNC;
    }
    let mut file = match unsafe { open_state(file) } {
        Ok(file) => file,
        Err(e) => return e,
    };
    if let Err(error) = file.file.sync(deadline()) {
        return file_error(error, ffi::SQLITE_IOERR_FSYNC);
    }
    // SQLite syncs a newly-created journal's directory on its first sync. The
    // native directory sync flushes actual metadata/device state, not a hint.
    if file.sync_directory {
        let mut directory = match root() {
            Ok(root) => root,
            Err(e) => return e,
        };
        if let Err(error) = directory.sync(deadline()) {
            return file_error(error, ffi::SQLITE_IOERR_DIR_FSYNC);
        }
        file.sync_directory = false;
    }
    ffi::SQLITE_OK
}

fn replace_database(file: &mut OpenFile, state: c_int, pending: bool) -> c_int {
    let ranges = locks::database(state, pending);
    let started = std::time::Instant::now();
    let result = file.file.set_locks(fs::lock_domain::FILE, &ranges, deadline());
    let took = started.elapsed().as_millis();
    match result {
        Ok(()) => {
            if took >= 500 {
                eprintln!("sqlite: lock {state} took {took} ms");
            }
            file.state = state;
            ffi::SQLITE_OK
        }
        Err(FileError::Busy) => ffi::SQLITE_BUSY,
        Err(error) => {
            // Which call failed and how: SQLite itself reports only IOERR_LOCK.
            eprintln!("sqlite: lock {state} failed after {took} ms: {error:?}");
            file_error(error, ffi::SQLITE_IOERR_LOCK)
        }
    }
}
unsafe extern "C" fn file_lock(file: *mut ffi::sqlite3_file, requested: c_int) -> c_int {
    if ![
        ffi::SQLITE_LOCK_SHARED,
        ffi::SQLITE_LOCK_RESERVED,
        ffi::SQLITE_LOCK_EXCLUSIVE,
    ]
    .contains(&requested)
    {
        return ffi::SQLITE_IOERR_LOCK;
    }
    let mut file = match unsafe { open_state(file) } {
        Ok(file) => file,
        Err(e) => return e,
    };
    if file.state >= requested {
        return ffi::SQLITE_OK;
    }
    if requested > ffi::SQLITE_LOCK_SHARED && !file.writable {
        return ffi::SQLITE_READONLY_CANTLOCK;
    }
    if file.state == ffi::SQLITE_LOCK_NONE {
        if requested != ffi::SQLITE_LOCK_SHARED {
            eprintln!("sqlite: lock {requested} asked for with no lock held");
            return ffi::SQLITE_IOERR_LOCK;
        }
        let result = replace_database(&mut file, ffi::SQLITE_LOCK_SHARED, true);
        if result != ffi::SQLITE_OK {
            return result;
        }
        // This second replacement only releases a range and cannot conflict.
        return replace_database(&mut file, ffi::SQLITE_LOCK_SHARED, false);
    }
    if requested == ffi::SQLITE_LOCK_EXCLUSIVE {
        if file.state < ffi::SQLITE_LOCK_PENDING {
            let result = replace_database(&mut file, ffi::SQLITE_LOCK_PENDING, false);
            if result != ffi::SQLITE_OK {
                return result;
            }
        }
        // A failed upgrade preserves the actual PENDING locks, blocking new
        // readers while existing readers drain. Do not restore a weaker set.
        return replace_database(&mut file, ffi::SQLITE_LOCK_EXCLUSIVE, false);
    }
    replace_database(&mut file, requested, false)
}
unsafe extern "C" fn file_unlock(file: *mut ffi::sqlite3_file, requested: c_int) -> c_int {
    if ![ffi::SQLITE_LOCK_NONE, ffi::SQLITE_LOCK_SHARED].contains(&requested) {
        return ffi::SQLITE_IOERR_UNLOCK;
    }
    let mut file = match unsafe { open_state(file) } {
        Ok(file) => file,
        Err(e) => return e,
    };
    if requested > file.state {
        return ffi::SQLITE_IOERR_UNLOCK;
    }
    let result = replace_database(&mut file, requested, false);
    if result & 255 == ffi::SQLITE_IOERR {
        ffi::SQLITE_IOERR_UNLOCK
    } else {
        result
    }
}
unsafe extern "C" fn file_reserved(file: *mut ffi::sqlite3_file, output: *mut c_int) -> c_int {
    if output.is_null() {
        return ffi::SQLITE_IOERR_CHECKRESERVEDLOCK;
    }
    unsafe {
        *output = 0;
    }
    let mut file = match unsafe { open_state(file) } {
        Ok(file) => file,
        Err(e) => return e,
    };
    if file.state >= ffi::SQLITE_LOCK_RESERVED {
        unsafe {
            *output = 1;
        }
        return ffi::SQLITE_OK;
    }
    match file
        .file
        .has_conflict(fs::lock_domain::FILE, &locks::reserved_query(), deadline())
    {
        Ok(value) => {
            unsafe {
                *output = c_int::from(value);
            }
            ffi::SQLITE_OK
        }
        Err(error) => file_error(error, ffi::SQLITE_IOERR_CHECKRESERVEDLOCK),
    }
}

unsafe extern "C" fn file_control(
    file: *mut ffi::sqlite3_file,
    operation: c_int,
    argument: *mut c_void,
) -> c_int {
    if argument.is_null() {
        return ffi::SQLITE_NOTFOUND;
    }
    let mut state = match unsafe { open_state(file) } {
        Ok(file) => file,
        Err(e) => return e,
    };
    match operation {
        ffi::SQLITE_FCNTL_LOCKSTATE => unsafe {
            *(argument as *mut c_int) = state.state;
        },
        ffi::SQLITE_FCNTL_MMAP_SIZE => unsafe {
            *(argument as *mut i64) = 0;
        },
        ffi::SQLITE_FCNTL_PERSIST_WAL => {
            let requested = unsafe { *(argument as *mut c_int) };
            if requested >= 0 {
                state.persist_wal = requested != 0;
            }
            unsafe {
                *(argument as *mut c_int) = c_int::from(state.persist_wal);
            }
        }
        ffi::SQLITE_FCNTL_HAS_MOVED => {
            let moved = if state.deleted {
                false
            } else {
                let mut directory = match root() {
                    Ok(root) => root,
                    Err(e) => return e,
                };
                match directory.info(paths::relative(&state.path), deadline()) {
                    Ok(info) => info.inode != state.inode,
                    Err(FileError::NotFound) => true,
                    Err(error) => return file_error(error, ffi::SQLITE_IOERR_FSTAT),
                }
            };
            unsafe {
                *(argument as *mut c_int) = c_int::from(moved);
            }
        }
        ffi::SQLITE_FCNTL_VFSNAME => {
            let name = unsafe { ffi::sqlite3_malloc(VFS_NAME.len() as c_int) } as *mut c_char;
            if name.is_null() {
                return ffi::SQLITE_NOMEM;
            }
            unsafe {
                ptr::copy_nonoverlapping(VFS_NAME.as_ptr(), name as *mut u8, VFS_NAME.len());
                *(argument as *mut *mut c_char) = name;
            }
        }
        _ => return ffi::SQLITE_NOTFOUND,
    }
    ffi::SQLITE_OK
}

unsafe extern "C" fn file_sector_size(_: *mut ffi::sqlite3_file) -> c_int {
    // SQLite's own conservative fallback, including its standard Unix VFS.
    // No atomic-sector or powersafe-write capability is asserted.
    4096
}
unsafe extern "C" fn file_characteristics(_: *mut ffi::sqlite3_file) -> c_int {
    0
}

unsafe extern "C" fn shm_map(
    file: *mut ffi::sqlite3_file,
    index: c_int,
    bytes: c_int,
    extend: c_int,
    output: *mut *mut c_void,
) -> c_int {
    if output.is_null() {
        return ffi::SQLITE_IOERR_SHMMAP;
    }
    unsafe {
        *output = ptr::null_mut();
    }
    let (Ok(index), Ok(bytes)) = (u32::try_from(index), u32::try_from(bytes)) else {
        return ffi::SQLITE_IOERR_SHMSIZE;
    };
    if index >= fs::MAX_SHARED_REGIONS
        || bytes == 0
        || bytes % 4096 != 0
        || bytes > fs::MAX_SHARED_REGION_BYTES
    {
        return ffi::SQLITE_IOERR_SHMSIZE;
    }
    let mut file = match unsafe { open_state(file) } {
        Ok(file) => file,
        Err(e) => return e,
    };
    if file.shm_size.is_some_and(|size| size != bytes) {
        return ffi::SQLITE_IOERR_SHMSIZE;
    }
    if let Some(page) = file.pages.iter().find(|page| page.index == index) {
        unsafe {
            *output = page.mapping.address() as *mut c_void;
        }
        return if file.shm_readonly {
            ffi::SQLITE_READONLY
        } else {
            ffi::SQLITE_OK
        };
    }
    file.shm_size = Some(bytes);
    // A valid region request can attach before a later page allocation fails.
    // Always release the attempted attachment on unmap/close; release_shared is
    // idempotent when the server could not establish it.
    file.shm_attached = true;
    let region = match file
        .file
        .shared_region(index, bytes, extend != 0, deadline())
    {
        Ok(region) => {
            file.shm_attached = true;
            region
        }
        Err(FileError::NotFound) => {
            // The owner is attached even when the requested page is absent.
            file.shm_attached = true;
            return if file.shm_readonly {
                ffi::SQLITE_READONLY_CANTINIT
            } else {
                ffi::SQLITE_OK
            };
        }
        Err(FileError::Denied) if file.shm_readonly => {
            // A readonly initial attempt attaches an empty coordination group,
            // granting no writable Memory but allowing WAL_READ_LOCK(0).
            file.shm_attached = true;
            return ffi::SQLITE_READONLY_CANTINIT;
        }
        Err(error) => return file_error(error, ffi::SQLITE_IOERR_SHMMAP),
    };
    if file
        .shm_generation
        .is_some_and(|generation| generation != region.generation)
        || (file.shared_write && !region.writable)
    {
        return ffi::SQLITE_IOERR_SHMMAP;
    }
    file.shm_generation = Some(region.generation);
    file.shm_readonly |= !region.writable;
    if file.pages.try_reserve(1).is_err() {
        return ffi::SQLITE_IOERR_NOMEM;
    }
    let permissions = vm::READ | if file.shm_readonly { 0 } else { vm::WRITE };
    let mapping = match region.memory.map(0, u64::from(bytes), permissions) {
        Ok(mapping) => mapping,
        Err(_) => return ffi::SQLITE_IOERR_SHMMAP,
    };
    unsafe {
        *output = mapping.address() as *mut c_void;
    }
    file.pages.push(SharedPage {
        index,
        mapping,
        _memory: region.memory,
    });
    if file.shm_readonly {
        ffi::SQLITE_READONLY
    } else {
        ffi::SQLITE_OK
    }
}

unsafe extern "C" fn shm_lock(
    file: *mut ffi::sqlite3_file,
    offset: c_int,
    count: c_int,
    flags: c_int,
) -> c_int {
    let (Ok(offset), Ok(count)) = (usize::try_from(offset), usize::try_from(count)) else {
        return ffi::SQLITE_IOERR_SHMLOCK;
    };
    let Some(end) = offset
        .checked_add(count)
        .filter(|&end| count != 0 && end <= locks::WAL_SLOTS)
    else {
        return ffi::SQLITE_IOERR_SHMLOCK;
    };
    let shared = flags & ffi::SQLITE_SHM_SHARED != 0;
    let lock = flags & ffi::SQLITE_SHM_LOCK != 0;
    let expected = (if shared {
        ffi::SQLITE_SHM_SHARED
    } else {
        ffi::SQLITE_SHM_EXCLUSIVE
    }) | if lock {
        ffi::SQLITE_SHM_LOCK
    } else {
        ffi::SQLITE_SHM_UNLOCK
    };
    if flags != expected || (shared && count != 1) {
        return ffi::SQLITE_IOERR_SHMLOCK;
    }
    let mut file = match unsafe { open_state(file) } {
        Ok(file) => file,
        Err(e) => return e,
    };
    if lock && !file.shm_attached {
        return ffi::SQLITE_IOERR_SHMLOCK;
    }
    if lock && !shared && file.shm_readonly {
        return ffi::SQLITE_READONLY_CANTLOCK;
    }
    let mut slots = file.shm_locks;
    for slot in &mut slots[offset..end] {
        *slot = if lock {
            Some(if shared {
                LockMode::Shared
            } else {
                LockMode::Exclusive
            })
        } else {
            None
        };
    }
    match file
        .file
        .set_locks(fs::lock_domain::SHARED, &locks::wal(&slots), deadline())
    {
        Ok(()) => {
            file.shm_locks = slots;
            ffi::SQLITE_OK
        }
        Err(error) => file_error(error, ffi::SQLITE_IOERR_SHMLOCK),
    }
}
unsafe extern "C" fn shm_barrier(_: *mut ffi::sqlite3_file) {
    fence(Ordering::SeqCst);
}
unsafe extern "C" fn shm_unmap(file: *mut ffi::sqlite3_file, _: c_int) -> c_int {
    let mut file = match unsafe { open_state(file) } {
        Ok(file) => file,
        Err(e) => return e,
    };
    unmap_shared(&mut file)
}
unsafe extern "C" fn file_fetch(
    _: *mut ffi::sqlite3_file,
    _: i64,
    _: c_int,
    output: *mut *mut c_void,
) -> c_int {
    if output.is_null() {
        return ffi::SQLITE_IOERR_MMAP;
    }
    unsafe {
        *output = ptr::null_mut();
    }
    ffi::SQLITE_OK
}
unsafe extern "C" fn file_unfetch(
    _: *mut ffi::sqlite3_file,
    _: i64,
    pointer: *mut c_void,
) -> c_int {
    if pointer.is_null() {
        ffi::SQLITE_OK
    } else {
        ffi::SQLITE_IOERR_MMAP
    }
}

unsafe extern "C" fn vfs_delete(
    _: *mut ffi::sqlite3_vfs,
    name: *const c_char,
    sync: c_int,
) -> c_int {
    if name.is_null() {
        return ffi::SQLITE_IOERR_DELETE;
    }
    let path = match canonical(unsafe { CStr::from_ptr(name) }) {
        Ok(path) => path,
        Err(e) => return e,
    };
    let mut directory = match root() {
        Ok(root) => root,
        Err(e) => return e,
    };
    match directory.remove(paths::relative(&path), deadline()) {
        Ok(()) => {}
        Err(FileError::NotFound) => return ffi::SQLITE_IOERR_DELETE_NOENT,
        Err(e) => return file_error(e, ffi::SQLITE_IOERR_DELETE),
    }
    if sync != 0 {
        if let Err(e) = directory.sync(deadline()) {
            return file_error(e, ffi::SQLITE_IOERR_DIR_FSYNC);
        }
    }
    ffi::SQLITE_OK
}
unsafe extern "C" fn vfs_access(
    _: *mut ffi::sqlite3_vfs,
    name: *const c_char,
    flags: c_int,
    output: *mut c_int,
) -> c_int {
    if name.is_null() || output.is_null() {
        return ffi::SQLITE_IOERR_ACCESS;
    }
    unsafe {
        *output = 0;
    }
    let path = match canonical(unsafe { CStr::from_ptr(name) }) {
        Ok(path) => path,
        Err(e) => return e,
    };
    let mut directory = match root() {
        Ok(root) => root,
        Err(e) => return e,
    };
    let result = match flags {
        ffi::SQLITE_ACCESS_EXISTS => directory
            .info(paths::relative(&path), deadline())
            .map(|_| ()),
        ffi::SQLITE_ACCESS_READ | ffi::SQLITE_ACCESS_READWRITE => {
            let writable = flags == ffi::SQLITE_ACCESS_READWRITE;
            match directory.info(paths::relative(&path), deadline()) {
                Ok(info) if info.is_directory() => directory
                    .open_directory(paths::relative(&path), writable, deadline())
                    .map(drop),
                Ok(_) => {
                    let mode =
                        fs::open_flags::READ | if writable { fs::open_flags::WRITE } else { 0 };
                    directory
                        .open(paths::relative(&path), mode, deadline())
                        .map(drop)
                }
                Err(error) => Err(error),
            }
        }
        _ => return ffi::SQLITE_IOERR_ACCESS,
    };
    match result {
        Ok(()) => {
            unsafe {
                *output = 1;
            }
            ffi::SQLITE_OK
        }
        Err(FileError::NotFound | FileError::Denied) => ffi::SQLITE_OK,
        Err(e) => file_error(e, ffi::SQLITE_IOERR_ACCESS),
    }
}
unsafe extern "C" fn vfs_full_path(
    _: *mut ffi::sqlite3_vfs,
    name: *const c_char,
    capacity: c_int,
    output: *mut c_char,
) -> c_int {
    if name.is_null() || output.is_null() || capacity <= 0 {
        return ffi::SQLITE_CANTOPEN;
    }
    unsafe {
        *output = 0;
    }
    let path = match canonical(unsafe { CStr::from_ptr(name) }) {
        Ok(path) => path,
        Err(e) => return e,
    };
    if path.len() >= capacity as usize {
        return ffi::SQLITE_CANTOPEN;
    }
    unsafe {
        ptr::copy_nonoverlapping(path.as_ptr(), output as *mut u8, path.len());
        *output.add(path.len()) = 0;
    }
    ffi::SQLITE_OK
}
unsafe extern "C" fn vfs_random(
    _: *mut ffi::sqlite3_vfs,
    count: c_int,
    output: *mut c_char,
) -> c_int {
    if count <= 0 || output.is_null() {
        return 0;
    }
    // SQLite may supply fresh C storage. The shared, CPU-tested raw-output
    // routine initializes it before forming any Rust slice.
    if unsafe { dross_random_bytes(output.cast(), count as usize) } != 0 {
        // SQLite's randomness callback cannot propagate an error. Never let it
        // continue using a PRNG initialized with fabricated/zero entropy.
        std::process::abort();
    }
    count
}
unsafe extern "C" fn vfs_sleep(_: *mut ffi::sqlite3_vfs, micros: c_int) -> c_int {
    if micros <= 0 {
        return 0;
    }
    let start = sys::clock();
    std::thread::sleep(std::time::Duration::from_micros(micros as u64));
    ((sys::clock().saturating_sub(start).saturating_add(999) / 1000).min(c_int::MAX as u64))
        as c_int
}
unsafe extern "C" fn vfs_time_int(_: *mut ffi::sqlite3_vfs, output: *mut i64) -> c_int {
    if output.is_null() {
        return ffi::SQLITE_ERROR;
    }
    match julian_millis() {
        Some(time) => {
            unsafe {
                *output = time;
            }
            ffi::SQLITE_OK
        }
        None => ffi::SQLITE_ERROR,
    }
}
unsafe extern "C" fn vfs_time(_: *mut ffi::sqlite3_vfs, output: *mut f64) -> c_int {
    if output.is_null() {
        return ffi::SQLITE_ERROR;
    }
    match julian_millis() {
        Some(time) => {
            unsafe {
                *output = time as f64 / 86_400_000.0;
            }
            ffi::SQLITE_OK
        }
        None => ffi::SQLITE_ERROR,
    }
}
unsafe fn copy_message(output: *mut c_char, capacity: c_int, message: &[u8]) {
    if output.is_null() || capacity <= 0 {
        return;
    }
    let length = message.len().min(capacity as usize - 1);
    unsafe {
        ptr::copy_nonoverlapping(message.as_ptr(), output as *mut u8, length);
        *output.add(length) = 0;
    }
}
unsafe extern "C" fn vfs_dl_open(_: *mut ffi::sqlite3_vfs, _: *const c_char) -> *mut c_void {
    ptr::null_mut()
}
unsafe extern "C" fn vfs_dl_error(_: *mut ffi::sqlite3_vfs, capacity: c_int, output: *mut c_char) {
    unsafe {
        copy_message(
            output,
            capacity,
            b"native SQLite has no delegated dynamic module loader",
        );
    }
}
unsafe extern "C" fn vfs_dl_sym(
    _: *mut ffi::sqlite3_vfs,
    _: *mut c_void,
    _: *const c_char,
) -> Option<unsafe extern "C" fn(*mut ffi::sqlite3_vfs, *mut c_void, *const c_char)> {
    // Match the pinned bundled binding's opaque entry-pointer spelling. Only a
    // null pointer is returned; no mismatched entry is created or invoked.
    None
}
unsafe extern "C" fn vfs_dl_close(_: *mut ffi::sqlite3_vfs, _: *mut c_void) {}
unsafe extern "C" fn vfs_last_error(
    _: *mut ffi::sqlite3_vfs,
    capacity: c_int,
    output: *mut c_char,
) -> c_int {
    unsafe {
        copy_message(
            output,
            capacity,
            b"native capability filesystem operation failed",
        );
    }
    0 // There is no process-global Unix errno for this filesystem protocol.
}

static IO_METHODS: ffi::sqlite3_io_methods = ffi::sqlite3_io_methods {
    iVersion: 3,
    xClose: Some(file_close),
    xRead: Some(file_read),
    xWrite: Some(file_write),
    xTruncate: Some(file_truncate),
    xSync: Some(file_sync),
    xFileSize: Some(file_size),
    xLock: Some(file_lock),
    xUnlock: Some(file_unlock),
    xCheckReservedLock: Some(file_reserved),
    xFileControl: Some(file_control),
    xSectorSize: Some(file_sector_size),
    xDeviceCharacteristics: Some(file_characteristics),
    xShmMap: Some(shm_map),
    xShmLock: Some(shm_lock),
    xShmBarrier: Some(shm_barrier),
    xShmUnmap: Some(shm_unmap),
    xFetch: Some(file_fetch),
    xUnfetch: Some(file_unfetch),
};

struct StaticVfs(UnsafeCell<ffi::sqlite3_vfs>);
// SAFETY: SQLite serializes VFS registration/list mutation with its pthread
// mutex. Method pointers/metadata stay immutable; callbacks use owned mutexes.
unsafe impl Sync for StaticVfs {}
static VFS: StaticVfs = StaticVfs(UnsafeCell::new(ffi::sqlite3_vfs {
    iVersion: 2,
    szOsFile: std::mem::size_of::<NativeFile>() as c_int,
    mxPathname: paths::MAX_PATH as c_int,
    pNext: ptr::null_mut(),
    zName: VFS_NAME.as_ptr() as *const c_char,
    pAppData: ptr::null_mut(),
    xOpen: Some(vfs_open),
    xDelete: Some(vfs_delete),
    xAccess: Some(vfs_access),
    xFullPathname: Some(vfs_full_path),
    xDlOpen: Some(vfs_dl_open),
    xDlError: Some(vfs_dl_error),
    xDlSym: Some(vfs_dl_sym),
    xDlClose: Some(vfs_dl_close),
    xRandomness: Some(vfs_random),
    xSleep: Some(vfs_sleep),
    xCurrentTime: Some(vfs_time),
    xGetLastError: Some(vfs_last_error),
    xCurrentTimeInt64: Some(vfs_time_int),
    xSetSystemCall: None,
    xGetSystemCall: None,
    xNextSystemCall: None,
}));

#[unsafe(no_mangle)]
pub extern "C" fn sqlite3_os_init() -> c_int {
    if BACKEND.get().is_none() {
        return ffi::SQLITE_CANTOPEN;
    }
    unsafe { ffi::sqlite3_vfs_register(VFS.0.get(), 1) }
}
#[unsafe(no_mangle)]
pub extern "C" fn sqlite3_os_end() -> c_int {
    unsafe { ffi::sqlite3_vfs_unregister(VFS.0.get()) }
}
