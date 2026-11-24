//! C runtime prototype over the native dross ABI. No Linux entry point or syscall layer.
#![allow(unsafe_op_in_unsafe_fn)]
#[cfg(feature = "host")]
extern crate dross_host;
mod byteorder;
pub mod faults;
mod memory;
mod native_vm;
mod prng;
mod streams;
mod directory;
mod threads;
use dross_rt::sys;
pub use memory::*;
use std::{
    ffi::{CStr, c_char, c_int},
    time::Duration,
};
pub use streams::*;
pub use threads::*;
pub const EINVAL: i32 = 22;
pub const ENOMEM: i32 = 12;
pub const EAGAIN: i32 = 11;
pub const EBUSY: i32 = 16;
pub const ETIMEDOUT: i32 = 110;
pub const EPERM: i32 = 1;
pub const EDEADLK: i32 = 35;
#[cfg(not(target_os = "dross"))]
use std::cell::UnsafeCell;
#[cfg(not(target_os = "dross"))]
thread_local! { static ERRNO: UnsafeCell<i32> = const { UnsafeCell::new(0) }; }
#[unsafe(no_mangle)]
pub extern "C" fn __errno_location() -> *mut i32 {
    #[cfg(target_os = "dross")]
    {
        unsafe extern "C" { fn dross_std_errno_location() -> *mut i32; }
        unsafe { dross_std_errno_location() }
    }
    #[cfg(not(target_os = "dross"))]
    ERRNO.with(|e| e.get())
}
#[unsafe(no_mangle)]
pub extern "C" fn ___errno_location() -> *mut i32 {
    __errno_location()
}
pub(crate) fn error(e: std::io::Error) -> i32 {
    use std::io::ErrorKind::*;
    if let Some(code) = e.raw_os_error().filter(|code| *code > 0) {
        unsafe {
            *__errno_location() = code;
        }
        return code;
    }
    let n = match e.kind() {
        NotFound => 2,
        PermissionDenied => 13,
        AlreadyExists => 17,
        OutOfMemory => 12,
        InvalidInput => 22,
        NotADirectory => 20,
        IsADirectory => 21,
        DirectoryNotEmpty => 39,
        StorageFull => 28,
        TimedOut => 110,
        WouldBlock => 11,
        Unsupported => 95,
        UnexpectedEof => 5,
        _ => 5,
    };
    unsafe {
        *__errno_location() = n;
    }
    n
}
#[repr(C)]
pub struct Timespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn clock_gettime(clock: c_int, out: *mut Timespec) -> c_int {
    let ns = match clock {
        1 => sys::clock() as u128,
        0 => {
            let mut seconds = 0u64;
            let mut nanos = 0u32;
            if !dross_host_walltime(&mut seconds, &mut nanos) {
                *__errno_location() = EINVAL;
                return -1;
            }
            seconds as u128 * 1_000_000_000 + nanos as u128
        }
        _ => {
            *__errno_location() = EINVAL;
            return -1;
        }
    };
    *out = Timespec {
        tv_sec: (ns / 1_000_000_000) as i64,
        tv_nsec: (ns % 1_000_000_000) as i64,
    };
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nanosleep(t: *const Timespec, remaining: *mut Timespec) -> c_int {
    if (*t).tv_sec < 0 || !(0..1_000_000_000).contains(&(*t).tv_nsec) {
        *__errno_location() = EINVAL;
        return -1;
    }
    std::thread::sleep(Duration::new((*t).tv_sec as u64, (*t).tv_nsec as u32));
    if !remaining.is_null() {
        *remaining = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
    }
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn abort() -> ! {
    sys::log("native C runtime abort");
    sys::exit(134)
}
#[unsafe(no_mangle)]
pub extern "C" fn exit(code: c_int) -> ! {
    finish();
    std::process::exit(code)
}
#[unsafe(no_mangle)]
pub extern "C" fn _exit(code: c_int) -> ! {
    sys::exit(code as i64)
}
#[unsafe(no_mangle)]
pub extern "C" fn getpid() -> c_int {
    sys::process_self_id() as c_int
}
#[unsafe(no_mangle)]
pub extern "C" fn sched_yield() -> c_int {
    sys::yield_now();
    0
}
static C_ENVIRONMENT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int {
    if name.is_null() || value.is_null() {
        *__errno_location() = EINVAL;
        return -1;
    }
    let name = CStr::from_ptr(name).to_bytes();
    if name.is_empty() || name.contains(&b'=') {
        *__errno_location() = EINVAL;
        return -1;
    }
    let name = std::ffi::OsStr::from_encoded_bytes_unchecked(name);
    let value = std::ffi::OsStr::from_encoded_bytes_unchecked(CStr::from_ptr(value).to_bytes());
    let _guard = C_ENVIRONMENT_LOCK.lock().unwrap();
    if overwrite != 0 || std::env::var_os(name).is_none() {
        // Dross std stores the process environment behind its own mutex;
        // there is no libc environ array or host environment to mutate.
        std::env::set_var(name, value);
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn unsetenv(name: *const c_char) -> c_int {
    if name.is_null() {
        *__errno_location() = EINVAL;
        return -1;
    }
    let name = CStr::from_ptr(name).to_bytes();
    if name.is_empty() || name.contains(&b'=') {
        *__errno_location() = EINVAL;
        return -1;
    }
    let _guard = C_ENVIRONMENT_LOCK.lock().unwrap();
    std::env::remove_var(std::ffi::OsStr::from_encoded_bytes_unchecked(name));
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn clearenv() -> c_int {
    let _guard = C_ENVIRONMENT_LOCK.lock().unwrap();
    let names: Vec<_> = std::env::vars_os().map(|(name, _)| name).collect();
    for name in names {
        unsafe { std::env::remove_var(name) };
    }
    0
}

/// A thread-owned snapshot for C iterators. Pointers remain valid until this
/// thread requests a changed snapshot; the native environment remains owned
/// by std and never exposes a mutable process-global `environ` array.
#[unsafe(no_mangle)]
pub extern "C" fn dross_environment_snapshot() -> *mut *mut c_char {
    use std::{cell::RefCell, ffi::CString};
    #[derive(Default)]
    struct Snapshot {
        strings: Vec<CString>,
        pointers: Vec<*mut c_char>,
    }
    thread_local! { static SNAPSHOT: RefCell<Snapshot> = RefCell::new(Snapshot::default()); }
    let _guard = C_ENVIRONMENT_LOCK.lock().unwrap();
    let mut entries: Vec<Vec<u8>> = std::env::vars_os().map(|(name, value)| {
        let mut entry = name.as_encoded_bytes().to_vec();
        entry.push(b'=');
        entry.extend_from_slice(value.as_encoded_bytes());
        entry
    }).collect();
    entries.sort();
    SNAPSHOT.with(|snapshot| {
        let mut snapshot = snapshot.borrow_mut();
        if snapshot.pointers.is_empty() || !snapshot.strings.iter().map(|entry| entry.as_bytes()).eq(entries.iter().map(Vec::as_slice)) {
            snapshot.strings = entries.into_iter().map(|entry| CString::new(entry).expect("native environment contains no NUL")).collect();
            snapshot.pointers = snapshot.strings.iter().map(|entry| entry.as_ptr().cast_mut()).collect();
            snapshot.pointers.push(std::ptr::null_mut());
        }
        snapshot.pointers.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getenv(name: *const c_char) -> *mut c_char {
    use std::collections::BTreeMap;
    use std::ffi::{CString, OsStr};
    use std::sync::{LazyLock, Mutex};
    static CACHE: LazyLock<Mutex<BTreeMap<Vec<u8>, CString>>> =
        LazyLock::new(|| Mutex::new(BTreeMap::new()));
    if name.is_null() {
        return std::ptr::null_mut();
    }
    let _guard = C_ENVIRONMENT_LOCK.lock().unwrap();
    let key = CStr::from_ptr(name).to_bytes();
    let key_os = OsStr::from_encoded_bytes_unchecked(key);
    let Some(value) = std::env::var_os(key_os) else {
        return std::ptr::null_mut();
    };
    let mut cache = CACHE.lock().unwrap();
    let value = value.as_encoded_bytes();
    let entry = cache
        .entry(key.to_vec())
        .or_insert_with(|| CString::new(value).unwrap());
    // C callers must not retain getenv results across changes to the environment.
    if entry.as_bytes() != value {
        *entry = CString::new(value).unwrap();
    }
    entry.as_ptr().cast_mut()
}
unsafe extern "C" {
    fn dross_c_runtime_anchor();
    fn dross_host_walltime(seconds: *mut u64, nanos: *mut u32) -> bool;
}
/// Initialize once during process startup, before entering C/C++ or creating threads.
pub fn link() {
    static INITIALIZED: std::sync::Once = std::sync::Once::new();
    INITIALIZED.call_once(initialize);
}

fn initialize() {
    static NAME: std::sync::OnceLock<std::ffi::CString> = std::sync::OnceLock::new();
    let name = NAME.get_or_init(|| {
        let arg = std::env::args_os().next().unwrap_or_else(|| "app".into());
        std::ffi::CString::new(arg.as_encoded_bytes()).expect("C program name")
    });
    unsafe {
        program_invocation_name = name.as_ptr().cast_mut();
        let offset = name
            .as_bytes()
            .iter()
            .rposition(|&b| b == b'/')
            .map_or(0, |i| i + 1);
        program_invocation_short_name = name.as_ptr().add(offset).cast_mut();
    }
    unsafe {
        dross_c_runtime_anchor();
    }
    cxx::initialize();
}
mod math;
#[unsafe(no_mangle)]
pub extern "C" fn strerror(code: c_int) -> *mut c_char {
    match code {
        2 => c"No such file".as_ptr(),
        9 => c"Bad file descriptor".as_ptr(),
        12 => c"Out of memory".as_ptr(),
        13 => c"Permission denied".as_ptr(),
        22 => c"Invalid argument".as_ptr(),
        110 => c"Timed out".as_ptr(),
        _ => c"Native C error".as_ptr(),
    }
    .cast_mut()
}

mod protocol_errno;
pub use protocol_errno::*;
#[unsafe(no_mangle)]
pub extern "C" fn pause() -> c_int {
    let word = std::sync::atomic::AtomicU32::new(0);
    loop {
        let _ = sys::park(&word, 0, u64::MAX);
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn atoi(p: *const c_char) -> c_int {
    let s = CStr::from_ptr(p).to_bytes();
    let mut i = 0;
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    let negative = s.get(i) == Some(&b'-');
    if matches!(s.get(i), Some(b'-' | b'+')) {
        i += 1;
    }
    let mut n = 0i32;
    while i < s.len() && s[i].is_ascii_digit() {
        n = n.wrapping_mul(10).wrapping_add((s[i] - b'0') as i32);
        i += 1;
    }
    if negative { n.wrapping_neg() } else { n }
}
#[unsafe(no_mangle)]
pub extern "C" fn sysconf(name: c_int) -> i64 {
    match name {
        30 => 4096,
        83 | 84 => sys::cpu_count() as i64,
        85 => (sys::memory_total() / 4096) as i64,
        _ => {
            unsafe {
                *__errno_location() = EINVAL;
            }
            -1
        }
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn getpagesize() -> c_int {
    4096
}
#[unsafe(no_mangle)]
pub static mut program_invocation_name: *mut c_char = c"app".as_ptr().cast_mut();
#[unsafe(no_mangle)]
pub static mut program_invocation_short_name: *mut c_char = c"app".as_ptr().cast_mut();

mod cxx;
pub use cxx::finish;
