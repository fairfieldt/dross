//! Just enough HTTP/1.1: one request per connection, as the server allows, with chunked and
//! length-delimited bodies, and server-sent events. Bodies are bounded.
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    os::fd::AsRawFd,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// The server sends keep-alives every 20 s, so this means the stream is dead.
const STREAM_TIMEOUT: Duration = Duration::from_secs(45);
pub const MAX_BODY: usize = 32 << 20;
/// Longer events are dropped: the cursor catches up on what they said.
pub const MAX_EVENT: usize = 1 << 20;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Protocol(&'static str),
    Status(u16, String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Protocol(what) => write!(f, "{what}"),
            Error::Status(code, body) => write!(f, "{code} {body}"),
        }
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}
impl Error {
    /// The server refused the key, so retrying won't help.
    pub fn unauthorized(&self) -> bool {
        matches!(self, Error::Status(401 | 403, _))
    }
}

#[derive(Clone, Debug)]
pub struct Client {
    pub address: String,
    pub key: String,
}

/// A socket that gives up on reading after a while. It waits with `poll` because dross's sockets
/// don't have `SO_RCVTIMEO`.
struct Timed {
    stream: TcpStream,
    timeout: Duration,
}
impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut poll = libc::pollfd { fd: self.stream.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let waited = Instant::now();
        loop {
            let left = self.timeout.saturating_sub(waited.elapsed());
            // SAFETY: one `pollfd`, alive for the call.
            match unsafe { libc::poll(&mut poll, 1, left.as_millis() as libc::c_int) } {
                0 => return Err(io::ErrorKind::TimedOut.into()),
                -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {}
                -1 => return Err(io::Error::last_os_error()),
                _ => return self.stream.read(buf),
            }
        }
    }
}

struct Response {
    status: u16,
    chunked: bool,
    length: Option<usize>,
    reader: BufReader<Timed>,
}

impl Client {
    fn open(&self, method: &str, path: &str, body: Option<&str>, timeout: Duration, accept: &str) -> Result<Response, Error> {
        let mut last = Error::Protocol("no address");
        let mut stream = None;
        for address in self.address.to_socket_addrs()? {
            match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => last = e.into(),
            }
        }
        let mut stream = stream.ok_or(last)?;
        let body = body.unwrap_or("");
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nCookie: webb3_session={}\r\nAccept: {accept}\r\nConnection: close\r\n",
            self.address, self.key
        );
        if method != "GET" {
            head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len()));
        }
        head.push_str("\r\n");
        head.push_str(body);
        stream.write_all(head.as_bytes())?;
        let mut reader = BufReader::new(Timed { stream, timeout });
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let status = line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or(Error::Protocol("not an HTTP response"))?;
        let (mut chunked, mut length) = (false, None);
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                return Err(Error::Protocol("headers ended early"));
            }
            let header = line.trim_end();
            if header.is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':') {
                let value = value.trim();
                if name.eq_ignore_ascii_case("transfer-encoding") {
                    chunked = value.eq_ignore_ascii_case("chunked");
                } else if name.eq_ignore_ascii_case("content-length") {
                    length = value.parse().ok();
                }
            }
        }
        Ok(Response { status, chunked, length, reader })
    }

    fn body(mut response: Response) -> Result<(u16, Vec<u8>), Error> {
        let mut body = Vec::new();
        if response.chunked {
            let mut line = String::new();
            loop {
                line.clear();
                response.reader.read_line(&mut line)?;
                let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16)
                    .map_err(|_| Error::Protocol("bad chunk size"))?;
                if size == 0 {
                    break;
                }
                if body.len() + size > MAX_BODY {
                    return Err(Error::Protocol("response too large"));
                }
                let start = body.len();
                body.resize(start + size, 0);
                response.reader.read_exact(&mut body[start..])?;
                line.clear();
                response.reader.read_line(&mut line)?;
            }
        } else if let Some(length) = response.length {
            if length > MAX_BODY {
                return Err(Error::Protocol("response too large"));
            }
            body.resize(length, 0);
            response.reader.read_exact(&mut body)?;
        } else {
            response.reader.by_ref().take(MAX_BODY as u64 + 1).read_to_end(&mut body)?;
            if body.len() > MAX_BODY {
                return Err(Error::Protocol("response too large"));
            }
        }
        Ok((response.status, body))
    }

    /// A JSON request. Anything but success is an error carrying the server's words.
    pub fn json(&self, method: &str, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value, Error> {
        let text = body.map(serde_json::Value::to_string);
        let response = self.open(method, path, text.as_deref(), READ_TIMEOUT, "application/json")?;
        let (status, bytes) = Self::body(response)?;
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

    /// Follows an event stream until it ends or `stop` is set, which is noticed at each line,
    /// keep-alives included, calling `event` with each event's name and data.
    pub fn events(&self, path: &str, stop: &AtomicBool, mut event: impl FnMut(&str, &str)) -> Result<(), Error> {
        let response = self.open("GET", path, None, STREAM_TIMEOUT, "text/event-stream")?;
        if response.status != 200 {
            return Err(Error::Status(response.status, String::new()));
        }
        let chunked = response.chunked;
        let mut reader = response.reader;
        let (mut name, mut data, mut oversized) = (String::new(), String::new(), false);
        let mut pending = 0usize;
        let mut raw = Vec::new();
        loop {
            raw.clear();
            let line = read_stream_line(&mut reader, chunked, &mut pending, &mut raw)?;
            if !line || stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let text = String::from_utf8_lossy(&raw);
            let line = text.trim_end_matches(['\r', '\n']);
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

/// One line of a body that may be chunked. Bounded, so a line with no end can't grow forever: a
/// longer line is cut, which makes its event oversized or unparsable, and it gets dropped.
fn read_stream_line(reader: &mut BufReader<Timed>, chunked: bool, pending: &mut usize, out: &mut Vec<u8>) -> Result<bool, Error> {
    loop {
        if chunked && *pending == 0 {
            let mut size = String::new();
            if reader.read_line(&mut size)? == 0 {
                return Ok(false);
            }
            if size.trim().is_empty() {
                continue;
            }
            *pending = usize::from_str_radix(size.trim().split(';').next().unwrap_or(""), 16)
                .map_err(|_| Error::Protocol("bad chunk size"))?;
            if *pending == 0 {
                return Ok(false);
            }
        }
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(!out.is_empty());
        }
        let limit = if chunked { available.len().min(*pending) } else { available.len() };
        let window = &available[..limit];
        let (take, done) = match window.iter().position(|b| *b == b'\n') {
            Some(at) => (at + 1, true),
            None => (window.len(), false),
        };
        if out.len() < MAX_EVENT * 2 {
            out.extend_from_slice(&window[..take]);
        }
        reader.consume(take);
        if chunked {
            *pending -= take;
        }
        if done {
            return Ok(true);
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

    #[test]
    fn a_silent_socket_times_out_and_a_closed_one_ends() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let mut timed = Timed { stream, timeout: Duration::from_millis(30) };
        let mut buf = [0; 8];
        assert_eq!(timed.read(&mut buf).unwrap_err().kind(), io::ErrorKind::TimedOut);
        drop(peer);
        assert_eq!(timed.read(&mut buf).unwrap(), 0);
    }
}
