//! Just enough HTTP/1.1: one request per connection, with chunked and length-delimited bodies, read in bounded
//! lines or pieces. It runs over a `Transport`, so that TCP can come from either network and TLS can go between.
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

use alloc::{format, string::String, vec, vec::Vec};
use core::{fmt, time::Duration};

#[cfg(feature = "native")]
pub mod native;
#[cfg(feature = "std")]
pub mod host;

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
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Connect(what) | Error::Io(what) => f.write_str(what),
            Error::Protocol(what) => f.write_str(what),
        }
    }
}

/// A connection. `read` returns 0 at the end of the stream.
pub trait Transport {
    fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, Error>;
    fn write_all(&mut self, bytes: &[u8], timeout: Duration) -> Result<(), Error>;
}

/// Makes connections to `HOST:PORT`.
pub trait Connector {
    type Stream: Transport;
    fn connect(&mut self, address: &str, timeout: Duration) -> Result<Self::Stream, Error>;
}

#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    pub connect: Duration,
    pub read: Duration,
    pub write: Duration,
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
    let mut head = format!("{} {} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n", request.method, request.path);
    for (name, value) in request.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = request.body {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(request.body.unwrap_or(&[]));
    stream.write_all(&bytes, timeouts.write)?;
    Response::read_head(stream, timeouts.read)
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
    stream: T,
    timeout: Duration,
    /// Received bytes not yet used, at `raw[raw_at..]`.
    raw: Vec<u8>,
    raw_at: usize,
    framing: Framing,
    /// Body bytes not yet returned, at `body[body_at..]`.
    body: Vec<u8>,
    body_at: usize,
}

impl<T: Transport> Response<T> {
    fn read_head(stream: T, timeout: Duration) -> Result<Self, Error> {
        let mut response = Self {
            status: 0,
            status_line: String::new(),
            stream,
            timeout,
            raw: Vec::new(),
            raw_at: 0,
            framing: Framing::UntilClose,
            body: Vec::new(),
            body_at: 0,
        };
        let line = response.raw_line()?.ok_or(Error::Protocol("no response from the server"))?;
        response.status_line = String::from_utf8_lossy(&line).into_owned();
        response.status = response
            .status_line
            .split_ascii_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .ok_or(Error::Protocol("bad status line"))?;
        let (mut chunked, mut length) = (false, None);
        for _ in 0..MAX_HEADERS {
            let line = response.raw_line()?.ok_or(Error::Protocol("short head"))?;
            if line.is_empty() {
                // Chunking takes precedence over a Content-Length.
                response.framing = match (chunked, length) {
                    (true, _) => Framing::Chunked { left: 0, done: false },
                    (false, Some(left)) => Framing::Sized { left },
                    (false, None) => Framing::UntilClose,
                };
                return Ok(response);
            }
            let line = String::from_utf8_lossy(&line);
            let Some((name, value)) = line.split_once(':') else { continue };
            let value = value.trim();
            chunked |= name.eq_ignore_ascii_case("transfer-encoding") && value.eq_ignore_ascii_case("chunked");
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.parse().map_err(|_| Error::Protocol("bad content length"))?);
            }
        }
        Err(Error::Protocol("too many headers"))
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn status_line(&self) -> &str {
        &self.status_line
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
        Ok(count? != 0)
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
                self.framing = Framing::Sized { left: left - piece.len() };
                self.body = piece;
            }
            Framing::UntilClose => {
                self.body = self.raw_read(READ_SIZE)?.to_vec();
                if self.body.is_empty() {
                    return Ok(false);
                }
            }
            Framing::Chunked { done: true, .. } => return Ok(false),
            Framing::Chunked { mut left, done: false } => {
                if left == 0 {
                    // The line ending after the previous chunk, then the size line.
                    let mut line = self.raw_line()?.ok_or(Error::Protocol("missing HTTP chunk size"))?;
                    if line.is_empty() {
                        line = self.raw_line()?.ok_or(Error::Protocol("missing HTTP chunk size"))?;
                    }
                    let line = String::from_utf8_lossy(&line);
                    let size = line.split(';').next().unwrap_or("").trim();
                    left = usize::from_str_radix(size, 16).map_err(|_| Error::Protocol("bad chunk size"))?;
                    if left == 0 {
                        self.framing = Framing::Chunked { left: 0, done: true };
                        return Ok(false);
                    }
                }
                let piece = self.raw_read(left.min(READ_SIZE))?.to_vec();
                if piece.is_empty() {
                    return Err(Error::Protocol("short HTTP chunk"));
                }
                self.framing = Framing::Chunked { left: left - piece.len(), done: false };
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
                return Ok(if line.is_empty() { None } else { Some(trim_line_end(&line).to_vec()) });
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
        let mut line = Vec::new();
        loop {
            if self.body_at == self.body.len() && !self.fill_body()? {
                return Ok(if line.is_empty() { None } else { Some(trim_line_end(&line).to_vec()) });
            }
            let rest = &self.body[self.body_at..];
            let (piece, found) = match rest.iter().position(|&b| b == b'\n') {
                Some(at) => (&rest[..at], true),
                None => (rest, false),
            };
            let room = maximum.saturating_sub(line.len());
            line.extend_from_slice(&piece[..piece.len().min(room)]);
            self.body_at += piece.len() + found as usize;
            if found {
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
            all.try_reserve(count).map_err(|_| Error::Protocol("no memory for the body"))?;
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
        fn write_all(&mut self, bytes: &[u8], _: Duration) -> Result<(), Error> {
            self.written.extend_from_slice(bytes);
            Ok(())
        }
    }
    struct OneScript(Vec<u8>, usize);
    impl Connector for OneScript {
        type Stream = Script;
        fn connect(&mut self, _: &str, _: Duration) -> Result<Script, Error> {
            Ok(Script { bytes: core::mem::take(&mut self.0), at: 0, step: self.1, written: Vec::new() })
        }
    }
    const TIMEOUTS: Timeouts =
        Timeouts { connect: Duration::from_secs(1), read: Duration::from_secs(1), write: Duration::from_secs(1) };
    const GET: Request = Request { method: "GET", path: "/", headers: &[], body: None };

    fn response(bytes: &[u8], step: usize) -> Response<Script> {
        send(&mut OneScript(bytes.to_vec(), step), "h:1", &GET, TIMEOUTS).unwrap()
    }

    #[test]
    fn a_request_says_what_it_should() {
        let mut connector = OneScript(b"HTTP/1.1 200 OK\r\n\r\n".to_vec(), 100);
        let request = Request { method: "POST", path: "/p", headers: &[("A", "b")], body: Some(b"{}") };
        let reply = send(&mut connector, "h:1", &request, TIMEOUTS).unwrap();
        assert_eq!(
            reply.stream.written,
            b"POST /p HTTP/1.1\r\nHost: h:1\r\nConnection: close\r\nA: b\r\nContent-Length: 2\r\n\r\n{}"
        );
    }

    #[test]
    fn bodies_come_whole_however_the_bytes_arrive() {
        for step in [1, 7, 1000] {
            let mut sized = response(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\nabcdNOT THIS", step);
            assert_eq!(sized.status(), 200);
            assert_eq!(sized.read_to_end(100).unwrap(), b"abcd");
            let chunks = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3;x=y\r\nabc\r\n2\r\nde\r\n0\r\n\r\nNOT THIS";
            assert_eq!(response(chunks, step).read_to_end(100).unwrap(), b"abcde");
            let closed = b"HTTP/1.1 200 OK\r\n\r\nto the end";
            assert_eq!(response(closed, step).read_to_end(100).unwrap(), b"to the end");
        }
    }

    #[test]
    fn a_truncated_body_is_an_error() {
        for reply in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nshort"[..],
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n8\r\nshort",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nshort\r\n",
        ] {
            assert!(matches!(response(reply, 3).read_to_end(100), Err(Error::Protocol(_))));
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

    #[test]
    fn limits_and_bad_heads_are_errors() {
        assert_eq!(response(b"HTTP/1.1 200 OK\r\n\r\nabcdef", 9).read_to_end(5), Err(Error::Protocol("body too long")));
        for head in [&b"nonsense\r\n\r\n"[..], b"", b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n"] {
            assert!(send(&mut OneScript(head.to_vec(), 9), "h:1", &GET, TIMEOUTS).is_err());
        }
    }
}
