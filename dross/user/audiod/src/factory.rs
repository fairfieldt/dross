//! A playback provider's side of the `audio` broker service (ARCHITECTURE.md §2.5; `PROTOCOL_AUDIO`).
//!
//! The provider registers `audio` on its broker admin connection. A program reaches it through its own view of the
//! service, which the launcher has the broker make for it (`audio-view`): each connection it makes there arrives here
//! as an offer, and its endpoint is a `factory` (STREAM_OPEN, VOLUME_GET) of the program's own. Connections end with
//! the provider's run, and the program connects again through its view (audiod::playback). The views are the
//! broker's, so they outlive both the provider's runs and the launcher's.
use alloc::vec::Vec;
use dross_abi::Error;
use dross_rt::{
    Handle,
    deadline::{Deadline, Duration},
    owned::{self, Channel, OwnedHandle},
    protocol::{directory, schema},
};

/// The service's name on the broker.
pub const NAME: &str = "audio";

/// The `audio` registration: the channel the broker sends programs' connections on.
pub struct Registration {
    provider: OwnedHandle,
}

impl Registration {
    /// Registers `audio` on the broker admin connection `admin`, which this takes and keeps open for the program's
    /// life. `resumed`: an earlier run of this program registered on the same connection (an init `service`'s later
    /// run). Waits for the broker's answer, up to 10 s.
    pub fn register(admin: Handle, resumed: bool) -> Result<Self, Error> {
        // SAFETY: init gave this channel end to this process alone.
        let admin = unsafe { OwnedHandle::from_raw(admin) };
        let mut admin = if resumed { directory::Client::resumed(admin) } else { directory::Client::new(admin) };
        let (ours, theirs) = Channel::pair()?;
        admin
            .register(NAME, schema::PROTOCOL_AUDIO, directory::ENDPOINT_RIGHTS, theirs.into_untyped(), Deadline::from_now(Duration::from_secs(10)))
            .map_err(|_| Error::NotFound)?;
        // The admin connection stays open for as long as the service exists.
        core::mem::forget(admin);
        Ok(Self { provider: ours.into_untyped() })
    }

    /// The channel offers arrive on, to wait on alongside other work.
    pub fn handle(&self) -> Handle {
        self.provider.as_handle().as_raw()
    }

    /// The connections offered since the last call, each to be served as a factory: up to `room` of them, and any
    /// more refused (the program sees a full service, and tries again later). Never waits. The broker gives a
    /// provider 2 s to take an offer before it retires the registration, so call this at least that often.
    pub fn accept(&self, room: usize) -> Vec<OwnedHandle> {
        let mut accepted = Vec::new();
        while let Ok(message) = owned::receive(self.provider.as_handle(), Deadline::IMMEDIATE) {
            let Ok(offer) = directory::decode_offer(message) else { continue };
            let status = if accepted.len() < room { 0 } else { schema::STATUS_LIMIT };
            let Ok(reply) = directory::offer_reply(offer.id, status) else { continue };
            if owned::try_send(self.provider.as_handle(), reply).is_ok() && status == 0 {
                accepted.push(offer.endpoint);
            }
        }
        accepted
    }
}
