// SPDX-License-Identifier: GPL-2.0-or-later
//! Serves `camera` and `camera/status` through the broker. `poll` never blocks, so the camera's owner
//! calls it from its own loop. One client streams at a time; when it stops, or its connection closes,
//! the backend is told to stop, so the camera is never left on for a client that has gone.
use crate::{Controls, Error, FrameInfo, MAX_BUFFERS, Mode, Result, SERVICE, STATUS_SERVICE, Status,
    wire::{Reply, ReplyPacket, Request, decode_request, encode_reply}};
use alloc::vec::Vec;
use dross_rt::{Handle, deadline::{Deadline, Duration}, owned::{self, Channel, OwnedHandle}, protocol::{directory, schema}, sys};

const MAX_CLIENTS: usize = 8;

/// The camera itself.
pub trait Backend {
    fn modes(&self) -> Vec<Mode>;
    /// Starts capturing in `modes()[mode]`. Returns one new Memory handle per frame buffer, each
    /// readable and mappable but not writable; the server sends them to the client.
    fn start(&mut self, mode: usize) -> Result<Vec<Handle>>;
    /// The newest finished frame not yet taken. Its buffer is left untouched until `release`.
    fn take(&mut self) -> Option<FrameInfo>;
    fn release(&mut self, buffer: u32);
    /// Stops capturing and turns the camera off. Buffers already shared stay readable.
    fn stop(&mut self);
    /// The camera's controls. A camera without any reports the defaults and refuses changes.
    fn controls(&self) -> Controls { Controls::default() }
    /// Changes the controls, at once if a session is on and for later sessions. Returns them as they now are.
    fn set_controls(&mut self, _controls: Controls) -> Result<Controls> { Err(Error::Unsupported) }
}

struct Client {
    endpoint: OwnedHandle,
    /// Came through `camera`, not `camera/status`.
    control: bool,
}
/// The client that is streaming: its buffer in hand and its unanswered FRAME request.
struct Stream {
    endpoint: Handle,
    held: Option<u32>,
    waiting: Option<(u64, u64)>,
}
pub struct Server {
    providers: [OwnedHandle; 2],
    clients: Vec<Client>,
    stream: Option<Stream>,
    frames: u64,
    /// Where requests and offers are signalled, once `bind` is called.
    bound: Option<(Handle, u64)>,
}

fn register(admin: &mut directory::Client, name: &str) -> Result<OwnedHandle> {
    let (ours, theirs) = Channel::pair().map_err(|_| Error::Unavailable)?;
    admin.register(name, schema::PROTOCOL_CAMERA, directory::ENDPOINT_RIGHTS, theirs.into_untyped(),
        Deadline::from_now(Duration::from_secs(10))).map_err(|_| Error::Unavailable)?;
    Ok(ours.into_untyped())
}

impl Server {
    /// Registers both names on the broker admin connection `services`.
    pub fn register(services: OwnedHandle) -> Result<Self> {
        // The owner may be a service on its second start, on the connection its first used.
        let mut admin = directory::Client::resumed(services);
        let providers = [register(&mut admin, SERVICE)?, register(&mut admin, STATUS_SERVICE)?];
        // The admin connection stays open for as long as the service exists.
        core::mem::forget(admin);
        Ok(Self { providers, clients: Vec::new(), stream: None, frames: 0, bound: None })
    }

    /// From now on a new offer, a request or a closed client sets `bits` on `notification`, so the owner can
    /// wait for that instead of calling `poll` on a timer.
    pub fn bind(&mut self, notification: Handle, bits: u64) -> Result<()> {
        for provider in &self.providers {
            sys::channel_bind(provider.as_handle().as_raw(), notification, bits).map_err(|_| Error::Unavailable)?;
        }
        for client in &self.clients {
            sys::channel_bind(client.endpoint.as_handle().as_raw(), notification, bits).map_err(|_| Error::Unavailable)?;
        }
        self.bound = Some((notification, bits));
        Ok(())
    }

    /// When a streaming client's FRAME wait runs out, if it is waiting: `poll` must run by then.
    pub fn deadline(&self) -> Option<u64> {
        self.stream.as_ref()?.waiting.map(|(_, until)| until)
    }

    pub fn streaming(&self) -> bool {
        self.stream.is_some()
    }

    /// The backend turned the camera off by itself (its hardware failed): no client is streaming now.
    /// That client's next FRAME or STOP is answered BadState.
    pub fn stopped(&mut self) {
        self.stream = None;
    }

    fn end_stream<B: Backend>(&mut self, backend: &mut B) {
        if self.stream.take().is_some() { backend.stop(); }
    }

    fn handle<B: Backend>(&mut self, backend: &mut B, endpoint: Handle, control: bool, id: u64, request: Request) -> (Option<Result<Reply>>, Vec<Handle>) {
        let mine = self.stream.as_ref().is_some_and(|s| s.endpoint == endpoint);
        let none = Vec::new();
        match request {
            Request::Status => (Some(Ok(Reply::Status(Status { streaming: self.stream.is_some(), frames: self.frames }))), none),
            _ if !control => (Some(Err(Error::Denied)), none),
            Request::Describe => (Some(Ok(Reply::Describe(backend.modes()))), none),
            Request::Controls => (Some(Ok(Reply::Controls(backend.controls()))), none),
            Request::SetControls(controls) => (Some(backend.set_controls(controls).map(Reply::Controls)), none),
            Request::Start(_) if mine => (Some(Err(Error::BadState)), none),
            Request::Start(_) if self.stream.is_some() => (Some(Err(Error::Busy)), none),
            Request::Start(index) => {
                let Some(mode) = backend.modes().get(index as usize).copied() else { return (Some(Err(Error::Malformed)), none) };
                match backend.start(index as usize) {
                    Ok(buffers) if (1..=MAX_BUFFERS).contains(&buffers.len()) => {
                        self.stream = Some(Stream { endpoint, held: None, waiting: None });
                        (Some(Ok(Reply::Started(mode, buffers.len() as u32))), buffers)
                    }
                    Ok(buffers) => {
                        for handle in buffers { let _ = sys::close(handle); }
                        backend.stop();
                        (Some(Err(Error::Unavailable)), none)
                    }
                    Err(error) => (Some(Err(error)), none),
                }
            }
            Request::Frame(_) | Request::Stop if !mine => (Some(Err(Error::BadState)), none),
            Request::Frame(wait) => {
                let stream = self.stream.as_mut().unwrap();
                if stream.waiting.is_some() { return (Some(Err(Error::BadState)), none); }
                if let Some(buffer) = stream.held.take() { backend.release(buffer); }
                stream.waiting = Some((id, sys::after_ms(wait as u64)));
                (None, none)
            }
            Request::Stop => {
                self.end_stream(backend);
                (Some(Ok(Reply::Stopped)), none)
            }
        }
    }

    fn reply(endpoint: Handle, request_id: u64, ordinal: u32, result: Result<Reply>, handles: Vec<Handle>) -> bool {
        let sent = encode_reply(&ReplyPacket { request_id, ordinal, result }).ok()
            .filter(|(_, count)| *count == handles.len())
            .is_some_and(|(bytes, _)| sys::channel_write(endpoint, &bytes, &handles).is_ok());
        if !sent {
            for handle in handles { let _ = sys::close(handle); }
        }
        sent
    }

    /// Accepts offered clients, answers pending requests and delivers a waiting client its frame.
    pub fn poll<B: Backend>(&mut self, backend: &mut B) {
        for (index, provider) in self.providers.iter().enumerate() {
            while let Ok(message) = owned::receive(provider.as_handle(), Deadline::IMMEDIATE) {
                let Ok(offer) = directory::decode_offer(message) else { continue };
                // A client that cannot be bound would never be heard: refuse it.
                let room = self.clients.len() < MAX_CLIENTS && self.bound.is_none_or(|(notification, bits)|
                    sys::channel_bind(offer.endpoint.as_handle().as_raw(), notification, bits).is_ok());
                if let Ok(reply) = directory::offer_reply(offer.id, if room { 0 } else { schema::STATUS_UNAVAILABLE }) {
                    let _ = owned::try_send(provider.as_handle(), reply);
                }
                if room { self.clients.push(Client { endpoint: offer.endpoint, control: index == 0 }); }
            }
        }
        let mut at = 0;
        while at < self.clients.len() {
            let (endpoint, control) = (self.clients[at].endpoint.as_handle().as_raw(), self.clients[at].control);
            let mut bytes = [0u8; 128];
            let mut attached = [Handle(0); 4];
            let mut alive = true;
            loop {
                match sys::channel_read(endpoint, &mut bytes, &mut attached, 0) {
                    Ok((length, count)) => {
                        for handle in &attached[..count] { let _ = sys::close(*handle); }
                        // OSCP header: ordinal at 8, request ID at 16.
                        let ordinal = if length >= 12 { u32::from_le_bytes(bytes[8..12].try_into().unwrap()) } else { 0 };
                        let id = if length >= 24 { u64::from_le_bytes(bytes[16..24].try_into().unwrap()) } else { 0 };
                        let (result, handles) = match decode_request(&bytes[..length], count) {
                            Ok(packet) => self.handle(backend, endpoint, control, packet.request_id, packet.request),
                            Err(error) => (Some(Err(error)), Vec::new()),
                        };
                        if let Some(result) = result {
                            if !Self::reply(endpoint, id, ordinal, result, handles) { alive = false; break; }
                        }
                    }
                    Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                    Err(_) => { alive = false; break; }
                }
            }
            if alive {
                at += 1;
            } else {
                if self.stream.as_ref().is_some_and(|s| s.endpoint == endpoint) { self.end_stream(backend); }
                self.clients.remove(at);
            }
        }
        let Some(stream) = self.stream.as_mut() else { return };
        let Some((id, until)) = stream.waiting else { return };
        let result = match backend.take() {
            Some(info) => {
                stream.held = Some(info.buffer);
                self.frames += 1;
                Ok(Reply::Frame(info))
            }
            None if sys::clock() >= until => Err(Error::TimedOut),
            None => return,
        };
        stream.waiting = None;
        let endpoint = stream.endpoint;
        if !Self::reply(endpoint, id, schema::CAMERA_FRAME, result, Vec::new()) {
            self.end_stream(backend);
            self.clients.retain(|c| c.endpoint.as_handle().as_raw() != endpoint);
        }
    }
}
