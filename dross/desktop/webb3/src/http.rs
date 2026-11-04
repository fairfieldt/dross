//! The server's requests on `oscar-http`: JSON, files and server-sent events, with its key on each. Bodies are bounded.
use alloc::string::{String, ToString};
use core::{
    fmt,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use oscar_http::{Connector, Request, Response, Timeouts, send};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// The server sends keep-alives every 20 s, so this means the stream is dead.
const STREAM_TIMEOUT: Duration = Duration::from_secs(45);
pub const MAX_BODY: usize = 32 << 20;
/// Longer events are dropped: the cursor catches up on what they said.
pub const MAX_EVENT: usize = 1 << 20;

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
    /// The server refused the key, so retrying won't help.
    pub fn unauthorized(&self) -> bool {
        matches!(self, Error::Status(401 | 403, _))
    }
}

#[derive(Clone)]
pub struct Client<C> {
    pub connector: C,
    pub address: String,
    pub key: String,
}

impl<C: Connector + Clone> Client<C> {
    fn open(&self, method: &str, path: &str, body: Option<&str>, timeout: Duration, accept: &str) -> Result<Response<C::Stream>, Error> {
        let cookie = format!("webb3_session={}", self.key);
        let sent = [("Cookie", cookie.as_str()), ("Accept", accept), ("Content-Type", "application/json")];
        // A GET has no body to describe.
        let headers = if method == "GET" { &sent[..2] } else { &sent[..] };
        let request = Request { method, path, headers, body: (method != "GET").then(|| body.unwrap_or("").as_bytes()) };
        let timeouts = Timeouts { connect: CONNECT_TIMEOUT, read: timeout, write: READ_TIMEOUT };
        Ok(send(&mut self.connector.clone(), &self.address, &request, timeouts)?)
    }

    /// A JSON request. Anything but success is an error carrying the server's words.
    pub fn json(&self, method: &str, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value, Error> {
        let text = body.map(serde_json::Value::to_string);
        let mut response = self.open(method, path, text.as_deref(), READ_TIMEOUT, "application/json")?;
        let bytes = response.read_to_end(MAX_BODY)?;
        let status = response.status();
        if !(200..300).contains(&status) {
            let words = serde_json::from_slice::<serde_json::Value>(&bytes)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
                .unwrap_or_default();
            return Err(Error::Status(status, words));
        }
        if bytes.is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_slice(&bytes).map_err(|_| Error::Protocol("not JSON"))
    }

    /// A file, if it can be had and is no larger than `limit`.
    pub fn bytes(&self, path: &str, limit: usize) -> Result<alloc::vec::Vec<u8>, Error> {
        let mut response = self.open("GET", path, None, READ_TIMEOUT, "*/*")?;
        if !(200..300).contains(&response.status()) {
            return Err(Error::Status(response.status(), String::new()));
        }
        Ok(response.read_to_end(limit)?)
    }

    /// Follows an event stream until it ends or `stop` is set, which is noticed at each line,
    /// keep-alives included, calling `event` with each event's name and data.
    pub fn events(&self, path: &str, stop: &AtomicBool, mut event: impl FnMut(&str, &str)) -> Result<(), Error> {
        let mut response = self.open("GET", path, None, STREAM_TIMEOUT, "text/event-stream")?;
        if response.status() != 200 {
            return Err(Error::Status(response.status(), String::new()));
        }
        let (mut name, mut data, mut oversized) = (String::new(), String::new(), false);
        loop {
            // A longer line is cut, which makes its event oversized or unparsable, and it gets dropped.
            let line = response.read_line_cut(MAX_EVENT * 2)?;
            let Some(line) = line else { return Ok(()) };
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let line = String::from_utf8_lossy(&line);
            if line.is_empty() {
                if !oversized && !name.is_empty() {
                    event(&name, &data);
                }
                name.clear();
                data.clear();
                oversized = false;
            } else if let Some(value) = line.strip_prefix("event:") {
                name = value.trim_start().to_string();
            } else if let Some(value) = line.strip_prefix("data:") {
                if data.len() + value.len() > MAX_EVENT {
                    oversized = true;
                    data.clear();
                } else if !oversized {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(value.strip_prefix(' ').unwrap_or(value));
                }
            }
        }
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
        let error = client.open("GET", "/", None, Duration::from_millis(30), "*/*").err().unwrap();
        assert!(matches!(error, Error::Http(oscar_http::Error::Io(_))), "{error}");
        drop(listener);
    }
}
