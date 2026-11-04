//! TCP through `std::net`.
use crate::{Connector, Error, Transport};
use std::{
    format,
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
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
        let mut last = String::from("no address");
        for peer in address.to_socket_addrs().map_err(|e| failed(e.to_string()))? {
            match TcpStream::connect_timeout(&peer, timeout) {
                Ok(stream) => return Ok(stream),
                Err(e) => last = e.to_string(),
            }
        }
        Err(failed(last))
    }
}

impl Transport for TcpStream {
    fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, Error> {
        self.set_read_timeout(Some(timeout)).map_err(|e| Error::Io(e.to_string()))?;
        Read::read(self, buffer).map_err(|e| Error::Io(e.to_string()))
    }
    fn write_all(&mut self, bytes: &[u8], timeout: Duration) -> Result<(), Error> {
        self.set_write_timeout(Some(timeout)).map_err(|e| Error::Io(e.to_string()))?;
        Write::write_all(self, bytes).map_err(|e| Error::Io(e.to_string()))
    }
}
