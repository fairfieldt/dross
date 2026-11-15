//! Bounded OIPL endpoint. Receive link changes before attempting queued output.
use alloc::{collections::VecDeque, vec::Vec};
use dross_rt::{Error, Handle, owned::OwnedHandle, sys};
use oscar_ip_link::{Info, MAX_PACKET, Message, State, decode, encode};
use oscar_netstack3_engine::{Engine, Family, Output};
pub struct IpLink {
    channel: OwnedHandle,
    state: State,
    tx: VecDeque<(u8, Vec<u8>)>,
    pub dropped_rx: u64,
}
impl IpLink {
    pub fn new(channel: OwnedHandle) -> Result<Self, Error> {
        let mut bytes = [0; MAX_PACKET];
        let n = receive(&channel, &mut bytes, sys::after_ms(15000))?;
        let mut state = State::default();
        let m = decode(&bytes[..n]).map_err(|_| Error::InvalidArgs)?;
        state.accept(m).map_err(|_| Error::InvalidArgs)?;
        let mut tx = VecDeque::new();
        tx.try_reserve_exact(32).map_err(|_| Error::NoMemory)?;
        Ok(Self {
            channel,
            state,
            tx,
            dropped_rx: 0,
        })
    }
    pub fn info(&self) -> Info {
        self.state.info.unwrap()
    }
    pub fn service(&mut self, engine: &mut Engine) -> Result<bool, Error> {
        let mut more = false;
        let mut bytes = [0; MAX_PACKET];
        for i in 0..32 {
            match receive(&self.channel, &mut bytes, 0) {
                Ok(n) => {
                    let m = decode(&bytes[..n]).map_err(|_| Error::InvalidArgs)?;
                    if self.state.accept(m).map_err(|_| Error::InvalidArgs)? {
                        match m {
                            Message::Link { up, .. } => {
                                self.tx.clear();
                                engine.set_link(false);
                                engine.discard_output();
                                engine.set_link(up);
                            }
                            Message::Packet { family, bytes, .. } => {
                                if bytes.len() > self.info().mtu as usize
                                    || engine
                                        .receive_ip(
                                            if family == 4 {
                                                Family::Ipv4
                                            } else {
                                                Family::Ipv6
                                            },
                                            bytes,
                                        )
                                        .is_err()
                                {
                                    self.dropped_rx = self.dropped_rx.saturating_add(1);
                                }
                            }
                            // Only a TUN driver joins segments; a modem's link doesn't.
                            Message::Info(_) | Message::Coalesced { .. } => return Err(Error::InvalidArgs),
                        }
                    }
                    self.dropped_rx = self.dropped_rx.saturating_add(self.state.dropped);
                    self.state.dropped = 0;
                    more |= i == 31;
                }
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(e) => return Err(e),
            }
        }
        if !self.info().up {
            self.tx.clear();
            engine.discard_output();
            return Ok(more);
        }
        self.flush()?;
        while self.tx.len() < 32 {
            let Some(output) = engine.take_output() else {
                break;
            };
            let Output::Ip(version, bytes) = output else {
                return Err(Error::InvalidArgs);
            };
            let family = match version {
                net_types::ip::IpVersion::V4 => 4,
                net_types::ip::IpVersion::V6 => 6,
            };
            if !self.info().supports(family) || bytes.len() > self.info().mtu as usize {
                return Err(Error::InvalidArgs);
            }
            self.tx.push_back((family, bytes));
        }
        let full = self.tx.len() == 32;
        self.flush()?;
        Ok(more || full && self.tx.len() < 32)
    }
    fn flush(&mut self) -> Result<(), Error> {
        while let Some((family, bytes)) = self.tx.front() {
            let mut out = [0; MAX_PACKET];
            let packet = encode(
                Message::Packet {
                    generation: self.info().generation,
                    family: *family,
                    bytes,
                },
                &mut out,
            )
            .map_err(|_| Error::InvalidArgs)?;
            match sys::channel_write(self.channel.as_handle().as_raw(), packet, &[]) {
                Ok(()) => {
                    self.tx.pop_front();
                }
                Err(Error::ShouldWait) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    pub fn wait(
        &self,
        slot: &mut Option<crate::wait::Registration>,
        queue: Handle,
        delivered: &[u64],
        rearm: &mut Vec<u64>,
    ) -> Result<(), Error> {
        use dross_abi::event::{PEER_CLOSED, READABLE, WRITABLE};
        crate::wait::Registration::update(
            slot,
            queue,
            self.channel.as_handle(),
            READABLE
                | PEER_CLOSED
                | if self.info().up && !self.tx.is_empty() {
                    WRITABLE
                } else {
                    0
                },
            delivered,
            rearm,
        )
    }
}
fn receive(ch: &OwnedHandle, bytes: &mut [u8], deadline: u64) -> Result<usize, Error> {
    let mut handles = [Handle(0); 64];
    let (n, nh) = sys::channel_read(ch.as_handle().as_raw(), bytes, &mut handles, deadline)?;
    for h in &handles[..nh] {
        let _ = sys::close(*h);
    }
    if nh != 0 {
        return Err(Error::InvalidArgs);
    }
    Ok(n)
}
