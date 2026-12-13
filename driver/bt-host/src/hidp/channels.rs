//! L2CAP basic-mode channels for the HID host (Core Vol 3 Part A §§4.2–4.8). At most the
//! control and interrupt channels for one authenticated, encrypted ACL link. The link owner
//! routes complete, reassembled SDUs here and tears the link down on error; no handle or CID
//! is global. A request's identifier and endpoint pair must match before a response advances it.

use super::{Boot, CONTROL_PSM, Device, INTERRUPT_PSM, Input, State};
use crate::{Error, le16};
use alloc::{collections::VecDeque, vec::Vec};

pub const SIGNAL: u16 = 1;
pub const MTU: u16 = 672;
const CONTROL: u16 = 0x40;
const INTERRUPT: u16 = 0x41;

#[derive(Default)]
struct Channel {
    peer: Option<u16>,
    connect: Option<u8>,
    configure: Option<u8>,
    sent: bool,
    received: bool,
}

impl Channel {
    fn open(&self) -> bool {
        self.peer.is_some() && self.sent && self.received
    }
}

pub struct Channels {
    incoming: bool,
    device: Device,
    ch: [Channel; 2],
    next: u8,
    deadline: u64,
    boot: Option<Boot>,
    unplugged: bool,
    /// Destination CID and SDU for the peer. The queue is bounded even if the caller cannot send.
    out: VecDeque<(u16, Vec<u8>)>,
}

impl Channels {
    pub fn new(device: Device, incoming: bool, now_ms: u64) -> Self {
        let mut s = Self {
            incoming,
            device,
            ch: Default::default(),
            next: 1,
            deadline: now_ms.saturating_add(15_000),
            boot: None,
            unplugged: false,
            out: VecDeque::new(),
        };
        if !incoming {
            s.connect(0).expect("empty output queue");
        }
        s
    }

    pub fn take(&mut self) -> Option<(u16, Vec<u8>)> {
        self.out.pop_front()
    }

    /// Remote ended the virtual cable on the configured control channel, not an RF loss.
    pub fn unplugged(&self) -> bool { self.unplugged }

    pub fn ready(&self) -> bool {
        self.boot.as_ref().is_some_and(|b| b.state() == State::Ready)
    }

    pub fn tick(&mut self, now_ms: u64) -> Result<(), Error> {
        if let Some(b) = &mut self.boot {
            b.tick(now_ms);
            if b.state() == State::Closed {
                return Err(Error::NotConnected);
            }
        } else if now_ms >= self.deadline {
            return Err(Error::NotConnected);
        }
        Ok(())
    }

    fn id(&mut self) -> u8 {
        let id = self.next;
        self.next = id.wrapping_add(1).max(1);
        id
    }

    fn signal(&mut self, code: u8, id: u8, words: &[u16], opt: &[u8]) -> Result<(), Error> {
        if self.out.len() >= 16 {
            return Err(Error::Busy);
        }
        let mut s = Vec::from([code, id]);
        s.extend(((2 * words.len() + opt.len()) as u16).to_le_bytes());
        for w in words {
            s.extend(w.to_le_bytes());
        }
        s.extend(opt);
        self.out.push_back((SIGNAL, s));
        Ok(())
    }

    fn connect(&mut self, i: usize) -> Result<(), Error> {
        let id = self.id();
        self.ch[i].connect = Some(id);
        self.signal(2, id, &[[CONTROL_PSM, INTERRUPT_PSM][i], CONTROL + i as u16], &[])
    }

    fn configure(&mut self, i: usize, peer: u16) -> Result<(), Error> {
        let id = self.id();
        self.ch[i].peer = Some(peer);
        self.ch[i].configure = Some(id);
        // No options: the default incoming MTU is 672 and mode is Basic.
        self.signal(4, id, &[peer, 0], &[])
    }

    /// Handles one whole SDU for the *local* CID. No allocation for HID input reports.
    pub fn receive(&mut self, cid: u16, mut data: &[u8], now_ms: u64) -> Result<Option<Input>, Error> {
        self.tick(now_ms)?;
        if data.len() > usize::from(MTU) {
            return Err(Error::Malformed);
        }
        if cid == SIGNAL {
            while !data.is_empty() {
                if data.len() < 4 || data[1] == 0 {
                    return Err(Error::Malformed);
                }
                let end = 4 + usize::from(le16(data, 2));
                self.command(data[0], data[1], data.get(4..end).ok_or(Error::Malformed)?)?;
                if self.ch[0].open() && !self.incoming && self.ch[1].peer.is_none() && self.ch[1].connect.is_none() {
                    self.connect(1)?;
                }
                if self.boot.is_none() && self.ch.iter().all(Channel::open) {
                    if self.out.len() >= 16 {
                        return Err(Error::Busy);
                    }
                    let (b, set_protocol) = Boot::start(self.device, now_ms);
                    self.boot = Some(b);
                    self.out.push_back((self.ch[0].peer.unwrap(), set_protocol.to_vec()));
                }
                data = &data[end..];
            }
        } else if let Some(b) = &mut self.boot {
            if cid == CONTROL {
                self.unplugged |= b.state() == State::Ready && data == [0x15];
                b.control(data, now_ms);
                self.tick(now_ms)?;
            } else if cid == INTERRUPT {
                return Ok(b.interrupt(data));
            }
        }
        Ok(None)
    }

    fn command(&mut self, code: u8, id: u8, d: &[u8]) -> Result<(), Error> {
        let local = |cid: u16| match cid {
            CONTROL => Ok(0usize),
            INTERRUPT => Ok(1),
            _ => Err(Error::Malformed),
        };
        let free = |peer: u16, ch: &[Channel; 2]| peer >= 0x40 && ch.iter().all(|c| c.peer != Some(peer));
        match code {
            2 if d.len() == 4 => {
                let peer = le16(d, 2);
                let i = match le16(d, 0) {
                    CONTROL_PSM => 0,
                    INTERRUPT_PSM => 1,
                    _ => return self.signal(3, id, &[0, peer, 2, 0], &[]),
                };
                if !self.incoming
                    || !free(peer, &self.ch)
                    || self.ch[i].peer.is_some()
                    || (i == 1 && !self.ch[0].open())
                {
                    return self.signal(3, id, &[0, peer, 4, 0], &[]);
                }
                self.signal(3, id, &[CONTROL + i as u16, peer, 0, 0], &[])?;
                self.configure(i, peer)
            }
            3 if d.len() == 8 => {
                let i = local(le16(d, 2))?;
                if self.ch[i].connect != Some(id) {
                    return Ok(());
                }
                let peer = le16(d, 0);
                match le16(d, 4) {
                    1 => Ok(()), // pending: the original deadline still applies
                    0 if free(peer, &self.ch) => {
                        self.ch[i].connect = None;
                        self.configure(i, peer)
                    }
                    _ => Err(Error::NotConnected),
                }
            }
            4 if d.len() >= 4 => {
                let i = local(le16(d, 0))?;
                let peer = self.ch[i].peer.ok_or(Error::InvalidState)?;
                if le16(d, 2) != 0 {
                    return Err(Error::Malformed);
                } // no continued options
                let mut options = &d[4..];
                while !options.is_empty() {
                    if options.len() < 2 {
                        return Err(Error::Malformed);
                    }
                    let end = 2 + usize::from(options[1]);
                    let val = options.get(2..end).ok_or(Error::Malformed)?;
                    match options[0] & 0x7f {
                        1 if val.len() == 2 => {
                            if le16(val, 0) < 48 {
                                return self.signal(5, id, &[peer, 0, 1], &[1, 2, 48, 0]);
                            }
                        }
                        2 if val.len() == 2 => {} // flush timeout: no effect on these small SDUs
                        _ if options[0] & 0x80 != 0 => {} // hint: ignore
                        _ => return self.signal(5, id, &[peer, 0, 3], &options[..end]),
                    }
                    options = &options[end..];
                }
                self.ch[i].received = true;
                self.signal(5, id, &[peer, 0, 0], &[])
            }
            5 if d.len() >= 6 => {
                let i = local(le16(d, 0))?;
                if self.ch[i].configure != Some(id) {
                    return Ok(());
                }
                if le16(d, 2) != 0 || le16(d, 4) != 0 {
                    return Err(Error::NotConnected);
                }
                self.ch[i].configure = None;
                self.ch[i].sent = true;
                Ok(())
            }
            6 if d.len() == 4 => {
                let i = local(le16(d, 0))?;
                if self.ch[i].peer != Some(le16(d, 2)) {
                    return Err(Error::Malformed);
                }
                self.signal(7, id, &[le16(d, 0), le16(d, 2)], &[])?;
                Err(Error::NotConnected)
            }
            8 => self.signal(9, id, &[], d),
            10 if d.len() == 2 => match le16(d, 0) {
                1 => self.signal(11, id, &[1, 0, MTU], &[]),
                2 => self.signal(11, id, &[2, 0, 0, 0], &[]),
                other => self.signal(11, id, &[other, 1], &[]),
            },
            1 if d.len() >= 2 => Err(Error::NotConnected),
            2..=7 | 10 => Err(Error::Malformed),
            9 | 11 => Ok(()),
            _ => self.signal(1, id, &[0], &[]),
        }
    }
}
