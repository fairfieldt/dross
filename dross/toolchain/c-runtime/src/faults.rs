//! Native engine fault callbacks. An explicitly delegated endpoint connects a
//! dedicated in-process thread to the trusted external fault supervisor.
use core::ffi::{c_int, c_void};
use dross_rt::Error;
use dross_rt::deadline::{Deadline, Duration};
use dross_rt::fault::dispatch::{self, Packet, Registers};
use dross_rt::owned::Channel;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread::JoinHandle;

pub type Handler = unsafe extern "C" fn(u32, u64, *mut Registers, *mut c_void) -> c_int;

#[derive(Clone, Copy)]
struct Registration {
    handler: Handler,
    userdata: usize,
    references: usize,
}
struct State {
    worker: Option<JoinHandle<()>>,
    live: bool,
    closing: bool,
    active: bool,
    registration: Option<Registration>,
}
static STATE: Mutex<State> = Mutex::new(State {
    worker: None,
    live: false,
    closing: false,
    active: false,
    registration: None,
});
// Serialize whole install/shutdown transitions, including the unlocked join.
// A timeout leaves closing state intact; a later shutdown can retry custody.
static LIFECYCLE: Mutex<()> = Mutex::new(());
static DRAIN: Condvar = Condvar::new();
static STOP: AtomicBool = AtomicBool::new(false);

fn native_error(error: Error) -> io::Error {
    let code = match error {
        Error::TimedOut => 110,
        Error::PeerClosed => 32,
        Error::NoMemory | Error::NoResources => 12,
        Error::AccessDenied => 13,
        _ => 22,
    };
    io::Error::from_raw_os_error(code)
}
fn failure(code: i32) -> c_int {
    // SAFETY: native errno is initialized per thread by the C runtime.
    unsafe {
        *crate::__errno_location() = code;
    }
    -1
}

/// Transfer endpoint ownership and prove the external route before starting the
/// handler thread. Call before engine initialization. Failure closes this newly
/// supplied endpoint; it never replaces an existing route or signal handler.
pub fn install(endpoint: Channel) -> io::Result<()> {
    crate::link();
    let _lifecycle = LIFECYCLE.try_lock().map_err(|_| io::Error::from_raw_os_error(16))?;
    let mut state = STATE.lock().unwrap();
    if state.closing || state.worker.is_some() || state.live {
        return Err(io::Error::from_raw_os_error(16));
    }
    dispatch::send(&endpoint, Packet::hello(dispatch::HELLO)).map_err(native_error)?;
    let ready = dispatch::receive(&endpoint, Deadline::from_now(Duration::from_secs(5)))
        .map_err(native_error)?;
    if ready != Packet::hello(dispatch::READY) {
        return Err(io::Error::from_raw_os_error(22));
    }
    STOP.store(false, Ordering::Release);
    state.live = true;
    match std::thread::Builder::new()
        .name("native-fault".into())
        .spawn(move || worker(endpoint))
    {
        Ok(worker) => {
            state.worker = Some(worker);
            Ok(())
        }
        Err(error) => {
            state.live = false;
            Err(error)
        }
    }
}

/// Unregister engine callbacks before stopping their thread. A timeout retains
/// the worker and its ownership, so callers must not treat it as completed drain.
pub fn shutdown(deadline: Deadline) -> io::Result<()> {
    let _lifecycle = LIFECYCLE.try_lock().map_err(|_| io::Error::from_raw_os_error(16))?;
    if deadline.is_forever() {
        return Err(io::Error::from_raw_os_error(22));
    }
    {
        let mut state = STATE.lock().unwrap();
        if state.registration.is_some()
            || state.active
            || (state.closing && !STOP.load(Ordering::Acquire))
        {
            return Err(io::Error::from_raw_os_error(16));
        }
        state.closing = true;
        STOP.store(true, Ordering::Release);
    }
    loop {
        let mut state = STATE.lock().unwrap();
        if state
            .worker
            .as_ref()
            .is_none_or(|worker| worker.is_finished())
        {
            let worker = state.worker.take();
            state.live = false;
            state.closing = false;
            drop(state);
            if let Some(worker) = worker {
                worker.join().map_err(|_| io::Error::from_raw_os_error(5))?;
            }
            return Ok(());
        }
        drop(state);
        if deadline.has_elapsed() {
            return Err(io::Error::from_raw_os_error(110));
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[unsafe(no_mangle)]
/// # Safety
/// Handler and userdata must be callable from the dedicated native thread and
/// remain valid until the matching final unregister succeeds.
pub unsafe extern "C" fn dross_native_fault_register(
    handler: Option<Handler>,
    userdata: *mut c_void,
) -> c_int {
    let Some(handler) = handler else {
        return failure(22);
    };
    let mut state = STATE.lock().unwrap();
    if !state.live || STOP.load(Ordering::Acquire) {
        return failure(19);
    }
    if state.closing {
        return failure(16);
    }
    if let Some(mut registered) = state.registration {
        if registered.handler as usize != handler as usize
            || registered.userdata != userdata as usize
        {
            return failure(16);
        }
        let Some(references) = registered.references.checked_add(1) else {
            return failure(75);
        };
        registered.references = references;
        state.registration = Some(registered);
    } else {
        state.registration = Some(Registration {
            handler,
            userdata: userdata as usize,
            references: 1,
        });
    }
    0
}

#[unsafe(no_mangle)]
/// # Safety
/// Use the same live handler/userdata registration and retain its storage when
/// this call reports a failure, including a bounded drain timeout.
pub unsafe extern "C" fn dross_native_fault_unregister(
    handler: Option<Handler>,
    userdata: *mut c_void,
) -> c_int {
    let Some(handler) = handler else {
        return failure(22);
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let mut state = STATE.lock().unwrap();
    let Some(mut registered) = state.registration else {
        return failure(22);
    };
    if state.closing
        || registered.handler as usize != handler as usize
        || registered.userdata != userdata as usize
    {
        return failure(22);
    }
    if state.active
        && state
            .worker
            .as_ref()
            .is_some_and(|worker| worker.thread().id() == std::thread::current().id())
    {
        return failure(35);
    }
    if registered.references > 1 {
        registered.references -= 1;
        state.registration = Some(registered);
        return 0;
    }
    state.closing = true;
    while state.active {
        let remaining = until.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            state.closing = false;
            return failure(16);
        }
        let (next, _) = DRAIN.wait_timeout(state, remaining).unwrap();
        state = next;
    }
    state.registration = None;
    state.closing = false;
    0
}

fn worker(endpoint: Channel) {
    while !STOP.load(Ordering::Acquire) {
        let mut request =
            match dispatch::receive(&endpoint, Deadline::from_now(Duration::from_millis(100))) {
                Ok(request) => request,
                Err(Error::TimedOut | Error::ShouldWait) => continue,
                Err(_) => break,
            };
        if request.operation != dispatch::FAULT
            || request.sequence == 0
            || !matches!(
                request.kind,
                dispatch::MEMORY | dispatch::ILLEGAL_INSTRUCTION
            )
        {
            break;
        }
        let registered = {
            let mut state = STATE.lock().unwrap();
            if state.closing {
                None
            } else {
                let registration = state.registration;
                state.active = registration.is_some();
                registration
            }
        };
        let original = request.registers;
        let handled = if let Some(registered) = registered {
            // SAFETY: registration promises this code/data remains live until
            // final unregister drains the active callback. It runs in the
            // stopped process's own address space, on this dedicated thread.
            let result = unsafe {
                (registered.handler)(
                    request.kind,
                    request.address,
                    &mut request.registers,
                    registered.userdata as *mut c_void,
                )
            };
            let mut state = STATE.lock().unwrap();
            state.active = false;
            DRAIN.notify_all();
            result == 1
                && request.registers.fp == original.fp
                && request.registers.sp == original.sp
                && request.registers.lr == original.lr
                && request.registers.pc != 0
                && request.registers.pc < dross_rt::abi::USER_TOP
        } else {
            false
        };
        request.operation = if handled {
            dispatch::RESUME
        } else {
            dispatch::UNHANDLED
        };
        if !handled {
            request.registers = original;
        }
        if dispatch::send(&endpoint, request).is_err() {
            break;
        }
    }
    let mut state = STATE.lock().unwrap();
    state.live = false;
    DRAIN.notify_all();
}
