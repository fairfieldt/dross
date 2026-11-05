//! TCP through Oscar's network service, with capabilities the program was given.
use crate::{Connector, Error, Transport};
use alloc::{collections::VecDeque, format, string::String, sync::Arc, vec::Vec};
use core::{net::IpAddr, time::Duration};
use dross_abi::event;
use dross_rt::{
    Handle,
    deadline::{self, Deadline},
    owned::{BorrowedHandle, OwnedHandle, Untyped},
    protocol::network::{self, Endpoint, Network, NetworkError, Observation, ReadResult, TcpStream, signals, stream_rights},
    protocol::resolver::{self, QueryType, ResolveError, ResolveQuery, Resolver},
    sync::Mutex,
};

const STREAM_RIGHTS: u32 =
    stream_rights::READ | stream_rights::WRITE | stream_rights::INFO | stream_rights::OBSERVE;
const READ_SIZE: usize = 16 << 10;
const WRITE_SIZE: usize = 16 << 10;
/// How long a call that doesn't wait for the network may wait for the service to answer. It answers at once if it runs.
const SERVICE: Duration = Duration::from_secs(5);
/// What a waiting stream watches. A service that has gone is never going to change the others.
const CAN_READ: u64 = event::SOCKET_READABLE | event::SOCKET_ERROR | event::SOCKET_HANGUP | event::PEER_CLOSED;
const CAN_WRITE: u64 = event::SOCKET_WRITABLE | event::SOCKET_ERROR | event::SOCKET_HANGUP | event::PEER_CLOSED;

fn deadline_after(timeout: Duration) -> Deadline {
    let nanos = u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX);
    Deadline::from_now(deadline::Duration::from_nanos(nanos))
}

struct Capabilities {
    network: Mutex<Option<Network>>,
    resolver: Mutex<Option<Resolver>>,
}

/// Connections through a network capability, naming hosts through a resolver capability if it has one. A clone uses
/// the same capabilities. Each is held only to admit a request, so that a slow peer delays nobody else.
#[derive(Clone)]
pub struct NativeNetwork(Arc<Capabilities>);

/// A host's address if it is written as one.
fn literal(host: &str, port: u16) -> Option<Endpoint> {
    match host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        Ok(IpAddr::V4(address)) => Some(Endpoint::v4(address.octets(), port)),
        Ok(IpAddr::V6(address)) => Some(Endpoint::v6(address.octets(), 0, port)),
        Err(_) => None,
    }
}

impl NativeNetwork {
    /// Takes ownership of fresh capabilities. Without `network`, every connection fails.
    pub fn new(network: Option<Handle>, resolver: Option<Handle>) -> Self {
        // SAFETY: the caller gives up these handles.
        let owned = |handle| unsafe { OwnedHandle::from_raw(handle) };
        Self(Arc::new(Capabilities {
            network: Mutex::new(network.and_then(|handle| Network::new(owned(handle)).ok())),
            resolver: Mutex::new(resolver.and_then(|handle| Resolver::new(owned(handle)).ok())),
        }))
    }

    /// Addresses for a host: itself if it is an address, else what the resolver says, IPv4 first.
    fn addresses(&self, host: &str, port: u16, deadline: Deadline) -> Result<Vec<Endpoint>, String> {
        if let Some(address) = literal(host, port) {
            return Ok(alloc::vec![address]);
        }
        let rights = resolver::rights::COLLECT | resolver::rights::OBSERVE;
        let mut found = Vec::new();
        let mut last = String::from("no address");
        for kind in [QueryType::A, QueryType::Aaaa] {
            let query = match self.0.resolver.lock().as_mut() {
                Some(resolver) => resolver.lookup(host, kind, rights, deadline),
                None => return Err(String::from("no resolver")),
            };
            match query.and_then(|mut query| query.wait(deadline)) {
                Ok(answers) => found.extend(answers.addresses().map(|peer| Endpoint { port, ..peer })),
                Err(e) => last = format!("{e:?}"),
            }
        }
        if found.is_empty() { Err(last) } else { Ok(found) }
    }

    /// Admission to connect to `peer`. Nothing here waits for the network.
    fn admit(&self, peer: Endpoint, deadline: Deadline) -> Result<TcpStream, String> {
        match self.0.network.lock().as_mut() {
            Some(network) => network.begin_connect(peer, STREAM_RIGHTS, deadline).map_err(|e| format!("{e:?}")),
            None => Err(String::from("no network")),
        }
    }

    /// Asks the resolver for `host`'s addresses of one kind, to be told when there's an answer.
    fn ask(&self, host: &str, kind: QueryType, deadline: Deadline) -> Result<(ResolveQuery, Observation), String> {
        let rights = resolver::rights::COLLECT | resolver::rights::OBSERVE;
        let mut query = match self.0.resolver.lock().as_mut() {
            Some(resolver) => resolver.lookup(host, kind, rights, deadline).map_err(|e| format!("{e:?}"))?,
            None => return Err(String::from("no resolver")),
        };
        let watch = query
            .observe(signals::COMPLETE | signals::ERROR, 0, deadline)
            .map_err(|e| format!("{e:?}"))?;
        Ok((query, watch))
    }
}

impl Connector for NativeNetwork {
    type Stream = NativeStream;
    fn connect(&mut self, address: &str, timeout: Duration) -> Result<NativeStream, Error> {
        let failed = |why: String| Error::Connect(format!("can't connect to {address}: {why}"));
        let deadline = deadline_after(timeout);
        let (host, port) = address.rsplit_once(':').ok_or(failed(String::from("no port")))?;
        let port = port.parse().map_err(|_| failed(String::from("bad port")))?;
        let peers = self.addresses(host, port, deadline).map_err(failed)?;
        let mut last = String::from("no address");
        for peer in peers {
            let connected = self.admit(peer, deadline).and_then(|mut stream| {
                stream.wait_connected(deadline).map_err(|e| format!("{e:?}"))?;
                Ok(stream)
            });
            match connected {
                Ok(stream) => return Ok(NativeStream::new(self.clone(), String::new(), 0, deadline, Phase::Open(stream))),
                Err(e) => last = e,
            }
        }
        Err(failed(last))
    }
    fn begin(&mut self, address: &str, timeout: Duration) -> Result<NativeStream, Error> {
        let failed = |why: &str| Error::Connect(format!("can't connect to {address}: {why}"));
        let deadline = deadline_after(timeout);
        let (host, port) = address.rsplit_once(':').ok_or(failed("no port"))?;
        let port = port.parse().map_err(|_| failed("bad port"))?;
        let mut stream = NativeStream::new(self.clone(), String::from(address), port, deadline, Phase::Failed);
        match literal(host, port) {
            Some(peer) => {
                stream.peers.push_back(peer);
                stream.next_peer()?;
            }
            None => stream.next_question(String::from(host), QueryType::A)?,
        }
        Ok(stream)
    }
}

/// What a stream that is still connecting is up to.
enum Phase {
    /// Waiting for an answer about `host`, of the kind `kind`.
    Naming { host: String, kind: QueryType, query: ResolveQuery, watch: Observation },
    /// Waiting for the handshake with a peer.
    Connecting(TcpStream),
    Open(TcpStream),
    /// Nothing left to try.
    Failed,
}

/// What a `Transport` that can't go on is waiting on. `generation` changes when `source` does, as its number may be reused.
pub struct WaitingOn<'a> {
    pub source: BorrowedHandle<'a, Untyped>,
    pub signals: u64,
    pub generation: u32,
}

/// A connection through the network service, or one on its way there.
pub struct NativeStream {
    network: NativeNetwork,
    address: String,
    port: u16,
    deadline: Deadline,
    phase: Phase,
    peers: VecDeque<Endpoint>,
    /// Why the last address or question got nowhere.
    last: String,
    /// What an open stream last had to wait for.
    wants: u64,
    generation: u32,
}

impl NativeStream {
    fn new(network: NativeNetwork, address: String, port: u16, deadline: Deadline, phase: Phase) -> Self {
        Self { network, address, port, deadline, phase, peers: VecDeque::new(), last: String::from("no address"), wants: CAN_READ, generation: 0 }
    }

    fn enter(&mut self, phase: Phase) {
        self.phase = phase;
        self.generation = self.generation.wrapping_add(1);
    }

    /// Goes on to the next kind of address or, with none left, what the answers said.
    fn next_question(&mut self, host: String, kind: QueryType) -> Result<(), Error> {
        match self.network.ask(&host, kind, self.deadline) {
            Ok((query, watch)) => {
                self.enter(Phase::Naming { host, kind, query, watch });
                Ok(())
            }
            Err(why) => {
                self.last = why;
                self.after_answer(host, kind)
            }
        }
    }

    fn after_answer(&mut self, host: String, kind: QueryType) -> Result<(), Error> {
        match kind {
            QueryType::A => self.next_question(host, QueryType::Aaaa),
            QueryType::Aaaa => self.next_peer(),
        }
    }

    /// Admission to the next address, skipping those refused it.
    fn next_peer(&mut self) -> Result<(), Error> {
        while let Some(peer) = self.peers.pop_front() {
            match self.network.admit(peer, self.deadline) {
                Ok(stream) => {
                    self.enter(Phase::Connecting(stream));
                    return Ok(());
                }
                Err(why) => self.last = why,
            }
        }
        self.enter(Phase::Failed);
        Err(Error::Connect(format!("can't connect to {}: {}", self.address, self.last)))
    }

    /// Takes the connection as far as it can without waiting for the network. `Ok` when it is open.
    fn settle(&mut self) -> Result<(), Error> {
        loop {
            match &mut self.phase {
                Phase::Open(_) => return Ok(()),
                Phase::Failed => return Err(Error::Connect(format!("can't connect to {}: {}", self.address, self.last))),
                Phase::Naming { watch, query, .. } => {
                    match watch.receive(Deadline::IMMEDIATE) {
                        Ok(_) => {}
                        Err(NetworkError::NotSent(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut)) => {
                            return Err(Error::WouldBlock);
                        }
                        Err(e) => self.last = format!("{e:?}"),
                    }
                    match query.collect(deadline_after(SERVICE)) {
                        Err(ResolveError::Client(NetworkError::WouldBlock)) => {
                            let rearmed = query.rearm(watch, deadline_after(SERVICE));
                            if rearmed.is_ok() {
                                return Err(Error::WouldBlock);
                            }
                            self.last = format!("{rearmed:?}");
                        }
                        Ok(answers) => {
                            let port = self.port;
                            self.peers.extend(answers.addresses().map(|peer| Endpoint { port, ..peer }));
                        }
                        Err(e) => self.last = format!("{e:?}"),
                    }
                    let Phase::Naming { host, kind, .. } = core::mem::replace(&mut self.phase, Phase::Failed) else {
                        unreachable!()
                    };
                    self.after_answer(host, kind)?;
                }
                Phase::Connecting(stream) => {
                    match stream.info(deadline_after(SERVICE)) {
                        Ok(info) if info.error == 0 && info.signals & signals::CONNECTED != 0 => {
                            let Phase::Connecting(stream) = core::mem::replace(&mut self.phase, Phase::Failed) else {
                                unreachable!()
                            };
                            // The same handle, so what's watched goes on being the right thing.
                            self.phase = Phase::Open(stream);
                            self.wants = CAN_WRITE;
                            return Ok(());
                        }
                        Ok(info) if info.error == 0 && info.signals & signals::PEER_CLOSED == 0 => {
                            return Err(Error::WouldBlock);
                        }
                        Ok(info) if info.error != 0 => self.last = format!("{:?}", network::status_error(info.error)),
                        Ok(_) => self.last = format!("{:?}", NetworkError::Closed),
                        Err(e) => self.last = format!("{e:?}"),
                    }
                    self.next_peer()?;
                }
            }
        }
    }

    fn open(&mut self) -> Result<&mut TcpStream, Error> {
        self.settle()?;
        match &mut self.phase {
            Phase::Open(stream) => Ok(stream),
            _ => Err(Error::WouldBlock),
        }
    }
}

impl Transport for NativeStream {
    fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, Error> {
        let maximum = buffer.len().min(READ_SIZE);
        let stream = self.open()?;
        let result = if timeout.is_zero() {
            stream.read(maximum, deadline_after(SERVICE))
        } else {
            stream.read_wait(maximum, deadline_after(timeout))
        };
        match result {
            Err(NetworkError::WouldBlock) => {
                self.wants = CAN_READ;
                Err(Error::WouldBlock)
            }
            Err(e) => Err(Error::Io(format!("{e:?}"))),
            Ok(ReadResult::Eof) => Ok(0),
            Ok(ReadResult::Data(data)) => {
                let bytes = data.bytes();
                buffer[..bytes.len()].copy_from_slice(bytes);
                Ok(bytes.len())
            }
        }
    }
    fn write(&mut self, bytes: &[u8], timeout: Duration) -> Result<usize, Error> {
        let stream = self.open()?;
        if !timeout.is_zero() {
            TcpStream::write_all(stream, bytes, deadline_after(timeout)).map_err(|e| Error::Io(format!("{e:?}")))?;
            return Ok(bytes.len());
        }
        match stream.write(&bytes[..bytes.len().min(WRITE_SIZE)], deadline_after(SERVICE)) {
            Err(NetworkError::WouldBlock) => {
                self.wants = CAN_WRITE;
                Err(Error::WouldBlock)
            }
            Err(e) => Err(Error::Io(format!("{e:?}"))),
            Ok(count) => Ok(count),
        }
    }
    fn write_all(&mut self, bytes: &[u8], timeout: Duration) -> Result<(), Error> {
        let stream = self.open()?;
        TcpStream::write_all(stream, bytes, deadline_after(timeout)).map_err(|e| Error::Io(format!("{e:?}")))
    }
    fn waiting_on(&self) -> Option<WaitingOn<'_>> {
        let (source, signals) = match &self.phase {
            Phase::Naming { watch, .. } => (watch.as_handle()?, event::READABLE | event::PEER_CLOSED),
            Phase::Connecting(stream) => (stream.as_handle()?, CAN_WRITE),
            Phase::Open(stream) => (stream.as_handle()?, self.wants),
            Phase::Failed => return None,
        };
        Some(WaitingOn { source, signals, generation: self.generation })
    }
}
