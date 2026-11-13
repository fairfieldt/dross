//! Serves `bluetooth/control` through the broker: takes the broker's offers of new
//! client channels and answers each client's requests with a Controller.
//! `poll` never blocks, so a driver can call it from its own loop.
use crate::{
    Error, client::SERVICE,
    service::{Authority, Backend, Controller},
    wire::{ReplyPacket, decode_request, encode_reply},
};
use alloc::vec::Vec;
use dross_rt::{
    deadline::{Deadline, Duration},
    owned::{self, Channel, OwnedHandle},
    protocol::{directory, schema},
    sys,
};

const MAX_CLIENTS: usize = 8;

/// The reply `poll` sends to one request of `bytes` (with `handles` handles attached, which make it
/// Malformed): decoded, answered with management authority, encoded. None if the reply cannot be encoded.
/// `now` is monotonic ns.
pub fn answer<B: Backend>(controller: &mut Controller<B>, bytes: &[u8], handles: usize, now: u64) -> Option<Vec<u8>> {
    let reply = match decode_request(bytes, handles) {
        Ok(packet) => {
            let ordinal = packet.request.ordinal();
            // The broker admits only holders of a `bluetooth/control` rule.
            let result = controller.handle(Authority::Manage, packet.request, now);
            ReplyPacket { request_id: packet.request_id, ordinal, result }
        }
        Err(error) => {
            // OSCP header: ordinal at 8, request ID at 16.
            let n = bytes.len();
            let ordinal = if n >= 12 { u32::from_le_bytes(bytes[8..12].try_into().unwrap()) } else { 0 };
            let id = if n >= 24 { u64::from_le_bytes(bytes[16..24].try_into().unwrap()) } else { 0 };
            ReplyPacket { request_id: id, ordinal, result: Err(error) }
        }
    };
    encode_reply(&reply).ok()
}

pub struct Server {
    provider: Option<OwnedHandle>,
    clients: Vec<OwnedHandle>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Served {
    pub requests: usize,
}

impl Server {
    /// Registers `bluetooth/control` on the broker admin connection `services`.
    pub fn register(services: OwnedHandle) -> Result<Self, Error> {
        Self::register_with(directory::Client::new(services))
    }

    /// For a later run of an owner that init restarts: `services` is the admin connection an
    /// earlier run registered on. The broker replaces that run's registration, whose clients
    /// connect again.
    pub fn resumed(services: OwnedHandle) -> Result<Self, Error> {
        Self::register_with(directory::Client::resumed(services))
    }

    fn register_with(mut admin: directory::Client) -> Result<Self, Error> {
        let (ours, theirs) = Channel::pair().map_err(|_| Error::Unavailable)?;
        admin
            .register(
                SERVICE,
                schema::PROTOCOL_BLUETOOTH_CONTROL,
                directory::ENDPOINT_RIGHTS,
                theirs.into_untyped(),
                Deadline::from_now(Duration::from_secs(10)),
            )
            .map_err(|_| Error::Unavailable)?;
        // The admin connection stays open for as long as the service exists.
        core::mem::forget(admin);
        Ok(Self { provider: Some(ours.into_untyped()), clients: Vec::new() })
    }

    /// Clients connected now; one whose channel closed leaves at the next [`Server::poll`].
    pub fn clients(&self) -> usize {
        self.clients.len()
    }

    /// Accept offered clients and answer every pending request.
    pub fn poll<B: Backend>(&mut self, controller: &mut Controller<B>) -> Served {
        let mut served = Served::default();
        if let Some(provider) = &self.provider {
            while let Ok(message) = owned::receive(provider.as_handle(), Deadline::IMMEDIATE) {
                let Ok(offer) = directory::decode_offer(message) else { continue };
                let room = self.clients.len() < MAX_CLIENTS;
                let status = if room { 0 } else { schema::STATUS_UNAVAILABLE };
                if room {
                    self.clients.push(offer.endpoint);
                }
                if let Ok(reply) = directory::offer_reply(offer.id, status) {
                    let _ = owned::try_send(provider.as_handle(), reply);
                }
            }
        }
        let mut i = 0;
        while i < self.clients.len() {
            let raw = self.clients[i].as_handle().as_raw();
            let mut bytes = alloc::vec![0u8; 512];
            let mut handles = [dross_rt::Handle(0); 4];
            let mut alive = true;
            loop {
                match sys::channel_read(raw, &mut bytes, &mut handles, 0) {
                    Ok((n, nh)) => {
                        for h in &handles[..nh] {
                            let _ = sys::close(*h);
                        }
                        served.requests += 1;
                        match answer(controller, &bytes[..n], nh, sys::clock()) {
                            Some(out) => {
                                if sys::channel_write(raw, &out, &[]).is_err() {
                                    alive = false;
                                    break;
                                }
                            }
                            None => {
                                alive = false;
                                break;
                            }
                        }
                    }
                    Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                    Err(_) => {
                        alive = false;
                        break;
                    }
                }
            }
            if alive {
                i += 1;
            } else {
                self.clients.remove(i);
            }
        }
        served
    }
}
