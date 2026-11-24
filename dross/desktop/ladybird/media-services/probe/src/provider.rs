//! VM fixture: production Directory broker, audiod Mixer and Captures, with
//! deterministic PCM in place of a hardware DMA engine. No host audio device.
use audiod::{capture, stream};
use dross_rt::{Error, Handle, deadline::Deadline, owned::{self, Channel, Memory, OwnedHandle}, protocol::{directory, schema}, sys};
use std::sync::{Arc, atomic::{AtomicBool, AtomicU64, Ordering}};

#[derive(Default)]
pub struct Metrics {
    pub played: AtomicU64,
    pub nonzero: AtomicU64,
    pub writes: AtomicU64,
    pub silence: AtomicU64,
    pub closes: AtomicU64,
    pub capture_starts: AtomicU64,
    pub capture_stops: AtomicU64,
    pub revoke: AtomicBool,
    pub stop: AtomicBool,
}
pub struct Fixture { pub metrics: Arc<Metrics>, thread: Option<std::thread::JoinHandle<()>> }
impl Fixture {
    pub fn start() -> (Self, OwnedHandle, OwnedHandle) {
        let (view, view_server) = Channel::pair().unwrap();
        let (mic, mic_server) = Channel::pair().unwrap();
        let metrics = Arc::new(Metrics::default());
        let shared = metrics.clone();
        let thread = std::thread::spawn(move || run(view_server, mic_server, shared));
        (Self { metrics, thread: Some(thread) }, view.into_untyped(), mic.into_untyped())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.metrics.stop.store(true, Ordering::Release);
        self.thread.take().unwrap().join().unwrap();
    }
}
fn run(view: Channel, mic: Channel, metrics: Arc<Metrics>) {
    let mut broker = directory::Server::new().unwrap();
    broker.add_view(view.into_untyped(), vec![directory::Rule { name: "audio".into(), protocol: schema::PROTOCOL_AUDIO, rights: directory::ENDPOINT_RIGHTS }], false).unwrap();
    let (provider, endpoint) = Channel::pair().unwrap();
    broker.add_provider("audio", schema::PROTOCOL_AUDIO, directory::ENDPOINT_RIGHTS, endpoint.into_untyped()).unwrap();
    let mut factories = Vec::<OwnedHandle>::new();
    let mut streams = Vec::<(u64, Channel)>::new();
    let mut mixer = stream::Mixer::new();
    mixer.volume = stream::Volume { level: 100, muted: false };
    let mut captures = capture::Captures::new(2);
    captures.open(1, capture::Endpoint::Capture).unwrap();
    let mut next = 1;
    let mut mixed_at = sys::clock();
    while !metrics.stop.load(Ordering::Acquire) {
        broker.step();
        while let Ok(message) = provider.receive(Deadline::IMMEDIATE) {
            let offer = directory::decode_offer(message).unwrap();
            provider.try_send(directory::offer_reply(offer.id, 0).unwrap()).unwrap();
            factories.push(offer.endpoint);
        }
        factories.retain(|factory| loop {
            match owned::receive(factory.as_handle(), Deadline::IMMEDIATE) {
                Ok(message) => {
                    let request = stream::Request::check(message.bytes(), message.handles_len(), stream::Endpoint::Factory, sys::clock()).unwrap();
                    let mut response = owned::Message::try_from_bytes(&stream::reply(request.id, 0, 0, mixer.volume)).unwrap();
                    if request.op == stream::STREAM_OPEN {
                        let (ours, theirs) = Channel::pair().unwrap();
                        if let Err(error) = mixer.open(next) {
                            response = owned::Message::try_from_bytes(&stream::reply(request.id, error as i32, 0, mixer.volume)).unwrap();
                        } else {
                            response.try_push_handle(theirs.into_untyped()).unwrap();
                            streams.push((next, ours));
                            next += 1;
                        }
                    }
                    if owned::try_send(factory.as_handle(), response).is_err() { return false; }
                }
                Err(Error::ShouldWait | Error::TimedOut) => return true,
                Err(Error::PeerClosed) => return false,
                Err(error) => panic!("factory receive: {error:?}"),
            }
        });
        streams.retain(|(key, endpoint)| loop {
            match endpoint.receive(Deadline::IMMEDIATE) {
                Ok(mut message) => {
                    let request = stream::Request::check(message.bytes(), message.handles_len(), stream::Endpoint::Stream, sys::clock()).unwrap();
                    let status = if request.op == stream::STREAM_WRITE {
                        let memory: Memory = message.take_handle(0).unwrap().try_into_memory().unwrap();
                        let size = (u64::from(request.value) * 4).next_multiple_of(4096);
                        let mapped = memory.map(0, size, dross_rt::abi::vm::READ).unwrap();
                        let bytes = unsafe { std::slice::from_raw_parts(mapped.as_ptr(), request.value as usize * 4) };
                        let result = mixer.write(*key, bytes);
                        if result.is_ok() {
                            metrics.writes.fetch_add(u64::from(request.value), Ordering::Relaxed);
                            if bytes.iter().all(|sample| *sample == 0) { metrics.silence.fetch_add(u64::from(request.value), Ordering::Relaxed); }
                        }
                        result.err().map_or(0, |e| e as i32)
                    } else { 0 };
                    let response = stream::reply(request.id, status, mixer.queued(*key).unwrap() as u32, mixer.volume);
                    if endpoint.try_send(owned::Message::try_from_bytes(&response).unwrap()).is_err() {
                        mixer.close(*key); metrics.closes.fetch_add(1, Ordering::Relaxed); return false;
                    }
                }
                Err(Error::ShouldWait | Error::TimedOut) => return true,
                Err(Error::PeerClosed) => { mixer.close(*key); metrics.closes.fetch_add(1, Ordering::Relaxed); return false; }
                Err(error) => panic!("stream receive: {error:?}"),
            }
        });
        while let Ok(message) = mic.receive(Deadline::IMMEDIATE) {
            let request = capture::Request::check(message.bytes(), message.handles_len(), capture::Endpoint::Capture, sys::clock()).unwrap();
            let bytes = if metrics.revoke.load(Ordering::Acquire) {
                captures.stop_all();
                captures.refuse(request.id, Error::AccessDenied)
            } else {
                if request.op == capture::CAPTURE_START { metrics.capture_starts.fetch_add(1, Ordering::Relaxed); }
                if request.op == capture::CAPTURE_STOP { metrics.capture_stops.fetch_add(1, Ordering::Relaxed); }
                captures.handle(1, request).unwrap()
            };
            let _ = mic.try_send(owned::Message::try_from_bytes(&bytes).unwrap());
        }
        let now = sys::clock();
        let frames = ((now.saturating_sub(mixed_at) as u128 * 48000 / 1_000_000_000) as usize).min(4800);
        if frames >= 48 {
            let mut mixed = vec![[0i32; 4]; frames];
            let count = mixer.mix(&mut mixed);
            metrics.played.fetch_add(count as u64, Ordering::Relaxed);
            metrics.nonzero.fetch_add(mixed.iter().filter(|sample| sample[0] != 0 || sample[1] != 0).count() as u64, Ordering::Relaxed);
            // Known alternating stereo, not an invented microphone grant.
            let samples: Vec<i16> = (0..frames).flat_map(|_| [8192, -8192]).collect();
            captures.push(&samples);
            mixed_at = now;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    captures.close(1);
}

static METRICS: std::sync::OnceLock<Arc<Metrics>> = std::sync::OnceLock::new();
pub fn install_metrics(metrics: Arc<Metrics>) { METRICS.set(metrics).ok().unwrap(); }
#[unsafe(no_mangle)]
extern "C" fn ladybird_audio_fixture_metric(which: u32) -> u64 {
    let metrics = METRICS.get().unwrap();
    match which {
        0 => metrics.played.load(Ordering::Relaxed), 1 => metrics.nonzero.load(Ordering::Relaxed),
        2 => metrics.writes.load(Ordering::Relaxed), 3 => metrics.closes.load(Ordering::Relaxed),
        4 => metrics.capture_starts.load(Ordering::Relaxed), 5 => metrics.capture_stops.load(Ordering::Relaxed),
        6 => { metrics.revoke.store(true, Ordering::Release); 0 },
        7 => metrics.silence.load(Ordering::Relaxed),
        _ => 0,
    }
}
