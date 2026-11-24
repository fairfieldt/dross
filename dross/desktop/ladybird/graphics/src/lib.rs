//! The compositor's native GL boundary. Context names and dispatch stay on the
//! creating thread; only completed pixel snapshots cross process boundaries.
use dross_native_gl::{Api, Context, Error};
use dross_rt::bootstrap::Bootstrap;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::{CStr, CString, c_char, c_void},
    sync::{OnceLock, atomic::{AtomicU64, Ordering}},
};

struct Backend {
    hardware: bool,
    test_ganesh: bool,
    name: CString,
}
struct Entry {
    context: Context,
    lost: bool,
}
static BACKEND: OnceLock<Backend> = OnceLock::new();
static NEXT: AtomicU64 = AtomicU64::new(1);
static LIVE: AtomicU64 = AtomicU64::new(0);
static CREATED: AtomicU64 = AtomicU64::new(0);
static DRAINS: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static CONTEXTS: RefCell<BTreeMap<u64, Entry>> = const { RefCell::new(BTreeMap::new()) };
}

/// Initialize from the compositor's delegated provider. The native module
/// duplicates the grants it owns; the caller still owns its bootstrap slots.
pub fn initialize(boot: &Bootstrap) -> Result<(), String> {
    if BACKEND.get().is_some() {
        return Err("Ladybird graphics already initialized".into());
    }
    let gpus = boot.handles.iter().filter(|(name, _)| name == "gpu").count();
    let drivers = boot.handles.iter().filter(|(name, _)| name == "vulkan-driver").count();
    let hardware = match (gpus, drivers) {
        (0, 0) => false,
        (1, 1) => {
            dross_native_vulkan::initialize(boot)?;
            true
        }
        _ => return Err(format!("invalid Ladybird graphics grants: {gpus} GPUs, {drivers} drivers")),
    };
    let name = if hardware {
        format!("zink/{}", dross_native_vulkan::family().ok_or("unnamed graphics driver")?)
    } else {
        "softpipe".into()
    };
    println!("ladybird-graphics: backend={name} hardware={hardware}");
    BACKEND.set(Backend { hardware, test_ganesh: boot.value("ladybird-test-ganesh") == Some("1"),
                         name: CString::new(name).unwrap() })
        .map_err(|_| "concurrent Ladybird graphics initialization".into())
}

/// Call after C++/ANGLE/Skia destruction on every GL-owning thread. A surviving
/// context is not proof of completion, so it cannot become normal retirement.
pub fn finish() {
    if LIVE.load(Ordering::Acquire) != 0 {
        eprintln!("ladybird-graphics: live contexts at shutdown");
        ladybird_gl_retain_custody();
    }
    if ladybird_gl_hardware() == 1 {
        for (operation, count, total_ns, max_ns) in dross_native_vulkan::driver_call_timings() {
            println!("ladybird-graphics: driver-call {operation} {count} {total_ns} {max_ns}");
        }
        dross_native_vulkan::shutdown_finite();
    }
    println!("ladybird-graphics: retired contexts={} completed-drains={} hardware={}",
        CREATED.load(Ordering::Relaxed), DRAINS.load(Ordering::Relaxed), ladybird_gl_hardware());
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gl_hardware() -> i32 {
    i32::from(BACKEND.get().is_some_and(|backend| backend.hardware))
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gl_test_ganesh() -> i32 {
    i32::from(BACKEND.get().is_some_and(|backend| backend.test_ganesh))
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gl_backend_name() -> *const c_char {
    BACKEND.get().map_or(c"uninitialized".as_ptr(), |backend| backend.name.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gl_create(api: u32, major: u32, minor: u32, width: u32, height: u32) -> u64 {
    let Some(backend) = BACKEND.get() else { return 0 };
    let api = match api {
        0 => Api::OpenGl { major, minor },
        1 => Api::Gles { major, minor },
        _ => return 0,
    };
    let context = if backend.hardware {
        let Some(device) = dross_native_gl::device() else { return 0 };
        Context::hardware(device, dross_native_gl::Driver::ZinkHoneykrisp, api, width, height)
    } else {
        Context::software(api, width, height)
    };
    let context = match context {
        Ok(context) => context,
        Err(error) => {
            eprintln!("ladybird-graphics: context creation failed: {error:?}");
            return 0;
        }
    };
    let get_string = context.proc_address(c"glGetString");
    if !get_string.is_null() {
        // The newly created context is current. glGetString's static strings
        // are copied into the diagnostic before any context switch/destruction.
        let get_string: unsafe extern "C" fn(u32) -> *const c_char = unsafe { std::mem::transmute(get_string) };
        let renderer = unsafe { get_string(0x1f01) };
        if !renderer.is_null() {
            println!("ladybird-graphics: GL_RENDERER={}", unsafe { CStr::from_ptr(renderer) }.to_string_lossy());
        }
    }
    let Ok(id) = NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |next| next.checked_add(1)) else {
        drop(context);
        return 0;
    };
    CONTEXTS.with(|contexts| contexts.borrow_mut().insert(id, Entry { context, lost: false }));
    LIVE.fetch_add(1, Ordering::Release);
    CREATED.fetch_add(1, Ordering::Relaxed);
    id
}

fn operation(id: u64, call: impl FnOnce(&mut Context) -> Result<(), Error>) -> i32 {
    CONTEXTS.with(|contexts| {
        let mut contexts = contexts.borrow_mut();
        let Some(entry) = contexts.get_mut(&id) else { return 0 };
        if entry.lost { return 0 }
        match call(&mut entry.context) {
            Ok(()) => 1,
            Err(error) => {
                entry.lost |= matches!(error, Error::ContextLost);
                eprintln!("ladybird-graphics: context operation failed: {error:?}");
                0
            }
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gl_make_current(id: u64) -> i32 {
    operation(id, |context| context.make_current())
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gl_release_current(id: u64) -> i32 {
    operation(id, |context| context.release_current())
}
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gl_resize(id: u64, width: u32, height: u32) -> i32 {
    operation(id, |context| context.resize(width, height))
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gl_drain(id: u64) -> i32 {
    CONTEXTS.with(|contexts| {
        let mut contexts = contexts.borrow_mut();
        let Some(entry) = contexts.get_mut(&id) else { return 0 };
        match entry.context.drain() {
            Ok(()) => {
                DRAINS.fetch_add(1, Ordering::Relaxed);
                1
            }
            Err(error) => {
                entry.lost = true;
                eprintln!("ladybird-graphics: completion failed: {error:?}");
                0
            }
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gl_destroy(id: u64) -> i32 {
    if ladybird_gl_drain(id) != 1 { return 0 }
    CONTEXTS.with(|contexts| {
        let Some(entry) = contexts.borrow_mut().remove(&id) else { return 0 };
        // Native GL repeats checked retirement, retaining custody if a late
        // destructor/driver failure invalidates the earlier successful drain.
        drop(entry);
        LIVE.fetch_sub(1, Ordering::Release);
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gl_lost(id: u64) -> i32 {
    CONTEXTS.with(|contexts| i32::from(contexts.borrow().get(&id).is_none_or(|entry| entry.lost)))
}

/// # Safety
/// `name` is a live, NUL-terminated GL entry-point name from the C++ caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_gl_get_proc_address(id: u64, name: *const c_char) -> *const c_void {
    if name.is_null() { return std::ptr::null(); }
    let name = unsafe { CStr::from_ptr(name) };
    CONTEXTS.with(|contexts| contexts.borrow().get(&id)
        .map_or(std::ptr::null(), |entry| entry.context.proc_address(name)))
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gl_retain_custody() -> ! {
    eprintln!("ladybird-graphics: GPU_CUSTODY_RETAINED");
    loop { std::thread::park(); }
}
