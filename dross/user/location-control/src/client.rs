//! Client for a `location/control` connection from the broker. One request at a
//! time. A client made with `new` retires itself after a failed or malformed exchange; one made with `reconnecting`
//! connects again through its view when the service restarts (DRIVER-RESTART.md, "Clients reconnect").
use crate::{
    Description, Error, Result, Status,
    wire::{Reply, ReplyPacket, Request, RequestPacket, decode_reply, encode_request},
};
use dross_rt::{
    deadline::Deadline,
    owned::{self, OwnedHandle},
    protocol::{directory, schema::PROTOCOL_LOCATION_CONTROL},
    reconnect::{self, Policy, Provider},
    sys,
};

/// The channel to the service has gone: its run ended.
struct Lost;

pub struct Client {
    endpoint: Option<OwnedHandle>,
    next_id: u64,
    /// The broker view to connect again through. Without one, a failed exchange retires this client for good.
    provider: Option<Provider>,
}

impl Client {
    pub fn new(endpoint: OwnedHandle) -> Self {
        Self { endpoint: Some(endpoint), next_id: 1, provider: None }
    }
    /// A client that connects through `view` (whose rules allow `location/control`), and connects again after the
    /// service restarts: a request whose channel has gone goes once more, to the new run. Describe, status, start
    /// and stop are all safe to send again: a new run has no receiver session of its own yet.
    pub fn reconnecting(view: directory::Client) -> Self {
        let provider =
            Provider::new(view, crate::SERVICE, PROTOCOL_LOCATION_CONTROL, directory::ENDPOINT_RIGHTS, Policy::default());
        Self { endpoint: None, next_id: 1, provider: Some(provider) }
    }
    /// Connects through the view when there is no channel yet, or the last one has gone.
    fn connected(&mut self) -> Result<()> {
        if self.endpoint.is_some() {
            return Ok(());
        }
        let provider = self.provider.as_mut().ok_or(Error::Unavailable)?;
        let reached = provider.connect().map_err(|_| Error::Unavailable)?;
        if reached.new_run {
            sys::log("location: connected again, to a new run of location/control");
        }
        self.endpoint = Some(reached.endpoint);
        self.next_id = 1;
        Ok(())
    }
    fn call(&mut self, request: Request, deadline: Deadline) -> Result<Reply> {
        self.connected()?;
        match self.exchange(request, deadline) {
            Ok(result) => result,
            Err(Lost) if self.provider.is_some() => {
                self.connected()?;
                self.exchange(request, deadline).unwrap_or(Err(Error::Unavailable))
            }
            Err(Lost) => Err(Error::Unavailable),
        }
    }
    /// One request and its reply. `Lost` when the channel has gone; any other failure is the result. Either retires
    /// the channel.
    fn exchange(&mut self, request: Request, deadline: Deadline) -> core::result::Result<Result<Reply>, Lost> {
        let Some(endpoint) = self.endpoint.as_ref() else { return Ok(Err(Error::Unavailable)) };
        let id = self.next_id;
        self.next_id += 1;
        let ordinal = request.ordinal();
        let bytes = match encode_request(&RequestPacket { request_id: id, request }) {
            Ok(bytes) => bytes,
            Err(error) => return Ok(Err(error)),
        };
        loop {
            match sys::channel_write(endpoint.as_handle().as_raw(), &bytes, &[]) {
                Ok(()) => break,
                Err(dross_rt::Error::ShouldWait) if !deadline.has_elapsed() => sys::yield_now(),
                Err(error) => {
                    self.endpoint = None;
                    return if reconnect::lost(error) { Err(Lost) } else { Ok(Err(Error::Unavailable)) };
                }
            }
        }
        let reply = match owned::receive(endpoint.as_handle(), deadline) {
            Ok(m) => decode_reply(m.bytes(), m.handle_count()),
            Err(error) if reconnect::lost(error) => {
                self.endpoint = None;
                return Err(Lost);
            }
            Err(_) => Err(Error::TimedOut),
        };
        Ok(match reply {
            Ok(ReplyPacket { request_id, ordinal: o, result }) if request_id == id && o == ordinal => result,
            _ => {
                self.endpoint = None;
                Err(Error::Unavailable)
            }
        })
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
    pub fn start(&mut self, deadline: Deadline) -> Result<Status> {
        self.status_of(Request::Start, deadline)
    }
    pub fn stop(&mut self, deadline: Deadline) -> Result<Status> {
        self.status_of(Request::Stop, deadline)
    }
}
