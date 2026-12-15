//! The program's playback stream, for `platform/SDL_drossaudio.c`: SDL's audio thread writes 48 kHz S16 stereo, with
//! about a tenth of a second queued. A restarted audio service is a short gap (audiod's `Playback`).
use audiod::playback::{Channels, Playback, Wrote};
use dross_rt::Handle;
use std::{
    ffi::c_int,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const RATE: u64 = 48_000;
const FRAME_BYTES: usize = 4;
const QUEUE_TARGET: u64 = RATE / 10;

/// The launcher's `audio-view`, as a raw handle until SDL opens its device.
static VIEW: OnceLock<u32> = OnceLock::new();
static STREAM: Mutex<Option<Stream>> = Mutex::new(None);

struct Stream {
    playback: Playback<Channels>,
    /// Frames queued in the service, when it last said.
    queued: u64,
    at: Instant,
}
// SAFETY: it holds handles, which belong to the process and not to a thread, and STREAM's lock has one thread at a
// time use them. They aren't Send only because the view's object type isn't checked.
unsafe impl Send for Stream {}

/// Gives SDL the launcher's view. Without it there's no audio device.
pub fn install(view: Handle) {
    let _ = VIEW.set(view.0);
}

impl Stream {
    /// How long until the queue is down to its target.
    fn surplus(&self) -> Duration {
        let played = self.at.elapsed().as_micros() as u64 * RATE / 1_000_000;
        Duration::from_micros(
            self.queued
                .saturating_sub(played)
                .saturating_sub(QUEUE_TARGET)
                * 1_000_000
                / RATE,
        )
    }
}

#[unsafe(no_mangle)]
extern "C" fn oscar_sdl_audio_available() -> bool {
    VIEW.get().is_some()
}

#[unsafe(no_mangle)]
extern "C" fn oscar_sdl_audio_open() -> bool {
    let Some(&view) = VIEW.get() else {
        return false;
    };
    // The stream outlives SDL's device, so a program may close and open it again.
    STREAM.lock().unwrap().get_or_insert_with(|| Stream {
        // SAFETY: the launcher moved the view to this process, and only this stream uses it.
        playback: unsafe { Playback::from_view(Handle(view)) },
        queued: 0,
        at: Instant::now(),
    });
    true
}

#[unsafe(no_mangle)]
extern "C" fn oscar_sdl_audio_close() {}

#[unsafe(no_mangle)]
extern "C" fn oscar_sdl_audio_wait() {
    let wait = STREAM
        .lock()
        .unwrap()
        .as_ref()
        .map_or(Duration::ZERO, Stream::surplus);
    std::thread::sleep(wait);
}

/// False when the service is gone for good, which ends SDL's device.
///
/// # Safety
/// `pcm` holds `bytes` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn oscar_sdl_audio_write(pcm: *const u8, bytes: c_int) -> bool {
    // SAFETY: the caller's.
    let pcm = unsafe { core::slice::from_raw_parts(pcm, bytes as usize) };
    loop {
        let full = {
            let mut guard = STREAM.lock().unwrap();
            let Some(stream) = guard.as_mut() else {
                return false;
            };
            let (queued, full) = match stream.playback.write(pcm) {
                Ok(Wrote::Queued(queued)) => (queued as u64, false),
                Ok(Wrote::Full(queued)) => (queued as u64, true),
                // The service is between runs: this chunk is a gap, as long as it would have played.
                Ok(Wrote::Dropped(_)) => (QUEUE_TARGET + (pcm.len() / FRAME_BYTES) as u64, false),
                Err(_) => return false,
            };
            (stream.queued, stream.at) = (queued, Instant::now());
            full
        };
        if !full {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
