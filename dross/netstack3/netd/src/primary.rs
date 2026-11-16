//! Settings for an adapter that may not have appeared when the network service starts.
use crate::{address::Manager, seed::Seed};
use dross_rt::Error;
use oscar_ethernet::Info;
use oscar_netstack3_engine::{Engine, Ipv4Settings, Ipv6Config};

pub struct Settings {
    address: Option<Ipv4Settings>,
    gateway: Option<[u8; 4]>,
    dhcp: bool,
    router: bool,
    renew: Option<u32>,
    hostname: Option<alloc::string::String>,
    ipv6: Ipv6Config,
}
impl Settings {
    pub fn read(seed: &Seed) -> Result<Self, Error> {
        let dhcp = seed.value("dhcp") == Some("1");
        if dhcp && seed.value("ip").is_some() {
            return Err(Error::InvalidArgs);
        }
        let prefix = seed
            .value("prefix")
            .unwrap_or("24")
            .parse::<u8>()
            .map_err(|_| Error::InvalidArgs)?;
        let prefix6 = seed
            .value("prefix6")
            .unwrap_or("64")
            .parse::<u8>()
            .map_err(|_| Error::InvalidArgs)?;
        if prefix > 32 || prefix6 > 128 {
            return Err(Error::InvalidArgs);
        }
        let gateway = seed
            .value("gateway")
            .or_else(|| (!dhcp && seed.value("ip").is_none()).then_some("10.0.2.2"))
            .map(crate::service::ipv4)
            .transpose()?;
        Ok(Self {
            address: if dhcp {
                None
            } else {
                Some(Ipv4Settings {
                    address: crate::service::ipv4(seed.value("ip").unwrap_or("10.0.2.15"))?,
                    prefix,
                    gateway,
                })
            },
            gateway,
            dhcp,
            router: seed.value("router") != Some("0"),
            renew: seed.value("dhcp-renew-s").and_then(|s| s.parse().ok()),
            hostname: seed.value("hostname").map(alloc::string::String::from),
            ipv6: Ipv6Config {
                address: seed.value("ip6").map(crate::service::ipv6).transpose()?,
                prefix: prefix6,
                gateway: seed
                    .value("gateway6")
                    .map(crate::service::ipv6)
                    .transpose()?,
            },
        })
    }
    pub fn attach(&self, engine: &mut Engine, info: Info) -> Result<Option<Manager>, Error> {
        engine
            .attach_ethernet(info.mac, info.mtu as u32)
            .map_err(|_| Error::InvalidArgs)?;
        engine
            .set_ipv4(self.address)
            .map_err(|_| Error::InvalidArgs)?;
        engine
            .configure_ipv6(self.ipv6)
            .map_err(|_| Error::InvalidArgs)?;
        engine.set_link(info.link.up);
        Ok(self.dhcp.then(|| {
            let m = Manager::new(
                info.mac,
                self.gateway,
                self.renew,
                0,
                self.hostname.as_deref(),
            );
            if self.router { m } else { m.without_router() }
        }))
    }
}
