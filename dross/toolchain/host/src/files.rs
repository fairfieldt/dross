//! Private pointers identify open descriptions only within this process.
use alloc::{boxed::Box, format, string::String, sync::Arc, vec::Vec};
use core::slice;
use dross_rt::{
    deadline::Deadline,
    owned::OwnedHandle,
    protocol::filesystem::{self as fs, FileError},
    sync::Mutex,
};
static ROOT: Mutex<Option<fs::Directory>> = Mutex::new(None);
static PENDING: dross_rt::Lock<Option<dross_rt::Handle>> = dross_rt::Lock::new(None);
static AVAILABLE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// Files the system picker gave this process (oscar_file_chooser), by the path std opens them at, `picked/N/NAME`
/// (`/picked/N/NAME` to the program), with whether it may write them. Every open of a path shares the one file, so its
/// replies are read by one client at a time; nothing else is reachable under `picked/`.
static PICKED: Mutex<Vec<(String, Arc<Mutex<fs::File>>, bool)>> = Mutex::new(Vec::new());
const PICKED_PREFIX: &str = "picked/";
pub fn initialize(handle: dross_rt::Handle) {
    PENDING.with(|slot| *slot = Some(handle));
    AVAILABLE.store(true, core::sync::atomic::Ordering::Release);
}
pub fn available() -> bool {
    AVAILABLE.load(core::sync::atomic::Ordering::Acquire)
}
/// A file call waits as long as the file service is there: a disk can take seconds to answer (a QEMU flush on a busy
/// host took 4.95 s, results/sqlite-lock-x86vm), and a service that has gone closes the channel, which ends the call.
pub(crate) fn deadline() -> Deadline {
    Deadline::FOREVER
}
pub(crate) fn error(error: FileError) -> i32 {
    match error {
        FileError::NotFound => 1,
        FileError::Exists => 2,
        FileError::Denied => 3,
        FileError::NotDirectory => 4,
        FileError::IsDirectory => 5,
        FileError::NotEmpty => 6,
        FileError::NoSpace => 7,
        FileError::Invalid => 8,
        FileError::Busy => 13,
        FileError::TimedOut => 14,
        FileError::Limit | FileError::TooLarge => 9,
        _ => 10,
    }
}
fn root_client<T>(
    f: impl FnOnce(&mut fs::Directory) -> Result<T, FileError>,
) -> Result<T, FileError> {
    let mut root = ROOT.lock();
    if root.is_none() {
        let handle = PENDING.with(Option::take).ok_or(FileError::Denied)?;
        // SAFETY: removing the runtime's pending entry transfers ownership here.
        *root = Some(fs::Directory::new(unsafe {
            OwnedHandle::from_raw(handle)
        })?);
    }
    f(root.as_mut().unwrap())
}
/// A fresh client of the delegated directory, with the same root and write ceiling.
pub fn connection(deadline: Deadline) -> Result<fs::Directory, FileError> {
    root_client(|root| root.open_directory("", true, deadline))
}
fn root<T>(f: impl FnOnce(&mut fs::Directory) -> Result<T, FileError>) -> Result<T, i32> {
    root_client(f).map_err(error)
}
/// Makes `file`, an endpoint the picker gave (PROTOCOL_FILE), readable at the path this returns, `/picked/N/NAME`, and
/// writable there if `writable`. `name` is its file name: one component, not hidden.
pub fn add_picked(file: OwnedHandle, name: &str, writable: bool) -> Result<String, FileError> {
    if name.is_empty() || name.starts_with('.') || name.contains('/') || name.contains('\0') || name.len() > 255 {
        return Err(FileError::Invalid);
    }
    let file = fs::File::new(file)?;
    let mut picked = PICKED.lock();
    let path = format!("{PICKED_PREFIX}{}/{name}", picked.len() + 1);
    picked.push((path.clone(), Arc::new(Mutex::new(file)), writable));
    Ok(format!("/{path}"))
}
/// A picked file at `path` (as std gives it, with no leading `/`): None for a path outside `picked/`, Err for one inside
/// it that isn't a picked file.
fn picked(path: &str) -> Option<Result<(Arc<Mutex<fs::File>>, bool), i32>> {
    path.starts_with(PICKED_PREFIX).then(|| {
        PICKED.lock().iter().find(|(at, ..)| at == path).map(|(_, file, writable)| (file.clone(), *writable)).ok_or(1)
    })
}
fn native_error(code: i32) -> dross_rt::Error {
    use dross_rt::Error::*;
    match code {
        1 => NotFound,
        3 => AccessDenied,
        8 => InvalidArgs,
        9 => NoMemory,
        _ => InvalidArgs,
    }
}
pub(crate) fn delegate() -> Result<OwnedHandle, dross_rt::Error> {
    root(|root| root.open_directory_endpoint("", true, deadline())).map_err(native_error)
}
pub(crate) fn check_directory(path: &str) -> Result<(), dross_rt::Error> {
    root(|root| {
        root.open_directory(path.trim_start_matches('/'), false, deadline())
            .map(drop)
    })
    .map_err(native_error)
}
pub(crate) fn executable(path: &str) -> Result<dross_rt::owned::Memory, dross_rt::Error> {
    use dross_rt::{abi::vm, owned::Memory};
    let mut file = root(|root| {
        root.open(
            path.trim_start_matches('/'),
            fs::open_flags::READ,
            deadline(),
        )
    })
    .map_err(native_error)?;
    let size = file
        .info(deadline())
        .map_err(|e| native_error(error(e)))?
        .size;
    if size == 0 || size > 512 << 20 {
        return Err(dross_rt::Error::BadElf);
    }
    let length = size.checked_add(4095).ok_or(dross_rt::Error::NoMemory)? & !4095;
    let memory = Memory::create(length, 0)?;
    let mapping = memory.map(0, length, vm::READ | vm::WRITE)?;
    let mut offset = 0;
    while offset < size {
        let part = file
            .read(offset, (size - offset).min(60 << 10) as usize, deadline())
            .map_err(|e| native_error(error(e)))?;
        if part.is_empty() || part.len() as u64 > size - offset {
            return Err(dross_rt::Error::BadElf);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                part.as_ptr(),
                mapping.as_mut_ptr().unwrap().add(offset as usize),
                part.len(),
            );
        }
        offset += part.len() as u64;
    }
    Ok(memory)
}
unsafe fn text<'a>(bytes: *const u8, len: usize) -> Result<&'a str, i32> {
    core::str::from_utf8(unsafe { slice::from_raw_parts(bytes, len) }).map_err(|_| 8)
}
const APPEND: u32 = 1 << 6; // Private std-to-host open flag.
struct Description {
    stream: Option<fs::File>,
    append: bool,
    file: Source,
    offset: u64,
    readable: bool,
    writable: bool,
}
/// An open description's file: its own, or a picked file it shares with every other open of that path.
enum Source {
    Own(fs::File),
    Picked(Arc<Mutex<fs::File>>),
}
impl Source {
    fn with<T>(&mut self, f: impl FnOnce(&mut fs::File) -> T) -> T {
        match self {
            Self::Own(file) => f(file),
            Self::Picked(file) => f(&mut file.lock()),
        }
    }
    fn read(&mut self, offset: u64, len: usize, deadline: Deadline) -> Result<Vec<u8>, FileError> {
        self.with(|file| file.read(offset, len, deadline))
    }
    fn write(&mut self, offset: u64, bytes: &[u8], deadline: Deadline) -> Result<usize, FileError> {
        self.with(|file| file.write(offset, bytes, deadline))
    }
    fn info(&mut self, deadline: Deadline) -> Result<fs::Info, FileError> {
        self.with(|file| file.info(deadline))
    }
    fn sync(&mut self, deadline: Deadline) -> Result<(), FileError> {
        self.with(|file| file.sync(deadline))
    }
    fn truncate(&mut self, size: u64, deadline: Deadline) -> Result<(), FileError> {
        self.with(|file| file.truncate(size, deadline))
    }
    fn set_permissions(&mut self, bits: u32, deadline: Deadline) -> Result<(), FileError> {
        self.with(|file| file.set_permissions(bits, deadline))
    }
}
unsafe fn file<'a>(id: usize) -> &'a Mutex<Description> {
    unsafe { &*(id as *const Mutex<Description>) }
}
unsafe fn info(out: *mut u64, value: fs::Info, with_accessed: bool) {
    if with_accessed {
        unsafe {
            *out.add(4) = value.accessed;
        }
    }
    unsafe { slice::from_raw_parts_mut(out, 4) }.copy_from_slice(&[
        value.inode,
        value.size,
        value.modified,
        u64::from(value.mode),
    ]);
}
/// Promote once under the open-description lock. Existing File clones immediately
/// switch to the service-owned cursor, even if a later spawn operation fails.
pub(crate) unsafe fn delegate_stdio(
    id: usize,
    access: u32,
) -> Result<OwnedHandle, dross_rt::Error> {
    let mut description = unsafe { file(id) }.lock();
    let rights = u32::from(description.readable) * fs::open_flags::READ
        | u32::from(description.writable) * fs::open_flags::WRITE;
    if access & !rights != 0 {
        return Err(dross_rt::Error::AccessDenied);
    }
    if description.stream.is_none() {
        let offset = description.offset;
        let append = description.append;
        let stream = description
            .file
            .with(|f| f.open_stream(rights, offset, append, deadline()))
            .map_err(service_error)?;
        description.stream = Some(stream);
    }
    description
        .stream
        .as_mut()
        .unwrap()
        .clone_stream(access, deadline())
        .map_err(service_error)
}

pub(crate) fn service_error(err: FileError) -> dross_rt::Error {
    native_error(error(err))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_file_open(
    path: *const u8,
    len: usize,
    flags: u32,
    out: *mut usize,
) -> i32 {
    let result = (|| {
        let path = unsafe { text(path, len) }?;
        let file = match picked(path) {
            // A picked file opens only as the picker gave it: never created, emptied or exclusive, and written only
            // where it was given for writing.
            Some(found) => {
                let (file, writable) = found?;
                let writing = flags & (fs::open_flags::WRITE | fs::open_flags::SHARED_WRITE) != 0;
                if flags & (fs::open_flags::CREATE | fs::open_flags::TRUNCATE | fs::open_flags::EXCLUSIVE) != 0 || writing && !writable {
                    return Err(3);
                }
                Source::Picked(file)
            }
            None => Source::Own(root(|root| root.open(path, flags & !APPEND, deadline()))?),
        };
        unsafe {
            *out = Box::into_raw(Box::new(Mutex::new(Description {
                stream: None,
                file,
                offset: 0,
                append: flags & APPEND != 0,
                readable: flags & fs::open_flags::READ != 0,
                writable: flags & fs::open_flags::WRITE != 0,
            }))) as usize
        };
        Ok(())
    })();
    result.err().unwrap_or(0)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_file_close(id: usize) {
    drop(unsafe { Box::from_raw(id as *mut Mutex<Description>) });
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_file_read(id: usize, bytes: *mut u8, len: usize) -> isize {
    let mut file = unsafe { file(id) }.lock();
    if !file.readable {
        return -12; // Private host ABI status: wrong open-description access mode.
    }
    let offset = file.offset;
    let result = match file.stream.as_mut() {
        Some(stream) => stream.read_stream(len, deadline()),
        None => file.file.read(offset, len, deadline()),
    };
    match result {
        Ok(data) => {
            if data.len() > len {
                return -10;
            }
            unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), bytes, data.len()) };
            if file.stream.is_none() {
                file.offset += data.len() as u64;
            }
            data.len() as isize
        }
        Err(e) => -error(e) as isize,
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_file_read_at(
    id: usize,
    bytes: *mut u8,
    len: usize,
    offset: u64,
) -> isize {
    if len == 0 {
        return 0;
    }
    let requested = len.min(60 << 10);
    if offset.checked_add(requested as u64).is_none() {
        return -8;
    }
    let mut file = unsafe { file(id) }.lock();
    if !file.readable {
        return -12;
    }
    // The delegated filesystem protocol already reads explicit offsets. Never
    // mutate Description::offset, including when a request returns an error.
    match file.file.read(offset, requested, deadline()) {
        Ok(data) if data.len() <= requested => {
            unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), bytes, data.len()) };
            data.len() as isize
        }
        Ok(_) => -10,
        Err(e) => -error(e) as isize,
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_file_write(id: usize, bytes: *const u8, len: usize) -> isize {
    let bytes = unsafe { slice::from_raw_parts(bytes, len) };
    let mut file = unsafe { file(id) }.lock();
    if !file.writable {
        return -12;
    }
    let offset = file.offset;
    if let Some(stream) = file.stream.as_mut() {
        return match stream.write_stream(bytes, deadline()) {
            Ok(n) => n as isize,
            Err(e) => -error(e) as isize,
        };
    }
    if file.append {
        return match file.file.with(|f| f.append(bytes, deadline())) {
            Ok((n, end)) => {
                file.offset = end;
                n as isize
            }
            Err(e) => -error(e) as isize,
        };
    }
    if offset
        .checked_add(len.min(fs::MAX_TRANSFER) as u64)
        .is_none()
    {
        return -8;
    }
    match file.file.write(offset, bytes, deadline()) {
        Ok(n) if n <= len => {
            file.offset += n as u64;
            n as isize
        }
        Ok(_) => -10,
        Err(e) => -error(e) as isize,
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_file_seek(id: usize, kind: u32, offset: i64, out: *mut u64) -> i32 {
    let mut file = unsafe { file(id) }.lock();
    let result = (|| {
        if let Some(stream) = file.stream.as_mut() {
            let position = stream
                .seek_stream(kind, offset, deadline())
                .map_err(error)?;
            unsafe {
                *out = position;
            }
            return Ok(());
        }
        let position = match kind {
            0 => offset as u64,
            1 => file.offset.checked_add_signed(offset).ok_or(8)?,
            2 => file
                .file
                .info(deadline())
                .map_err(error)?
                .size
                .checked_add_signed(offset)
                .ok_or(8)?,
            _ => return Err(8),
        };
        file.offset = position;
        unsafe { *out = position };
        Ok(())
    })();
    result.err().unwrap_or(0)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_file_op(id: usize, op: u32, arg: u64, out: *mut u64) -> i32 {
    let mut file = unsafe { file(id) }.lock();
    let result = match op {
        0 | 4 => file
            .file
            .info(deadline())
            .map(|value| unsafe { info(out, value, op == 4) }),
        1 => file.file.sync(deadline()),
        2 | 3 | 5 if !file.writable => return 3,
        2 => file.file.truncate(arg, deadline()),
        3 => file.file.set_permissions(arg as u32, deadline()),
        5 => {
            let times = unsafe { slice::from_raw_parts(out, 2) };
            file.file
                .with(|f| f.set_times(arg as u32, times[0], times[1], deadline()))
        }
        6 => {
            if (arg == 1 && !file.readable) || (arg == 2 && !file.writable) {
                return 3;
            }
            // Picked paths reopen one service endpoint, so they cannot own independent locks.
            let Source::Own(owner) = &mut file.file else {
                return 11;
            };
            let range = fs::LockRange {
                offset: 0,
                length: u64::MAX,
                mode: if arg == 2 {
                    fs::LockMode::Exclusive
                } else {
                    fs::LockMode::Shared
                },
            };
            let ranges = if arg == 0 {
                &[][..]
            } else {
                core::slice::from_ref(&range)
            };
            owner.set_locks(fs::lock_domain::FILE, ranges, deadline())
        }
        _ => return 8,
    };
    result.err().map(error).unwrap_or(0)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_path_op(
    op: u32,
    path: *const u8,
    len: usize,
    to: *const u8,
    to_len: usize,
    out: *mut u64,
) -> i32 {
    let result = (|| {
        let path = unsafe { text(path, len)? };
        if matches!(op, 11 | 12) {
            let args = unsafe { slice::from_raw_parts(out, 3) };
            let flags = args[2] as u32;
            if let Some(found) = picked(path) {
                let (file, writable) = found?;
                if !writable {
                    return Err(3);
                }
                return file.lock().set_times(flags, args[0], args[1], deadline()).map_err(error);
            }
            let flags = flags | if op == 12 { 4 } else { 0 };
            return root(|dir| dir.set_times(path, flags, args[0], args[1], deadline()));
        }
        if op == 8 {
            if picked(path).is_some() {
                return Err(3);
            }
            let target = unsafe { slice::from_raw_parts(to, to_len) };
            return root(|dir| dir.symlink(path, target, deadline()));
        }
        let to = unsafe { text(to, to_len)? };
        // A picked file can be looked at, not made, moved or removed; nor can anything else be under `picked/`.
        if let Some(found) = picked(path) {
            let (file, _) = found?;
            return match op {
                0 | 5 | 7 => file
                    .lock()
                    .info(deadline())
                    .map(|value| unsafe { info(out, value, op != 0) })
                    .map_err(error),
                _ => Err(3),
            };
        }
        if to.starts_with(PICKED_PREFIX) {
            return Err(3);
        }
        root(|root| match op {
            0 | 5 => root
                .info(path, deadline())
                .map(|value| unsafe { info(out, value, op == 5) }),
            1 => root.create_directory(path, deadline()),
            2 => root.remove(path, deadline()),
            3 => root.rename(path, to, deadline()),
            4 => root.remove_tree(path, deadline()),
            6 => root.hard_link(path, to, deadline()),
            9 | 10 => root.unlink(path, op == 10, deadline()),
            7 => root
                .link_info(path, deadline())
                .map(|value| unsafe { info(out, value, true) }),
            _ => Err(FileError::Invalid),
        })
    })();
    result.err().unwrap_or(0)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_readlink(
    path: *const u8,
    len: usize,
    out: *mut u8,
    capacity: usize,
) -> isize {
    let result = (|| {
        let path = unsafe { text(path, len) }?;
        if let Some(found) = picked(path) {
            found?;
            return Err(8); // A picked endpoint is an opened file.
        }
        let target = root(|root| root.read_link(path, deadline()))?;
        if target.len() > capacity {
            return Err(8);
        }
        unsafe { core::ptr::copy_nonoverlapping(target.as_ptr(), out, target.len()) };
        Ok(target.len() as isize)
    })();
    result.unwrap_or_else(|code| -(code as isize))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_readdir(
    path: *const u8,
    len: usize,
    context: *mut (),
    emit: extern "C" fn(*mut (), *const u8, usize, u32, u64),
) -> i32 {
    let result = (|| {
        let path = unsafe { text(path, len) }?;
        let mut directory = root(|root| root.open_directory(path, false, deadline()))?;
        let end = deadline();
        let mut cursor = 0;
        loop {
            let (entries, next) = directory.list(cursor, end).map_err(error)?;
            for entry in entries {
                emit(
                    context,
                    entry.name.as_ptr(),
                    entry.name.len(),
                    entry.mode,
                    entry.size,
                );
            }
            if next == 0 {
                break;
            }
            if next == cursor {
                return Err(10);
            }
            cursor = next;
        }
        Ok(())
    })();
    result.err().unwrap_or(0)
}
