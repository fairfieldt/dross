use crate::{address::Manager, ethernet::Ethernet, ip_link::IpLink, primary::Settings};
use alloc::vec::Vec;
use dross_rt::{Error, Handle, owned::OwnedHandle, sys};
use oscar_netstack3_engine::Engine;
pub enum Transport {
    PendingEthernet {
        channel: OwnedHandle,
        settings: Settings,
    },
    Ethernet(Ethernet),
    Ip(IpLink),
    Loopback,
}
impl Transport {
    pub fn deadline(&self) -> u64 {
        match self {
            Self::Ethernet(nic) => nic.deadline(),
            _ => u64::MAX,
        }
    }
    fn stop(&mut self, e: &mut Engine, manager: &mut Option<Manager>, error: Error) {
        sys::log(&alloc::format!(
            "netd: first adapter stopped: {error:?}; local sockets and other links carry on"
        ));
        e.set_link(false);
        let _ = e.set_ipv4(None);
        *manager = None;
        *self = Self::Loopback;
    }
    pub fn service(
        &mut self,
        e: &mut Engine,
        manager: &mut Option<Manager>,
    ) -> Result<bool, Error> {
        if let Self::PendingEthernet { channel, .. } = self {
            let info = match Ethernet::info(channel) {
                Ok(info) => info,
                Err(Error::ShouldWait | Error::TimedOut) => return Ok(false),
                Err(Error::PeerClosed) => {
                    self.stop(e, manager, Error::PeerClosed);
                    return Ok(false);
                }
                Err(error) => return Err(error),
            };
            let Self::PendingEthernet { channel, settings } =
                core::mem::replace(self, Self::Loopback)
            else {
                unreachable!()
            };
            match settings
                .attach(e, info)
                .and_then(|m| Ethernet::with_info(channel, info, 0).map(|nic| (m, nic)))
            {
                Ok((m, nic)) => {
                    sys::log(&alloc::format!(
                        "netd: first NIC {:02x?} MTU {} link {:?}",
                        info.mac,
                        info.mtu,
                        info.link
                    ));
                    *manager = m;
                    *self = Self::Ethernet(nic);
                }
                Err(error) => {
                    self.stop(e, manager, error);
                    return Ok(false);
                }
            }
        }
        match self {
            Self::Ethernet(x) => {
                let result = x.service(e, manager.as_mut()).and_then(|more| {
                    if let Some(m) = manager.as_mut() {
                        m.poll(e, x)?;
                    }
                    Ok(more)
                });
                match result {
                    Ok(more) => Ok(more),
                    Err(Error::PeerClosed) => {
                        self.stop(e, manager, Error::PeerClosed);
                        Ok(false)
                    }
                    Err(error) => Err(error),
                }
            }
            Self::Ip(x) => {
                if manager.is_some() {
                    return Err(Error::InvalidArgs);
                }
                x.service(e)
            }
            Self::Loopback => {
                while e.take_ethernet().is_some() {}
                Ok(false)
            }
            Self::PendingEthernet { .. } => Ok(false),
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
            Self::PendingEthernet { channel, .. } => crate::wait::Registration::update(
                s,
                q,
                channel.as_handle(),
                dross_abi::event::READABLE | dross_abi::event::PEER_CLOSED,
                d,
                r,
            ),
            Self::Ethernet(x) => x.wait(s, q, d, r),
            Self::Ip(x) => x.wait(s, q, d, r),
            Self::Loopback => {
                *s = None;
                Ok(())
            }
        }
    }
}
