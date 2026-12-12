//! A playback provider's side of the `audio` service, apart from its device: the registration (factory), each
//! program's connection, the streams they open (stream.rs's version 2 wire) and the mixer they feed. The provider
//! calls `serve` when `notify` fires (or every few milliseconds) and takes mixed frames with `mix_s16` as its device
//! consumes them.
use crate::factory::Registration;
use crate::stream::{self as st, Endpoint, Mixer, Request, Volume};
use alloc::vec::Vec;
use dross_abi::{Error, vm};
use dross_rt::{Handle, sys};

/// Connections served at once.
const CONNECTIONS: usize = 16;

pub struct Provider {
    registration: Registration,
    notify: Handle,
    bits: u64,
    factories: Vec<Handle>,
    /// Each stream's channel and its mixer key.
    streams: Vec<(Handle, u64)>,
    next_key: u64,
    pub mixer: Mixer,
    scratch: Vec<[i32; 4]>,
}

impl Provider {
    /// Registers `audio` on the broker admin connection `admin` (`resumed`: a later run of an init `service`). Every
    /// connection and stream signals `bits` on `notify`.
    pub fn register(admin: Handle, resumed: bool, notify: Handle, bits: u64) -> Result<Self, Error> {
        let registration = Registration::register(admin, resumed)?;
        sys::channel_bind(registration.handle(), notify, bits)?;
        Ok(Self { registration, notify, bits, factories: Vec::new(), streams: Vec::new(), next_key: 1, mixer: Mixer::new(), scratch: Vec::new() })
    }

    /// Open streams.
    pub fn streams(&self) -> usize {
        self.mixer.streams()
    }

    /// Takes new connections, opens the streams they ask for and queues what each stream writes. Never waits.
    pub fn serve(&mut self) {
        for connection in self.registration.accept(CONNECTIONS.saturating_sub(self.factories.len())) {
            let factory = connection.into_raw();
            let _ = sys::channel_bind(factory, self.notify, self.bits);
            self.factories.push(factory);
        }
        let mut factories = core::mem::take(&mut self.factories);
        factories.retain(|&factory| self.serve_factory(factory));
        self.factories = factories;
        let mut streams = core::mem::take(&mut self.streams);
        streams.retain(|&(channel, key)| self.serve_stream(channel, key));
        self.streams = streams;
    }

    /// `out.len() / 4` frames of 48 kHz S16 LE stereo, mixed at the system volume; silence where no stream has any.
    /// Returns how many frames carried a stream's audio.
    pub fn mix_s16(&mut self, out: &mut [u8]) -> usize {
        let frames = out.len() / 4;
        self.scratch.resize(frames, [0; 4]);
        let live = self.mixer.mix(&mut self.scratch);
        for (frame, bytes) in self.scratch.iter().zip(out.chunks_exact_mut(4)) {
            bytes[..2].copy_from_slice(&((frame[0] >> 16) as i16).to_le_bytes());
            bytes[2..].copy_from_slice(&((frame[1] >> 16) as i16).to_le_bytes());
        }
        live
    }

    /// Answers the system volume's owner on `channel`, a `control` endpoint (settingsd's `volume`): VOLUME_GET, and
    /// VOLUME_SET, which `apply` puts on the device (a codec's attenuators, with `mixer.in_hardware`; or nothing, for
    /// the mixer's own gain) before the mixer reports it. Never waits. False once the channel has closed.
    pub fn control(&mut self, channel: Handle, mut apply: impl FnMut(Volume) -> Result<(), Error>) -> bool {
        let mut bytes = [0u8; 64];
        let mut handles = [Handle(0); 1];
        loop {
            let (n, count) = match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                Ok(read) => read,
                Err(Error::ShouldWait | Error::TimedOut) => return true,
                Err(_) => return false,
            };
            for handle in &handles[..count] {
                let _ = sys::close(*handle);
            }
            let id = if n >= 16 { u64::from_le_bytes(bytes[8..16].try_into().unwrap()) } else { 0 };
            let status = match Request::check(&bytes[..n], count, Endpoint::Control, sys::clock()) {
                Ok(r) if r.op == st::VOLUME_SET => {
                    let volume = Volume { level: r.value as u8, muted: r.flag == 1 };
                    match apply(volume) {
                        Ok(()) => {
                            self.mixer.volume = volume;
                            0
                        }
                        Err(error) => error as i32,
                    }
                }
                Ok(_) => 0,
                Err(error) => error as i32,
            };
            let _ = sys::channel_write(channel, &st::reply(id, status, 0, self.mixer.volume), &[]);
        }
    }

    /// False once the program has gone.
    fn serve_factory(&mut self, factory: Handle) -> bool {
        let mut bytes = [0u8; 64];
        let mut handles = [Handle(0); 1];
        loop {
            let (n, count) = match sys::channel_read(factory, &mut bytes, &mut handles, 0) {
                Ok(read) => read,
                Err(Error::ShouldWait | Error::TimedOut) => return true,
                Err(_) => {
                    let _ = sys::close(factory);
                    return false;
                }
            };
            for handle in &handles[..count] {
                let _ = sys::close(*handle);
            }
            let id = if n >= 16 { u64::from_le_bytes(bytes[8..16].try_into().unwrap()) } else { 0 };
            let mut handed = Vec::new();
            let status = match Request::check(&bytes[..n], count, Endpoint::Factory, sys::clock()) {
                Ok(r) if r.op == st::STREAM_OPEN => match self.mixer.open(self.next_key).and_then(|()| sys::channel_create()) {
                    Ok((ours, theirs)) => {
                        let _ = sys::channel_bind(ours, self.notify, self.bits);
                        self.streams.push((ours, self.next_key));
                        self.next_key += 1;
                        handed.push(theirs);
                        0
                    }
                    Err(error) => {
                        self.mixer.close(self.next_key);
                        error as i32
                    }
                },
                Ok(_) => 0,
                Err(error) => error as i32,
            };
            let _ = sys::channel_write(factory, &st::reply(id, status, 0, self.mixer.volume), &handed);
        }
    }

    /// False once the stream has closed.
    fn serve_stream(&mut self, channel: Handle, key: u64) -> bool {
        loop {
            let mut bytes = [0u8; 64];
            let mut handles = [Handle(0); 1];
            let (n, count) = match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                Ok(read) => read,
                Err(Error::ShouldWait | Error::TimedOut) => return true,
                Err(_) => {
                    self.mixer.close(key);
                    let _ = sys::close(channel);
                    return false;
                }
            };
            let id = if n >= 16 { u64::from_le_bytes(bytes[8..16].try_into().unwrap()) } else { 0 };
            let status = match Request::check(&bytes[..n], count, Endpoint::Stream, sys::clock()) {
                Err(error) => error as i32,
                Ok(r) if r.op == st::STREAM_WRITE => {
                    match copy_in(handles[0], r.value as u64 * crate::FRAME_BYTES as u64).and_then(|pcm| self.mixer.write(key, &pcm)) {
                        Ok(_) => 0,
                        Err(error) => error as i32,
                    }
                }
                Ok(r) if r.op == st::CLOSE => {
                    self.mixer.close(key);
                    let queued = 0;
                    let _ = sys::channel_write(channel, &st::reply(id, 0, queued, self.mixer.volume), &[]);
                    let _ = sys::close(channel);
                    return false;
                }
                Ok(_) => 0,
            };
            for handle in &handles[..count] {
                let _ = sys::close(*handle);
            }
            let queued = self.mixer.queued(key).unwrap_or(0) as u32;
            let _ = sys::channel_write(channel, &st::reply(id, status, queued, self.mixer.volume), &[]);
        }
    }
}

/// A STREAM_WRITE's samples, read from the Memory it moved.
fn copy_in(memory: Handle, bytes: u64) -> Result<Vec<u8>, Error> {
    let map_bytes = bytes.div_ceil(4096) * 4096;
    let at = sys::vm_map(memory, 0, map_bytes, 0, vm::READ)?;
    // SAFETY: the mapping is at least `bytes` long, and read once here.
    let pcm = unsafe { core::slice::from_raw_parts(at as *const u8, bytes as usize) }.to_vec();
    let _ = sys::vm_unmap(at, map_bytes);
    Ok(pcm)
}
