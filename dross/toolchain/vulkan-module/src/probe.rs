//! No GPU: checks that a module's constructors, threads, thread-locals, heap and output work through its
//! program's runtime. `dross-module-check` loads it.
use std::cell::Cell;
use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicU32, Ordering};

pub const NAME: &CStr = c"probe";
pub const SHUTDOWN: Option<unsafe extern "C" fn()> = None;
pub const DIAGNOSTICS: Option<unsafe extern "C" fn(*mut u8, usize) -> usize> = None;
pub const HOLD_FACTORY: Option<unsafe extern "C" fn(u32) -> i32> = None;

static CONSTRUCTED: AtomicU32 = AtomicU32::new(0);
extern "C" fn construct() {
    CONSTRUCTED.fetch_add(1, Ordering::SeqCst);
}
#[used]
#[unsafe(link_section = ".init_array")]
static CONSTRUCTOR: extern "C" fn() = construct;

static HANDLES: AtomicU32 = AtomicU32::new(u32::MAX);

unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn free(pointer: *mut c_void);
}

pub fn initialize(gpus: &[u32]) -> i32 {
    HANDLES.store(gpus.len() as u32, Ordering::SeqCst);
    0
}

/// The probe's one procedure: `dross_probe_run`, returning the number of failed checks.
pub unsafe extern "C" fn get_instance_proc_addr(_: *mut c_void, name: *const c_char) -> *const c_void {
    if HANDLES.load(Ordering::SeqCst) == u32::MAX || name.is_null() {
        return std::ptr::null();
    }
    match unsafe { CStr::from_ptr(name) }.to_bytes() {
        b"dross_probe_run" => run as *const c_void,
        _ => std::ptr::null(),
    }
}

thread_local! { static LOCAL: Cell<u32> = const { Cell::new(0) }; }

extern "C" fn run() -> u32 {
    let mut failed = 0;
    let mut check = |ok: bool, what: &str| {
        println!("module probe: {what}: {}", if ok { "ok" } else { "FAILED" });
        failed += u32::from(!ok);
    };
    check(CONSTRUCTED.load(Ordering::SeqCst) == 1, "constructor ran once");
    // The C heap is the program's.
    let block = unsafe { malloc(1 << 20) }.cast::<u8>();
    check(!block.is_null(), "malloc");
    if !block.is_null() {
        unsafe {
            block.write_bytes(0x5a, 1 << 20);
            free(block.cast());
        }
    }
    let boxed: Vec<u64> = (0..100_000).collect();
    check(boxed.iter().sum::<u64>() == 4_999_950_000, "Rust heap");
    // Thread-locals are per thread, through the program's keys.
    LOCAL.with(|l| l.set(7));
    let threads: Vec<_> = (0..4u32)
        .map(|i| std::thread::spawn(move || {
            let before = LOCAL.with(|l| l.get());
            LOCAL.with(|l| l.set(i + 100));
            std::thread::yield_now();
            before == 0 && LOCAL.with(|l| l.get()) == i + 100
        }))
        .collect();
    let joined = threads.into_iter().all(|t| t.join().unwrap_or(false));
    check(joined, "threads and their own thread-locals");
    check(LOCAL.with(|l| l.get()) == 7, "this thread's thread-local kept");
    let start = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_millis(5));
    check(start.elapsed() >= std::time::Duration::from_millis(5), "clock and sleep");
    let shared = std::sync::Arc::new(std::sync::Mutex::new(0u32));
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let shared = shared.clone();
            std::thread::spawn(move || for _ in 0..1000 { *shared.lock().unwrap() += 1; })
        })
        .collect();
    for w in workers { let _ = w.join(); }
    check(*shared.lock().unwrap() == 4000, "mutex across threads");
    failed
}

pub unsafe extern "C" fn get_device_proc_addr(_: *mut c_void, _: *const c_char) -> *const c_void {
    std::ptr::null()
}
