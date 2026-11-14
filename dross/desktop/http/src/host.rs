//! TCP through `std::net`.
use crate::{Connector, Error, Transport};
use std::{
    format,
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    string::{String, ToString},
    time::Duration,
};

/// Connects with `std::net`.
#[derive(Clone, Copy, Debug, Default)]
pub struct HostNetwork;

impl Connector for HostNetwork {
    type Stream = TcpStream;
    fn connect(&mut self, address: &str, timeout: Duration) -> Result<TcpStream, Error> {
        let failed = |why: String| Error::Connect(format!("can't connect to {address}: {why}"));
        // An address that is already an address isn't taken to the name service. Asking
        // it costs a call per connection, and threads that connect at once queue behind
        // it there: three of them turned a local connection into 1.1 s in
        // `rag/tests/net.rs`, which is nothing to do with the network.
        if let Ok(peer) = address.parse::<SocketAddr>() {
            return TcpStream::connect_timeout(&peer, timeout).map_err(|e| failed(e.to_string()));
        }
        let mut last = String::from("no address");
        for peer in address
            .to_socket_addrs()
            .map_err(|e| failed(e.to_string()))?
        {
            match TcpStream::connect_timeout(&peer, timeout) {
                Ok(stream) => return Ok(stream),
                Err(e) => last = e.to_string(),
            }
        }
        Err(failed(last))
    }
}

/// Runs one call the way `timeout` asks: not waiting if it is zero.
fn attempt<T>(
    stream: &mut TcpStream,
    timeout: Duration,
    set_timeout: fn(&TcpStream, Option<Duration>) -> std::io::Result<()>,
    call: impl FnOnce(&mut TcpStream) -> std::io::Result<T>,
) -> Result<T, Error> {
    let failed = |e: std::io::Error| Error::Io(e.to_string());
    if timeout.is_zero() {
        stream.set_nonblocking(true).map_err(failed)?;
        let result = call(stream);
        stream.set_nonblocking(false).map_err(failed)?;
        return result.map_err(|e| {
            if e.kind() == ErrorKind::WouldBlock {
                Error::WouldBlock
            } else {
                failed(e)
            }
        });
    }
    set_timeout(stream, Some(timeout)).map_err(failed)?;
    call(stream).map_err(failed)
}

impl Transport for TcpStream {
    fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, Error> {
        attempt(self, timeout, TcpStream::set_read_timeout, |stream| {
            Read::read(stream, buffer)
        })
    }
    fn write(&mut self, bytes: &[u8], timeout: Duration) -> Result<usize, Error> {
        attempt(self, timeout, TcpStream::set_write_timeout, |stream| {
            Write::write(stream, bytes)
        })
    }
}
