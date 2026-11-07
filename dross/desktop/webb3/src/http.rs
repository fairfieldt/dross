//! The server's requests on `oscar-http`: JSON, files and server-sent events, with its key on each. Bodies are bounded, or
//! read a piece at a time.
//! An `Exchange` is one of them, taken as far as it can go each time, never waiting.
use alloc::{string::{String, ToString}, vec::Vec};
use core::{fmt, time::Duration};
use oscar_http::{Connector, Request, Response, Transport};
use crate::platform::now;

pub const MAX_BODY: usize = 32 << 20;
/// Longer events are dropped: the cursor catches up on what they said.
pub const MAX_EVENT: usize = 1 << 20;
const READ_SIZE: usize = 16 << 10;
/// How much one exchange handles before the others get a turn.
pub(crate) const TURN: u64 = 256 << 10;

/// How long things may take.
#[derive(Clone, Copy, Debug)]
pub struct Patience {
    /// Finding the server and connecting to it.
    pub connect: Duration,
    /// After that, for TLS to be set up.
    pub handshake: Duration,
    /// With nothing moving, once connected.
    pub read: Duration,
    /// The same on an event stream.
    pub stream: Duration,
}
impl Default for Patience {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            handshake: Duration::from_secs(5),
            read: Duration::from_secs(30),
            // The server sends keep-alives every 20 s, so this means the stream is dead.
            stream: Duration::from_secs(45),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Http(oscar_http::Error),
    Protocol(&'static str),
    Status(u16, String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Http(e) => write!(f, "{e}"),
            Error::Protocol(what) => write!(f, "{what}"),
            Error::Status(code, body) => write!(f, "{code} {body}"),
        }
    }
}
impl From<oscar_http::Error> for Error {
    fn from(e: oscar_http::Error) -> Self {
        Error::Http(e)
    }
}
impl Error {
    /// The server refused the key, so retrying won't help. A 403 isn't this: it's about what was asked for.
    pub fn unauthorized(&self) -> bool {
        matches!(self, Error::Status(401, _))
    }
    /// Not an error: it can't go on yet.
    pub fn waiting(&self) -> bool {
        matches!(self, Error::Http(oscar_http::Error::WouldBlock))
    }
}

/// What an exchange is after.
#[derive(Clone, Copy, Debug)]
pub enum Expect {
    /// JSON. Anything but success is an error carrying the server's words.
    Json,
    /// A file, if it can be had and is no larger than this.
    File(usize),
    /// An event stream, until it ends.
    Events,
    /// A file too large to hold, which `Exchange::read_body` gives a piece at a time.
    Body,
}

#[derive(Debug)]
pub enum Reply {
    Json(serde_json::Value),
    File(Vec<u8>),
    Ended,
}

/// One request and its response, on its own connection. Dropping it closes that.
pub struct Exchange<T> {
    response: Response<T>,
    expect: Expect,
    address: String,
    /// How long may pass with nothing moving, once connected.
    patience: Duration,
    /// When it's given up on, on `now`'s clock.
    due: u64,
    again: bool,
    body: Vec<u8>,
    name: String,
    data: String,
    oversized: bool,
}

fn after(interval: Duration) -> u64 {
    now().saturating_add(u64::try_from(interval.as_nanos()).unwrap_or(u64::MAX))
}

impl<T: Transport> Exchange<T> {
    /// When it should be asked to `advance` even if nothing has happened.
    pub fn due(&self) -> u64 {
        self.due
    }
    /// How many bytes have gone both ways so far.
    pub fn moved(&self) -> u64 {
        self.response.moved()
    }
    /// The connection, to wait for.
    pub fn stream(&self) -> &T {
        self.response.stream()
    }
    /// After `advance`: it had to stop for others, not for the network, so call it again soon.
    pub fn take_again(&mut self) -> bool {
        core::mem::take(&mut self.again)
    }
    /// Goes as far as it can, calling `event` with each event's name and data. An error with `waiting` means it isn't
    /// finished: it goes on when its connection is ready, or fails at `due`.
    pub fn advance(&mut self, event: &mut dyn FnMut(&str, &str)) -> Result<Reply, Error> {
        let before = self.response.moved();
        let result = self.step(before, event);
        self.waited(before, result)
    }
    /// The next of a body being read a piece at a time, up to the length of `piece`. Zero at its end: one that's cut off is
    /// an error. It stops as `advance` does when it can't go on, for the same reasons.
    pub fn read_body(&mut self, piece: &mut [u8]) -> Result<usize, Error> {
        let before = self.response.moved();
        let result = self.body_piece(piece);
        self.waited(before, result)
    }
    fn body_piece(&mut self, piece: &mut [u8]) -> Result<usize, Error> {
        self.response.advance()?;
        let status = self.response.status();
        if !(200..300).contains(&status) {
            return Err(Error::Status(status, String::new()));
        }
        Ok(self.response.read(piece)?)
    }
    /// How long the body will be, if its head has come and says.
    pub fn body_length(&self) -> Option<u64> {
        self.response.content_length().map(|length| length as u64)
    }
    /// Whoever's reading this had to stop for a while, which is no fault of the server's.
    pub fn resume(&mut self) {
        self.due = after(self.patience);
    }
    /// Notes whether anything moved, and gives up if nothing has for too long.
    fn waited<R>(&mut self, before: u64, result: Result<R, Error>) -> Result<R, Error> {
        let moved = self.response.moved() != before;
        if moved {
            self.due = after(self.patience);
        }
        match result {
            Err(e) if e.waiting() && !moved && !self.again && now() >= self.due => Err(self.timed_out()),
            result => result,
        }
    }
    fn timed_out(&self) -> Error {
        Error::Http(if self.response.moved() == 0 {
            oscar_http::Error::Connect(format!("can't connect to {}: timed out", self.address))
        } else {
            oscar_http::Error::Io(String::from("timed out"))
        })
    }
    /// Stops for the others if this has had its turn.
    fn turn_over(&mut self, started: u64) -> Result<(), Error> {
        if self.response.moved() - started >= TURN {
            self.again = true;
            return Err(Error::Http(oscar_http::Error::WouldBlock));
        }
        Ok(())
    }
    fn step(&mut self, started: u64, event: &mut dyn FnMut(&str, &str)) -> Result<Reply, Error> {
        self.response.advance()?;
        let status = self.response.status();
        match self.expect {
            Expect::Events => {
                if status != 200 {
                    return Err(Error::Status(status, String::new()));
                }
                loop {
                    // A longer line is cut, which makes its event oversized or unparsable, and it gets dropped.
                    let Some(line) = self.response.read_line_cut(MAX_EVENT * 2)? else { return Ok(Reply::Ended) };
                    self.line(&line, event);
                    self.turn_over(started)?;
                }
            }
            // Read with `read_body`, which this isn't.
            Expect::Body => Ok(Reply::Ended),
            Expect::File(limit) => {
                if !(200..300).contains(&status) {
                    return Err(Error::Status(status, String::new()));
                }
                self.collect(limit, started)?;
                Ok(Reply::File(core::mem::take(&mut self.body)))
            }
            Expect::Json => {
                self.collect(MAX_BODY, started)?;
                if !(200..300).contains(&status) {
                    let words = serde_json::from_slice::<serde_json::Value>(&self.body)
                        .ok()
                        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
                        .unwrap_or_default();
                    return Err(Error::Status(status, words));
                }
                if self.body.is_empty() {
                    return Ok(Reply::Json(serde_json::Value::Null));
                }
                serde_json::from_slice(&self.body).map(Reply::Json).map_err(|_| Error::Protocol("not JSON"))
            }
        }
    }
    /// The rest of the body, which must be no more than `limit` bytes.
    fn collect(&mut self, limit: usize, started: u64) -> Result<(), Error> {
        let mut piece = [0; READ_SIZE];
        loop {
            let count = self.response.read(&mut piece)?;
            if count == 0 {
                return Ok(());
            }
            if self.body.len() + count > limit {
                return Err(oscar_http::Error::Protocol("body too long").into());
            }
            self.body.try_reserve(count).map_err(|_| oscar_http::Error::Protocol("no memory for the body"))?;
            self.body.extend_from_slice(&piece[..count]);
            self.turn_over(started)?;
        }
    }
    fn line(&mut self, line: &[u8], event: &mut dyn FnMut(&str, &str)) {
        let line = String::from_utf8_lossy(line);
        if line.is_empty() {
            if !self.oversized && !self.name.is_empty() {
                event(&self.name, &self.data);
            }
            self.name.clear();
            self.data.clear();
            self.oversized = false;
        } else if let Some(value) = line.strip_prefix("event:") {
            self.name = value.trim_start().to_string();
        } else if let Some(value) = line.strip_prefix("data:") {
            if self.data.len() + value.len() > MAX_EVENT {
                self.oversized = true;
                self.data.clear();
            } else if !self.oversized {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value.strip_prefix(' ').unwrap_or(value));
            }
        }
    }
}

#[derive(Clone)]
pub struct Client<C> {
    pub connector: C,
    pub address: String,
    pub key: String,
}

impl<C: Connector + Clone> Client<C> {
    /// Starts a request. Nothing here waits for the network.
    pub fn begin(&self, method: &str, path: &str, body: Option<&serde_json::Value>, expect: Expect, patience: &Patience) -> Result<Exchange<C::Stream>, Error> {
        self.begin_with(method, path, body, &[], expect, patience)
    }

    /// The same, with these headers as well.
    pub fn begin_with(&self, method: &str, path: &str, body: Option<&serde_json::Value>, extra: &[(&str, &str)], expect: Expect, patience: &Patience) -> Result<Exchange<C::Stream>, Error> {
        let text = body.map(serde_json::Value::to_string);
        self.begin_text(method, path, text.as_deref(), extra, expect, patience)
    }

    /// The same, with its JSON already written, as an upload's is rather than being held twice.
    pub fn begin_text(&self, method: &str, path: &str, text: Option<&str>, extra: &[(&str, &str)], expect: Expect, patience: &Patience) -> Result<Exchange<C::Stream>, Error> {
        let cookie = format!("webb3_session={}", self.key);
        let accept = match expect {
            Expect::Json => "application/json",
            Expect::File(_) | Expect::Body => "*/*",
            Expect::Events => "text/event-stream",
        };
        let mut headers = vec![("Cookie", cookie.as_str()), ("Accept", accept)];
        // A GET has no body to describe.
        if method != "GET" {
            headers.push(("Content-Type", "application/json"));
        }
        headers.extend_from_slice(extra);
        let request = Request { method, path, headers: &headers, body: (method != "GET").then(|| text.unwrap_or("").as_bytes()) };
        let response = oscar_http::begin(&mut self.connector.clone(), &self.address, &request, patience.connect)?;
        Ok(Exchange {
            response,
            expect,
            address: self.address.clone(),
            patience: if matches!(expect, Expect::Events) { patience.stream } else { patience.read },
            due: after(patience.connect + patience.handshake),
            again: false,
            body: Vec::new(),
            name: String::new(),
            data: String::new(),
            oversized: false,
        })
    }
}

/// One exchange at a time, waiting for each, for the tests and examples.
#[cfg(feature = "std")]
impl<C: Connector + Clone> Client<C> {
    fn run(&self, method: &str, path: &str, body: Option<&serde_json::Value>, expect: Expect, patience: &Patience, event: &mut dyn FnMut(&str, &str)) -> Result<Reply, Error> {
        let mut exchange = self.begin(method, path, body, expect, patience)?;
        loop {
            match exchange.advance(event) {
                Err(e) if e.waiting() => std::thread::sleep(Duration::from_millis(1)),
                result => return result,
            }
        }
    }
    pub fn json(&self, method: &str, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value, Error> {
        match self.run(method, path, body, Expect::Json, &Patience::default(), &mut |_, _| {})? {
            Reply::Json(value) => Ok(value),
            _ => Err(Error::Protocol("not JSON")),
        }
    }
    pub fn bytes(&self, path: &str, limit: usize) -> Result<Vec<u8>, Error> {
        match self.run("GET", path, None, Expect::File(limit), &Patience::default(), &mut |_, _| {})? {
            Reply::File(bytes) => Ok(bytes),
            _ => Err(Error::Protocol("not a file")),
        }
    }
    pub fn events(&self, path: &str, mut event: impl FnMut(&str, &str)) -> Result<(), Error> {
        self.run("GET", path, None, Expect::Events, &Patience::default(), &mut event).map(|_| ())
    }
}

/// A random UUID, version 4, from 16 random bytes.
pub fn uuid4(mut bytes: [u8; 16]) -> String {
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use oscar_http::host::HostNetwork;

    #[test]
    fn a_silent_server_times_out() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client { connector: HostNetwork, address: listener.local_addr().unwrap().to_string(), key: "k".into() };
        let patience = Patience { read: Duration::from_millis(30), ..Patience::default() };
        let error = client.run("GET", "/", None, Expect::Json, &patience, &mut |_, _| {}).err().unwrap();
        assert!(matches!(error, Error::Http(oscar_http::Error::Io(_))), "{error}");
        drop(listener);
    }
}
