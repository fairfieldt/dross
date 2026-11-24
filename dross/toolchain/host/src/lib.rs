//! Native runtime behind the pinned Rust std overlay. All calls use dross's ABI.
#![no_std]
extern crate alloc;
pub mod allocator;
mod files;
mod network;
mod pipes;
mod process;
use core::sync::atomic::{AtomicU32, AtomicU64};
use dross_rt::{Lock, bootstrap::Bootstrap, sys};
static BOOTSTRAP: Lock<Option<Bootstrap>> = Lock::new(None);
static ARGS: Lock<alloc::vec::Vec<alloc::vec::Vec<u8>>> = Lock::new(alloc::vec::Vec::new());
static BOOT_EPOCH: AtomicU64 = AtomicU64::new(0);
static CONSOLE: AtomicU32 = AtomicU32::new(0);

/// Whether a filesystem directory was delegated to the standard runtime.
pub fn has_files() -> bool {
    files::available()
}
/// Open a fresh client to the filesystem authority explicitly delegated to this
/// process. The service preserves the original directory and write ceiling.
pub fn files(
    deadline: dross_rt::deadline::Deadline,
) -> Result<dross_rt::protocol::filesystem::Directory, dross_rt::protocol::filesystem::FileError> {
    files::connection(deadline)
}
/// Makes a file the system picker gave (an endpoint, PROTOCOL_FILE) readable by path, and writable if `writable`: the
/// path it returns, `/picked/N/NAME`, opens it, and nothing else of the user's is reachable that way.
pub fn add_picked(
    file: dross_rt::owned::OwnedHandle,
    name: &str,
    writable: bool,
) -> Result<alloc::string::String, dross_rt::protocol::filesystem::FileError> {
    files::add_picked(file, name, writable)
}
pub fn has_wall_clock() -> bool {
    BOOT_EPOCH.load(core::sync::atomic::Ordering::Acquire) != 0
}
/// Current addressed links of the explicitly delegated native network service.
/// Missing network authority fails; this never discovers an ambient service.
pub fn network_links(deadline: dross_rt::deadline::Deadline)
    -> Result<dross_rt::protocol::network::Links, dross_rt::protocol::network::NetworkError> {
    network::links(deadline)
}
pub fn has_network() -> bool {
    network::available()
}
/// Whether a TCP factory was explicitly delegated to the standard runtime.
pub fn has_tcp() -> bool { network::tcp::available() }
/// Whether a DNS resolver was explicitly delegated to the standard runtime.
pub fn has_resolver() -> bool { network::resolver::available() }
pub fn has_console() -> bool {
    CONSOLE.load(core::sync::atomic::Ordering::Acquire) != 0
}
/// Take the application bootstrap once, after runtime capabilities are removed.
pub fn take_bootstrap() -> Option<Bootstrap> {
    BOOTSTRAP.with(Option::take)
}

unsafe extern "C" {
    fn main(argc: i32, argv: *const *const u8) -> i32;
}
#[unsafe(no_mangle)]
extern "C" fn _start(bootstrap: u64) -> ! {
    let mut boot =
        Bootstrap::read(sys::Handle(bootstrap as u32)).unwrap_or_else(|_| sys::exit(126));
    let _ = sys::close(sys::Handle(bootstrap as u32));
    BOOT_EPOCH.store(
        boot.value_u64("boot-epoch")
            .or_else(|| boot.value_u64("epoch"))
            .unwrap_or(0),
        core::sync::atomic::Ordering::Release,
    );
    let child_startup = process::initialize(&mut boot).unwrap_or_else(|_| sys::exit(126));
    if !child_startup {
        ARGS.with(|args| {
            args.push(boot.value("program").unwrap_or("app").as_bytes().to_vec());
            args.extend(
                boot.values
                    .iter()
                    .filter(|(key, _)| key == "arg")
                    .map(|(_, value)| value.as_bytes().to_vec()),
            );
        });
    }
    if let Some(index) = boot.handles.iter().position(|(name, _)| name == "files") {
        files::initialize(boot.handles.swap_remove(index).1);
    }
    if let Some(index) = boot.handles.iter().position(|(name, _)| name == "network") {
        network::initialize(boot.handles.swap_remove(index).1);
    }
    if let Some(index) = boot.handles.iter().position(|(name, _)| name == "network-tcp") {
        network::tcp::initialize(boot.handles.swap_remove(index).1);
    }
    if let Some(index) = boot.handles.iter().position(|(name, _)| name == "resolver") {
        network::resolver::initialize(boot.handles.swap_remove(index).1);
    }
    if let Some(index) = boot.handles.iter().position(|(name, _)| name == "console") {
        CONSOLE.store(
            boot.handles.swap_remove(index).1.0,
            core::sync::atomic::Ordering::Release,
        );
    }
    BOOTSTRAP.with(|slot| *slot = Some(boot));
    let code = unsafe { main(0, core::ptr::null()) };
    dross_host_tls_cleanup();
    sys::exit(code as i64)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_write(bytes: *const u8, len: usize) -> isize {
    let bytes = unsafe { core::slice::from_raw_parts(bytes, len) };
    let console = CONSOLE.load(core::sync::atomic::Ordering::Acquire);
    if console != 0 {
        let mut written = 0;
        for chunk in bytes.chunks(60 << 10) {
            if let Err(error) = sys::channel_write(sys::Handle(console), chunk, &[]) {
                return if written != 0 {
                    written as isize
                } else if error == dross_rt::Error::ShouldWait {
                    -2
                } else {
                    -1
                };
            }
            written += chunk.len();
        }
        return written as isize;
    }
    // The native log is a text sink; it cannot represent arbitrary binary bytes. Writes are pieces of a stream
    // (eprintln! writes each formatted piece): the kernel makes lines of them at newlines.
    if core::str::from_utf8(bytes).is_err() {
        return -1;
    }
    sys::log_stream(bytes);
    len as isize
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_arg(index: usize, bytes: *mut u8, capacity: usize) -> isize {
    ARGS.with(|args| {
        let Some(arg) = args.get(index) else {
            return -1;
        };
        if capacity != 0 {
            if capacity < arg.len() {
                return -1;
            }
            unsafe { core::ptr::copy_nonoverlapping(arg.as_ptr(), bytes, arg.len()) };
        }
        arg.len() as isize
    })
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_clock() -> u64 {
    sys::clock()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_walltime(seconds: *mut u64, nanos: *mut u32) -> bool {
    let epoch = BOOT_EPOCH.load(core::sync::atomic::Ordering::Acquire);
    if epoch == 0 {
        return false;
    }
    let now = sys::clock();
    let Some(sec) = epoch.checked_add(now / 1_000_000_000) else {
        return false;
    };
    unsafe {
        *seconds = sec;
        *nanos = (now % 1_000_000_000) as u32;
    }
    true
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_random(bytes: *mut u8, len: usize) -> bool {
    sys::random(unsafe { core::slice::from_raw_parts_mut(bytes, len) }).is_ok()
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_exit(code: i32) -> ! {
    sys::exit(code as i64)
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_yield() {
    sys::yield_now();
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_sleep(ns: u64) {
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(ns));
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_thread_self() -> u64 {
    sys::thread_self()
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_cpu_count() -> u32 {
    sys::cpu_count()
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_thread_start(
    entry: extern "C" fn(usize),
    arg: usize,
    stack: usize,
) -> u32 {
    u32::try_from(dross_host_thread_try_start(entry, arg, stack)).unwrap_or(0)
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_thread_try_start(
    entry: extern "C" fn(usize),
    arg: usize,
    stack: usize,
) -> i64 {
    dross_rt::thread::spawn_with(
        dross_rt::thread::Options {
            cpu: dross_rt::thread::ANY_CPU,
            stack_bytes: stack as u64,
        },
        move || {
            entry(arg);
            dross_host_tls_cleanup();
        },
    )
    .map_or_else(|error| error as i64, |thread| i64::from(thread.detach().0))
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_thread_join(handle: u32) {
    if sys::thread_wait(sys::Handle(handle), u64::MAX).is_err() {
        sys::exit(101);
    }
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_thread_close(handle: u32) {
    let _ = sys::close(sys::Handle(handle));
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_park(word: *const AtomicU32, expected: u32, deadline: u64) -> bool {
    sys::park(unsafe { &*word }, expected, deadline) != Err(dross_rt::Error::TimedOut)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_unpark(word: *const AtomicU32, count: u64) -> u64 {
    sys::unpark(unsafe { &*word }, count).unwrap_or(0)
}

// No allocation or std synchronization here: both use TLS during initialization.
const KEYS: usize = 1024;
const THREADS: usize = 128;
type Destructor = Option<unsafe extern "C" fn(*mut u8)>;
struct Tls {
    allocated: [bool; KEYS],
    destructors: [Destructor; KEYS],
    owners: [u64; THREADS],
    values: [[usize; KEYS]; THREADS],
}
static TLS: Lock<Tls> = Lock::new(Tls {
    allocated: [false; KEYS],
    destructors: [None; KEYS],
    owners: [0; THREADS],
    values: [[0; KEYS]; THREADS],
});
impl Tls {
    fn row(&mut self, thread: u64) -> usize {
        if let Some(row) = self.owners.iter().position(|&id| id == thread) {
            return row;
        }
        let Some(row) = self.owners.iter().position(|&id| id == 0) else {
            sys::exit(101)
        };
        self.owners[row] = thread;
        row
    }
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_tls_create(dtor: Destructor) -> usize {
    TLS.with(|tls| {
        let Some(key) = (1..KEYS).find(|&key| !tls.allocated[key]) else {
            sys::exit(101)
        };
        tls.allocated[key] = true;
        tls.destructors[key] = dtor;
        key
    })
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_tls_destroy(key: usize) {
    TLS.with(|tls| {
        tls.allocated[key] = false;
        tls.destructors[key] = None;
        for row in &mut tls.values {
            row[key] = 0;
        }
    });
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_tls_get(key: usize) -> *mut u8 {
    let thread = sys::thread_self();
    TLS.with(|tls| {
        let row = tls.row(thread);
        tls.values[row][key] as *mut u8
    })
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_tls_set(key: usize, value: *mut u8) {
    let thread = sys::thread_self();
    TLS.with(|tls| {
        let row = tls.row(thread);
        tls.values[row][key] = value as usize;
    });
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_tls_cleanup() {
    let thread = sys::thread_self();
    // Like pthread TLS, allow a bounded number of destructor reinitializations.
    for _ in 0..8 {
        let mut ran = false;
        for key in 1..KEYS {
            let item = TLS.with(|tls| {
                let row = tls.row(thread);
                let value = tls.values[row][key];
                let dtor = tls.destructors[key]?;
                if value == 0 {
                    return None;
                }
                tls.values[row][key] = 0;
                Some((dtor, value))
            });
            if let Some((dtor, value)) = item {
                ran = true;
                unsafe { dtor(value as *mut u8) };
            }
        }
        if !ran {
            break;
        }
    }
    TLS.with(|tls| {
        if let Some(row) = tls.owners.iter().position(|&id| id == thread) {
            tls.values[row].fill(0);
            tls.owners[row] = 0;
        }
    });
}
