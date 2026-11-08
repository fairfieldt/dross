use crate::{ethernet::Ethernet, ip_link::IpLink};
use alloc::vec::Vec;
use dross_rt::{Error, Handle};
use oscar_netstack3_engine::Engine;
pub enum Transport {
    Ethernet(Ethernet),
    Ip(IpLink),
}
impl Transport {
    pub fn up(&self) -> bool {
        match self {
            Self::Ethernet(e) => e.info.link.up,
            Self::Ip(i) => i.info().up,
        }
    }
    pub fn service(&mut self, e: &mut Engine) -> Result<bool, Error> {
        match self {
            Self::Ethernet(x) => x.service(e),
            Self::Ip(x) => x.service(e),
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
        }
    }
}
