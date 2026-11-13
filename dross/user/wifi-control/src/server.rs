//! Serves `wifi/control` through the broker: takes the broker's offers of new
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

pub struct Server {
    provider: Option<OwnedHandle>,
    clients: Vec<OwnedHandle>,
}

/// What a request changed, so the owner can persist saved networks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Served {
    pub requests: usize,
    pub networks_changed: bool,
}

impl Server {
    /// Registers `wifi/control` on the broker admin connection `services`.
    pub fn register(services: OwnedHandle) -> Result<Self, Error> {
        Self::register_with(services, false)
    }
    /// `resumed`: a later run of a restarted service on the same admin connection
    /// (DRIVER-RESTART.md); the broker replaces the previous run's registration.
    pub fn register_with(services: OwnedHandle, resumed: bool) -> Result<Self, Error> {
        let mut admin = if resumed { directory::Client::resumed(services) } else { directory::Client::new(services) };
        let (ours, theirs) = Channel::pair().map_err(|_| Error::Unavailable)?;
        admin
            .register(
                SERVICE,
                schema::PROTOCOL_WIFI_CONTROL,
                directory::ENDPOINT_RIGHTS,
                theirs.into_untyped(),
                Deadline::from_now(Duration::from_secs(10)),
            )
            .map_err(|_| Error::Unavailable)?;
        // The admin connection stays open for as long as the service exists.
        core::mem::forget(admin);
        Ok(Self { provider: Some(ours.into_untyped()), clients: Vec::new() })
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
                        let reply = match decode_request(&bytes[..n], nh) {
                            Ok(packet) => {
                                let ordinal = packet.request.ordinal();
                                let changes = matches!(ordinal, schema::WIFI_CONTROL_SAVE_NETWORK | schema::WIFI_CONTROL_FORGET_NETWORK);
                                let result = controller.handle(Authority::ManageProfilesAndRadio, packet.request, sys::clock());
                                served.networks_changed |= changes && result.is_ok();
                                ReplyPacket { request_id: packet.request_id, ordinal, result }
                            }
                            Err(error) => {
                                // OSCP header: ordinal at 8, request ID at 16.
                                let ordinal = if n >= 12 { u32::from_le_bytes(bytes[8..12].try_into().unwrap()) } else { 0 };
                                let id = if n >= 24 { u64::from_le_bytes(bytes[16..24].try_into().unwrap()) } else { 0 };
                                ReplyPacket { request_id: id, ordinal, result: Err(error) }
                            }
                        };
                        bytes.fill(0); // may have held a passphrase
                        match encode_reply(&reply) {
                            Ok(out) => {
                                if sys::channel_write(raw, &out, &[]).is_err() {
                                    alive = false;
                                    break;
                                }
                            }
                            Err(_) => {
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
