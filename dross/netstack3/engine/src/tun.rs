//! Raw-IP links added while the service runs, as a TUN device a Linux program opens (tailscaled's tailscale0). Each
//! has the addresses and routes its owner gives it and nothing else: no neighbours, no router discovery, no default
//! route. Their routes sit in the main table beside the wired and Wi-Fi links' own.
use super::*;
use netstack3_ip::device::Ipv6DeviceConfigurationUpdate;
use oscar_netstack3_native::{FIRST_TUN, TUN_LINKS};

/// An address on a link: IPv4 or IPv6 bytes, and the prefix length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkAddress {
    V4([u8; 4], u8),
    V6([u8; 16], u8),
}
/// What one external link is, for a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkInfo {
    /// 2 the first external link, 3 the second, then the run-time links; loopback is 1.
    pub index: u32,
    pub up: bool,
    pub mtu: u32,
    /// Zero for a link without one.
    pub mac: [u8; 6],
    /// A raw-IP link: no MAC, point to point.
    pub raw: bool,
    pub addresses: Vec<LinkAddress>,
}
/// Routes and addresses a link may hold.
const MAX_ROUTES: usize = 64;
const MAX_ADDRESSES: usize = 8;

pub(crate) struct Tun {
    device: PureIpDeviceId<Bindings>,
    mtu: u32,
    up: bool,
    addresses: Vec<LinkAddress>,
    routes: Vec<(LinkAddress, u32)>,
}

fn subnet4(a: [u8; 4], prefix: u8) -> Result<Subnet<Ipv4Addr>, Error> {
    if prefix > 32 {
        return Err(Error::Invalid);
    }
    Subnet::new(Ipv4Addr::new(a).mask(prefix), prefix).map_err(|_| Error::Invalid)
}
fn subnet6(a: [u8; 16], prefix: u8) -> Result<Subnet<Ipv6Addr>, Error> {
    if prefix > 128 {
        return Err(Error::Invalid);
    }
    Subnet::new(Ipv6Addr::from_bytes(a).mask(prefix), prefix).map_err(|_| Error::Invalid)
}
/// The same route, whatever host bits it was given with.
fn same_route(a: LinkAddress, b: LinkAddress) -> bool {
    match (a, b) {
        (LinkAddress::V4(x, p), LinkAddress::V4(y, q)) => p == q && subnet4(x, p).ok() == subnet4(y, q).ok(),
        (LinkAddress::V6(x, p), LinkAddress::V6(y, q)) => p == q && subnet6(x, p).ok() == subnet6(y, q).ok(),
        _ => false,
    }
}
fn same_address(a: LinkAddress, b: LinkAddress) -> bool {
    match (a, b) {
        (LinkAddress::V4(x, _), LinkAddress::V4(y, _)) => x == y,
        (LinkAddress::V6(x, _), LinkAddress::V6(y, _)) => x == y,
        _ => false,
    }
}

impl Engine {
    fn tun(&self, i: usize) -> Result<&Tun, Error> {
        self.tuns.get(i).and_then(Option::as_ref).ok_or(Error::BadSocket)
    }
    fn tun_mut(&mut self, i: usize) -> Result<&mut Tun, Error> {
        self.tuns.get_mut(i).and_then(Option::as_mut).ok_or(Error::BadSocket)
    }
    /// A new raw-IP link, down, with no address or route. Its number names it from then on.
    pub fn tun_add(&mut self, mtu: u32) -> Result<usize, Error> {
        if !(576..=2000).contains(&mtu) || self.external.is_none() {
            return Err(Error::Invalid);
        }
        let i = self.tuns.iter().position(Option::is_none).ok_or(Error::NoResources)?;
        let device = self.api().device::<PureIpDevice>().add_device(
            Identifier(NonZeroU64::new(FIRST_TUN + i as u64).unwrap()),
            PureIpDeviceCreationProperties { mtu: Mtu::new(mtu), tx_offload_spec: Default::default() },
            RawMetric(50),
            DeviceState,
            TxAllocator,
        );
        let id: DeviceId<Bindings> = device.clone().into();
        let enabled = self
            .api()
            .device_ip::<Ipv4>()
            .update_configuration(&id, IpDeviceConfigurationUpdate { ip_enabled: Some(true), ..Default::default() }.into())
            .is_ok()
            && (self.ipv6.is_none()
                || self
                    .api()
                    .device_ip::<Ipv6>()
                    .update_configuration(
                        &id,
                        Ipv6DeviceConfigurationUpdate {
                            ip_config: IpDeviceConfigurationUpdate {
                                ip_enabled: Some(true),
                                dad_transmits: Some(None),
                                ..Default::default()
                            },
                            max_router_solicitations: Some(None),
                            ..Default::default()
                        },
                    )
                    .is_ok());
        drop(id);
        if !enabled {
            let _ = self.api().device::<PureIpDevice>().remove_device(device);
            return Err(Error::Invalid);
        }
        self.tuns[i] = Some(Tun { device, mtu, up: false, addresses: Vec::new(), routes: Vec::new() });
        self.all_changed = true;
        Ok(i)
    }
    /// Removes a link, with its addresses and routes. Connections from its addresses fail.
    pub fn tun_remove(&mut self, i: usize) -> Result<(), Error> {
        let addresses = self.tun(i)?.addresses.clone();
        for a in addresses {
            let _ = self.tun_del_address(i, a);
        }
        let tun = self.tuns[i].take().unwrap();
        self.bindings.clear_output_on(2 + i);
        self.set_routes4();
        self.set_routes6();
        let _ = self.api().device::<PureIpDevice>().remove_device(tun.device);
        self.all_changed = true;
        Ok(())
    }
    pub fn tun_set_link(&mut self, i: usize, up: bool) -> Result<(), Error> {
        let tun = self.tun_mut(i)?;
        let was = core::mem::replace(&mut tun.up, up);
        let addresses = tun.addresses.clone();
        if was && !up {
            for a in addresses {
                match a {
                    LinkAddress::V4(a, _) => self.link_lost(a),
                    LinkAddress::V6(a, _) => self.sockets_lost_address6(a),
                }
            }
        }
        if !up {
            self.bindings.clear_output_on(2 + i);
        }
        self.all_changed = true;
        Ok(())
    }
    pub fn tun_up(&self, i: usize) -> bool {
        self.tun(i).is_ok_and(|t| t.up)
    }
    pub fn tun_add_address(&mut self, i: usize, address: LinkAddress) -> Result<(), Error> {
        let device: DeviceId<Bindings> = self.tun(i)?.device.clone().into();
        if self.tun(i)?.addresses.len() >= MAX_ADDRESSES {
            return Err(Error::NoResources);
        }
        let loopback: DeviceId<Bindings> = self.loopback.as_ref().unwrap().clone().into();
        match address {
            LinkAddress::V4(a, prefix) => {
                if a == [0; 4] || a[0] == 127 || prefix > 32 {
                    return Err(Error::Invalid);
                }
                if self.is_local(a) {
                    return Err(Error::AddressInUse);
                }
                let subnet = AddrSubnet::new(Ipv4Addr::new(a), prefix).map_err(|_| Error::Invalid)?;
                self.api().device_ip::<Ipv4>().add_ip_addr_subnet(&device, subnet).map_err(|_| Error::AddressInUse)?;
                let host = AddrSubnet::new(Ipv4Addr::new(a), 32).unwrap();
                if self.api().device_ip::<Ipv4>().add_ip_addr_subnet(&loopback, host).is_err() {
                    let _ = self.api().device_ip::<Ipv4>().del_ip_addr(&device, SpecifiedAddr::new(Ipv4Addr::new(a)).unwrap());
                    return Err(Error::AddressInUse);
                }
            }
            LinkAddress::V6(a, prefix) => {
                if self.ipv6.is_none() {
                    return Err(Error::Unsupported);
                }
                if prefix > 128 || a == [0; 16] {
                    return Err(Error::Invalid);
                }
                if self.is_local_ip(IpEndpoint::V6(Endpoint6 { address: a, port: 0, scope_id: 0 })) {
                    return Err(Error::AddressInUse);
                }
                let subnet = AddrSubnet::new(Ipv6Addr::from_bytes(a), prefix).map_err(|_| Error::Invalid)?;
                self.api().device_ip::<Ipv6>().add_ip_addr_subnet(&device, subnet).map_err(|_| Error::AddressInUse)?;
                let host = AddrSubnet::new(Ipv6Addr::from_bytes(a), 128).unwrap();
                if self.api().device_ip::<Ipv6>().add_ip_addr_subnet(&loopback, host).is_err() {
                    let _ = self
                        .api()
                        .device_ip::<Ipv6>()
                        .del_ip_addr(&device, SpecifiedAddr::new(Ipv6Addr::from_bytes(a)).unwrap());
                    return Err(Error::AddressInUse);
                }
            }
        }
        drop(device);
        drop(loopback);
        self.tun_mut(i)?.addresses.push(address);
        self.set_routes4();
        self.set_routes6();
        self.all_changed = true;
        Ok(())
    }
    pub fn tun_del_address(&mut self, i: usize, address: LinkAddress) -> Result<(), Error> {
        let at = self.tun(i)?.addresses.iter().position(|&a| same_address(a, address)).ok_or(Error::AddressUnavailable)?;
        let device: DeviceId<Bindings> = self.tun(i)?.device.clone().into();
        let loopback: DeviceId<Bindings> = self.loopback.as_ref().unwrap().clone().into();
        match self.tun(i)?.addresses[at] {
            LinkAddress::V4(a, _) => {
                let a4 = SpecifiedAddr::new(Ipv4Addr::new(a)).unwrap();
                let _ = self.api().device_ip::<Ipv4>().del_ip_addr(&device, a4);
                let _ = self.api().device_ip::<Ipv4>().del_ip_addr(&loopback, a4);
                drop(device);
                drop(loopback);
                self.tun_mut(i)?.addresses.remove(at);
                self.sockets_lost_address4(a);
            }
            LinkAddress::V6(a, _) => {
                let a6 = SpecifiedAddr::new(Ipv6Addr::from_bytes(a)).unwrap();
                let _ = self.api().device_ip::<Ipv6>().del_ip_addr(&device, a6);
                let _ = self.api().device_ip::<Ipv6>().del_ip_addr(&loopback, a6);
                drop(device);
                drop(loopback);
                self.tun_mut(i)?.addresses.remove(at);
                self.sockets_lost_address6(a);
            }
        }
        self.set_routes4();
        self.set_routes6();
        self.all_changed = true;
        Ok(())
    }
    /// A route to `destination` (its prefix length says how much is the network) through link `i`. The same
    /// destination again replaces its metric. A default route isn't accepted: these links don't take all traffic.
    pub fn tun_add_route(&mut self, i: usize, destination: LinkAddress, metric: u32) -> Result<(), Error> {
        match destination {
            LinkAddress::V4(a, p) => {
                subnet4(a, p)?;
                if p == 0 {
                    return Err(Error::Unsupported);
                }
            }
            LinkAddress::V6(a, p) => {
                subnet6(a, p)?;
                if p == 0 {
                    return Err(Error::Unsupported);
                }
                if self.ipv6.is_none() {
                    return Err(Error::Unsupported);
                }
            }
        }
        let tun = self.tun_mut(i)?;
        if let Some(r) = tun.routes.iter_mut().find(|r| same_route(r.0, destination)) {
            r.1 = metric;
        } else {
            if tun.routes.len() >= MAX_ROUTES {
                return Err(Error::NoResources);
            }
            tun.routes.push((destination, metric));
        }
        self.set_routes4();
        self.set_routes6();
        Ok(())
    }
    pub fn tun_del_route(&mut self, i: usize, destination: LinkAddress) -> Result<(), Error> {
        let tun = self.tun_mut(i)?;
        let at = tun.routes.iter().position(|r| same_route(r.0, destination)).ok_or(Error::AddressUnavailable)?;
        tun.routes.remove(at);
        self.set_routes4();
        self.set_routes6();
        Ok(())
    }
    /// The routes a link was given, for a listing.
    pub fn tun_routes(&self, i: usize) -> Vec<(LinkAddress, u32)> {
        self.tun(i).map(|t| t.routes.clone()).unwrap_or_default()
    }
    /// One IP packet from link `i`.
    pub fn tun_receive(&mut self, i: usize, family: Family, packet: &[u8]) -> Result<(), Error> {
        let tun = self.tun(i)?;
        if !tun.up || packet.len() > tun.mtu as usize || !valid_ip(family, packet)
            || (family == Family::Ipv6 && self.ipv6.is_none())
        {
            return Err(Error::Invalid);
        }
        let device = tun.device.clone();
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(packet.len()).map_err(|_| Error::NoResources)?;
        bytes.extend_from_slice(packet);
        self.api().device::<PureIpDevice>().receive_frame(
            PureIpDeviceReceiveFrameMetadata {
                device_id: device,
                ip_version: match family {
                    Family::Ipv4 => IpVersion::V4,
                    Family::Ipv6 => IpVersion::V6,
                },
                parsing_context: Default::default(),
                gso_info: None,
            },
            Buf::new(bytes, ..),
        );
        Ok(())
    }
    /// One TCP packet from link `i` that its driver joined from segments of `segment` bytes each, as Linux's GRO does:
    /// longer than the link's MTU, up to 64 KiB, and TCP takes it whole, so it acknowledges it once rather than every
    /// other segment.
    pub fn tun_receive_coalesced(&mut self, i: usize, family: Family, packet: &[u8], segment: u16) -> Result<(), Error> {
        let tun = self.tun(i)?;
        let protocol = match family {
            Family::Ipv4 => packet.get(9),
            Family::Ipv6 => packet.get(6),
        };
        if !tun.up
            || packet.len() > usize::from(u16::MAX)
            || u32::from(segment) >= tun.mtu
            || protocol != Some(&6)
            || !valid_ip(family, packet)
            || (family == Family::Ipv6 && self.ipv6.is_none())
        {
            return Err(Error::Invalid);
        }
        let device = tun.device.clone();
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(packet.len()).map_err(|_| Error::NoResources)?;
        bytes.extend_from_slice(packet);
        self.api().device::<PureIpDevice>().receive_frame(
            PureIpDeviceReceiveFrameMetadata {
                device_id: device,
                ip_version: match family {
                    Family::Ipv4 => IpVersion::V4,
                    Family::Ipv6 => IpVersion::V6,
                },
                parsing_context: Default::default(),
                gso_info: None,
            },
            Buf::new(bytes, ..),
        );
        Ok(())
    }
    /// The next IP packet for link `i` to send.
    pub fn tun_take_output(&mut self, i: usize) -> Option<Output> {
        if i >= TUN_LINKS {
            return None;
        }
        self.bindings.pop_output_on(2 + i)
    }
    pub(crate) fn tun_has4(&self, address: [u8; 4]) -> bool {
        self.tuns.iter().flatten().any(|t| t.addresses.iter().any(|a| matches!(a, LinkAddress::V4(x, _) if *x == address)))
    }
    pub(crate) fn tun_has6(&self, address: [u8; 16]) -> bool {
        self.tuns.iter().flatten().any(|t| t.addresses.iter().any(|a| matches!(a, LinkAddress::V6(x, _) if *x == address)))
    }
    /// The run-time links' IPv4 routes, and their addresses' local routes, for the main table.
    pub(crate) fn tun_routes4(&self, routes: &mut Vec<Entry<Ipv4Addr, DeviceId<Bindings>>>, loopback: &DeviceId<Bindings>) {
        for tun in self.tuns.iter().flatten() {
            let device: DeviceId<Bindings> = tun.device.clone().into();
            for &(destination, metric) in &tun.routes {
                if let LinkAddress::V4(a, p) = destination {
                    routes.push(route(subnet4(a, p).unwrap(), device.clone(), None, metric));
                }
            }
            for address in &tun.addresses {
                if let LinkAddress::V4(a, p) = *address {
                    if p < 32 {
                        routes.push(route(subnet4(a, p).unwrap(), device.clone(), None, 50));
                    }
                    routes.push(route(Subnet::new(Ipv4Addr::new(a), 32).unwrap(), loopback.clone(), None, 0));
                }
            }
        }
    }
    pub(crate) fn tun_routes6(&self, routes: &mut Vec<Entry<Ipv6Addr, DeviceId<Bindings>>>, loopback: &DeviceId<Bindings>) {
        for tun in self.tuns.iter().flatten() {
            let device: DeviceId<Bindings> = tun.device.clone().into();
            for &(destination, metric) in &tun.routes {
                if let LinkAddress::V6(a, p) = destination {
                    routes.push(Entry {
                        subnet: subnet6(a, p).unwrap(),
                        device: device.clone(),
                        gateway: None,
                        metric: Metric::ExplicitMetric(RawMetric(metric)),
                        route_preference: Default::default(),
                    });
                }
            }
            for address in &tun.addresses {
                if let LinkAddress::V6(a, p) = *address {
                    if p < 128 {
                        routes.push(Entry {
                            subnet: subnet6(a, p).unwrap(),
                            device: device.clone(),
                            gateway: None,
                            metric: Metric::ExplicitMetric(RawMetric(50)),
                            route_preference: Default::default(),
                        });
                    }
                    routes.push(Entry {
                        subnet: Subnet::new(Ipv6Addr::from_bytes(a), 128).unwrap(),
                        device: loopback.clone(),
                        gateway: None,
                        metric: Metric::ExplicitMetric(RawMetric(0)),
                        route_preference: Default::default(),
                    });
                }
            }
        }
    }
    /// Every external link, for a listing: the first, the second if there is one, then the run-time links.
    pub fn links_info(&self) -> Vec<LinkInfo> {
        let mut out = Vec::new();
        for k in 0..self.links() {
            if k == 0 && !self.primary_present { continue; }
            let l = self.link_state(k);
            let mut addresses = Vec::new();
            if l.config.address != [0; 4] {
                addresses.push(LinkAddress::V4(l.config.address, l.config.prefix));
            }
            if k == 0 {
                if let Some(c) = self.ipv6 {
                    if let Some(a) = c.address {
                        addresses.push(LinkAddress::V6(a, c.prefix));
                    }
                    if self.link_local != [0; 16] {
                        addresses.push(LinkAddress::V6(self.link_local, 64));
                    }
                    for &a in &self.discovered_addresses {
                        addresses.push(LinkAddress::V6(a, 64));
                    }
                }
            }
            out.push(LinkInfo {
                index: 2 + k as u32,
                up: l.up,
                mtu: l.config.mtu,
                mac: if k == 0 && self.raw_ip() { [0; 6] } else { l.config.mac },
                raw: k == 0 && self.raw_ip(),
                addresses,
            });
        }
        for (i, tun) in self.tuns.iter().enumerate() {
            if let Some(tun) = tun {
                out.push(LinkInfo {
                    index: 4 + i as u32,
                    up: tun.up,
                    mtu: tun.mtu,
                    mac: [0; 6],
                    raw: true,
                    addresses: tun.addresses.clone(),
                });
            }
        }
        out
    }
    pub(crate) fn remove_tuns(&mut self) {
        for i in 0..TUN_LINKS {
            if let Some(tun) = self.tuns[i].take() {
                let _ = self.api().device::<PureIpDevice>().remove_device(tun.device);
            }
        }
    }
}
