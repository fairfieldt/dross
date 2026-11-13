//! SDL audio for the engine, on the shared audio service. The launcher may give the program an `audio` stream
//! endpoint; without one, `SDL_OpenAudio` fails and the engine runs silent, as before. A thread calls the engine's
//! callback for 48 kHz S16 stereo, under the same lock as `SDL_LockAudio`, and writes each chunk to the stream,
//! keeping about a tenth of a second queued.
use audiod::stream::{self as st, Request};
use dross_abi::vm;
use dross_rt::{Handle, deadline::Deadline, owned, sys};
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

pub const RATE: c_int = 48_000;
/// About 0.1 s; the service holds up to 0.5 s per stream.
const QUEUE_TARGET: u32 = 4_800;

static STREAM: OnceLock<u32> = OnceLock::new();
static LOCKED: AtomicBool = AtomicBool::new(false);
static PAUSED: AtomicBool = AtomicBool::new(true);
static OPEN: AtomicBool = AtomicBool::new(false);
static QUEUED: AtomicU32 = AtomicU32::new(0);

/// Keep the launcher's stream for `SDL_OpenAudio`.
pub fn install(stream: Handle) {
    let _ = STREAM.set(stream.0);
}
pub fn available() -> bool {
    STREAM.get().is_some()
}

type Callback = unsafe extern "C" fn(*mut c_void, *mut u8, c_int);
struct Engine(Callback, *mut c_void);
// SAFETY: SDL's contract: the engine's callback runs on the audio thread, serialised by SDL_LockAudio.
unsafe impl Send for Engine {}

/// Start the audio thread. Returns 0, or -1 if there is no stream or it is already open.
#[unsafe(no_mangle)]
pub extern "C" fn oscar_audio_open(samples: c_int, callback: Option<Callback>, userdata: *mut c_void) -> c_int {
    let (Some(&raw), Some(callback)) = (STREAM.get(), callback) else { return -1 };
    if samples <= 0 || samples > 8192 || OPEN.swap(true, Ordering::AcqRel) {
        return -1;
    }
    let engine = Engine(callback, userdata);
    let frames = samples as usize;
    let spawned = std::thread::Builder::new().name("quake-audio".into()).spawn(move || {
        let engine = engine;
        // SAFETY: the launcher moved this stream endpoint to this process; only this thread uses it.
        let channel = unsafe { owned::Channel::from_raw(Handle(raw)) };
        let mut buffer = vec![0u8; frames * 4];
        let mut id = 0u64;
        while OPEN.load(Ordering::Acquire) {
            if PAUSED.load(Ordering::Acquire) || QUEUED.load(Ordering::Relaxed) > QUEUE_TARGET {
                std::thread::sleep(Duration::from_millis(10));
                QUEUED.store(QUEUED.load(Ordering::Relaxed).saturating_sub(480), Ordering::Relaxed);
                continue;
            }
            lock();
            // SAFETY: the engine's callback with its own userdata, under the SDL audio lock.
            unsafe { (engine.0)(engine.1, buffer.as_mut_ptr(), buffer.len() as c_int) };
            unlock();
            id += 1;
            match write(&channel, id, &buffer) {
                Some((0, queued)) => QUEUED.store(queued, Ordering::Relaxed),
                Some((s, queued)) if s == dross_abi::Error::ShouldWait as i32 => {
                    QUEUED.store(queued.max(QUEUE_TARGET + 1), Ordering::Relaxed);
                }
                // The service closed (no protected speaker path) or refused: stay silent.
                _ => break,
            }
        }
    });
    if spawned.is_err() {
        OPEN.store(false, Ordering::Release);
        return -1;
    }
    0
}
/// One STREAM_WRITE; returns (status, frames queued).
fn write(channel: &owned::Channel, id: u64, pcm: &[u8]) -> Option<(i32, u32)> {
    let size = (pcm.len() as u64).div_ceil(4096) * 4096;
    let memory = owned::Memory::create(size, vm::READ | vm::WRITE).ok()?;
    {
        let map = memory.map(0, size, vm::READ | vm::WRITE).ok()?;
        let ptr = map.as_mut_ptr()?;
        // SAFETY: the fresh mapping is `size` bytes, at least the PCM's length.
        unsafe { std::ptr::copy_nonoverlapping(pcm.as_ptr(), ptr, pcm.len()) };
    }
    let deadline = sys::clock() + 1_500_000_000;
    let request = Request { op: st::STREAM_WRITE, id, deadline, value: (pcm.len() / 4) as u32, flag: 0 };
    let mut message = owned::Message::try_from_bytes(&request.encode()).ok()?;
    message.try_push_handle(memory.into_untyped()).ok()?;
    channel.try_send(message).ok()?;
    let reply = channel.receive(Deadline::at_monotonic_ns(deadline + 500_000_000)).ok()?;
    let b = reply.bytes();
    (b.len() == st::MESSAGE_BYTES).then(|| {
        (i32::from_le_bytes(b[4..8].try_into().unwrap()), u32::from_le_bytes(b[16..20].try_into().unwrap()))
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn oscar_audio_pause(pause: c_int) {
    PAUSED.store(pause != 0, Ordering::Release);
}
#[unsafe(no_mangle)]
pub extern "C" fn oscar_audio_close() {
    OPEN.store(false, Ordering::Release);
}
#[unsafe(no_mangle)]
pub extern "C" fn oscar_audio_lock() {
    lock();
}
#[unsafe(no_mangle)]
pub extern "C" fn oscar_audio_unlock() {
    unlock();
}
fn lock() {
    while LOCKED.swap(true, Ordering::Acquire) {
        std::thread::yield_now();
    }
}
fn unlock() {
    LOCKED.store(false, Ordering::Release);
}
