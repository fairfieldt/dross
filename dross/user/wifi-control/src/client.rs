//! Client for a Wi-Fi control connection (from the broker's `wifi/control`).
//! One request at a time; a failed or malformed exchange retires the client.
use crate::{
    Description, Error, Result, ScanPage, ScanRequest, Status,
    profile::ProfileId,
    wire::{NetworkRequest, Reply, ReplyPacket, Request, RequestPacket, SavedNetwork, decode_reply, encode_request},
};
use alloc::vec::Vec;
use dross_rt::{deadline::Deadline, owned::{self, OwnedHandle}, sys};

/// The broker service name the Wi-Fi owner registers.
pub const SERVICE: &str = "wifi/control";

pub struct Client {
    endpoint: Option<OwnedHandle>,
    next_id: u64,
}
impl Client {
    pub fn new(endpoint: OwnedHandle) -> Self {
        Self { endpoint: Some(endpoint), next_id: 1 }
    }
    /// A failed exchange closed the connection. An error from the service itself, such as Unavailable
    /// for a scan the radio refused, leaves it open.
    pub fn retired(&self) -> bool {
        self.endpoint.is_none()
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
    pub fn status(&mut self, deadline: Deadline) -> Result<Status> {
        self.status_of(Request::Status, deadline)
    }
    /// Generation 0 starts a scan; then read that generation's pages.
    pub fn scan(&mut self, request: ScanRequest, deadline: Deadline) -> Result<ScanPage> {
        match self.call(Request::Scan(request), deadline)? {
            Reply::Scan(p) => Ok(p),
            _ => Err(Error::Malformed),
        }
    }
    pub fn join(&mut self, id: ProfileId, deadline: Deadline) -> Result<Status> {
        self.status_of(Request::Join(id), deadline)
    }
    pub fn disconnect(&mut self, deadline: Deadline) -> Result<Status> {
        self.status_of(Request::Disconnect, deadline)
    }
    pub fn set_radio(&mut self, enabled: bool, deadline: Deadline) -> Result<Status> {
        self.status_of(Request::SetRadio(enabled), deadline)
    }
    pub fn save(&mut self, network: NetworkRequest, deadline: Deadline) -> Result<ProfileId> {
        match self.call(Request::SaveNetwork(network), deadline)? {
            Reply::Saved(id) => Ok(id),
            _ => Err(Error::Malformed),
        }
    }
    pub fn list(&mut self, deadline: Deadline) -> Result<Vec<SavedNetwork>> {
        match self.call(Request::ListNetworks, deadline)? {
            Reply::Networks(v) => Ok(v),
            _ => Err(Error::Malformed),
        }
    }
    pub fn forget(&mut self, id: ProfileId, deadline: Deadline) -> Result<()> {
        match self.call(Request::ForgetNetwork(id), deadline)? {
            Reply::Forgotten => Ok(()),
            _ => Err(Error::Malformed),
        }
    }
}
