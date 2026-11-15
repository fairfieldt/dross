//! SDL audio for the engine, on the shared audio service. The launcher may give the program an `audio` stream
//! endpoint and an `audio-view` to open another with; without either, `SDL_OpenAudio` fails and the engine runs
//! silent, as before. A thread calls the engine's callback for 48 kHz S16 stereo (sdl.c fixes the format), under the
//! same lock as `SDL_LockAudio`, and writes each chunk through audiod's playback client, keeping about a tenth of a
//! second queued. When the service restarts, the client opens a new stream and the engine hears a short gap.
use audiod::playback::{Playback, Wrote};
use dross_rt::Handle;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

/// About 0.1 s; the service holds up to 0.5 s per stream.
const QUEUE_TARGET: u32 = 4_800;

/// The launcher's `audio` stream and `audio-view`, as raw handles until the audio thread takes them.
static STREAM: OnceLock<(Option<u32>, Option<u32>)> = OnceLock::new();
static LOCKED: AtomicBool = AtomicBool::new(false);
static PAUSED: AtomicBool = AtomicBool::new(true);
static OPEN: AtomicBool = AtomicBool::new(false);
static QUEUED: AtomicU32 = AtomicU32::new(0);

/// Keep the launcher's stream and view for `SDL_OpenAudio`.
pub fn install(stream: Option<Handle>, view: Option<Handle>) {
    if stream.is_some() || view.is_some() {
        let _ = STREAM.set((stream.map(|h| h.0), view.map(|h| h.0)));
    }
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
    let (Some(&(stream, view)), Some(callback)) = (STREAM.get(), callback) else { return -1 };
    if samples <= 0 || samples > 8192 || OPEN.swap(true, Ordering::AcqRel) {
        return -1;
    }
    let engine = Engine(callback, userdata);
    let frames = samples as usize;
    let spawned = std::thread::Builder::new().name("quake-audio".into()).spawn(move || {
        let engine = engine;
        // SAFETY: the launcher moved these endpoints to this process; only this thread uses them.
        let mut playback = unsafe { Playback::from_handles(stream.map(Handle), view.map(Handle)) };
        let mut buffer = vec![0u8; frames * 4];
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
            match playback.write(&buffer) {
                Ok(Wrote::Queued(queued)) => QUEUED.store(queued, Ordering::Relaxed),
                Ok(Wrote::Full(queued)) => QUEUED.store(queued.max(QUEUE_TARGET + 1), Ordering::Relaxed),
                // The service is between runs: this chunk is a gap. Take as long as it would have played.
                Ok(Wrote::Dropped(dropped)) => {
                    QUEUED.store(0, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_micros(dropped as u64 * 1_000_000 / 48_000));
                }
                // No service (no protected speaker path), or none came back within the client's bound: stay silent.
                Err(_) => break,
            }
        }
    });
    if spawned.is_err() {
        OPEN.store(false, Ordering::Release);
        return -1;
    }
    0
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
