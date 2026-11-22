//! The service every platform runs: admission, discovery paging and the
//! backend contract a controller's host implements.
use crate::{wire::{Reply, Request}, *};
use alloc::string::String;
use alloc::vec::Vec;

/// What a platform supplies: its controller driven by the shared host.
/// Every call returns at once; procedures finish later and show in the
/// discovery state, pairing state and device flags. `now` is monotonic ns.
pub trait Backend {
    fn description(&self) -> Description;
    fn power(&self) -> Power;
    fn address(&self) -> Option<[u8; 6]>;
    fn set_power(&mut self, on: bool, now: u64) -> Result<()>;
    /// Starts a discovery whose results replace the previous ones.
    fn start_discovery(&mut self, now: u64) -> Result<()>;
    fn discovery(&self) -> (DiscoveryState, &[Device]);
    fn pair(&mut self, id: DeviceId, now: u64) -> Result<()>;
    fn pairing(&self) -> Pairing;
    fn confirm(&mut self, accept: bool, now: u64) -> Result<()>;
    fn connect(&mut self, id: DeviceId, now: u64) -> Result<()>;
    fn disconnect(&mut self, id: DeviceId, now: u64) -> Result<()>;
    fn forget(&mut self, id: DeviceId) -> Result<()>;
    /// Paired devices, with CONNECTED set on those in use.
    fn devices(&self) -> Vec<Device>;

    /// Drives a platform's classic session, if it has one. The default has none: a platform that
    /// only scans does nothing here.
    fn classic_poll(&mut self, _now: u64) {}
    /// The console lines of that session since the last call.
    fn classic_lines(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// A link key a pairing made, for the owner to store: `(address, key, key type)`. It is the one
    /// place a key leaves the platform, and it goes to the store, never to a channel.
    fn take_classic_bond(&mut self) -> Option<([u8; 6], [u8; 16], u8)> {
        None
    }
    /// The owner should drop the stored link key (a Forget).
    fn take_classic_forget(&mut self) -> bool {
        false
    }
    /// The owner's answer about the key it took: stored, or not. A key that could not be stored is
    /// not a bond, and the platform must not treat it as one.
    fn classic_bond_stored(&mut self, _stored: bool) {}
    /// The owner's answer about a Forget: removed from the store, or not. A bond the store still
    /// holds is not a forgotten device, and the platform must not page it again.
    fn classic_bond_dropped(&mut self, _removed: bool) {}
}

/// Granted by admission, never by a packet field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Authority {
    /// Describe, status and the paired devices.
    Observe,
    /// Also discovery (which names nearby devices), pairing, connections and power.
    Manage,
}

pub struct Controller<B: Backend> {
    backend: B,
    generation: u64,
}

impl<B: Backend> Controller<B> {
    pub fn new(backend: B) -> Self {
        Self { backend, generation: 0 }
    }
    pub fn backend(&mut self) -> &mut B {
        &mut self.backend
    }
    pub fn status(&self) -> Status {
        let devices = self.backend.devices();
        Status {
            power: self.backend.power(),
            discovery: if self.generation == 0 { DiscoveryState::Idle } else { self.backend.discovery().0 },
            pairing: self.backend.pairing().state,
            generation: self.generation,
            address: self.backend.address(),
            paired: devices.len().min(255) as u8,
            connected: devices.iter().filter(|d| d.flags & flag::CONNECTED != 0).count().min(255) as u8,
        }
    }
    fn discover(&mut self, request: DiscoverRequest, now: u64) -> Result<DiscoveryPage> {
        let request = request.validate()?;
        if request.generation == 0 {
            // A discovery already running is joined, not restarted.
            if self.generation == 0 || self.backend.discovery().0 != DiscoveryState::Running {
                self.backend.start_discovery(now)?;
                self.generation += 1;
            }
        } else if request.generation != self.generation {
            return Err(Error::BadState);
        }
        let (state, devices) = self.backend.discovery();
        let devices = &devices[..devices.len().min(MAX_DISCOVERED)];
        let start = (request.cursor as usize).min(devices.len());
        let end = (start + MAX_PAGE).min(devices.len());
        Ok(DiscoveryPage {
            generation: self.generation,
            state,
            next_cursor: (end < devices.len()).then_some(end as u16),
            entries: devices[start..end].to_vec(),
        })
    }
    pub fn handle(&mut self, authority: Authority, request: Request, now: u64) -> Result<Reply> {
        let observer = matches!(request, Request::Describe | Request::Status | Request::ListDevices);
        if authority != Authority::Manage && !observer {
            return Err(Error::Denied);
        }
        if !observer && self.backend.description().readiness != Readiness::Ready {
            return Err(Error::Unavailable);
        }
        Ok(match request {
            Request::Describe => Reply::Describe(self.backend.description()),
            Request::Status => Reply::Status(self.status()),
            Request::ListDevices => {
                let mut devices = self.backend.devices();
                devices.truncate(MAX_PAIRED);
                Reply::Devices(devices)
            }
            Request::Discover(request) => Reply::Discover(self.discover(request, now)?),
            Request::Pair(id) => {
                self.backend.pair(id, now)?;
                Reply::Pairing(self.backend.pairing())
            }
            Request::Pairing => Reply::Pairing(self.backend.pairing()),
            Request::Confirm(accept) => {
                self.backend.confirm(accept, now)?;
                Reply::Pairing(self.backend.pairing())
            }
            Request::Connect(id) => {
                self.backend.connect(id, now)?;
                Reply::Status(self.status())
            }
            Request::Disconnect(id) => {
                self.backend.disconnect(id, now)?;
                Reply::Status(self.status())
            }
            Request::SetPower(on) => {
                self.backend.set_power(on, now)?;
                Reply::Status(self.status())
            }
            Request::Forget(id) => {
                self.backend.forget(id)?;
                Reply::Forgotten
            }
        })
    }
}
