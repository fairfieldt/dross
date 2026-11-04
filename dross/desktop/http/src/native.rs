//! TCP through Oscar's network service, with capabilities the program was given.
use crate::{Connector, Error, Transport};
use alloc::{format, string::String, vec::Vec};
use core::{net::IpAddr, time::Duration};
use dross_rt::{
    Handle,
    deadline::{self, Deadline},
    owned::OwnedHandle,
    protocol::{
        network::{Endpoint, Network, ReadResult, TcpStream, stream_rights},
        resolver::{self, QueryType, Resolver},
    },
};

const STREAM_RIGHTS: u32 =
    stream_rights::READ | stream_rights::WRITE | stream_rights::INFO | stream_rights::OBSERVE;
const READ_SIZE: usize = 16 << 10;

fn deadline_after(timeout: Duration) -> Deadline {
    let nanos = u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX);
    Deadline::from_now(deadline::Duration::from_nanos(nanos))
}

/// Connections through a network capability, naming hosts through a resolver capability if it has one.
pub struct NativeNetwork {
    network: Option<Network>,
    resolver: Option<Resolver>,
}

impl NativeNetwork {
    /// Takes ownership of fresh capabilities. Without `network`, every connection fails.
    pub fn new(network: Option<Handle>, resolver: Option<Handle>) -> Self {
        // SAFETY: the caller gives up these handles.
        let owned = |handle| unsafe { OwnedHandle::from_raw(handle) };
        Self {
            network: network.and_then(|handle| Network::new(owned(handle)).ok()),
            resolver: resolver.and_then(|handle| Resolver::new(owned(handle)).ok()),
        }
    }

    /// Addresses for a host: itself if it is an address, else what the resolver says, IPv4 first.
    fn addresses(&mut self, host: &str, port: u16, deadline: Deadline) -> Result<Vec<Endpoint>, String> {
        match host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
            Ok(IpAddr::V4(address)) => return Ok(alloc::vec![Endpoint::v4(address.octets(), port)]),
            Ok(IpAddr::V6(address)) => return Ok(alloc::vec![Endpoint::v6(address.octets(), 0, port)]),
            Err(_) => {}
        }
        let resolver = self.resolver.as_mut().ok_or(String::from("no resolver"))?;
        let rights = resolver::rights::COLLECT | resolver::rights::OBSERVE;
        let mut found = Vec::new();
        let mut last = String::from("no address");
        for kind in [QueryType::A, QueryType::Aaaa] {
            match resolver.lookup_wait(host, kind, rights, deadline) {
                Ok(answers) => found.extend(answers.addresses().map(|peer| Endpoint { port, ..peer })),
                Err(e) => last = format!("{e:?}"),
            }
        }
        if found.is_empty() { Err(last) } else { Ok(found) }
    }
}

impl Connector for NativeNetwork {
    type Stream = TcpStream;
    fn connect(&mut self, address: &str, timeout: Duration) -> Result<TcpStream, Error> {
        let failed = |why: String| Error::Connect(format!("can't connect to {address}: {why}"));
        let deadline = deadline_after(timeout);
        let (host, port) = address.rsplit_once(':').ok_or(failed(String::from("no port")))?;
        let port = port.parse().map_err(|_| failed(String::from("bad port")))?;
        let peers = self.addresses(host, port, deadline).map_err(failed)?;
        let network = self.network.as_mut().ok_or(failed(String::from("no network")))?;
        let mut last = String::from("no address");
        for peer in peers {
            match network.connect_tcp(peer, STREAM_RIGHTS, deadline) {
                Ok(stream) => return Ok(stream),
                Err(e) => last = format!("{e:?}"),
            }
        }
        Err(failed(last))
    }
}

impl Transport for TcpStream {
    fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, Error> {
        let maximum = buffer.len().min(READ_SIZE);
        match self.read_wait(maximum, deadline_after(timeout)).map_err(|e| Error::Io(format!("{e:?}")))? {
            ReadResult::Eof => Ok(0),
            ReadResult::Data(data) => {
                let bytes = data.bytes();
                buffer[..bytes.len()].copy_from_slice(bytes);
                Ok(bytes.len())
            }
        }
    }
    fn write_all(&mut self, bytes: &[u8], timeout: Duration) -> Result<(), Error> {
        TcpStream::write_all(self, bytes, deadline_after(timeout)).map_err(|e| Error::Io(format!("{e:?}")))
    }
}
