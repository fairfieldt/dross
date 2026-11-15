//! Serves `location/control` through the broker, as bluetooth-control's server
//! does: takes the broker's offers of client channels and answers each request
//! with a Controller. `poll` never blocks, so the owner calls it from its loop
//! between modem serve steps.
use crate::{
    Error, SERVICE,
    service::{Backend, Controller},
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

/// The reply to one request of `bytes` (with `handles` attached, which make it Malformed).
pub fn answer<B: Backend>(controller: &mut Controller<B>, bytes: &[u8], handles: usize, now: u64) -> Option<Vec<u8>> {
    let reply = match decode_request(bytes, handles) {
        Ok(packet) => {
            let ordinal = packet.request.ordinal();
            ReplyPacket { request_id: packet.request_id, ordinal, result: controller.handle(packet.request, now) }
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
    provider: OwnedHandle,
    clients: Vec<OwnedHandle>,
}

impl Server {
    /// Registers `location/control` on the broker admin connection `services`.
    pub fn register(services: OwnedHandle) -> Result<Self, Error> {
        // Resumed: when init restarts the service, its next run registers again on the same admin view, and the
        // broker answers only request IDs above those it saw from the last run.
        let mut admin = directory::Client::resumed(services);
        let (ours, theirs) = Channel::pair().map_err(|_| Error::Unavailable)?;
        admin
            .register(
                SERVICE,
                schema::PROTOCOL_LOCATION_CONTROL,
                directory::ENDPOINT_RIGHTS,
                theirs.into_untyped(),
                Deadline::from_now(Duration::from_secs(10)),
            )
            .map_err(|_| Error::Unavailable)?;
        // The admin connection stays open for as long as the service exists.
        core::mem::forget(admin);
        Ok(Self { provider: ours.into_untyped(), clients: Vec::new() })
    }

    pub fn clients(&self) -> usize {
        self.clients.len()
    }

    /// Accept offered clients and answer every pending request. Returns the requests answered.
    pub fn poll<B: Backend>(&mut self, controller: &mut Controller<B>) -> usize {
        let mut answered = 0;
        while let Ok(message) = owned::receive(self.provider.as_handle(), Deadline::IMMEDIATE) {
            let Ok(offer) = directory::decode_offer(message) else { continue };
            let room = self.clients.len() < MAX_CLIENTS;
            if room {
                self.clients.push(offer.endpoint);
            }
            let status = if room { 0 } else { schema::STATUS_UNAVAILABLE };
            if let Ok(reply) = directory::offer_reply(offer.id, status) {
                let _ = owned::try_send(self.provider.as_handle(), reply);
            }
        }
        let mut i = 0;
        while i < self.clients.len() {
            let raw = self.clients[i].as_handle().as_raw();
            let mut bytes = [0u8; 128];
            let mut handles = [dross_rt::Handle(0); 4];
            let mut alive = true;
            loop {
                match sys::channel_read(raw, &mut bytes, &mut handles, 0) {
                    Ok((n, nh)) => {
                        for h in &handles[..nh] {
                            let _ = sys::close(*h);
                        }
                        answered += 1;
                        let sent = answer(controller, &bytes[..n], nh, sys::clock())
                            .is_some_and(|out| sys::channel_write(raw, &out, &[]).is_ok());
                        if !sent {
                            alive = false;
                            break;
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
        answered
    }
}
