//! The optional second Ethernet link, `ethernet2`, as Wi-Fi beside wired. Its driver may say hello long after the
//! service starts, and the service goes on without it if it never does or goes away: the first link is unaffected.
use crate::{address::Manager, ethernet::Ethernet, seed::Seed};
use alloc::{format, vec::Vec};
use dross_rt::{Error, Handle, owned::OwnedHandle, sys};
use oscar_netstack3_engine::{Engine, Ipv4Settings};

/// `ip2`, `prefix2`, `gateway2` and `dhcp2`: the second link's own IPv4 settings.
pub struct Settings {
    address: Option<Ipv4Settings>,
    dhcp: bool,
    gateway: Option<[u8; 4]>,
    renew: Option<u32>,
    hostname: Option<alloc::string::String>,
}
impl Settings {
    pub fn read(seed: &Seed) -> Result<Self, Error> {
        let dhcp = seed.value("dhcp2") == Some("1");
        let ip = seed.value("ip2").map(crate::service::ipv4).transpose()?;
        // An address from one place: a server or the configuration, never neither.
        if dhcp == ip.is_some() {
            return Err(Error::InvalidArgs);
        }
        let prefix = seed.value("prefix2").unwrap_or("24").parse::<u8>().map_err(|_| Error::InvalidArgs)?;
        if prefix > 32 {
            return Err(Error::InvalidArgs);
        }
        let gateway = seed.value("gateway2").map(crate::service::ipv4).transpose()?;
        let renew = seed.value("dhcp-renew-s").and_then(|s| s.parse::<u32>().ok());
        Ok(Self {
            address: ip.map(|address| Ipv4Settings { address, prefix, gateway }),
            dhcp,
            gateway,
            renew,
            hostname: seed.value("hostname").map(alloc::string::String::from),
        })
    }
    /// Names that belong to the second link, which mean nothing without one.
    pub fn named(seed: &Seed) -> bool {
        ["ip2", "prefix2", "gateway2", "dhcp2", "dns-server2"].iter().any(|n| seed.value(n).is_some())
    }
}

enum State {
    /// Until its driver's Info.
    Waiting(OwnedHandle),
    Ready(Ethernet),
    Gone,
}
pub struct Second {
    state: State,
    settings: Settings,
    pub manager: Option<Manager>,
    wait: Option<crate::wait::Registration>,
}
impl Second {
    pub fn new(channel: OwnedHandle, settings: Settings) -> Self {
        Self { state: State::Waiting(channel), settings, manager: None, wait: None }
    }
    pub fn sleep_ready(&self) -> bool { !matches!(self.state, State::Gone) }
    pub fn ethernet(&mut self) -> Option<&mut Ethernet> {
        if let State::Ready(nic) = &mut self.state { Some(nic) } else { None }
    }

    pub fn stop(&mut self, engine: &mut Engine, why: &str) {
        sys::log(&format!("netd: link 2 stopped: {why}; link 1 carries on"));
        self.state = State::Gone;
        self.manager = None;
        self.wait = None;
        if engine.links() > 1 {
            engine.set_link_on(1, false);
        }
    }
    /// Frames, link changes and DHCP. True if there is more to do at once.
    pub fn service(&mut self, engine: &mut Engine) -> bool {
        if let State::Waiting(channel) = &self.state {
            match Ethernet::info(channel) {
                Ok(info) => {
                    if let Err(e) = engine.add_ethernet(info.mac, info.mtu as u32) {
                        self.stop(engine, &format!("the stack refuses MAC {:02x?} MTU {}: {e:?}", info.mac, info.mtu));
                        return false;
                    }
                    if let Some(settings) = self.settings.address {
                        if let Err(e) = engine.set_ipv4_on(1, Some(settings)) {
                            self.stop(engine, &format!("the stack refuses its address: {e:?}"));
                            return false;
                        }
                    }
                    if self.settings.dhcp {
                        self.manager = Some(Manager::new(info.mac, self.settings.gateway, self.settings.renew, 1, self.settings.hostname.as_deref()));
                    }
                    let State::Waiting(channel) = core::mem::replace(&mut self.state, State::Gone) else {
                        unreachable!()
                    };
                    match Ethernet::with_info(channel, info, 1) {
                        Ok(nic) => {
                            sys::log(&format!(
                                "netd: link 2 NIC {:02x?} MTU {} link {:?}",
                                info.mac, info.mtu, info.link
                            ));
                            engine.set_link_on(1, info.link.up);
                            self.state = State::Ready(nic);
                            // A registration for the other state's signals goes.
                            self.wait = None;
                        }
                        Err(e) => {
                            self.stop(engine, &format!("{e:?}"));
                            return false;
                        }
                    }
                }
                Err(Error::ShouldWait | Error::TimedOut) => return false,
                Err(Error::PeerClosed) => {
                    self.stop(engine, "its driver closed before saying hello");
                    return false;
                }
                Err(e) => {
                    self.stop(engine, &format!("its driver's first message: {e:?}"));
                    return false;
                }
            }
        }
        let State::Ready(nic) = &mut self.state else {
            return false;
        };
        let result = nic.service(engine, self.manager.as_mut()).and_then(|more| {
            if let Some(manager) = self.manager.as_mut() {
                manager.poll(engine, nic)?;
            }
            Ok(more)
        });
        match result {
            Ok(more) => more,
            Err(e) => {
                self.stop(engine, &format!("{e:?}"));
                false
            }
        }
    }
    pub fn deadline(&self) -> u64 {
        let announce = match &self.state {
            State::Ready(nic) => nic.deadline(),
            _ => u64::MAX,
        };
        self.manager.as_ref().map_or(u64::MAX, Manager::deadline).min(announce)
    }
    pub fn wait(&mut self, queue: Handle, delivered: &[u64], rearm: &mut Vec<u64>) -> Result<(), Error> {
        use dross_abi::event::{PEER_CLOSED, READABLE};
        match &self.state {
            State::Waiting(channel) => crate::wait::Registration::update(
                &mut self.wait,
                queue,
                channel.as_handle(),
                READABLE | PEER_CLOSED,
                delivered,
                rearm,
            ),
            State::Ready(nic) => nic.wait(&mut self.wait, queue, delivered, rearm),
            State::Gone => {
                self.wait = None;
                Ok(())
            }
        }
    }
}
