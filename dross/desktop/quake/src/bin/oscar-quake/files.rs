//! The engine's directories, for `platform/native.c`: stat, listing, mkdir and rename in the folder the launcher
//! grants as `files`, through std::fs. Its streams are the native runtime's, over the same folder.
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    io::ErrorKind,
    path::Path,
};

fn errno(error: std::io::Error) -> c_int {
    match error.kind() {
        ErrorKind::NotFound => 2,           // ENOENT
        ErrorKind::PermissionDenied => 13,  // EACCES
        ErrorKind::AlreadyExists => 17,     // EEXIST
        ErrorKind::NotADirectory => 20,     // ENOTDIR
        ErrorKind::IsADirectory => 21,      // EISDIR
        ErrorKind::InvalidInput => 22,      // EINVAL
        ErrorKind::StorageFull => 28,       // ENOSPC
        ErrorKind::ReadOnlyFilesystem => 30, // EROFS
        ErrorKind::DirectoryNotEmpty => 39, // ENOTEMPTY
        ErrorKind::Unsupported => 38,       // ENOSYS
        _ => 5,                             // EIO
    }
}

/// # Safety
/// `path` is a C string.
unsafe fn path<'a>(path: *const c_char) -> &'a Path {
    // SAFETY: the caller's.
    Path::new(std::ffi::OsStr::new(unsafe { CStr::from_ptr(path) }.to_str().unwrap_or("")))
}

/// # Safety
/// `path` is a C string; `size` and `kind` are writable. `kind`: 1 a file, 2 a directory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oq_fs_stat(at: *const c_char, size: *mut u64, kind: *mut c_int) -> c_int {
    // SAFETY: the caller's.
    match std::fs::metadata(unsafe { path(at) }) {
        Ok(metadata) => {
            // SAFETY: the caller's.
            unsafe {
                *size = metadata.len();
                *kind = if metadata.is_dir() { 2 } else { 1 };
            }
            0
        }
        Err(error) => errno(error),
    }
}

/// Calls `emit` with each name in the directory at `at`.
///
/// # Safety
/// `at` is a C string; `emit` may be called with `context` for each entry, before this returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oq_fs_list(
    at: *const c_char,
    context: *mut c_void,
    emit: unsafe extern "C" fn(*mut c_void, *const c_char, usize, c_int),
) -> c_int {
    // SAFETY: the caller's.
    let entries = match std::fs::read_dir(unsafe { path(at) }) {
        Ok(entries) => entries,
        Err(error) => return errno(error),
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let bytes = name.as_encoded_bytes();
        let kind = if entry.file_type().is_ok_and(|t| t.is_dir()) { 2 } else { 1 };
        // SAFETY: the caller's callback, with a name it copies before this returns.
        unsafe { emit(context, bytes.as_ptr().cast(), bytes.len(), kind) };
    }
    0
}

/// # Safety
/// `at` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oq_fs_mkdir(at: *const c_char) -> c_int {
    // SAFETY: the caller's.
    std::fs::create_dir(unsafe { path(at) }).map_or_else(errno, |()| 0)
}

/// # Safety
/// Both are C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oq_fs_rename(from: *const c_char, to: *const c_char) -> c_int {
    // SAFETY: the caller's.
    std::fs::rename(unsafe { path(from) }, unsafe { path(to) }).map_or_else(errno, |()| 0)
}
