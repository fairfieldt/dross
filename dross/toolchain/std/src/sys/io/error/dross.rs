use crate::{cell::UnsafeCell, io::ErrorKind};

thread_local! { static ERRNO: UnsafeCell<i32> = const { UnsafeCell::new(0) }; }

// The native C runtime and Rust FFI callers share the calling thread's errno.
#[unsafe(no_mangle)]
pub extern "C" fn dross_std_errno_location() -> *mut i32 {
    ERRNO.with(UnsafeCell::get)
}

pub fn errno() -> i32 {
    unsafe { *dross_std_errno_location() }
}
pub fn is_interrupted(code: i32) -> bool {
    code == 4
}
pub fn decode_error_kind(code: i32) -> ErrorKind {
    use ErrorKind::*;
    match code {
        1 | 13 => PermissionDenied,
        2 => NotFound,
        4 => Interrupted,
        11 => WouldBlock,
        12 => OutOfMemory,
        16 => ResourceBusy,
        17 => AlreadyExists,
        18 => CrossesDevices,
        20 => NotADirectory,
        21 => IsADirectory,
        22 => InvalidInput,
        27 => FileTooLarge,
        28 => StorageFull,
        29 => NotSeekable,
        30 => ReadOnlyFilesystem,
        32 => BrokenPipe,
        35 => Deadlock,
        36 => InvalidFilename,
        38 | 95 => Unsupported,
        39 => DirectoryNotEmpty,
        40 => FilesystemLoop,
        98 => AddrInUse,
        99 => AddrNotAvailable,
        101 => NetworkUnreachable,
        103 => ConnectionAborted,
        104 => ConnectionReset,
        107 => NotConnected,
        110 => TimedOut,
        111 => ConnectionRefused,
        113 => HostUnreachable,
        _ => Uncategorized,
    }
}
pub fn error_string(code: i32) -> String {
    match code {
        0 => "success".into(),
        5 => "input/output error".into(),
        9 => "bad file descriptor".into(),
        _ => match decode_error_kind(code) {
            ErrorKind::Uncategorized => format!("dross error {code}"),
            kind => kind.to_string(),
        },
    }
}
