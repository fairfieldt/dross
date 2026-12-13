//! Client for a Bluetooth control connection (from the broker's `bluetooth/control`).
//! One request at a time; a failed or malformed exchange retires the client.
use crate::{
    Description, Device, DeviceId, DiscoverRequest, DiscoveryPage, Error, Pairing, Result, Status,
    wire::{Reply, ReplyPacket, Request, RequestPacket, decode_reply, encode_request},
};
use alloc::vec::Vec;
use dross_rt::{deadline::Deadline, owned::{self, OwnedHandle}, sys};

/// The broker service name the Bluetooth owner registers.
pub const SERVICE: &str = "bluetooth/control";

pub struct Client {
    endpoint: Option<OwnedHandle>,
    next_id: u64,
}
impl Client {
    pub fn new(endpoint: OwnedHandle) -> Self {
        Self { endpoint: Some(endpoint), next_id: 1 }
    }
    /// A fresh session after reaching (or re-reaching) the provider. Never replays a request.
    pub fn open(view: &mut dross_rt::protocol::directory::Client, deadline: Deadline) -> Result<Self> {
        use dross_rt::protocol::{directory::ENDPOINT_RIGHTS, schema::PROTOCOL_BLUETOOTH_CONTROL};
        view.connect(SERVICE, PROTOCOL_BLUETOOTH_CONTROL, ENDPOINT_RIGHTS, deadline)
            .map(|c| Self::new(c.endpoint)).map_err(|_| Error::Unavailable)
    }

    /// Any request, and its reply as the service gave it.
    pub fn request(&mut self, request: Request, deadline: Deadline) -> Result<Reply> {
        self.call(request, deadline)
    }
    fn call(&mut self, request: Request, deadline: Deadline) -> Result<Reply> {
        let endpoint = self.endpoint.as_ref().ok_or(Error::Unavailable)?;
        let id = self.next_id;
        self.next_id += 1;
        let ordinal = request.ordinal();
        let bytes = encode_request(&RequestPacket { request_id: id, request })?;
        loop {
            match sys::channel_write(endpoint.as_handle().as_raw(), &bytes, &[]) {
                Ok(()) => break,
                Err(dross_rt::Error::ShouldWait) if !deadline.has_elapsed() => sys::yield_now(),
                Err(_) => {
                    self.endpoint = None;
                    return Err(Error::Unavailable);
                }
            }
        }
        let reply = owned::receive(endpoint.as_handle(), deadline)
            .map_err(|_| Error::TimedOut)
            .and_then(|m| decode_reply(m.bytes(), m.handle_count()));
        match reply {
            Ok(ReplyPacket { request_id, ordinal: o, result }) if request_id == id && o == ordinal => result,
            _ => {
                self.endpoint = None;
                Err(Error::Unavailable)
            }
        }
    }
    pub fn describe(&mut self, deadline: Deadline) -> Result<Description> {
        match self.call(Request::Describe, deadline)? {
            Reply::Describe(d) => Ok(d),
            _ => Err(Error::Malformed),
        }
    }
    fn status_of(&mut self, request: Request, deadline: Deadline) -> Result<Status> {
        match self.call(request, deadline)? {
            Reply::Status(s) => Ok(s),
            _ => Err(Error::Malformed),
        }
    }
    fn pairing_of(&mut self, request: Request, deadline: Deadline) -> Result<Pairing> {
        match self.call(request, deadline)? {
            Reply::Pairing(p) => Ok(p),
            _ => Err(Error::Malformed),
        }
    }
    pub fn status(&mut self, deadline: Deadline) -> Result<Status> {
        self.status_of(Request::Status, deadline)
    }
    /// Generation 0 starts a discovery; then read that generation's pages.
    pub fn discover(&mut self, request: DiscoverRequest, deadline: Deadline) -> Result<DiscoveryPage> {
        match self.call(Request::Discover(request), deadline)? {
            Reply::Discover(p) => Ok(p),
            _ => Err(Error::Malformed),
        }
    }
    pub fn pair(&mut self, id: DeviceId, deadline: Deadline) -> Result<Pairing> {
        self.pairing_of(Request::Pair(id), deadline)
    }
    pub fn pairing(&mut self, deadline: Deadline) -> Result<Pairing> {
        self.pairing_of(Request::Pairing, deadline)
    }
    pub fn confirm(&mut self, accept: bool, deadline: Deadline) -> Result<Pairing> {
        self.pairing_of(Request::Confirm(accept), deadline)
    }
    pub fn connect(&mut self, id: DeviceId, deadline: Deadline) -> Result<Status> {
        self.status_of(Request::Connect(id), deadline)
    }
    pub fn disconnect(&mut self, id: DeviceId, deadline: Deadline) -> Result<Status> {
        self.status_of(Request::Disconnect(id), deadline)
    }
    pub fn set_power(&mut self, on: bool, deadline: Deadline) -> Result<Status> {
        self.status_of(Request::SetPower(on), deadline)
    }
    pub fn devices(&mut self, deadline: Deadline) -> Result<Vec<Device>> {
        match self.call(Request::ListDevices, deadline)? {
            Reply::Devices(v) => Ok(v),
            _ => Err(Error::Malformed),
        }
    }
    pub fn forget(&mut self, id: DeviceId, deadline: Deadline) -> Result<()> {
        match self.call(Request::Forget(id), deadline)? {
            Reply::Forgotten => Ok(()),
            _ => Err(Error::Malformed),
        }
    }
}
