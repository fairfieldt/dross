//! One explicitly authorized classic HID connection, from paging through encrypted input.
//! The caller arbitrates the controller's shared HCI command credits; this session serializes
//! its own commands, accounts for this handle's ACL buffers and rejects stale handles/peers.
//! On any error destroy the session, release the seat and disconnect the handle (or reset the
//! controller if command transport failed). Never transfer its queues to another connection.

use super::{
    Device, Input,
    channels::{Channels, MTU},
    security::{Security, reject_key, reject_pin},
};
use crate::{
    Address, Error,
    hci::{self, Command, Event, PacketType},
    l2cap,
};
use alloc::{collections::VecDeque, vec::Vec};

pub enum Credential {
    Display(u32),
    Stored([u8; 16]),
}

pub struct Session {
    peer: Address,
    role: Device,
    incoming: bool,
    handle: Option<u16>,
    credential: Option<Credential>,
    security: Option<Security>,
    channels: Option<Channels>,
    deadline: u64,
    commands: VecDeque<Vec<u8>>,
    command: Option<(u16, u64)>,
    buffer: u16,
    total: u16,
    credits: u16,
    tx: VecDeque<Vec<u8>>,
    rx: l2cap::Reassembler,
}

impl Session {
    pub fn start(
        peer: Address,
        role: Device,
        credential: Credential,
        incoming: bool,
        buffer: u16,
        credits: u16,
        now_ms: u64,
    ) -> Result<Self, Error> {
        if buffer < 27 || credits == 0 || incoming && !matches!(credential, Credential::Stored(_)) {
            return Err(Error::InvalidParameter);
        }
        let first = if incoming {
            Command::AcceptConnectionRequest { peer, role: 1 }
        } else {
            Command::CreateConnection {
                peer,
                packet_type: hci::PACKET_TYPE_ACL,
                page_scan_repetition: 1,
                clock_offset: 0,
                role_switch: true,
            }
        };
        Ok(Self {
            peer,
            role,
            incoming,
            credential: Some(credential),
            handle: None,
            security: None,
            channels: None,
            deadline: now_ms.saturating_add(15_000),
            commands: VecDeque::from([first.encode()]),
            command: None,
            buffer,
            total: credits,
            credits,
            tx: VecDeque::new(),
            rx: l2cap::Reassembler::new(MTU.into()),
        })
    }

    pub fn handle(&self) -> Option<u16> {
        self.handle
    }
    pub fn unplugged(&self) -> bool { self.channels.as_ref().is_some_and(Channels::unplugged) }
    pub fn ready(&self) -> bool {
        self.channels.as_ref().is_some_and(Channels::ready)
    }
    pub fn new_key(&self) -> Option<[u8; 16]> {
        self.security.as_ref().filter(|_| self.ready()).and_then(Security::new_key)
    }

    fn queue(&mut self, bytes: Vec<u8>) -> Result<(), Error> {
        if self.commands.len() >= 8 {
            return Err(Error::Busy);
        }
        self.commands.push_back(bytes);
        Ok(())
    }

    /// Pop only when the controller has a command credit, and consume it if Some.
    pub fn command(&mut self, now_ms: u64) -> Option<Vec<u8>> {
        if self.command.is_some() {
            return None;
        }
        let p = self.commands.pop_front()?;
        self.command = Some((u16::from_le_bytes([p[0], p[1]]), now_ms.saturating_add(5000)));
        Some(p)
    }

    pub fn acl(&mut self) -> Option<Vec<u8>> {
        if self.credits == 0 {
            return None;
        }
        let p = self.tx.pop_front()?;
        self.credits -= 1;
        Some(p)
    }

    fn answered(&mut self, opcode: u16, status: u8) -> Result<(), Error> {
        if self.command.is_some_and(|(op, _)| op == opcode) {
            self.command = None;
            if status != 0 {
                return Err(Error::NotConnected);
            }
        }
        Ok(())
    }

    pub fn tick(&mut self, now: u64) -> Result<(), Error> {
        if self.command.is_some_and(|(_, until)| now >= until) {
            return Err(Error::NotConnected);
        }
        if let Some(s) = self.security.as_mut() {
            s.tick(now)?;
            if s.allowed() && self.channels.is_none() {
                self.channels = Some(Channels::new(self.role, self.incoming, now));
            }
        } else if now >= self.deadline {
            return Err(Error::NotConnected);
        }
        if let Some(ch) = &mut self.channels {
            ch.tick(now)?;
            while let Some((cid, p)) = ch.take() {
                let mut pieces = l2cap::fragment(self.handle.ok_or(Error::InvalidState)?, cid, &p, self.buffer);
                // Core 1.1: BR/EDR uses PB=2 for the first fragment, not LE's non-flushable PB=0.
                pieces[0][1] |= 0x20;
                if self.tx.len() + pieces.len() > 64 {
                    return Err(Error::Busy);
                }
                self.tx.extend(pieces);
            }
        }
        Ok(())
    }

    pub fn receive(&mut self, kind: PacketType, p: &[u8], now: u64) -> Result<Option<Input>, Error> {
        self.tick(now)?;
        if kind == PacketType::Acl {
            let (hdr, payload) = hci::parse_acl(p)?;
            if Some(hdr.handle) != self.handle {
                return Ok(None);
            }
            if let Some(ch) = self.channels.as_mut() {
                if let Some((cid, sdu)) = self.rx.push(hdr.boundary, payload)? {
                    let input = ch.receive(cid, &sdu, now)?;
                    self.tick(now)?;
                    return Ok(input);
                }
            } // including during authentication: do not queue any pre-encryption input
            return Ok(None);
        }
        if kind != PacketType::Event {
            return Ok(None);
        }
        // PIN_Code_Request (Core §7.7.22); never answer based just on the event's address.
        if p.first() == Some(&0x16) {
            if p.len() != 8 || p[1] != 6 {
                return Err(Error::Malformed);
            }
            let a = Address(p[2..].try_into().unwrap());
            let reply = self.security.as_mut().map_or_else(|| reject_pin(a), |s| s.pin_request(a));
            self.queue(reply)?;
            return Ok(None);
        }
        if p.first() == Some(&hci::event_code::ENCRYPTION_CHANGE) {
            if p.len() != 6 || p[1] != 4 {
                return Err(Error::Malformed);
            }
            let handle = u16::from_le_bytes([p[3], p[4]]);
            if Some(handle) == self.handle {
                self.security.as_mut().ok_or(Error::InvalidState)?.encryption(handle, p[2], p[5])?;
            }
            return self.tick(now).map(|_| None);
        }
        match Event::parse(p)? {
            Event::CommandComplete { opcode, params, .. } => {
                self.answered(opcode, params.first().copied().unwrap_or(255))?
            }
            Event::CommandStatus { opcode, status, .. } => self.answered(opcode, status)?,
            Event::ConnectionComplete { peer, handle, link_type, status } if peer == self.peer => {
                if status != 0 || link_type != 1 || self.handle.is_some() {
                    return Err(Error::NotConnected);
                }
                let security = match self.credential.take().ok_or(Error::InvalidState)? {
                    Credential::Display(pin) => Security::pair(peer, handle, pin, now)?,
                    Credential::Stored(key) => Security::reconnect(peer, handle, key, now)?,
                };
                self.handle = Some(handle);
                self.queue(security.request_authentication())?;
                self.security = Some(security);
            }
            Event::LinkKeyRequest { peer: a } => {
                let reply = self.security.as_mut().map_or_else(|| reject_key(a), |s| s.key_request(a));
                self.queue(reply)?;
            }
            Event::LinkKeyNotification { peer, key, key_type } if peer == self.peer => {
                self.security.as_mut().ok_or(Error::InvalidState)?.notification(peer, key_type, key)?;
            }
            Event::AuthenticationComplete { handle, status } if Some(handle) == self.handle => {
                if let Some(c) = self.security.as_mut().ok_or(Error::InvalidState)?.authenticated(handle, status)? {
                    self.queue(c)?;
                }
            }
            Event::DisconnectionComplete { handle, .. } if Some(handle) == self.handle => {
                return Err(Error::NotConnected);
            }
            Event::NumberOfCompletedPackets(list) => {
                for (h, n) in list.iter() {
                    if Some(h) == self.handle {
                        self.credits = self.credits.saturating_add(n).min(self.total);
                    }
                }
            }
            _ => {}
        }
        self.tick(now)?;
        Ok(None)
    }
}
