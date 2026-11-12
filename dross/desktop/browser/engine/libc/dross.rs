//! Bindings to dross's native C runtime, not a Unix compatibility ABI.
//!
//! Scalar C types come from core::ffi. Thread layouts are the native SDK's
//! include/pthread.h; clocks/streams/allocation name the actual exported native
//! functions. File descriptors, sockets, signals and mmap are deliberately not
//! declared here: those contracts need real native implementations before a
//! dependency can use them. Linking the runtime remains the application's job.

use crate::prelude::*;

pub type size_t = usize;
pub type ssize_t = isize;
pub type intptr_t = isize;
pub type uintptr_t = usize;
pub type ptrdiff_t = isize;
pub type off_t = i64;
pub type off64_t = i64;
pub type time_t = i64;
pub type clockid_t = c_int;
pub type pid_t = c_int;
pub type wchar_t = i32;
pub type pthread_t = usize;
pub type pthread_key_t = c_uint;
pub type pthread_barrierattr_t = c_uint;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
#[cfg_attr(feature = "extra_traits", derive(Eq, Hash, PartialEq))]
pub struct timespec {
    pub tv_sec: time_t,
    pub tv_nsec: c_long,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct tm {
    pub tm_sec: c_int,
    pub tm_min: c_int,
    pub tm_hour: c_int,
    pub tm_mday: c_int,
    pub tm_mon: c_int,
    pub tm_year: c_int,
    pub tm_wday: c_int,
    pub tm_yday: c_int,
    pub tm_isdst: c_int,
    pub tm_gmtoff: c_long,
    pub tm_zone: *const c_char,
}

// A native FILE is opaque. It must never be cast to a musl FILE or a native
// capability handle; only the stream functions below may interpret it.
#[derive(Debug)]
pub enum FILE {}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct pthread_mutex_t {
    state: c_uint,
    kind: c_uint,
    owner: u64,
    depth: c_uint,
    reserved: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct pthread_cond_t {
    sequence: c_uint,
    clock: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct pthread_rwlock_t {
    state: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct pthread_once_t {
    state: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct pthread_barrier_t {
    arrived: c_uint,
    epoch: c_uint,
    count: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct pthread_attr_t {
    stack: size_t,
    detached: c_int,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct pthread_mutexattr_t {
    kind: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct pthread_condattr_t {
    clock: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct pthread_rwlockattr_t {
    unused: c_uint,
}

pub const PTHREAD_MUTEX_INITIALIZER: pthread_mutex_t = pthread_mutex_t {
    state: 0,
    kind: 0,
    owner: 0,
    depth: 0,
    reserved: 0,
};
pub const PTHREAD_COND_INITIALIZER: pthread_cond_t = pthread_cond_t {
    sequence: 0,
    clock: 0,
};
pub const PTHREAD_RWLOCK_INITIALIZER: pthread_rwlock_t = pthread_rwlock_t { state: 0 };
pub const PTHREAD_ONCE_INIT: pthread_once_t = pthread_once_t { state: 0 };
pub const PTHREAD_MUTEX_NORMAL: c_int = 0;
pub const PTHREAD_MUTEX_DEFAULT: c_int = 0;
pub const PTHREAD_MUTEX_RECURSIVE: c_int = 1;
pub const PTHREAD_MUTEX_ERRORCHECK: c_int = 2;
pub const PTHREAD_CREATE_JOINABLE: c_int = 0;
pub const PTHREAD_CREATE_DETACHED: c_int = 1;
pub const PTHREAD_PROCESS_PRIVATE: c_int = 0;
pub const PTHREAD_BARRIER_SERIAL_THREAD: c_int = -1;
pub const PTHREAD_STACK_MIN: size_t = 16384;

pub const CLOCK_REALTIME: clockid_t = 0;
pub const CLOCK_MONOTONIC: clockid_t = 1;
pub const _SC_PAGESIZE: c_int = 30;
pub const _SC_PAGE_SIZE: c_int = _SC_PAGESIZE;
pub const _SC_NPROCESSORS_CONF: c_int = 83;
pub const _SC_NPROCESSORS_ONLN: c_int = 84;
pub const _SC_PHYS_PAGES: c_int = 85;
pub const SEEK_SET: c_int = 0;
pub const SEEK_CUR: c_int = 1;
pub const SEEK_END: c_int = 2;
pub const EOF: c_int = -1;
pub const EXIT_SUCCESS: c_int = 0;
pub const EXIT_FAILURE: c_int = 1;
pub const EPERM: c_int = 1;
pub const ENOENT: c_int = 2;
pub const EINTR: c_int = 4;
pub const EIO: c_int = 5;
pub const EBADF: c_int = 9;
pub const EAGAIN: c_int = 11;
pub const EWOULDBLOCK: c_int = EAGAIN;
pub const ENOMEM: c_int = 12;
pub const EACCES: c_int = 13;
pub const EBUSY: c_int = 16;
pub const EEXIST: c_int = 17;
pub const ENOTDIR: c_int = 20;
pub const EISDIR: c_int = 21;
pub const EINVAL: c_int = 22;
pub const ENOSPC: c_int = 28;
pub const ERANGE: c_int = 34;
pub const EDEADLK: c_int = 35;
pub const ENOSYS: c_int = 38;
pub const EOVERFLOW: c_int = 75;
pub const ENOTSUP: c_int = 95;
pub const EOPNOTSUPP: c_int = ENOTSUP;
pub const ETIMEDOUT: c_int = 110;

extern "C" {
    pub fn __errno_location() -> *mut c_int;
    pub fn abort() -> !;
    pub fn exit(status: c_int) -> !;
    pub fn getpid() -> pid_t;
    pub fn sched_yield() -> c_int;
    pub fn sysconf(name: c_int) -> c_long;
    pub fn getpagesize() -> c_int;
    pub fn getenv(name: *const c_char) -> *mut c_char;
    pub fn strerror(error: c_int) -> *mut c_char;

    pub fn malloc(size: size_t) -> *mut c_void;
    pub fn malloc_usable_size(pointer: *mut c_void) -> size_t;
    pub fn calloc(count: size_t, size: size_t) -> *mut c_void;
    pub fn realloc(pointer: *mut c_void, size: size_t) -> *mut c_void;
    pub fn free(pointer: *mut c_void);
    pub fn aligned_alloc(alignment: size_t, size: size_t) -> *mut c_void;
    pub fn posix_memalign(output: *mut *mut c_void, alignment: size_t, size: size_t) -> c_int;
    pub fn memcpy(destination: *mut c_void, source: *const c_void, size: size_t) -> *mut c_void;
    pub fn memmove(destination: *mut c_void, source: *const c_void, size: size_t) -> *mut c_void;
    pub fn memset(destination: *mut c_void, value: c_int, size: size_t) -> *mut c_void;
    pub fn memcmp(left: *const c_void, right: *const c_void, size: size_t) -> c_int;
    pub fn memchr(pointer: *const c_void, value: c_int, size: size_t) -> *mut c_void;
    pub fn strlen(string: *const c_char) -> size_t;
    pub fn strnlen(string: *const c_char, limit: size_t) -> size_t;
    pub fn strcmp(left: *const c_char, right: *const c_char) -> c_int;
    pub fn strncmp(left: *const c_char, right: *const c_char, limit: size_t) -> c_int;
    pub fn strcpy(destination: *mut c_char, source: *const c_char) -> *mut c_char;
    pub fn strncpy(destination: *mut c_char, source: *const c_char, limit: size_t) -> *mut c_char;
    pub fn strchr(string: *const c_char, value: c_int) -> *mut c_char;
    pub fn strrchr(string: *const c_char, value: c_int) -> *mut c_char;
    pub fn strstr(string: *const c_char, needle: *const c_char) -> *mut c_char;
    pub fn strdup(string: *const c_char) -> *mut c_char;
    pub fn strndup(string: *const c_char, limit: size_t) -> *mut c_char;
    pub fn strtok_r(
        string: *mut c_char,
        delimiters: *const c_char,
        state: *mut *mut c_char,
    ) -> *mut c_char;
    pub fn strcasecmp(left: *const c_char, right: *const c_char) -> c_int;
    pub fn strncasecmp(left: *const c_char, right: *const c_char, limit: size_t) -> c_int;
    pub fn atoi(string: *const c_char) -> c_int;
    pub fn strtol(string: *const c_char, end: *mut *mut c_char, radix: c_int) -> c_long;
    pub fn strtoll(string: *const c_char, end: *mut *mut c_char, radix: c_int) -> c_longlong;
    pub fn strtoul(string: *const c_char, end: *mut *mut c_char, radix: c_int) -> c_ulong;
    pub fn strtoull(string: *const c_char, end: *mut *mut c_char, radix: c_int) -> u64;
    pub fn strtod(string: *const c_char, end: *mut *mut c_char) -> c_double;
    pub fn strtof(string: *const c_char, end: *mut *mut c_char) -> c_float;
    pub fn abs(value: c_int) -> c_int;
    pub fn labs(value: c_long) -> c_long;
    pub fn llabs(value: c_longlong) -> c_longlong;
    pub fn qsort(
        base: *mut c_void,
        count: size_t,
        size: size_t,
        compare: Option<unsafe extern "C" fn(*const c_void, *const c_void) -> c_int>,
    );
    pub fn bsearch(
        key: *const c_void,
        base: *const c_void,
        count: size_t,
        size: size_t,
        compare: Option<unsafe extern "C" fn(*const c_void, *const c_void) -> c_int>,
    ) -> *mut c_void;

    pub static mut stdin: *mut FILE;
    pub static mut stdout: *mut FILE;
    pub static mut stderr: *mut FILE;
    pub fn fopen(path: *const c_char, mode: *const c_char) -> *mut FILE;
    pub fn fclose(stream: *mut FILE) -> c_int;
    pub fn fflush(stream: *mut FILE) -> c_int;
    pub fn fread(output: *mut c_void, size: size_t, count: size_t, stream: *mut FILE) -> size_t;
    pub fn fwrite(input: *const c_void, size: size_t, count: size_t, stream: *mut FILE) -> size_t;
    pub fn fseek(stream: *mut FILE, offset: c_long, whence: c_int) -> c_int;
    pub fn ftell(stream: *mut FILE) -> c_long;
    pub fn fseeko(stream: *mut FILE, offset: off_t, whence: c_int) -> c_int;
    pub fn ftello(stream: *mut FILE) -> off_t;
    pub fn feof(stream: *mut FILE) -> c_int;
    pub fn ferror(stream: *mut FILE) -> c_int;
    pub fn clearerr(stream: *mut FILE);
    pub fn tmpfile() -> *mut FILE;
    pub fn open_memstream(pointer: *mut *mut c_char, length: *mut size_t) -> *mut FILE;
    pub fn printf(format: *const c_char, ...) -> c_int;
    pub fn fprintf(stream: *mut FILE, format: *const c_char, ...) -> c_int;
    pub fn snprintf(output: *mut c_char, capacity: size_t, format: *const c_char, ...) -> c_int;
    pub fn sscanf(input: *const c_char, format: *const c_char, ...) -> c_int;
    pub fn fputs(string: *const c_char, stream: *mut FILE) -> c_int;
    pub fn fputc(character: c_int, stream: *mut FILE) -> c_int;
    pub fn fgetc(stream: *mut FILE) -> c_int;
    pub fn puts(string: *const c_char) -> c_int;
    pub fn putchar(character: c_int) -> c_int;

    pub fn clock_gettime(clock: clockid_t, output: *mut timespec) -> c_int;
    pub fn nanosleep(request: *const timespec, remaining: *mut timespec) -> c_int;
    pub fn usleep(microseconds: c_uint) -> c_int;
    pub fn time(output: *mut time_t) -> time_t;
    pub fn gmtime_r(time: *const time_t, output: *mut tm) -> *mut tm;
    pub fn localtime_r(time: *const time_t, output: *mut tm) -> *mut tm;
    pub fn localtime(time: *const time_t) -> *mut tm;
    pub fn strftime(
        output: *mut c_char,
        capacity: size_t,
        format: *const c_char,
        time: *const tm,
    ) -> size_t;

    pub fn pthread_create(
        thread: *mut pthread_t,
        attributes: *const pthread_attr_t,
        start: extern "C" fn(*mut c_void) -> *mut c_void,
        argument: *mut c_void,
    ) -> c_int;
    pub fn pthread_join(thread: pthread_t, result: *mut *mut c_void) -> c_int;
    pub fn pthread_detach(thread: pthread_t) -> c_int;
    pub fn pthread_self() -> pthread_t;
    pub fn pthread_equal(left: pthread_t, right: pthread_t) -> c_int;
    pub fn pthread_exit(result: *mut c_void) -> !;
    pub fn pthread_attr_init(attributes: *mut pthread_attr_t) -> c_int;
    pub fn pthread_attr_destroy(attributes: *mut pthread_attr_t) -> c_int;
    pub fn pthread_attr_setstacksize(attributes: *mut pthread_attr_t, size: size_t) -> c_int;
    pub fn pthread_attr_setdetachstate(attributes: *mut pthread_attr_t, state: c_int) -> c_int;
    pub fn pthread_mutex_init(
        mutex: *mut pthread_mutex_t,
        attributes: *const pthread_mutexattr_t,
    ) -> c_int;
    pub fn pthread_mutex_destroy(mutex: *mut pthread_mutex_t) -> c_int;
    pub fn pthread_mutex_lock(mutex: *mut pthread_mutex_t) -> c_int;
    pub fn pthread_mutex_trylock(mutex: *mut pthread_mutex_t) -> c_int;
    pub fn pthread_mutex_timedlock(mutex: *mut pthread_mutex_t, timeout: *const timespec) -> c_int;
    pub fn pthread_mutex_unlock(mutex: *mut pthread_mutex_t) -> c_int;
    pub fn pthread_mutexattr_init(attributes: *mut pthread_mutexattr_t) -> c_int;
    pub fn pthread_mutexattr_settype(attributes: *mut pthread_mutexattr_t, kind: c_int) -> c_int;
    pub fn pthread_mutexattr_destroy(attributes: *mut pthread_mutexattr_t) -> c_int;
    pub fn pthread_cond_init(
        condition: *mut pthread_cond_t,
        attributes: *const pthread_condattr_t,
    ) -> c_int;
    pub fn pthread_cond_destroy(condition: *mut pthread_cond_t) -> c_int;
    pub fn pthread_cond_wait(condition: *mut pthread_cond_t, mutex: *mut pthread_mutex_t) -> c_int;
    pub fn pthread_cond_timedwait(
        condition: *mut pthread_cond_t,
        mutex: *mut pthread_mutex_t,
        timeout: *const timespec,
    ) -> c_int;
    pub fn pthread_cond_signal(condition: *mut pthread_cond_t) -> c_int;
    pub fn pthread_cond_broadcast(condition: *mut pthread_cond_t) -> c_int;
    pub fn pthread_condattr_init(attributes: *mut pthread_condattr_t) -> c_int;
    pub fn pthread_condattr_setclock(
        attributes: *mut pthread_condattr_t,
        clock: clockid_t,
    ) -> c_int;
    pub fn pthread_condattr_destroy(attributes: *mut pthread_condattr_t) -> c_int;
    pub fn pthread_rwlock_init(
        lock: *mut pthread_rwlock_t,
        attributes: *const pthread_rwlockattr_t,
    ) -> c_int;
    pub fn pthread_rwlock_destroy(lock: *mut pthread_rwlock_t) -> c_int;
    pub fn pthread_rwlock_rdlock(lock: *mut pthread_rwlock_t) -> c_int;
    pub fn pthread_rwlock_wrlock(lock: *mut pthread_rwlock_t) -> c_int;
    pub fn pthread_rwlock_tryrdlock(lock: *mut pthread_rwlock_t) -> c_int;
    pub fn pthread_rwlock_trywrlock(lock: *mut pthread_rwlock_t) -> c_int;
    pub fn pthread_rwlock_unlock(lock: *mut pthread_rwlock_t) -> c_int;
    pub fn pthread_barrier_init(
        barrier: *mut pthread_barrier_t,
        attributes: *const pthread_barrierattr_t,
        count: c_uint,
    ) -> c_int;
    pub fn pthread_barrier_wait(barrier: *mut pthread_barrier_t) -> c_int;
    pub fn pthread_barrier_destroy(barrier: *mut pthread_barrier_t) -> c_int;
    pub fn pthread_once(once: *mut pthread_once_t, initialize: extern "C" fn()) -> c_int;
    pub fn pthread_key_create(
        key: *mut pthread_key_t,
        destructor: Option<unsafe extern "C" fn(*mut c_void)>,
    ) -> c_int;
    pub fn pthread_key_delete(key: pthread_key_t) -> c_int;
    pub fn pthread_getspecific(key: pthread_key_t) -> *mut c_void;
    pub fn pthread_setspecific(key: pthread_key_t, value: *const c_void) -> c_int;
}

// All currently supported native processors use LP64. These assertions bind the
// layouts above to the native C header/runtime instead of a host libc layout.
const _: () = {
    assert!(core::mem::size_of::<c_long>() == 8);
    assert!(core::mem::size_of::<off_t>() == 8);
    assert!(core::mem::size_of::<timespec>() == 16);
    assert!(core::mem::size_of::<pthread_mutex_t>() == 24);
    assert!(core::mem::align_of::<pthread_mutex_t>() == 8);
    assert!(core::mem::size_of::<pthread_cond_t>() == 8);
    assert!(core::mem::size_of::<pthread_rwlock_t>() == 4);
    assert!(core::mem::size_of::<pthread_once_t>() == 4);
    assert!(core::mem::size_of::<pthread_barrier_t>() == 12);
    assert!(core::mem::size_of::<pthread_attr_t>() == 16);
};
