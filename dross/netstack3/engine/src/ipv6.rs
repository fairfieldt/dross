use super::*;
use netstack3_ip::device::{
    IidGenerationConfiguration, Ipv6DeviceConfigurationUpdate, SlaacConfigurationUpdate,
    StableSlaacAddressConfiguration,
};
use oscar_netstack3_native::Ipv6Event;

const LOOPBACK: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
/// Router advertisements come from whoever is on the link. Past these, new ones are ignored.
const MAX_DISCOVERED_ROUTES: usize = 16;
const MAX_DISCOVERED_ADDRESSES: usize = 8;
pub(crate) fn link_local(a: [u8; 16]) -> bool {
    a[0] == 0xfe && a[1] & 0xc0 == 0x80
}
fn mapped(a: [u8; 16]) -> bool {
    a[..10] == [0; 10] && a[10..12] == [255, 255]
}
fn route6(
    subnet: Subnet<Ipv6Addr>,
    device: DeviceId<Bindings>,
    gateway: Option<SpecifiedAddr<Ipv6Addr>>,
    metric: u32,
) -> Entry<Ipv6Addr, DeviceId<Bindings>> {
    Entry {
        subnet,
        device,
        gateway,
        metric: Metric::ExplicitMetric(RawMetric(metric)),
        route_preference: Default::default(),
    }
}
impl Engine {
    /// Enable once, before creating IPv6 sockets. Addresses and routes also come
    /// from router advertisements, with an address that is new on each boot, as
    /// there's nowhere to keep the secret that would make it stable.
    pub fn configure_ipv6(&mut self, config: Ipv6Config) -> Result<(), Error> {
        if self.ipv6.is_some() {
            return Err(Error::WrongState);
        }
        if self.config.mtu < 1280 || config.prefix > 128 {
            return Err(Error::Invalid);
        }
        if let Some(a) = config.address {
            if a == [0; 16]
                || a == LOOPBACK
                || a[0] == 255
                || mapped(a)
                || (link_local(a) && !self.raw_ip())
            {
                return Err(Error::Invalid);
            }
        }
        if let Some(g) = config.gateway {
            if g == [0; 16] || g == LOOPBACK || g[0] == 255 || mapped(g) {
                return Err(Error::Invalid);
            }
        }
        if self.raw_ip()
            && (config.prefix != 128 || config.gateway.is_some() || config.address.is_none())
        {
            return Err(Error::Invalid);
        }
        let raw = self.raw_ip();
        let ethernet: DeviceId<Bindings> = self.external_id();
        let lo: DeviceId<Bindings> = self.loopback.as_ref().unwrap().clone().into();
        if raw {
            self.link_local = config.address.filter(|a| link_local(*a)).unwrap_or([0; 16]);
        }
        if !raw {
            self.link_local = Mac::new(self.config.mac)
                .to_ipv6_link_local()
                .addr()
                .ipv6_bytes();
        }
        // DAD stays enabled on Ethernet. Loopback has no competing link peers.
        for (device, dad, solicitations, stable) in [
            (
                ethernet.clone(),
                if raw { None } else { Some(NonZeroU16::new(1).unwrap()) },
                if raw { None } else { NonZeroU8::new(3) },
                if raw { StableSlaacAddressConfiguration::Disabled } else {
                    StableSlaacAddressConfiguration::Enabled {
                        iid_generation: IidGenerationConfiguration::Opaque { idgen_retries: 3 },
                    }
                },
            ),
            (lo.clone(), None, None, StableSlaacAddressConfiguration::Disabled),
        ] {
            let enabled = device == lo || self.link;
            self.api()
                .device_ip::<Ipv6>()
                .update_configuration(
                    &device,
                    Ipv6DeviceConfigurationUpdate {
                        ip_config: IpDeviceConfigurationUpdate {
                            ip_enabled: Some(enabled),
                            dad_transmits: Some(dad),
                            ..Default::default()
                        },
                        max_router_solicitations: Some(solicitations),
                        slaac_config: SlaacConfigurationUpdate {
                            stable_address_configuration: Some(stable),
                            temporary_address_configuration: None,
                        },
                        ..Default::default()
                    },
                )
                .map_err(|_| Error::Invalid)?;
        }
        for (device, a, prefix) in [
            (ethernet.clone(), self.link_local, 64),
            (lo.clone(), LOOPBACK, 128),
        ] {
            if raw && device == ethernet {
                continue;
            }
            if device == lo && self.ipv6_loopback {
                continue;
            }
            self.api()
                .device_ip::<Ipv6>()
                .add_ip_addr_subnet(
                    &device,
                    AddrSubnet::new(Ipv6Addr::from_bytes(a), prefix).map_err(|_| Error::Invalid)?,
                )
                .map_err(|_| Error::AddressUnavailable)?;
        }
        if let Some(a) = config.address {
            let addr = Ipv6Addr::from_bytes(a);
            self.api()
                .device_ip::<Ipv6>()
                .add_ip_addr_subnet(
                    &ethernet,
                    AddrSubnet::new(addr, config.prefix).map_err(|_| Error::Invalid)?,
                )
                .map_err(|_| Error::AddressUnavailable)?;
            self.api()
                .device_ip::<Ipv6>()
                .add_ip_addr_subnet(&lo, AddrSubnet::new(addr, 128).unwrap())
                .map_err(|_| Error::AddressUnavailable)?;
        }
        self.ipv6_loopback = true;
        self.ipv6 = Some(config);
        self.set_routes6();
        Ok(())
    }
    /// What the routing table should hold: what was configured, then what's been discovered.
    pub(crate) fn set_routes6(&mut self) {
        let Some(config) = self.ipv6 else { return };
        let raw = self.raw_ip();
        let ethernet: DeviceId<Bindings> = self.external_id();
        let lo: DeviceId<Bindings> = self.loopback.as_ref().unwrap().clone().into();
        let mut routes = vec![
            route6(
                Subnet::new(Ipv6Addr::from_bytes(LOOPBACK), 128).unwrap(),
                lo.clone(),
                None,
                0,
            ),
            route6(
                Subnet::new(
                    Ipv6Addr::from_bytes([0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
                    64,
                )
                .unwrap(),
                ethernet.clone(),
                None,
                100,
            ),
        ];
        if raw {
            routes.truncate(1);
            routes.push(route6(
                Subnet::new(Ipv6Addr::from_bytes([0; 16]), 0).unwrap(),
                ethernet.clone(),
                None,
                100,
            ));
        }
        if let Some(a) = config.address {
            let addr = Ipv6Addr::from_bytes(a);
            routes.push(route6(
                Subnet::new(addr.mask(config.prefix), config.prefix).unwrap(),
                ethernet.clone(),
                None,
                100,
            ));
            routes.push(route6(Subnet::new(addr, 128).unwrap(), lo.clone(), None, 0));
        }
        // IPv6 is the first link's alone. While that link is avoided its routers are too, so programs fall back to IPv4
        // by the other link at once rather than leave by the one that is doing badly.
        let routers = self.avoid != Some(0);
        if let Some(g) = config.gateway.filter(|_| routers) {
            routes.push(route6(
                Subnet::new(Ipv6Addr::from_bytes([0; 16]), 0).unwrap(),
                ethernet.clone(),
                Some(SpecifiedAddr::new(Ipv6Addr::from_bytes(g)).unwrap()),
                100,
            ));
        }
        for &(subnet, gateway) in &self.discovered_routes {
            if routers || subnet.prefix() != 0 {
                routes.push(route6(subnet, ethernet.clone(), gateway, 200));
            }
        }
        self.tun_routes6(&mut routes, &lo);
        drop(ethernet);
        drop(lo);
        let table = self.api().routes::<Ipv6>().main_table_id();
        self.api().routes::<Ipv6>().set_routes(
            &table,
            routes
                .into_iter()
                .map(|r| r.with_generation(Generation::initial()))
                .collect(),
        );
        drop(table);
    }
    /// Takes in what NDP has found out. The core keeps its own lifetimes and says when something ends.
    pub(crate) fn apply_ipv6_events(&mut self) {
        let mut events = core::mem::take(&mut self.ipv6_events);
        self.bindings.take_ipv6_events(&mut events);
        let mut routes = false;
        for event in events.drain(..) {
            match event {
                Ipv6Event::AddRoute { subnet, gateway } => {
                    let entry = (subnet, gateway);
                    if !self.discovered_routes.contains(&entry)
                        && self.discovered_routes.len() < MAX_DISCOVERED_ROUTES
                    {
                        self.discovered_routes.push(entry);
                        routes = true;
                    }
                }
                Ipv6Event::RemoveRoute { subnet, gateway } => {
                    let before = self.discovered_routes.len();
                    self.discovered_routes.retain(|e| *e != (subnet, gateway));
                    routes |= self.discovered_routes.len() != before;
                }
                Ipv6Event::Assigned(address, _) => {
                    // SLAAC adds a link-local address of its own, beside the one from the MAC that's reported.
                    let manual = link_local(address)
                        || address == LOOPBACK
                        || self.ipv6.is_some_and(|c| c.address == Some(address));
                    if !manual
                        && !self.discovered_addresses.contains(&address)
                        && self.discovered_addresses.len() < MAX_DISCOVERED_ADDRESSES
                    {
                        self.discovered_addresses.push(address);
                        self.addresses_changed = true;
                    }
                }
                Ipv6Event::Removed { address, conflict } => {
                    let before = self.discovered_addresses.len();
                    self.discovered_addresses.retain(|a| *a != address);
                    let discovered = self.discovered_addresses.len() != before;
                    self.addresses_changed |= discovered;
                    // One lost to a conflict is replaced, or goes without. Those configured here can't be.
                    let manual = address == self.link_local
                        || self.ipv6.is_some_and(|c| c.address == Some(address));
                    self.dad_failed |= conflict && manual;
                    if discovered {
                        self.sockets_lost_address6(address);
                    }
                }
            }
        }
        self.ipv6_events = events;
        if routes {
            self.set_routes6();
        }
    }
    /// A socket using an address that has gone can't reach anyone, and won't be told otherwise.
    pub(crate) fn sockets_lost_address6(&mut self, address: [u8; 16]) {
        for i in 0..self.sockets.len() {
            let CoreSocket::V6(core) = self.sockets[i].core.clone() else { continue };
            let local = match self.api().tcp::<Ipv6>().get_info(&core) {
                SocketInfo::Bound(x) => x.addr.map(|a| a.addr().ipv6_bytes()),
                SocketInfo::Connection(x) => Some(x.local_addr.ip.addr().ipv6_bytes()),
                SocketInfo::Unbound(_) => None,
            };
            if local == Some(address) {
                self.force(i);
                self.sockets[i].error = Some(Error::NoRoute);
                self.all_changed = true;
            }
        }
    }
    /// Addresses from router advertisements, usable now. True if they've changed since this was last called with
    /// `changed` taken.
    pub fn discovered_ipv6_addresses(&self) -> &[[u8; 16]] {
        &self.discovered_addresses
    }
    pub fn take_ipv6_addresses_changed(&mut self) -> bool {
        core::mem::take(&mut self.addresses_changed)
    }
    /// Sticky diagnostic for an address configured here that the core reported a DAD or ongoing conflict for.
    pub fn ipv6_dad_failed(&self) -> bool {
        self.dad_failed
    }
    /// True only after DAD assigned every configured Ethernet address. A DAD
    /// conflict keeps this false; the caller must apply a bounded startup timeout.
    pub fn ipv6_ready(&mut self) -> bool {
        let Some(config) = self.ipv6 else {
            return false;
        };
        let link_local = self.link_local;
        let device = self.external_id();
        let mut link = self.raw_ip();
        let mut global = config.address.is_none();
        self.api()
            .device_ip::<Ipv6>()
            .for_each_assigned_ip_addr_subnet(&device, |a| {
                let a = a.addr().ipv6_bytes();
                link |= a == link_local;
                global |= config.address == Some(a);
            });
        link && global
    }
    pub fn ipv6_link_local(&self) -> Option<Endpoint6> {
        self.ipv6
            .filter(|_| self.link_local != [0; 16])
            .map(|_| Endpoint6 {
                address: self.link_local,
                port: 0,
                scope_id: 1,
            })
    }
    pub fn is_local_ip(&self, e: IpEndpoint) -> bool {
        match e {
            IpEndpoint::V4(e) => self.is_local(e.address),
            IpEndpoint::V6(e) => self.ipv6.is_some_and(|c| {
                e.address == LOOPBACK
                    || c.address == Some(e.address)
                    || self.discovered_addresses.contains(&e.address)
                    || self.tun_has6(e.address)
                    || (e.address == self.link_local && e.scope_id == 1)
            }),
        }
    }
    pub(crate) fn zone6(
        &self,
        e: Endpoint6,
    ) -> Result<Option<ZonedAddr<SpecifiedAddr<Ipv6Addr>, DeviceId<Bindings>>>, Error> {
        if self.ipv6.is_none() {
            return Err(Error::Unsupported);
        }
        if mapped(e.address) || e.address[0] == 255 {
            return Err(Error::Unsupported);
        }
        if e.address == [0; 16] {
            return if e.scope_id == 0 {
                Ok(None)
            } else {
                Err(Error::Invalid)
            };
        }
        let addr = SpecifiedAddr::new(Ipv6Addr::from_bytes(e.address)).unwrap();
        if link_local(e.address) {
            if e.scope_id != 1 {
                return Err(Error::Invalid);
            }
            Ok(Some(ZonedAddr::Zoned(
                AddrAndZone::new(addr, self.external_id()).ok_or(Error::Invalid)?,
            )))
        } else if e.scope_id != 0 {
            Err(Error::Invalid)
        } else {
            Ok(Some(ZonedAddr::Unzoned(addr)))
        }
    }
    pub(crate) fn bind6(&mut self, id: SocketId, address: Endpoint6) -> Result<(), Error> {
        let i = self.index(id)?;
        if self.sockets[i].mode != Mode::New {
            return Err(Error::WrongState);
        }
        if address.address != [0; 16] && !self.is_local_ip(IpEndpoint::V6(address)) {
            return Err(Error::AddressUnavailable);
        }
        let addr = self.zone6(address)?;
        let CoreSocket::V6(core) = self.sockets[i].core.clone() else {
            return Err(Error::Invalid);
        };
        self.api()
            .tcp::<Ipv6>()
            .bind(&core, addr, NonZeroU16::new(address.port))
            .map_err(bind_error)?;
        self.sockets[i].mode = Mode::Bound;
        Ok(())
    }
    pub(crate) fn connect6(&mut self, id: SocketId, remote: Endpoint6) -> Result<(), Error> {
        let i = self.index(id)?;
        if remote.port == 0 || remote.address == [0; 16] {
            return Err(Error::Invalid);
        }
        if !self.link && !self.is_local_ip(IpEndpoint::V6(remote)) {
            return Err(Error::NoRoute);
        }
        let addr = self.zone6(remote)?;
        if matches!(self.sockets[i].mode, Mode::Listening(_)) {
            return Err(Error::WrongState);
        }
        if self.sockets[i]
            .remote
            .is_some_and(|e| e != IpEndpoint::V6(remote))
        {
            return Err(Error::Invalid);
        }
        self.refresh(i);
        if let Some(e) = self.sockets[i].error {
            return Err(e);
        }
        if self.sockets[i].mode == Mode::Connected {
            return Ok(());
        }
        let CoreSocket::V6(core) = self.sockets[i].core.clone() else {
            return Err(Error::Invalid);
        };
        let result =
            self.api()
                .tcp::<Ipv6>()
                .connect(&core, addr, NonZeroU16::new(remote.port).unwrap());
        self.sockets[i].remote = Some(IpEndpoint::V6(remote));
        match result {
            Ok(()) | Err(ConnectError::Pending) => {
                self.sockets[i].mode = Mode::Connecting;
                Err(Error::WouldBlock)
            }
            Err(ConnectError::Completed) => {
                self.sockets[i].mode = Mode::Connected;
                self.attach_buffers(i);
                Ok(())
            }
            Err(e) => {
                let e = connect_error(e);
                self.sockets[i].error = Some(e);
                Err(e)
            }
        }
    }
    pub(crate) fn accept6(&mut self, id: SocketId) -> Result<(SocketId, IpEndpoint), Error> {
        let i = self.index(id)?;
        if !matches!(self.sockets[i].mode, Mode::Listening(_)) {
            return Err(Error::WrongState);
        }
        if self.accounted() >= MAX_SOCKETS {
            return Err(Error::NoResources);
        }
        let CoreSocket::V6(core) = self.sockets[i].core.clone() else {
            return Err(Error::Invalid);
        };
        // A retired passive child can remain in the upstream accept queue.
        // Drain closed entries within the listener's bounded backlog budget.
        let mut accepted = None;
        for _ in 0..MAX_BACKLOG {
            let (child, peer, buffers) =
                self.api()
                    .tcp::<Ipv6>()
                    .accept(&core)
                    .map_err(|e| match e {
                        AcceptError::WouldBlock => Error::WouldBlock,
                        _ => Error::WrongState,
                    })?;
            if self.api().tcp::<Ipv6>().get_tcp_info(&child).state == TcpSocketState::Close {
                self.api().tcp::<Ipv6>().close(child);
                if !self.link
                    && !self.is_local_ip(IpEndpoint::V6(Endpoint6 {
                        address: peer.ip.addr().ipv6_bytes(),
                        port: peer.port.get(),
                        scope_id: 1,
                    }))
                {
                    return Err(Error::NoRoute);
                }
                continue;
            }
            accepted = Some((child, peer, buffers));
            break;
        }
        let (child, peer, buffers) = accepted.ok_or(Error::WouldBlock)?;
        let address = peer.ip.addr().ipv6_bytes();
        let remote = IpEndpoint::V6(Endpoint6 {
            address,
            port: peer.port.get(),
            scope_id: if link_local(address) { 1 } else { 0 },
        });
        if !self.link && !self.is_local_ip(remote) {
            let cookie = child.socket_cookie().export_value();
            self.api()
                .tcp::<Ipv6>()
                .disconnect_bound(&IpSocketMatcher::<()>::Cookie(SocketCookieMatcher {
                    cookie,
                    invert: false,
                }));
            self.api().tcp::<Ipv6>().close(child);
            return Err(Error::NoRoute);
        }
        let child = self.allocate(
            CoreSocket::V6(child),
            SocketExtra::default(),
            Some(buffers),
            Mode::Connected,
            Some(remote),
        )?;
        Ok((child, remote))
    }
    pub(crate) fn local_addr6(&mut self, id: SocketId) -> Result<Endpoint6, Error> {
        let i = self.index(id)?;
        let CoreSocket::V6(core) = self.sockets[i].core.clone() else {
            return Err(Error::Invalid);
        };
        let (address, port) = match self.api().tcp::<Ipv6>().get_info(&core) {
            SocketInfo::Unbound(_) => ([0; 16], 0),
            SocketInfo::Bound(x) => (
                x.addr.map_or([0; 16], |a| a.addr().ipv6_bytes()),
                x.port.get(),
            ),
            SocketInfo::Connection(x) => {
                (x.local_addr.ip.addr().ipv6_bytes(), x.local_addr.port.get())
            }
        };
        Ok(Endpoint6 {
            address,
            port,
            scope_id: if link_local(address) { 1 } else { 0 },
        })
    }
}
/// Reject all fragments, including atomic fragments, before core can retain
/// them. Walk only well-sized extension headers within the declared payload.
pub(crate) fn valid_packet(p: &[u8]) -> bool {
    if p.len() < 40 || p[0] >> 4 != 6 {
        return false;
    }
    let len = u16::from_be_bytes([p[4], p[5]]) as usize;
    if len == 0 || 40 + len > p.len() {
        return false;
    }
    let end = 40 + len;
    let mut at = 40;
    let mut next = p[6];
    for _ in 0..16 {
        match next {
            44 => return false,
            0 | 43 | 60 | 51 => {
                if at + 2 > end {
                    return false;
                }
                let size = if next == 51 {
                    (p[at + 1] as usize + 2) * 4
                } else {
                    (p[at + 1] as usize + 1) * 8
                };
                if at + size > end {
                    return false;
                }
                next = p[at];
                at += size;
            }
            6 | 17 | 58 | 59 => return true,
            _ => return false,
        }
    }
    false
}
