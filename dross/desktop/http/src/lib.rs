//! Just enough HTTP/1.1: one request per connection, with chunked and length-delimited bodies, read in bounded
//! lines or pieces. It runs over a `Transport`, so that TCP can come from either network and TLS can go between.
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

use alloc::{format, string::String, vec, vec::Vec};
use core::{fmt, time::Duration};

#[cfg(feature = "std")]
pub mod host;
#[cfg(feature = "native")]
pub mod native;
pub mod pool;
pub mod socks;

const MAX_HEAD_LINE: usize = 64 << 10;
const MAX_HEADERS: usize = 256;
const READ_SIZE: usize = 16 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// No connection could be made.
    Connect(String),
    /// A connection failed or timed out.
    Io(String),
    /// The server's bytes are not what HTTP allows, or exceed a limit.
    Protocol(&'static str),
    /// Asked not to wait, this can't go on yet. Nothing is lost: call it again later.
    WouldBlock,
    /// The connection ended before an answer began. This is what a server that grew
    /// tired of a connection it had kept says, and it is worth distinguishing from a
    /// server that said something illegal: one is worth asking again, the other says
    /// the same thing twice.
    Closed,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Connect(what) | Error::Io(what) => f.write_str(what),
            Error::Protocol(what) => f.write_str(what),
            Error::Closed => f.write_str("the connection ended before an answer"),
            Error::WouldBlock => f.write_str("would block"),
        }
    }
}

/// A connection. `read` returns 0 at the end of the stream. With a zero timeout, `read` and `write` don't wait for the
/// network: they return `Error::WouldBlock` until they can go on, and finish connecting along the way.
pub trait Transport {
    fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, Error>;
    /// Sends some of `bytes`, at least one if it doesn't fail, and says how many.
    fn write(&mut self, bytes: &[u8], timeout: Duration) -> Result<usize, Error>;
    fn write_all(&mut self, mut bytes: &[u8], timeout: Duration) -> Result<(), Error> {
        while !bytes.is_empty() {
            match self.write(bytes, timeout)? {
                0 => return Err(Error::Io(String::from("the connection took no bytes"))),
                count => bytes = &bytes[count..],
            }
        }
        Ok(())
    }
    /// After `Error::WouldBlock`, what would let this go on.
    #[cfg(feature = "native")]
    fn waiting_on(&self) -> Option<native::WaitingOn<'_>> {
        None
    }
}

/// Makes connections to `HOST:PORT`.
pub trait Connector {
    type Stream: Transport;
    fn connect(&mut self, address: &str, timeout: Duration) -> Result<Self::Stream, Error>;
    /// Starts a connection that finishes as its stream is used with a zero timeout. By default, it waits for it here.
    fn begin(&mut self, address: &str, timeout: Duration) -> Result<Self::Stream, Error> {
        self.connect(address, timeout)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    pub connect: Duration,
    pub read: Duration,
    pub write: Duration,
}

/// What one exchange cost, in the same parts however it was asked, so that two programs
/// and a log mean the same thing by the same names and a slow connect isn't argued
/// about. Nanoseconds on a clock that only goes forward — the same reading the caller
/// times the rest of the exchange with, which is why it isn't a `Duration` the caller
/// has no way to compare against. The body is the caller's to time: it reads it, and how
/// much of it they want is theirs to say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Phases {
    /// Making the connection, when this request made one. Zero when it didn't.
    pub connect: u64,
    /// From having the whole request sent to the first byte of the answer's head.
    pub waiting: u64,
    /// Whether the connection was one already had. This is the whole reason to keep
    /// them: a connection that is already open has paid for TCP and for TLS already.
    pub reused: bool,
}

/// `headers` go after `Host` and `Connection: close`. A body adds its `Content-Length`.
pub struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: Option<&'a [u8]>,
}

/// Sends a request on a new connection and reads the response's head.
pub fn send<C: Connector>(
    connector: &mut C,
    address: &str,
    request: &Request,
    timeouts: Timeouts,
) -> Result<Response<C::Stream>, Error> {
    let mut stream = connector.connect(address, timeouts.connect)?;
    stream.write_all(&request_bytes(address, request), timeouts.write)?;
    Response::read_head(stream, timeouts.read)
}

/// Starts a request that goes as far as it can each time something asks more of its `Response`, never waiting:
/// `advance` until its head is there, then `read` or `read_line_cut`, which return `Error::WouldBlock` until they can go
/// on. A connection takes up to `connect` to be made.
pub fn begin<C: Connector>(
    connector: &mut C,
    address: &str,
    request: &Request,
    connect: Duration,
) -> Result<Response<C::Stream>, Error> {
    let stream = connector.begin(address, connect)?;
    Ok(Response::new(
        stream,
        Duration::ZERO,
        request_bytes(address, request),
    ))
}

fn request_bytes(address: &str, request: &Request) -> Vec<u8> {
    head(address, request, false)
}

/// The request as it goes on the wire. `kept` asks the connection to stay open after
/// this answer, which is what makes the next request to the same server a request and
/// not a connection as well.
fn head(address: &str, request: &Request, kept: bool) -> Vec<u8> {
    let mut text = format!(
        "{} {} HTTP/1.1\r\nHost: {address}\r\nConnection: {}\r\n",
        request.method,
        request.path,
        if kept { "keep-alive" } else { "close" }
    );
    for (name, value) in request.headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = request.body {
        text.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    text.push_str("\r\n");
    let mut bytes = text.into_bytes();
    bytes.extend_from_slice(request.body.unwrap_or(&[]));
    bytes
}

enum Framing {
    Chunked { left: usize, done: bool },
    Sized { left: usize },
    UntilClose,
}

/// A response: its status, then its body with the transfer encoding undone.
pub struct Response<T> {
    status: u16,
    status_line: String,
    etag: Option<String>,
    max_age: Option<u64>,
    no_store: bool,
    stream: T,
    timeout: Duration,
    /// Received bytes not yet used, at `raw[raw_at..]`.
    raw: Vec<u8>,
    raw_at: usize,
    framing: Framing,
    /// Body bytes not yet returned, at `body[body_at..]`.
    body: Vec<u8>,
    body_at: usize,
    /// Request bytes not yet sent, at `outgoing[sent..]`.
    outgoing: Vec<u8>,
    sent: usize,
    /// The head so far.
    head_done: bool,
    head_lines: usize,
    chunked: bool,
    length: Option<usize>,
    /// The start of a line `read_line_cut` is still reading.
    line: Vec<u8>,
    /// Bytes sent and received so far.
    moved: u64,
    /// The server said this is the last answer on this connection.
    close: bool,
    /// It said the opposite, which is what a connection kept is asked for.
    keep: bool,
    /// The answer came on HTTP/1.1 or newer, where a connection stays open unless
    /// told not to. On 1.0 it doesn't stay unless told to.
    one_one: bool,
}

impl<T: Transport> Response<T> {
    fn new(stream: T, timeout: Duration, outgoing: Vec<u8>) -> Self {
        Self {
            status: 0,
            status_line: String::new(),
            etag: None,
            max_age: None,
            no_store: false,
            stream,
            timeout,
            raw: Vec::new(),
            raw_at: 0,
            framing: Framing::UntilClose,
            body: Vec::new(),
            body_at: 0,
            outgoing,
            sent: 0,
            head_done: false,
            head_lines: 0,
            chunked: false,
            length: None,
            line: Vec::new(),
            moved: 0,
            close: false,
            keep: false,
            one_one: false,
        }
    }

    fn read_head(stream: T, timeout: Duration) -> Result<Self, Error> {
        let mut response = Self::new(stream, timeout, Vec::new());
        response.advance()?;
        Ok(response)
    }

    /// Sends what's left of the request and reads what's left of the response's head.
    pub fn advance(&mut self) -> Result<(), Error> {
        while self.sent < self.outgoing.len() {
            let count = self
                .stream
                .write(&self.outgoing[self.sent..], self.timeout)?;
            if count == 0 {
                return Err(Error::Io(String::from("the connection took no bytes")));
            }
            self.sent += count;
            self.moved += count as u64;
        }
        while !self.head_done {
            if self.status_line.is_empty() {
                let line = self.raw_line()?.ok_or(Error::Closed)?;
                self.status_line = String::from_utf8_lossy(&line).into_owned();
                // What version it answered on decides what silence about the
                // connection means.
                self.one_one = self.status_line.starts_with("HTTP/1.1")
                    || self.status_line.starts_with("HTTP/2");
                self.status = self
                    .status_line
                    .split_ascii_whitespace()
                    .nth(1)
                    .and_then(|code| code.parse().ok())
                    .ok_or(Error::Protocol("bad status line"))?;
            }
            if self.head_lines == MAX_HEADERS {
                return Err(Error::Protocol("too many headers"));
            }
            let line = self.raw_line()?.ok_or(Error::Protocol("short head"))?;
            self.head_lines += 1;
            if line.is_empty() {
                // Chunking takes precedence over a Content-Length.
                self.framing = match (self.chunked, self.length) {
                    (true, _) => Framing::Chunked {
                        left: 0,
                        done: false,
                    },
                    (false, Some(left)) => Framing::Sized { left },
                    (false, None) => Framing::UntilClose,
                };
                self.head_done = true;
                break;
            }
            let line = String::from_utf8_lossy(&line);
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            if name.eq_ignore_ascii_case("connection") {
                self.close |= value.eq_ignore_ascii_case("close");
                self.keep |= value.eq_ignore_ascii_case("keep-alive");
            }
            if name.eq_ignore_ascii_case("etag") && value.len() <= 256 && value.bytes().all(|b| (32..127).contains(&b)) {
                self.etag = Some(value.into());
            }
            if name.eq_ignore_ascii_case("cache-control") {
                for directive in value.split(',').map(str::trim) {
                    if directive.eq_ignore_ascii_case("no-store") {
                        self.no_store = true;
                    } else if directive.eq_ignore_ascii_case("no-cache") {
                        self.max_age = Some(0);
                    } else if let Some((key, seconds)) = directive.split_once('=')
                        && key.eq_ignore_ascii_case("max-age")
                        && let Ok(age) = seconds.trim_matches('"').parse::<u64>()
                    {
                        self.max_age = Some(self.max_age.unwrap_or(age).min(age));
                    }
                }
            }
            self.chunked |= name.eq_ignore_ascii_case("transfer-encoding")
                && value.eq_ignore_ascii_case("chunked");
            if name.eq_ignore_ascii_case("content-length") {
                self.length = Some(
                    value
                        .parse()
                        .map_err(|_| Error::Protocol("bad content length"))?,
                );
            }
        }
        Ok(())
    }

    /// Bytes sent and received so far.
    pub fn moved(&self) -> u64 {
        self.moved
    }

    /// Whether the body has been read to where the next request would begin. A body
    /// that stopped early leaves the rest of one on the connection, which is not a
    /// place to start a new request from.
    pub fn body_done(&self) -> bool {
        match self.framing {
            Framing::Sized { left: 0 } => true,
            Framing::Chunked { done: true, .. } => true,
            // Read until the connection ended, which is how an unframed body says it
            // is over: the connection is over with it.
            Framing::UntilClose => false,
            _ => false,
        }
    }

    /// Whether this connection is fit to be kept for the next request.
    pub fn reusable(&self) -> bool {
        !self.close && (self.one_one || self.keep) && self.body_done()
    }

    /// The connection itself, to keep or to close.
    pub fn into_stream(self) -> T {
        self.stream
    }

    /// The connection, to see what it is waiting on.
    pub fn stream(&self) -> &T {
        &self.stream
    }

    /// A bounded validator and freshness lifetime for a private response cache.
    pub fn cache_policy(&self) -> (Option<&str>, Option<u64>, bool) {
        (self.etag.as_deref(), self.max_age, self.no_store)
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn status_line(&self) -> &str {
        &self.status_line
    }

    /// How long the body is, if its head says, once `advance` has read that.
    pub fn content_length(&self) -> Option<usize> {
        if self.chunked { None } else { self.length }
    }

    /// Reads more from the connection. False at its end.
    fn fill_raw(&mut self) -> Result<bool, Error> {
        if self.raw_at == self.raw.len() {
            self.raw.clear();
            self.raw_at = 0;
        }
        let used = self.raw.len();
        self.raw.resize(used + READ_SIZE, 0);
        let count = self.stream.read(&mut self.raw[used..], self.timeout);
        self.raw.truncate(used + *count.as_ref().unwrap_or(&0));
        let count = count?;
        self.moved += count as u64;
        Ok(count != 0)
    }

    /// A line without its line ending, or `None` at the end of the stream with nothing read.
    fn raw_line(&mut self) -> Result<Option<Vec<u8>>, Error> {
        let mut searched = self.raw_at;
        loop {
            if let Some(at) = self.raw[searched..].iter().position(|&b| b == b'\n') {
                let end = searched + at;
                let line = trim_line_end(&self.raw[self.raw_at..end]).to_vec();
                self.raw_at = end + 1;
                return Ok(Some(line));
            }
            if self.raw.len() - self.raw_at > MAX_HEAD_LINE {
                return Err(Error::Protocol("line too long"));
            }
            let unused = self.raw.len() - self.raw_at;
            if !self.fill_raw()? {
                if unused == 0 {
                    return Ok(None);
                }
                return Err(Error::Protocol("short line"));
            }
            searched = self.raw_at + unused;
        }
    }

    /// Copies bytes already received, or reads some, up to `limit`. Zero at the end of the stream.
    fn raw_read(&mut self, limit: usize) -> Result<&[u8], Error> {
        if self.raw_at == self.raw.len() && !self.fill_raw()? {
            return Ok(&[]);
        }
        let count = limit.min(self.raw.len() - self.raw_at);
        let start = self.raw_at;
        self.raw_at += count;
        Ok(&self.raw[start..start + count])
    }

    /// The next bytes of the body into `self.body`. False at its end.
    fn fill_body(&mut self) -> Result<bool, Error> {
        self.body.clear();
        self.body_at = 0;
        match self.framing {
            Framing::Sized { left } => {
                if left == 0 {
                    return Ok(false);
                }
                let piece = self.raw_read(left.min(READ_SIZE))?.to_vec();
                if piece.is_empty() {
                    return Err(Error::Protocol("short HTTP body"));
                }
                self.framing = Framing::Sized {
                    left: left - piece.len(),
                };
                self.body = piece;
            }
            Framing::UntilClose => {
                self.body = self.raw_read(READ_SIZE)?.to_vec();
                if self.body.is_empty() {
                    return Ok(false);
                }
            }
            Framing::Chunked { done: true, .. } => return Ok(false),
            Framing::Chunked {
                mut left,
                done: false,
            } => {
                if left == 0 {
                    // The line ending after the previous chunk, then the size line.
                    let mut line = self
                        .raw_line()?
                        .ok_or(Error::Protocol("missing HTTP chunk size"))?;
                    if line.is_empty() {
                        line = self
                            .raw_line()?
                            .ok_or(Error::Protocol("missing HTTP chunk size"))?;
                    }
                    let line = String::from_utf8_lossy(&line);
                    let size = line.split(';').next().unwrap_or("").trim();
                    left = usize::from_str_radix(size, 16)
                        .map_err(|_| Error::Protocol("bad chunk size"))?;
                    if left == 0 {
                        self.framing = Framing::Chunked {
                            left: 0,
                            done: true,
                        };
                        return Ok(false);
                    }
                    // The size line is gone now, whatever becomes of the read below.
                    self.framing = Framing::Chunked { left, done: false };
                }
                let piece = self.raw_read(left.min(READ_SIZE))?.to_vec();
                if piece.is_empty() {
                    return Err(Error::Protocol("short HTTP chunk"));
                }
                self.framing = Framing::Chunked {
                    left: left - piece.len(),
                    done: false,
                };
                self.body = piece;
            }
        }
        Ok(true)
    }

    /// Up to `buffer.len()` bytes of the body. Zero at its end.
    pub fn read(&mut self, buffer: &mut [u8]) -> Result<usize, Error> {
        if self.body_at == self.body.len() && !self.fill_body()? {
            return Ok(0);
        }
        let count = buffer.len().min(self.body.len() - self.body_at);
        buffer[..count].copy_from_slice(&self.body[self.body_at..self.body_at + count]);
        self.body_at += count;
        Ok(count)
    }

    /// The next line of the body, without its line ending, up to `maximum` bytes. `None` at the end of the body.
    pub fn read_line(&mut self, maximum: usize) -> Result<Option<Vec<u8>>, Error> {
        let mut line = Vec::new();
        loop {
            if self.body_at == self.body.len() && !self.fill_body()? {
                return Ok(if line.is_empty() {
                    None
                } else {
                    Some(trim_line_end(&line).to_vec())
                });
            }
            let rest = &self.body[self.body_at..];
            let (piece, found) = match rest.iter().position(|&b| b == b'\n') {
                Some(at) => (&rest[..at], true),
                None => (rest, false),
            };
            if line.len() + piece.len() > maximum {
                return Err(Error::Protocol("line too long"));
            }
            line.extend_from_slice(piece);
            self.body_at += piece.len() + found as usize;
            if found {
                return Ok(Some(trim_line_end(&line).to_vec()));
            }
        }
    }

    /// The next line of the body, without its line ending, keeping at most `maximum` bytes of it. For a stream,
    /// where a line too long to keep can be dropped by its reader. `None` at the end of the body.
    pub fn read_line_cut(&mut self, maximum: usize) -> Result<Option<Vec<u8>>, Error> {
        loop {
            if self.body_at == self.body.len() && !self.fill_body()? {
                let line = core::mem::take(&mut self.line);
                return Ok(if line.is_empty() {
                    None
                } else {
                    Some(trim_line_end(&line).to_vec())
                });
            }
            let rest = &self.body[self.body_at..];
            let (piece, found) = match rest.iter().position(|&b| b == b'\n') {
                Some(at) => (&rest[..at], true),
                None => (rest, false),
            };
            let room = maximum.saturating_sub(self.line.len());
            self.line.extend_from_slice(&piece[..piece.len().min(room)]);
            self.body_at += piece.len() + found as usize;
            if found {
                let line = core::mem::take(&mut self.line);
                return Ok(Some(trim_line_end(&line).to_vec()));
            }
        }
    }

    /// The whole body, which must be no more than `maximum` bytes.
    pub fn read_to_end(&mut self, maximum: usize) -> Result<Vec<u8>, Error> {
        let mut all = Vec::new();
        let mut piece = vec![0; READ_SIZE];
        loop {
            let count = self.read(&mut piece)?;
            if count == 0 {
                return Ok(all);
            }
            if all.len() + count > maximum {
                return Err(Error::Protocol("body too long"));
            }
            all.try_reserve(count)
                .map_err(|_| Error::Protocol("no memory for the body"))?;
            all.extend_from_slice(&piece[..count]);
        }
    }
}

fn trim_line_end(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A connection that delivers its bytes in pieces of `step`, and records what is written.
    struct Script {
        bytes: Vec<u8>,
        at: usize,
        step: usize,
        written: Vec<u8>,
    }
    impl Transport for Script {
        fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize, Error> {
            let count = buffer.len().min(self.step).min(self.bytes.len() - self.at);
            buffer[..count].copy_from_slice(&self.bytes[self.at..self.at + count]);
            self.at += count;
            Ok(count)
        }
        fn write(&mut self, bytes: &[u8], _: Duration) -> Result<usize, Error> {
            self.written.extend_from_slice(bytes);
            Ok(bytes.len())
        }
    }
    struct OneScript(Vec<u8>, usize);
    impl Connector for OneScript {
        type Stream = Script;
        fn connect(&mut self, _: &str, _: Duration) -> Result<Script, Error> {
            Ok(Script {
                bytes: core::mem::take(&mut self.0),
                at: 0,
                step: self.1,
                written: Vec::new(),
            })
        }
    }
    const TIMEOUTS: Timeouts = Timeouts {
        connect: Duration::from_secs(1),
        read: Duration::from_secs(1),
        write: Duration::from_secs(1),
    };
    const GET: Request = Request {
        method: "GET",
        path: "/",
        headers: &[],
        body: None,
    };

    fn response(bytes: &[u8], step: usize) -> Response<Script> {
        send(&mut OneScript(bytes.to_vec(), step), "h:1", &GET, TIMEOUTS).unwrap()
    }

    #[test]
    fn a_request_says_what_it_should() {
        let mut connector = OneScript(b"HTTP/1.1 200 OK\r\n\r\n".to_vec(), 100);
        let request = Request {
            method: "POST",
            path: "/p",
            headers: &[("A", "b")],
            body: Some(b"{}"),
        };
        let reply = send(&mut connector, "h:1", &request, TIMEOUTS).unwrap();
        assert_eq!(
            reply.stream.written,
            b"POST /p HTTP/1.1\r\nHost: h:1\r\nConnection: close\r\nA: b\r\nContent-Length: 2\r\n\r\n{}"
        );
    }

    #[test]
    fn bodies_come_whole_however_the_bytes_arrive() {
        for step in [1, 7, 1000] {
            let mut sized = response(
                b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\nabcdNOT THIS",
                step,
            );
            assert_eq!(sized.status(), 200);
            assert_eq!(sized.read_to_end(100).unwrap(), b"abcd");
            let chunks = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3;x=y\r\nabc\r\n2\r\nde\r\n0\r\n\r\nNOT THIS";
            assert_eq!(response(chunks, step).read_to_end(100).unwrap(), b"abcde");
            let closed = b"HTTP/1.1 200 OK\r\n\r\nto the end";
            assert_eq!(
                response(closed, step).read_to_end(100).unwrap(),
                b"to the end"
            );
        }
    }

    #[test]
    fn a_truncated_body_is_an_error() {
        for reply in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nshort"[..],
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n8\r\nshort",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nshort\r\n",
        ] {
            assert!(matches!(
                response(reply, 3).read_to_end(100),
                Err(Error::Protocol(_))
            ));
        }
    }

    #[test]
    fn lines_cross_chunks_and_are_bounded() {
        let reply = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\none\r\r\n3\r\n\ntw\r\n2\r\no\n\r\n0\r\n\r\n";
        let mut body = response(reply, 5);
        assert_eq!(body.read_line(10).unwrap().unwrap(), b"one");
        assert_eq!(body.read_line(10).unwrap().unwrap(), b"two");
        assert_eq!(body.read_line(10).unwrap(), None);
        let mut long = response(b"HTTP/1.1 200 OK\r\n\r\nmore than four\n", 5);
        assert_eq!(long.read_line(4), Err(Error::Protocol("line too long")));
    }

    #[test]
    fn a_cut_line_loses_only_its_end() {
        let mut body = response(b"HTTP/1.1 200 OK\r\n\r\nmore than four\nnext\n", 5);
        assert_eq!(body.read_line_cut(4).unwrap().unwrap(), b"more");
        assert_eq!(body.read_line_cut(4).unwrap().unwrap(), b"next");
        assert_eq!(body.read_line_cut(4).unwrap(), None);
    }

    /// A connection that has nothing ready before every piece, and takes one byte at a time.
    struct Stingy {
        bytes: Vec<u8>,
        at: usize,
        ready: bool,
        written: Vec<u8>,
    }
    impl Transport for Stingy {
        fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize, Error> {
            self.ready = !self.ready;
            if !self.ready {
                return Err(Error::WouldBlock);
            }
            let count = buffer.len().min(1).min(self.bytes.len() - self.at);
            buffer[..count].copy_from_slice(&self.bytes[self.at..self.at + count]);
            self.at += count;
            Ok(count)
        }
        fn write(&mut self, bytes: &[u8], _: Duration) -> Result<usize, Error> {
            self.ready = !self.ready;
            if !self.ready {
                return Err(Error::WouldBlock);
            }
            self.written.push(bytes[0]);
            Ok(1)
        }
    }

    fn stingy(bytes: &[u8]) -> Response<Stingy> {
        let stream = Stingy {
            bytes: bytes.to_vec(),
            at: 0,
            ready: false,
            written: Vec::new(),
        };
        let mut response =
            Response::new(stream, Duration::ZERO, b"GET / HTTP/1.1\r\n\r\n".to_vec());
        while response.advance() == Err(Error::WouldBlock) {}
        response
    }

    #[test]
    fn nothing_is_lost_or_sent_twice_when_it_has_to_wait() {
        let chunks = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\none\n\r\n3\r\ntwo\r\n1\r\n\n\r\n0\r\n\r\n";
        let mut response = stingy(chunks);
        assert_eq!(response.status(), 200);
        assert_eq!(response.stream.written, b"GET / HTTP/1.1\r\n\r\n");
        let mut lines = Vec::new();
        loop {
            match response.read_line_cut(100) {
                Err(Error::WouldBlock) => {}
                Ok(Some(line)) => lines.push(line),
                Ok(None) => break,
                Err(other) => panic!("{other:?}"),
            }
        }
        assert_eq!(lines, [&b"one"[..], b"two"]);
        for reply in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nabcd"[..],
            b"HTTP/1.1 200 OK\r\n\r\nabcd",
        ] {
            let mut response = stingy(reply);
            let (mut all, mut piece) = (Vec::new(), [0; 8]);
            loop {
                match response.read(&mut piece) {
                    Err(Error::WouldBlock) => {}
                    Ok(0) => break,
                    Ok(count) => all.extend_from_slice(&piece[..count]),
                    Err(other) => panic!("{other:?}"),
                }
            }
            assert_eq!(all, b"abcd");
            assert_eq!(response.moved(), reply.len() as u64 + 18);
        }
    }

    #[test]
    fn limits_and_bad_heads_are_errors() {
        assert_eq!(
            response(b"HTTP/1.1 200 OK\r\n\r\nabcdef", 9).read_to_end(5),
            Err(Error::Protocol("body too long"))
        );
        for head in [
            &b"nonsense\r\n\r\n"[..],
            b"",
            b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n",
        ] {
            assert!(send(&mut OneScript(head.to_vec(), 9), "h:1", &GET, TIMEOUTS).is_err());
        }
    }
}
