use crate::{ethernet::Ethernet, ip_link::IpLink};
use alloc::vec::Vec;
use dross_rt::{Error, Handle};
use oscar_netstack3_engine::Engine;
pub enum Transport {
    Ethernet(Ethernet),
    Ip(IpLink),
    Loopback,
}
impl Transport {
    pub fn up(&self) -> bool {
        match self {
            Self::Ethernet(e) => e.info.link.up,
            Self::Ip(i) => i.info().up,
            Self::Loopback => false,
        }
    }
    /// When the link next needs service without traffic.
    pub fn deadline(&self) -> u64 {
        match self {
            Transport::Ethernet(nic) => nic.deadline(),
            _ => u64::MAX,
        }
    }
    pub fn service(&mut self, e: &mut Engine, manager: Option<&mut crate::address::Manager>) -> Result<bool, Error> {
        match self {
            Self::Ethernet(x) => x.service(e, manager),
            Self::Ip(x) => {
                if manager.is_some() { return Err(Error::InvalidArgs); }
                x.service(e)
            },
            Self::Loopback => {
                if manager.is_some() || e.take_ethernet().is_some() {
                    return Err(Error::InvalidArgs);
                }
                Ok(false)
            }
        }
    }
    pub fn wait(
        &self,
        s: &mut Option<crate::wait::Registration>,
        q: Handle,
        d: &[u64],
        r: &mut Vec<u64>,
    ) -> Result<(), Error> {
        match self {
            Self::Ethernet(x) => x.wait(s, q, d, r),
            Self::Ip(x) => x.wait(s, q, d, r),
            Self::Loopback if s.is_none() => Ok(()),
            Self::Loopback => Err(Error::InvalidArgs),
        }
    }
}
