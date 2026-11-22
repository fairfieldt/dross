//! The bounded raw-IP link above the packet datapath: one OIPL v1 endpoint,
//! one bearer, `IP-LINK.md`'s driver half.
//!
//! The framing is `oscar-ip-link`'s codec, the same code the network service
//! uses, so there is one definition of the protocol. This module adds what a
//! driver owns: when `Info` may be sent (only once the modem is up and the
//! channels are running), which packets may cross (IPv4, within the MTU, the
//! link's generation), and the counts the service reports.
//!
//! The endpoint is fixed for the life of the bearer: MTU 1500 (Linux's
//! `IPA_MTU`), IPv4 only for the first cellular link, one QMAP mux ID, one
//! generation. A different bearer means a new endpoint, as `IP-LINK.md`
//! requires; it is not a reconfiguration of this one.

use oscar_ip_link::{Info, Message};

use crate::{Error, Result};

/// Linux's `IPA_MTU` (`ipa_endpoint.h` L25), the IP MTU the bearer carries.
pub const MTU: u32 = 1500;

/// The one QMAP mux ID this bearer uses. Cellcheck's data proof expects mux 1.
pub const MUX_ID: u8 = 1;

/// OIPL's largest message (`oscar_ip_link::MAX_PACKET`).
pub const MAX_MESSAGE: usize = oscar_ip_link::MAX_PACKET;

/// The peer's messages that a driver accepts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Request<'a> {
    /// An IP packet to send to the network.
    Transmit(&'a [u8]),
}

/// The driver's link state.
#[derive(Clone, Copy, Debug)]
pub struct Link {
    mtu: u32,
    families: u8,
    generation: u64,
    up: bool,
    info_sent: bool,
    pub sent: u32,
    pub received: u32,
    pub dropped: u32,
}

impl Link {
    /// An IPv4 bearer at `mtu` bytes, generation 1, down until the modem is up.
    pub fn new(mtu: u32) -> Result<Self> {
        if !(576..=2000).contains(&mtu) {
            return Err(Error::Range);
        }
        Ok(Self {
            mtu,
            families: 1, // IPv4
            generation: 1,
            up: false,
            info_sent: false,
            sent: 0,
            received: 0,
            dropped: 0,
        })
    }

    /// The bearer is up: the channels run and the modem answered `UP01`.
    pub fn up(&mut self) {
        self.up = true;
    }

    /// Whether `Info` may still be sent: up, and not yet sent.
    pub const fn needs_info(&self) -> bool {
        self.up && !self.info_sent
    }

    /// Encode the link's `Info`, which must be the first message the driver
    /// sends on the link.
    pub fn info<'o>(&mut self, out: &'o mut [u8]) -> Result<&'o [u8]> {
        if !self.needs_info() {
            return Err(Error::State);
        }
        let info = Info { mtu: self.mtu, families: self.families, up: true, generation: self.generation };
        let bytes = oscar_ip_link::encode(Message::Info(info), out).map_err(|_| Error::Range)?;
        self.info_sent = true;
        Ok(bytes)
    }

    /// Encode a received IP packet for the peer.
    pub fn packet<'o>(&mut self, ip: &[u8], out: &'o mut [u8]) -> Result<&'o [u8]> {
        if !self.up || !self.info_sent {
            return Err(Error::State);
        }
        let family = crate::qmap::ip_family(ip, self.mtu as usize)?;
        if family != 4 || ip.len() > self.mtu as usize {
            return Err(Error::Range);
        }
        let message = Message::Packet { generation: self.generation, family, bytes: ip };
        let bytes = oscar_ip_link::encode(message, out).map_err(|_| Error::Range)?;
        self.received += 1;
        Ok(bytes)
    }

    /// A packet the driver received, now framed for the peer.
    pub fn decode<'a>(&mut self, bytes: &'a [u8]) -> Result<Request<'a>> {
        if !self.up || !self.info_sent {
            return Err(Error::State);
        }
        match oscar_ip_link::decode(bytes).map_err(|_| Error::Malformed)? {
            Message::Packet { generation, family, bytes } => {
                if generation != self.generation {
                    self.dropped += 1;
                    return Err(Error::Protocol);
                }
                if family != 4 || bytes.len() > self.mtu as usize {
                    self.dropped += 1;
                    return Err(Error::Range);
                }
                crate::qmap::ip_family(bytes, self.mtu as usize)?;
                self.sent += 1;
                Ok(Request::Transmit(bytes))
            }
            // Info, Link and Coalesced are not messages a driver receives from
            // the network service in this direction.
            _ => Err(Error::Protocol),
        }
    }

    /// The link went down: encode the `Link` event for the peer.
    pub fn down<'o>(&mut self, out: &'o mut [u8]) -> Result<&'o [u8]> {
        if !self.up {
            return Err(Error::State);
        }
        self.up = false;
        let message = Message::Link { generation: self.generation, up: false };
        oscar_ip_link::encode(message, out).map_err(|_| Error::Range)
    }

    pub const fn mtu(&self) -> u32 {
        self.mtu
    }

    pub const fn up_now(&self) -> bool {
        self.up
    }

    /// The generation packets carry; the driver tags receive buffers with it so
    /// a completion from an older bearer is never delivered as current.
    pub const fn generation(&self) -> u64 {
        self.generation
    }
}
