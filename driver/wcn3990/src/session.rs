//! Single-flight control requests bound to a discovered service and a transport epoch.
//! An expired request stays owned until its matching response or proven transport reset.
use crate::{
    Error, Result,
    qmi::{Kind, Message},
    qrtr::{Address, Packet, Server},
    wlfw::Request,
};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Idle,
    Prepared,
    Published,
    Uncertain,
    Exhausted,
}
#[derive(Clone, Copy, Debug)]
struct Pending {
    transaction: u16,
    message: u16,
    deadline: u64,
}

pub struct Session {
    local: Address,
    server: Server,
    next: u32,
    pending: Option<Pending>,
    state: State,
}
impl Session {
    pub fn new(local: Address, server: Server) -> Result<Self> {
        if !server.is_wlfw() {
            return Err(Error::Unsupported);
        }
        if local.port == crate::qrtr::CONTROL_PORT || server.address.port == crate::qrtr::CONTROL_PORT {
            return Err(Error::Range);
        }
        Ok(Self { local, server, next: 1, pending: None, state: State::Idle })
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn prepare(&mut self, request: Request<'_>, now: u64, deadline: u64) -> Result<Vec<u8>> {
        if self.pending.is_some() {
            return Err(if self.state == State::Uncertain { Error::Uncertain } else { Error::Busy });
        }
        if self.next > u16::MAX as u32 {
            self.state = State::Exhausted;
            return Err(Error::Range);
        }
        if deadline <= now {
            return Err(Error::Range);
        }
        let transaction = self.next as u16;
        let body = request.encode(transaction)?;
        let bytes =
            Packet { kind: 1, source: self.local, destination: self.server.address, confirm_rx: false, body: &body }
                .encode()?;
        self.next += 1; // Never reuse a transaction in this transport epoch, even if never published.
        self.pending = Some(Pending { transaction, message: request.id(), deadline });
        self.state = State::Prepared;
        Ok(bytes)
    }
    /// Call before publishing any bytes or descriptors to the transport.
    pub fn publish(&mut self) -> Result<()> {
        if self.state != State::Prepared {
            return Err(Error::Correlation);
        }
        self.state = State::Published;
        Ok(())
    }
    /// Only unpublished preparation can be rolled back without a response or reset.
    pub fn cancel_prepared(&mut self) -> Result<()> {
        if self.state != State::Prepared {
            return Err(Error::Uncertain);
        }
        self.pending = None;
        self.state = State::Idle;
        Ok(())
    }
    pub fn expire(&mut self, now: u64) -> bool {
        if self.state == State::Published && self.pending.is_some_and(|p| now >= p.deadline) {
            self.state = State::Uncertain;
        }
        self.state == State::Uncertain
    }
    pub fn accept<'a>(&mut self, bytes: &'a [u8]) -> Result<Message<'a>> {
        let packet = Packet::parse(bytes)?;
        if packet.kind != 1 || packet.source != self.server.address || packet.destination != self.local {
            return Err(Error::Correlation);
        }
        let message = match Message::parse(packet.body) {
            Ok(message) => message,
            Err(e) => {
                if self.state == State::Published {
                    self.state = State::Uncertain;
                }
                return Err(e);
            }
        };
        if message.kind == Kind::Indication {
            return Ok(message);
        }
        let p = self.pending.ok_or(Error::Correlation)?;
        if !matches!(self.state, State::Published | State::Uncertain)
            || message.kind != Kind::Response
            || message.transaction != p.transaction
            || message.id != p.message
        {
            return Err(Error::Correlation);
        }
        // A matching response must contain the structurally correct common result before it retires ownership.
        let result = match message.required(2) {
            Ok(result) => result,
            Err(e) => {
                self.state = State::Uncertain;
                return Err(e);
            }
        };
        if result.len() != 4 {
            self.state = State::Uncertain;
            return Err(Error::Length);
        }
        self.pending = None;
        self.state = State::Idle;
        Ok(message)
    }
}
