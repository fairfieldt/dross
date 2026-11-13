//! The OETH front end (unix/ethernet/PROTOCOL.md): the loop in virtiod's `net.rs`, over a `Channel` so it can run in a test.
use crate::descriptors::Class;
use crate::gadget::Driver;
use crate::{Bus, Error};
use alloc::{collections::VecDeque, vec::Vec};
use dma_memory::DmaMemory;
use oscar_ethernet::{Info, Link, MAX_PACKET, Packet, decode, encode};

/// The bounded queue the protocol asks for.
pub const QUEUE_LIMIT: usize = 32;
/// Frames taken from the channel on one pass.
const CHANNEL_BUDGET: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelError {
    /// No room for this message yet.
    Full,
    Closed,
}

/// netd's end of the capability. Neither call blocks.
pub trait Channel {
    fn send(&mut self, packet: &[u8]) -> Result<(), ChannelError>;
    fn receive(&mut self, packet: &mut [u8]) -> Result<Option<usize>, ChannelError>;
}

pub struct Front {
    /// Encoded packets for netd, in order, so a Link can't overtake the frames before it.
    outgoing: VecDeque<Vec<u8>>,
    /// Whether the last packet queued is a Link, which a newer one can replace.
    link_queued_last: bool,
    link: Link,
    frame: Vec<u8>,
    packet: Vec<u8>,
    /// Frames from netd thrown away because the link was down.
    pub dropped: u64,
}

impl Front {
    /// Says Info first, as the protocol requires. The link is down until the host opens the data interface.
    pub fn start<C: Channel>(channel: &mut C, mac: [u8; 6]) -> Result<Front, Error> {
        let link = Link { up: false, mbps: 0 };
        let info = encode(Packet::Info(Info { mac, mtu: 1500, link })).unwrap();
        channel.send(&info).map_err(|_| Error::ChannelClosed)?;
        Ok(Front {
            outgoing: VecDeque::new(),
            link_queued_last: false,
            link,
            frame: Vec::new(),
            packet: alloc::vec![0; MAX_PACKET],
            dropped: 0,
        })
    }

    /// Frames moved in both directions as far as each side has room. True if anything moved.
    pub fn poll<B: Bus, D: DmaMemory, C: Channel>(&mut self, driver: &mut Driver<B, D>, channel: &mut C) -> Result<bool, Error> {
        let mut moved = self.report_link(driver);
        // Host to netd: a frame stays in its buffer while the queue is full, so the controller runs out of buffers and NAKs.
        while self.outgoing.len() < QUEUE_LIMIT {
            let Some(()) = driver.receive(Class::Ecm, &mut self.frame) else { break };
            moved = true;
            if !self.frame.is_empty() {
                self.outgoing.push_back(encode(Packet::Frame(&self.frame)).unwrap());
                self.link_queued_last = false;
            }
        }
        while let Some(packet) = self.outgoing.front() {
            match channel.send(packet) {
                Ok(()) => {
                    self.outgoing.pop_front();
                    self.link_queued_last &= !self.outgoing.is_empty();
                    moved = true;
                }
                Err(ChannelError::Full) => break,
                Err(ChannelError::Closed) => return Err(Error::ChannelClosed),
            }
        }
        // netd to the host: leave a frame in the channel until there's a TRB for it. Without a link, it has nowhere to go.
        for _ in 0..CHANNEL_BUDGET {
            let up = driver.link().up;
            // A frame this long needs the most lines, so this also covers a frame needing a zero-length packet after it.
            if up && !driver.can_send(Class::Ecm, 1024) {
                break;
            }
            let length = match channel.receive(&mut self.packet) {
                Ok(Some(length)) => length,
                Ok(None) => break,
                Err(_) => return Err(Error::ChannelClosed),
            };
            let Ok(Packet::Frame(frame)) = decode(&self.packet[..length]) else { return Err(Error::BadPacket) };
            moved = true;
            if up {
                driver.send(Class::Ecm, frame);
            } else {
                self.dropped += 1;
            }
        }
        driver.commit();
        Ok(moved)
    }

    fn report_link<B: Bus, D: DmaMemory>(&mut self, driver: &Driver<B, D>) -> bool {
        let link = driver.link();
        if link == self.link {
            return false;
        }
        self.link = link;
        // Keeps the queue bounded however often the link flaps while netd isn't reading.
        if self.link_queued_last {
            self.outgoing.pop_back();
        }
        self.outgoing.push_back(encode(Packet::Link(link)).unwrap());
        self.link_queued_last = true;
        true
    }
}
