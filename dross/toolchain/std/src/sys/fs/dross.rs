//! Files below the directory capability delegated as `files`.
pub use crate::sys::fs::common::Dir;
use crate::sys::{
    pal::unsupported,
    time::{SystemTime, UNIX_EPOCH},
};
use crate::{
    ffi::OsString,
    fmt,
    fs::TryLockError,
    io::{self, BorrowedCursor, IoSlice, IoSliceMut, SeekFrom},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

unsafe extern "C" {
    fn dross_host_file_open(path: *const u8, len: usize, flags: u32, out: *mut usize) -> i32;
    fn dross_host_file_close(file: usize);
    fn dross_host_file_read(file: usize, bytes: *mut u8, len: usize) -> isize;
    fn dross_host_file_read_at(file: usize, bytes: *mut u8, len: usize, offset: u64) -> isize;
    fn dross_host_file_write(file: usize, bytes: *const u8, len: usize) -> isize;
    fn dross_host_file_seek(file: usize, kind: u32, offset: i64, out: *mut u64) -> i32;
    fn dross_host_file_op(file: usize, op: u32, arg: u64, out: *mut u64) -> i32;
    fn dross_host_path_op(
        op: u32,
        path: *const u8,
        len: usize,
        to: *const u8,
        to_len: usize,
        out: *mut u64,
    ) -> i32;
    fn dross_host_readlink(path: *const u8, len: usize, out: *mut u8, capacity: usize) -> isize;
    fn dross_host_readdir(
        path: *const u8,
        len: usize,
        context: *mut (),
        emit: extern "C" fn(*mut (), *const u8, usize, u32, u64),
    ) -> i32;
}
pub(crate) fn error(code: i32) -> io::Error {
    use io::ErrorKind::*;
    match code {
        1 => NotFound,
        2 => AlreadyExists,
        3 => PermissionDenied,
        4 => NotADirectory,
        5 => IsADirectory,
        6 => DirectoryNotEmpty,
        7 => StorageFull,
        8 => InvalidInput,
        9 => OutOfMemory,
        11 => Unsupported,
        13 => WouldBlock,
        14 => TimedOut,
        // Distinguish an invalid read/write mode from filesystem permissions.
        12 => return io::Error::from_raw_os_error(9), // EBADF
        _ => Other,
    }
    .into()
}
fn result(code: i32) -> io::Result<()> {
    if code == 0 { Ok(()) } else { Err(error(code)) }
}
fn count(n: isize) -> io::Result<usize> {
    if n < 0 {
        Err(error(-n as i32))
    } else {
        Ok(n as usize)
    }
}
fn native_path(path: &Path) -> io::Result<String> {
    let path = crate::sys::paths::resolve(path)?;
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(part) => {
                parts.push(part.to_str().ok_or(io::ErrorKind::InvalidInput)?)
            }
            // Do not lexically collapse a non-directory or a symlink followed by `..`.
            Component::ParentDir | Component::Prefix(_) => {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
    }
    let path = parts.join("/");
    if path.contains('\0') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(path)
}
fn path_op(op: u32, path: &Path, to: Option<&Path>) -> io::Result<[u64; 5]> {
    let path = native_path(path)?;
    let to = to.map(native_path).transpose()?.unwrap_or_default();
    let mut out = [0; 5];
    result(unsafe {
        dross_host_path_op(
            op,
            path.as_ptr(),
            path.len(),
            to.as_ptr(),
            to.len(),
            out.as_mut_ptr(),
        )
    })?;
    Ok(out)
}
#[derive(Clone, Debug)]
pub struct FileAttr([u64; 5]);
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePermissions(u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileType(u32);
#[derive(Clone, Copy, Debug, Default)]
pub struct FileTimes {
    accessed: Option<SystemTime>,
    modified: Option<SystemTime>,
}
impl FileTimes {
    fn arguments(self) -> io::Result<[u64; 3]> {
        let mut args = [0; 3];
        for (index, time) in [self.accessed, self.modified].into_iter().enumerate() {
            if let Some(time) = time {
                args[index] = time
                    .sub_time(&UNIX_EPOCH)
                    .ok()
                    .and_then(|d| d.as_nanos().try_into().ok())
                    .ok_or(io::ErrorKind::InvalidInput)?;
                args[2] |= 1 << index;
            }
        }
        Ok(args)
    }
    pub fn set_accessed(&mut self, value: SystemTime) {
        self.accessed = Some(value);
    }
    pub fn set_modified(&mut self, value: SystemTime) {
        self.modified = Some(value);
    }
}
impl FileAttr {
    pub fn size(&self) -> u64 {
        self.0[1]
    }
    pub fn perm(&self) -> FilePermissions {
        FilePermissions(self.0[3] as u32 & 0o777)
    }
    pub fn file_type(&self) -> FileType {
        FileType(self.0[3] as u32 & 0o170000)
    }
    pub fn modified(&self) -> io::Result<SystemTime> {
        UNIX_EPOCH
            .checked_add_duration(&crate::time::Duration::from_nanos(self.0[2]))
            .ok_or(io::ErrorKind::InvalidData.into())
    }
    pub fn accessed(&self) -> io::Result<SystemTime> {
        UNIX_EPOCH
            .checked_add_duration(&crate::time::Duration::from_nanos(self.0[4]))
            .ok_or(io::ErrorKind::InvalidData.into())
    }
    pub fn created(&self) -> io::Result<SystemTime> {
        unsupported()
    }
}
impl FilePermissions {
    pub fn readonly(&self) -> bool {
        self.0 & 0o222 == 0
    }
    pub fn set_readonly(&mut self, readonly: bool) {
        if readonly {
            self.0 &= !0o222
        } else {
            self.0 |= 0o222
        }
    }
}
impl FileType {
    pub fn is_dir(&self) -> bool {
        self.0 == 0o040000
    }
    pub fn is_file(&self) -> bool {
        self.0 == 0o100000
    }
    pub fn is_symlink(&self) -> bool {
        self.0 == 0o120000
    }
}
#[derive(Clone, Debug)]
pub struct OpenOptions {
    read: bool,
    write: bool,
    append: bool,
    truncate: bool,
    create: bool,
    create_new: bool,
}
impl OpenOptions {
    pub fn new() -> Self {
        Self {
            read: false,
            write: false,
            append: false,
            truncate: false,
            create: false,
            create_new: false,
        }
    }
    pub fn read(&mut self, value: bool) {
        self.read = value;
    }
    pub fn write(&mut self, value: bool) {
        self.write = value;
    }
    pub fn append(&mut self, value: bool) {
        self.append = value;
    }
    pub fn truncate(&mut self, value: bool) {
        self.truncate = value;
    }
    pub fn create(&mut self, value: bool) {
        self.create = value;
    }
    pub fn create_new(&mut self, value: bool) {
        self.create_new = value;
    }
}
#[derive(Debug)]
struct Inner(usize);
impl Drop for Inner {
    fn drop(&mut self) {
        unsafe { dross_host_file_close(self.0) };
    }
}
#[derive(Debug)]
pub struct File(Arc<Inner>);
impl File {
    pub(crate) fn description_id(&self) -> usize {
        self.0.0
    }

    pub fn open(path: &Path, opts: &OpenOptions) -> io::Result<Self> {
        let writing = opts.write || opts.append;
        if !opts.read && !writing
            || !writing && (opts.create || opts.create_new || opts.truncate)
            || opts.append && opts.truncate && !opts.create_new
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let path = native_path(path)?;
        let flags = u32::from(opts.read)
            | u32::from(writing) << 1
            | u32::from(opts.create || opts.create_new) << 2
            | u32::from(opts.truncate && !opts.create_new) << 3
            | u32::from(opts.create_new) << 4
            | u32::from(opts.append) << 6;
        let mut file = 0;
        result(unsafe { dross_host_file_open(path.as_ptr(), path.len(), flags, &mut file) })?;
        Ok(Self(Arc::new(Inner(file))))
    }
    fn op(&self, op: u32, arg: u64) -> io::Result<[u64; 5]> {
        let mut out = [0; 5];
        result(unsafe { dross_host_file_op(self.0.0, op, arg, out.as_mut_ptr()) })?;
        Ok(out)
    }
    pub fn file_attr(&self) -> io::Result<FileAttr> {
        Ok(FileAttr(self.op(4, 0)?))
    }
    pub fn fsync(&self) -> io::Result<()> {
        self.op(1, 0).map(|_| ())
    }
    pub fn datasync(&self) -> io::Result<()> {
        self.fsync()
    }
    pub fn truncate(&self, size: u64) -> io::Result<()> {
        self.op(2, size).map(|_| ())
    }
    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        count(unsafe { dross_host_file_read(self.0.0, buf.as_mut_ptr(), buf.len()) })
    }
    pub fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        count(unsafe { dross_host_file_read_at(self.0.0, buf.as_mut_ptr(), buf.len(), offset) })
    }
    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        count(unsafe { dross_host_file_write(self.0.0, buf.as_ptr(), buf.len()) })
    }
    pub fn read_buf(&self, mut cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        let n = self.read(cursor.ensure_init())?;
        cursor.advance_checked(n);
        Ok(())
    }
    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        self.read(
            bufs.iter_mut()
                .find(|b| !b.is_empty())
                .map_or(&mut [], |b| &mut **b),
        )
    }
    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        self.write(bufs.iter().find(|b| !b.is_empty()).map_or(&[], |b| &**b))
    }
    pub fn is_read_vectored(&self) -> bool {
        false
    }
    pub fn is_write_vectored(&self) -> bool {
        false
    }
    pub fn flush(&self) -> io::Result<()> {
        Ok(())
    }
    pub fn seek(&self, pos: SeekFrom) -> io::Result<u64> {
        let (kind, offset) = match pos {
            SeekFrom::Start(n) => (0, n as i64),
            SeekFrom::Current(n) => (1, n),
            SeekFrom::End(n) => (2, n),
        };
        let mut out = 0;
        result(unsafe { dross_host_file_seek(self.0.0, kind, offset, &mut out) })?;
        Ok(out)
    }
    pub fn tell(&self) -> io::Result<u64> {
        self.seek(SeekFrom::Current(0))
    }
    pub fn size(&self) -> Option<io::Result<u64>> {
        Some(self.file_attr().map(|attr| attr.size()))
    }
    pub fn duplicate(&self) -> io::Result<Self> {
        Ok(Self(self.0.clone()))
    }
    pub fn set_permissions(&self, perm: FilePermissions) -> io::Result<()> {
        self.op(3, perm.0 as u64).map(|_| ())
    }
    pub fn set_times(&self, times: FileTimes) -> io::Result<()> {
        let mut args = times.arguments()?;
        let flags = args[2];
        if flags == 0 {
            return Ok(());
        }
        result(unsafe { dross_host_file_op(self.0.0, 5, flags, args.as_mut_ptr()) })
    }
    fn acquire(&self, mode: u64) -> io::Result<()> {
        let mut delay = crate::time::Duration::from_millis(1);
        loop {
            match self.op(6, mode) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    crate::thread::sleep(delay);
                    delay = (delay * 2).min(crate::time::Duration::from_millis(32));
                }
                result => return result.map(|_| ()),
            }
        }
    }
    pub fn lock(&self) -> io::Result<()> {
        self.acquire(2)
    }
    pub fn lock_shared(&self) -> io::Result<()> {
        self.acquire(1)
    }
    pub fn unlock(&self) -> io::Result<()> {
        self.op(6, 0).map(|_| ())
    }
    fn try_acquire(&self, mode: u64) -> Result<(), TryLockError> {
        self.op(6, mode).map(|_| ()).map_err(|e| {
            if e.kind() == io::ErrorKind::WouldBlock {
                TryLockError::WouldBlock
            } else {
                TryLockError::Error(e)
            }
        })
    }
    pub fn try_lock(&self) -> Result<(), TryLockError> {
        self.try_acquire(2)
    }
    pub fn try_lock_shared(&self) -> Result<(), TryLockError> {
        self.try_acquire(1)
    }
}
#[derive(Debug)]
pub struct DirBuilder;
impl DirBuilder {
    pub fn new() -> Self {
        Self
    }
    pub fn mkdir(&self, p: &Path) -> io::Result<()> {
        path_op(1, p, None).map(|_| ())
    }
}
#[derive(Debug)]
pub struct ReadDir(crate::vec::IntoIter<io::Result<DirEntry>>);
impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next()
    }
}
#[derive(Debug)]
pub struct DirEntry {
    path: PathBuf,
    mode: u32,
}
impl DirEntry {
    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }
    pub fn file_name(&self) -> OsString {
        self.path.file_name().unwrap().to_os_string()
    }
    pub fn metadata(&self) -> io::Result<FileAttr> {
        lstat(&self.path)
    }
    pub fn file_type(&self) -> io::Result<FileType> {
        Ok(FileType(self.mode & 0o170000))
    }
}
pub fn readdir(path: &Path) -> io::Result<ReadDir> {
    struct Listing {
        base: PathBuf,
        entries: Vec<io::Result<DirEntry>>,
    }
    extern "C" fn emit(context: *mut (), name: *const u8, len: usize, mode: u32, _: u64) {
        let listing = unsafe { &mut *context.cast::<Listing>() };
        let bytes = unsafe { crate::slice::from_raw_parts(name, len) };
        let entry = crate::str::from_utf8(bytes)
            .map(|name| DirEntry {
                path: listing.base.join(name),
                mode,
            })
            .map_err(|_| io::ErrorKind::InvalidData.into());
        listing.entries.push(entry);
    }
    let native = native_path(path)?;
    let mut listing = Listing {
        base: path.to_path_buf(),
        entries: Vec::new(),
    };
    result(unsafe {
        dross_host_readdir(
            native.as_ptr(),
            native.len(),
            (&mut listing as *mut Listing).cast(),
            emit,
        )
    })?;
    Ok(ReadDir(listing.entries.into_iter()))
}
pub fn stat(path: &Path) -> io::Result<FileAttr> {
    Ok(FileAttr(path_op(5, path, None)?))
}
pub fn lstat(path: &Path) -> io::Result<FileAttr> {
    Ok(FileAttr(path_op(7, path, None)?))
}
pub fn unlink(path: &Path) -> io::Result<()> {
    path_op(9, path, None).map(|_| ())
}
pub fn rmdir(path: &Path) -> io::Result<()> {
    path_op(10, path, None).map(|_| ())
}
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    path_op(3, from, Some(to)).map(|_| ())
}
pub fn exists(path: &Path) -> io::Result<bool> {
    match stat(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}
pub fn set_perm(path: &Path, perm: FilePermissions) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true);
    File::open(path, &opts)?.set_permissions(perm)
}
pub fn set_perm_nofollow(path: &Path, perm: FilePermissions) -> io::Result<()> {
    set_perm(path, perm)
}
pub fn set_times(path: &Path, times: FileTimes) -> io::Result<()> {
    set_path_times(11, path, times)
}
pub fn set_times_nofollow(path: &Path, times: FileTimes) -> io::Result<()> {
    set_path_times(12, path, times)
}
fn set_path_times(op: u32, path: &Path, times: FileTimes) -> io::Result<()> {
    let path = native_path(path)?;
    let mut args = times.arguments()?;
    result(unsafe {
        dross_host_path_op(op, path.as_ptr(), path.len(), b"".as_ptr(), 0, args.as_mut_ptr())
    })
}
pub fn readlink(path: &Path) -> io::Result<PathBuf> {
    let path = native_path(path)?;
    let mut bytes = vec![0; 4096];
    let size = count(unsafe {
        dross_host_readlink(path.as_ptr(), path.len(), bytes.as_mut_ptr(), bytes.len())
    })?;
    bytes.truncate(size);
    Ok(PathBuf::from(unsafe {
        OsString::from_encoded_bytes_unchecked(bytes)
    }))
}
pub fn symlink(target: &Path, name: &Path) -> io::Result<()> {
    let name = native_path(name)?;
    let target = target.as_os_str().as_encoded_bytes();
    let mut out = [0; 5];
    result(unsafe {
        dross_host_path_op(
            8,
            name.as_ptr(),
            name.len(),
            target.as_ptr(),
            target.len(),
            out.as_mut_ptr(),
        )
    })
}
pub fn link(from: &Path, to: &Path) -> io::Result<()> {
    path_op(6, from, Some(to)).map(|_| ())
}
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    stat(path)?;
    Ok(Path::new("/").join(native_path(path)?))
}
pub fn copy(from: &Path, to: &Path) -> io::Result<u64> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    let source = File::open(from, &opts)?;
    let source_info = source.file_attr()?;
    if !source_info.file_type().is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut opts = OpenOptions::new();
    opts.write(true);
    opts.create(true);
    let target = File::open(to, &opts)?;
    // Compare the opened objects before truncating; names can alias or change.
    if source_info.0[0] == target.file_attr()?.0[0] {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    target.truncate(0)?;
    let mut buffer = [0; 8192];
    let mut copied = 0;
    loop {
        let n = source.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        let mut written = 0;
        while written < n {
            let m = target.write(&buffer[written..n])?;
            if m == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            written += m;
        }
        copied += n as u64;
    }
    target.set_permissions(source_info.perm())?;
    Ok(copied)
}
pub fn remove_dir_all(path: &Path) -> io::Result<()> {
    path_op(4, path, None).map(|_| ())
}
