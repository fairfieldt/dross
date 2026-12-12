//! oscar-python: MicroPython as a native program. Bootstrap: `console` (a channel of raw bytes, such as `oscar-terminal`'s;
//! without one, output goes to the log and input ends at once), `files` (a directory capability, for scripts, import and
//! module `oscar`; or `files-view`, a broker view that reaches one, or both), values `args` (a script to run instead of
//! the prompt). A script's exit code is the program's.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec, vec::Vec};
use core::{
    cell::UnsafeCell,
    ffi::{CStr, c_char, c_int, c_void},
};
use dross_rt::{
    Error, FOREVER, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    protocol::filesystem::{Directory, FileError, open_flags},
    sys,
    thread,
};

/// MicroPython's heap: all of it from the start, or on a 32-bit machine (the VAIO's 112 MB) where it starts, growing by
/// areas up to HEAP_MOST in all as programs need (mpconfigport.h).
#[cfg(target_pointer_width = "64")]
const HEAP: usize = 32 << 20;
#[cfg(target_pointer_width = "32")]
const HEAP: usize = 1 << 20;
#[cfg(target_pointer_width = "32")]
const HEAP_MOST: usize = 16 << 20;
const MAX_FILE: usize = 16 << 20;

unsafe extern "C" {
    fn oscar_python_main(heap: *mut u8, heap_bytes: usize, script: *const c_char) -> c_int;
}

/// What the C calling into this module reaches. MicroPython here is one thread.
struct State {
    console: Option<Handle>,
    files: Option<Directory>,
    input: Vec<u8>,
    input_at: usize,
    output_line: String,
    /// The areas the heap has grown by, and each one's size.
    #[cfg(target_pointer_width = "32")]
    areas: Vec<(usize, usize)>,
}
struct Global(UnsafeCell<Option<State>>);
// SAFETY: only the program's one thread uses it.
unsafe impl Sync for Global {}
static STATE: Global = Global(UnsafeCell::new(None));

fn state() -> &'static mut State {
    // SAFETY: one thread, set before MicroPython starts, and no reference is kept across calls back into C.
    unsafe { (*STATE.0.get()).as_mut().expect("started") }
}

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(60))
}

fn text<'a>(path: *const c_char) -> &'a str {
    // SAFETY: MicroPython passes NUL-terminated strings, which outlive the call.
    unsafe { CStr::from_ptr(path) }.to_str().unwrap_or("\0")
}

/// A path relative to the directory, as in Notepad: a leading slash, or MicroPython's `./`, means the same.
fn relative(path: &str) -> &str {
    path.trim_start_matches("./").trim_start_matches('/')
}

#[unsafe(no_mangle)]
extern "C" fn oscar_console_write(bytes: *const u8, length: usize) {
    // SAFETY: MicroPython passes a valid range.
    let mut bytes = unsafe { core::slice::from_raw_parts(bytes, length) };
    let state = state();
    let Some(console) = state.console else {
        // The log takes lines.
        state.output_line.push_str(&String::from_utf8_lossy(bytes));
        while let Some(end) = state.output_line.find('\n') {
            sys::log(state.output_line[..end].trim_end_matches('\r'));
            state.output_line.drain(..=end);
        }
        return;
    };
    while !bytes.is_empty() {
        let piece = &bytes[..bytes.len().min(60 << 10)];
        match sys::channel_write(console, piece, &[]) {
            Ok(()) => bytes = &bytes[piece.len()..],
            // The terminal's queue is full: its reader is behind.
            Err(Error::ShouldWait) => thread::sleep(Duration::from_millis(1)),
            Err(Error::PeerClosed) => sys::exit(0),
            Err(_) => return,
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn oscar_console_read() -> c_int {
    let state = state();
    if state.input_at == state.input.len() {
        let Some(console) = state.console else { return -1 };
        state.input.resize(60 << 10, 0);
        state.input_at = 0;
        match sys::channel_read(console, &mut state.input, &mut [], FOREVER) {
            Ok((length, _)) => state.input.truncate(length),
            // MicroPython ignores negative input values; terminal EOF must end
            // the process, including raw REPL and scripts writing continuously.
            // results/continuing-work-20261107/python-console-eof/
            Err(Error::PeerClosed) => sys::exit(0),
            Err(_) => {
                state.input.clear();
                return -1;
            }
        }
    }
    if state.input_at == state.input.len() {
        return 0;
    }
    state.input_at += 1;
    c_int::from(state.input[state.input_at - 1])
}

#[unsafe(no_mangle)]
extern "C" fn oscar_clock_ns() -> u64 {
    sys::clock()
}

#[unsafe(no_mangle)]
extern "C" fn oscar_sleep_ms(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

#[unsafe(no_mangle)]
extern "C" fn oscar_fatal(message: *const c_char) -> ! {
    sys::log(text(message));
    sys::exit(-1)
}

#[unsafe(no_mangle)]
extern "C" fn oscar_file_kind(path: *const c_char) -> c_int {
    let Some(files) = state().files.as_mut() else { return 0 };
    let path = relative(text(path));
    if path.is_empty() {
        return 2;
    }
    match files.info(path, soon()) {
        Ok(info) if info.is_directory() => 2,
        Ok(_) => 1,
        Err(_) => 0,
    }
}

#[unsafe(no_mangle)]
extern "C" fn oscar_read_all(path: *const c_char, length: *mut usize, error: *mut c_int) -> *mut u8 {
    let read = (|| {
        let files = state().files.as_mut().ok_or(FileError::Denied)?;
        files.open(relative(text(path)), open_flags::READ, soon())?.read_to_end(MAX_FILE, soon())
    })();
    match read {
        Ok(bytes) => {
            let mut bytes = core::mem::ManuallyDrop::new(bytes.into_boxed_slice());
            // SAFETY: a valid place for the result, from the caller.
            unsafe { *length = bytes.len() };
            bytes.as_mut_ptr()
        }
        Err(failure) => {
            // SAFETY: a valid place for the result, from the caller.
            unsafe { *error = error_code(failure) };
            core::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn oscar_free_all(bytes: *mut u8, length: usize) {
    // SAFETY: oscar_read_all gave out this boxed slice, with this length.
    drop(unsafe { alloc::boxed::Box::from_raw(core::ptr::slice_from_raw_parts_mut(bytes, length)) });
}

fn error_code(error: FileError) -> c_int {
    match error {
        FileError::NotFound => 1,
        FileError::Exists => 2,
        FileError::Denied => 3,
        FileError::NotDirectory => 4,
        FileError::IsDirectory => 5,
        FileError::NotEmpty => 6,
        FileError::NoSpace => 7,
        FileError::Invalid => 8,
        FileError::TooLarge => 9,
        _ => 10,
    }
}

#[unsafe(no_mangle)]
extern "C" fn oscar_error_text(error: c_int) -> *const c_char {
    let message: &CStr = match error {
        1 => c"no such file",
        2 => c"already exists",
        3 => c"not allowed",
        4 => c"not a directory",
        5 => c"is a directory",
        6 => c"directory not empty",
        7 => c"no space",
        8 => c"bad name",
        9 => c"too large",
        _ => c"failed",
    };
    message.as_ptr()
}

fn with_files(run: impl FnOnce(&mut Directory) -> Result<(), FileError>) -> c_int {
    let Some(files) = state().files.as_mut() else { return error_code(FileError::Denied) };
    run(files).map_or_else(error_code, |()| 0)
}

#[unsafe(no_mangle)]
extern "C" fn oscar_write_all(path: *const c_char, bytes: *const u8, length: usize) -> c_int {
    // SAFETY: MicroPython passes a valid range.
    let bytes = unsafe { core::slice::from_raw_parts(bytes, length) };
    with_files(|files| {
        let flags = open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE;
        let mut file = files.open(relative(text(path)), flags, soon())?;
        file.write_all(0, bytes, soon())?;
        file.sync(soon())
    })
}

#[unsafe(no_mangle)]
extern "C" fn oscar_remove(path: *const c_char) -> c_int {
    with_files(|files| files.remove(relative(text(path)), soon()))
}

#[unsafe(no_mangle)]
extern "C" fn oscar_make_directory(path: *const c_char) -> c_int {
    with_files(|files| files.create_directory(relative(text(path)), soon()))
}

#[unsafe(no_mangle)]
extern "C" fn oscar_list(
    path: *const c_char,
    entry: extern "C" fn(*mut c_void, *const u8, usize, c_int),
    context: *mut c_void,
) -> c_int {
    // Collected first: the callback allocates in Python, which may raise and not come back.
    let mut rows = Vec::new();
    let listed = with_files(|files| {
        let path = relative(text(path));
        let mut below;
        let directory = if path.is_empty() {
            files
        } else {
            below = files.open_directory(path, false, soon())?;
            &mut below
        };
        let mut cursor = 0;
        loop {
            let (entries, next) = directory.list(cursor, soon())?;
            rows.extend(entries);
            if next == 0 {
                return Ok(());
            }
            cursor = next;
        }
    });
    if listed == 0 {
        for row in &rows {
            entry(context, row.name.as_ptr(), row.name.len(), c_int::from(row.mode & 0o170000 == 0o040000));
        }
    }
    listed
}

#[cfg(target_pointer_width = "32")]
const AREA_ALIGN: usize = 16;

#[cfg(target_pointer_width = "32")]
#[unsafe(no_mangle)]
extern "C" fn oscar_heap_room() -> usize {
    (HEAP_MOST - HEAP).saturating_sub(state().areas.iter().map(|&(_, bytes)| bytes).sum())
}

#[cfg(target_pointer_width = "32")]
#[unsafe(no_mangle)]
extern "C" fn oscar_heap_grow(bytes: usize) -> *mut u8 {
    let Ok(layout) = core::alloc::Layout::from_size_align(bytes, AREA_ALIGN) else { return core::ptr::null_mut() };
    // SAFETY: a layout of nonzero size; null when the program's memory has no room, which MicroPython reports.
    let area = unsafe { alloc::alloc::alloc(layout) };
    if !area.is_null() {
        state().areas.push((area as usize, bytes));
    }
    area
}

#[cfg(target_pointer_width = "32")]
#[unsafe(no_mangle)]
extern "C" fn oscar_heap_shrink(area: *mut u8) {
    let areas = &mut state().areas;
    let Some(at) = areas.iter().position(|&(start, _)| start == area as usize) else {
        oscar_fatal(c"freed a heap area it never had".as_ptr())
    };
    let (_, bytes) = areas.swap_remove(at);
    // SAFETY: oscar_heap_grow allocated it with this layout, and MicroPython uses it no longer.
    unsafe { alloc::alloc::dealloc(area, core::alloc::Layout::from_size_align_unchecked(bytes, AREA_ALIGN)) };
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("python bootstrap");
    let _ = sys::close(bootstrap);
    // With `files-view` too, as the launcher gives it, it connects again when the file service restarts.
    let files = Directory::from_bootstrap(&b, "files");
    // SAFETY: nothing else is running yet.
    unsafe {
        *STATE.0.get() = Some(State {
            console: b.handle("console"),
            files,
            input: Vec::new(),
            input_at: 0,
            output_line: String::new(),
            #[cfg(target_pointer_width = "32")]
            areas: Vec::new(),
        });
    }
    let mut heap = vec![0u8; HEAP];
    let mut script: Option<Vec<u8>> = b.value("args").map(|path| {
        let mut path = path.as_bytes().to_vec();
        path.push(0);
        path
    });
    let script = script.as_mut().map_or(core::ptr::null(), |path| path.as_ptr().cast());
    // SAFETY: a heap for MicroPython to own, and a NUL-terminated path or none.
    unsafe { oscar_python_main(heap.as_mut_ptr(), HEAP, script) }
}
