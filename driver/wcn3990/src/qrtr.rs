//! QRTR v1 framing and WLFW nameservice records from Linux v6.12 net/qrtr.
use crate::{Error, Result, le32};
use alloc::vec::Vec;
pub const CONTROL_PORT: u32 = 0xffff_fffe;
pub const BROADCAST_NODE: u32 = 0xffff_ffff;
pub const WLFW_SERVICE: u32 = 0x45;
pub const WLFW_VERSION: u8 = 1;
/// QMI location service 16 (LOC): the GPS receiver's control plane. The number
/// is from the GPS plan and the downstream `qcom,sm8450-qrtr-loc` binding.
pub const LOC_SERVICE: u32 = 16;
const HEADER: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Address {
    pub node: u32,
    pub port: u32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Packet<'a> {
    pub kind: u32,
    pub source: Address,
    pub destination: Address,
    pub confirm_rx: bool,
    pub body: &'a [u8],
}
impl<'a> Packet<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        if bytes.len() < 16 || bytes.len() & 3 != 0 {
            return Err(Error::Length);
        }
        let (header, kind, source, mut destination, confirm_rx, size) = match bytes[0] {
            1 => {
                if bytes.len() < HEADER {
                    return Err(Error::Length);
                }
                let w = |at| le32(&bytes[at..at + 4]);
                if w(0)? != 1 {
                    return Err(Error::Unsupported);
                }
                (
                    HEADER,
                    w(4)?,
                    Address { node: w(8)?, port: w(12)? },
                    Address { node: w(24)?, port: w(28)? },
                    w(16)? != 0,
                    w(20)? as usize,
                )
            }
            // Linux calls the byte value 3 QRTR_PROTO_VER_2.
            3 => {
                let header = 16 + bytes[3] as usize;
                if header > bytes.len() {
                    return Err(Error::Length);
                }
                let mut source =
                    Address { node: crate::le16(&bytes[8..10])? as u32, port: crate::le16(&bytes[10..12])? as u32 };
                let mut destination =
                    Address { node: crate::le16(&bytes[12..14])? as u32, port: crate::le16(&bytes[14..16])? as u32 };
                if source.port == 0xfffe {
                    source.port = CONTROL_PORT;
                }
                if destination.port == 0xfffe {
                    destination.port = CONTROL_PORT;
                }
                (header, bytes[1] as u32, source, destination, bytes[2] & 1 != 0, le32(&bytes[4..8])? as usize)
            }
            _ => return Err(Error::Unsupported),
        };
        if !(1..=11).contains(&kind) {
            return Err(Error::Unsupported);
        }
        if size == 0 || size.checked_add(3).map(|n| n & !3) != Some(bytes.len() - header) {
            return Err(Error::Length);
        }
        if (kind == 4 || kind == 7) && size < 20 {
            return Err(Error::Length);
        }
        if destination.port == 0xffff {
            destination.port = CONTROL_PORT;
        }
        if destination.port != CONTROL_PORT && kind != 1 && kind != 7 {
            return Err(Error::Malformed);
        }
        Ok(Self { kind, source, destination, confirm_rx, body: &bytes[header..header + size] })
    }
    pub fn encode(self) -> Result<Vec<u8>> {
        if self.body.is_empty() || self.body.len() > u32::MAX as usize {
            return Err(Error::Length);
        }
        let mut bytes = Vec::with_capacity(HEADER + self.body.len() + 3);
        for word in [
            1,
            self.kind,
            self.source.node,
            self.source.port,
            u32::from(self.confirm_rx),
            self.body.len() as u32,
            self.destination.node,
            self.destination.port,
        ] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes.extend_from_slice(self.body);
        bytes.resize((bytes.len() + 3) & !3, 0);
        Packet::parse(&bytes)?;
        Ok(bytes)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Server {
    pub service: u32,
    pub instance: u32,
    pub address: Address,
}
impl Server {
    pub fn announcement(packet: Packet<'_>) -> Result<Self> {
        if packet.kind != 4 || packet.destination.port != CONTROL_PORT || packet.body.len() != 20 {
            return Err(Error::Malformed);
        }
        let w = |at| le32(&packet.body[at..at + 4]);
        if w(0)? != 4 {
            return Err(Error::Malformed);
        }
        Ok(Self { service: w(4)?, instance: w(8)?, address: Address { node: w(12)?, port: w(16)? } })
    }
    pub fn is_wlfw(self) -> bool {
        self.service == WLFW_SERVICE && self.instance as u8 == WLFW_VERSION
    }
}

pub fn lookup(source: Address, remote_node: u32) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    // Nameservice matches an entire nonzero instance. Look up all instances and
    // filter the announced low-byte QMI version with Server::is_wlfw.
    for word in [10, WLFW_SERVICE, 0, 0, 0] {
        body.extend_from_slice(&word.to_le_bytes());
    }
    Packet {
        kind: 10,
        source: Address { node: source.node, port: CONTROL_PORT },
        destination: Address { node: remote_node, port: CONTROL_PORT },
        confirm_rx: false,
        body: &body,
    }
    .encode()
}

pub fn resume(source: Address, destination: Address) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    for word in [7, source.node, source.port, 0, 0] {
        body.extend_from_slice(&word.to_le_bytes());
    }
    Packet { kind: 7, source, destination, confirm_rx: false, body: &body }.encode()
}

pub fn hello(local_node: u32, remote_node: u32) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    for word in [2u32, 0, 0, 0, 0] {
        body.extend_from_slice(&word.to_le_bytes());
    }
    Packet {
        kind: 2,
        source: Address { node: local_node, port: CONTROL_PORT },
        destination: Address { node: remote_node, port: CONTROL_PORT },
        confirm_rx: false,
        body: &body,
    }
    .encode()
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteEvent<'a> {
    None,
    Found(Server),
    Removed,
    Data(Packet<'a>),
}
pub struct Routed<'a> {
    pub transmit: Vec<Vec<u8>>,
    pub event: RouteEvent<'a>,
}
pub struct Router {
    local: Address,
    remote: Option<u32>,
    server: Option<Server>,
    hello_sent: bool,
}
impl Router {
    pub fn new(local: Address) -> Result<Self> {
        if local.node == BROADCAST_NODE || local.port == CONTROL_PORT {
            return Err(Error::Range);
        }
        Ok(Self { local, remote: None, server: None, hello_sent: false })
    }
    pub fn begin(&mut self) -> Result<Vec<u8>> {
        if self.hello_sent {
            return Err(Error::Correlation);
        }
        self.hello_sent = true;
        hello(self.local.node, BROADCAST_NODE)
    }
    pub fn server(&self) -> Option<Server> {
        self.server
    }
    pub fn receive<'a>(&mut self, bytes: &'a [u8]) -> Result<Routed<'a>> {
        let packet = Packet::parse(bytes)?;
        if packet.destination.node != self.local.node && packet.destination.node != BROADCAST_NODE {
            return Err(Error::Correlation);
        }
        let mut out = Routed { transmit: Vec::new(), event: RouteEvent::None };
        if packet.kind == 1 {
            if packet.destination != self.local || self.server.is_none_or(|s| s.address != packet.source) {
                return Err(Error::Correlation);
            }
            if packet.confirm_rx {
                out.transmit.push(resume(self.local, packet.source)?);
            }
            out.event = RouteEvent::Data(packet);
            return Ok(out);
        }
        if packet.kind == 7 {
            return Ok(out);
        }
        if packet.destination.port != CONTROL_PORT
            || packet.source.port != CONTROL_PORT
            || packet.body.len() != 20
            || le32(&packet.body[..4])? != packet.kind
        {
            return Err(Error::Malformed);
        }
        match packet.kind {
            2 => {
                if self.remote.is_some_and(|n| n != packet.source.node) {
                    return Err(Error::Correlation);
                }
                if self.remote.is_none() {
                    self.remote = Some(packet.source.node);
                    // Reply once; repeated HELLO replies must not produce a ping-pong loop.
                    out.transmit.push(hello(self.local.node, packet.source.node)?);
                    out.transmit
                        .push(lookup(Address { node: self.local.node, port: CONTROL_PORT }, packet.source.node)?);
                }
            }
            4 => {
                let server = Server::announcement(packet)?;
                if !server.is_wlfw() || server.address.port == 0 || server.address.port == CONTROL_PORT {
                    return Ok(out);
                }
                if self.server.is_some_and(|old| old != server) {
                    return Err(Error::Duplicate);
                }
                if self.server.is_none() {
                    self.server = Some(server);
                    out.event = RouteEvent::Found(server);
                }
            }
            5 => {
                let w = |at| le32(&packet.body[at..at + 4]);
                let server =
                    Server { service: w(4)?, instance: w(8)?, address: Address { node: w(12)?, port: w(16)? } };
                if self.server == Some(server) {
                    self.server = None;
                    out.event = RouteEvent::Removed;
                }
            }
            3 => {
                if self.remote == Some(packet.source.node)
                    || self.server.is_some_and(|s| s.address.node == packet.source.node)
                {
                    self.server = None;
                    out.event = RouteEvent::Removed;
                }
            }
            _ => {}
        }
        if packet.confirm_rx {
            out.transmit.push(resume(Address { node: self.local.node, port: packet.destination.port }, packet.source)?);
        }
        Ok(out)
    }
}
