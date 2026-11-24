//! Actual audiod conversations. The base Directory remains on the service's
//! event-loop thread; every playback gets its own delegated conversation.
use audiod::playback::{Channels, Playback, Wrote};
use dross_rt::{Error, owned::{Channel, OwnedHandle}, protocol::{directory, schema}, deadline::{Deadline, Duration}, sys};
use std::{cell::RefCell, sync::{Mutex, atomic::{AtomicBool, Ordering}}};

thread_local! { static AUDIO: RefCell<Option<directory::Client>> = const { RefCell::new(None) }; }
static MICROPHONE: Mutex<Option<Channel>> = Mutex::new(None);
static CAPTURE_AVAILABLE: AtomicBool = AtomicBool::new(false);
static CAPTURE_FORMAT: Mutex<(u32, u32)> = Mutex::new((0, 0));
pub fn install(audio: Option<OwnedHandle>, microphone: Option<OwnedHandle>) {
    AUDIO.with(|slot| *slot.borrow_mut() = audio.map(directory::Client::new));
    let microphone = microphone.and_then(|endpoint| {
        // A successful request verifies the kernel object is a channel, in
        // addition to querying format without enabling capture.
        match audiod::capture::client::information(endpoint.as_handle().as_raw(), deadline()) {
            Ok(info) => {
                *CAPTURE_FORMAT.lock().unwrap() = (info.channels, info.rate);
                Some(unsafe { Channel::from_raw(endpoint.into_raw()) })
            }
            Err(error) => { eprintln!("microphone grant unavailable: {error:?}"); None }
        }
    });
    CAPTURE_AVAILABLE.store(microphone.is_some(), Ordering::Release);
    *MICROPHONE.lock().unwrap() = microphone;
}
fn errno(error: Error) -> i32 {
    match error {
        Error::AccessDenied => 13, Error::PeerClosed | Error::BadHandle => 32,
        Error::TimedOut | Error::ShouldWait => 11, Error::Busy => 16,
        Error::NoMemory => 12, Error::NotSupported => 95, Error::NotFound => 19,
        _ => 5,
    }
}
fn deadline() -> u64 { sys::clock().saturating_add(200_000_000) }

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_audio_devices(channels: *mut u32, rate: *mut u32) -> i32 {
    let playback = AUDIO.with(|slot| slot.borrow().is_some());
    if CAPTURE_AVAILABLE.load(Ordering::Acquire) {
        if let Some(endpoint) = MICROPHONE.lock().unwrap().as_ref() {
            match audiod::capture::client::information(endpoint.as_handle().as_raw(), deadline()) {
                Ok(info) => *CAPTURE_FORMAT.lock().unwrap() = (info.channels, info.rate),
                Err(Error::PeerClosed | Error::BadHandle | Error::AccessDenied) => CAPTURE_AVAILABLE.store(false, Ordering::Release),
                Err(error) => return -errno(error),
            }
        }
    }
    let (count, hz) = *CAPTURE_FORMAT.lock().unwrap();
    unsafe { *channels = count; *rate = hz; }
    i32::from(playback) | (i32::from(CAPTURE_AVAILABLE.load(Ordering::Acquire) && count != 0 && hz != 0) << 1)
}

struct Output { playback: Playback<Channels> }
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_audio_output_create(error: *mut i32) -> *mut Output {
    let view = AUDIO.with(|slot| {
        let mut slot = slot.borrow_mut();
        let base = slot.as_mut().ok_or(19)?;
        let rules = [directory::Rule { name: "audio".into(), protocol: schema::PROTOCOL_AUDIO, rights: directory::ENDPOINT_RIGHTS }];
        base.delegate(&rules, Deadline::from_now(Duration::from_secs(3)))
            .map_err(|_| 19)?.into_endpoint().ok_or(9)
    });
    match view {
        Ok(view) => Box::into_raw(Box::new(Output { playback: Playback::new(Channels::new(Some(view)), None, Default::default()) })),
        Err(code) => { unsafe { *error = code }; std::ptr::null_mut() }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_audio_output_connect(output: *mut Output) -> i32 {
    unsafe { &mut *output }.playback.connect().map(i32::from).unwrap_or_else(|e| -errno(e))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_audio_output_queued(output: *mut Output) -> i64 {
    unsafe { &mut *output }.playback.queued_frames().map(i64::from).unwrap_or_else(|e| -i64::from(errno(e)))
}
/// 0 accepted, 1 full (retry the same samples), 2 provider-restart gap.
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_audio_output_write(output: *mut Output, samples: *const f32, count: usize, volume: f64) -> i32 {
    if count == 0 || count > 96_000 || count % 2 != 0 { return -22; }
    let input = unsafe { std::slice::from_raw_parts(samples, count) };
    let mut pcm = Vec::with_capacity(count * 2);
    for value in input {
        let scaled = (f64::from(*value) * volume).clamp(-1.0, 1.0);
        let sample = (scaled * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    match unsafe { &mut *output }.playback.write(&pcm) {
        Ok(Wrote::Queued(_)) => 0, Ok(Wrote::Full(_)) => 1, Ok(Wrote::Dropped(_)) => 2,
        Err(error) => -errno(error),
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_audio_output_discard(output: *mut Output) {
    unsafe { &mut *output }.playback.discard_queued();
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_audio_output_destroy(output: *mut Output) { drop(unsafe { Box::from_raw(output) }); }

struct Input { endpoint: Option<Channel>, channels: u32, rate: u32 }
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_audio_input_create(channels: *mut u32, rate: *mut u32, error: *mut i32) -> *mut Input {
    let Some(endpoint) = MICROPHONE.lock().unwrap().take() else { unsafe { *error = if CAPTURE_AVAILABLE.load(Ordering::Acquire) { 16 } else { 13 } }; return std::ptr::null_mut() };
    match audiod::capture::client::start(endpoint.as_handle().as_raw(), deadline()) {
        Ok(info) if info.channels > 0 && info.channels <= 8 && info.rate > 0 => {
            *CAPTURE_FORMAT.lock().unwrap() = (info.channels, info.rate);
            unsafe { *channels = info.channels; *rate = info.rate; }
            Box::into_raw(Box::new(Input { endpoint: Some(endpoint), channels: info.channels, rate: info.rate }))
        }
        result => {
            let failure = result.err().unwrap_or(Error::NotSupported);
            if matches!(failure, Error::PeerClosed | Error::BadHandle | Error::AccessDenied) {
                CAPTURE_AVAILABLE.store(false, Ordering::Release);
            } else {
                let _ = audiod::capture::client::stop(endpoint.as_handle().as_raw(), deadline());
                *MICROPHONE.lock().unwrap() = Some(endpoint);
            }
            unsafe { *error = errno(failure) }; std::ptr::null_mut()
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_audio_input_read(input: *mut Input, samples: *mut f32, capacity: usize) -> isize {
    let input = unsafe { &mut *input };
    let frames = (capacity / input.channels as usize).min(audiod::capture::MAX_READ_FRAMES as usize);
    let endpoint = input.endpoint.as_ref().unwrap().as_handle().as_raw();
    match audiod::capture::client::read(endpoint, frames as u32, deadline()) {
        Ok((info, bytes)) => {
            if info.channels != input.channels || info.rate != input.rate || bytes.len() / 2 > capacity { return -5; }
            for (index, pair) in bytes.chunks_exact(2).enumerate() {
                unsafe { *samples.add(index) = f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0; }
            }
            (bytes.len() / 2) as isize
        }
        Err(error) => {
            if matches!(error, Error::AccessDenied | Error::PeerClosed | Error::BadHandle) { CAPTURE_AVAILABLE.store(false, Ordering::Release); }
            -(errno(error) as isize)
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_audio_input_destroy(input: *mut Input) {
    let mut input = unsafe { Box::from_raw(input) };
    let endpoint = input.endpoint.take().unwrap();
    if audiod::capture::client::stop(endpoint.as_handle().as_raw(), deadline()).is_ok() && CAPTURE_AVAILABLE.load(Ordering::Acquire) {
        *MICROPHONE.lock().unwrap() = Some(endpoint);
    } else { CAPTURE_AVAILABLE.store(false, Ordering::Release); }
}
