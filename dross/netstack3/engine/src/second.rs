//! A second Ethernet link beside the first, as Wi-Fi beside wired. It carries IPv4 only.
//!
//! The default route goes out of the first link that is up and has an address and a router, so the first link is
//! preferred and the second takes over while the first is down. Each link also has a routing table of its own, chosen
//! by source address, so a connection keeps leaving by the link whose address it uses after the default moves.
use super::*;
use netstack3_base::{MarkMatchers, SubnetMatcher};
use netstack3_ip::{Rule, RuleAction, RuleMatcher, RoutingTableId, TrafficOriginMatcher};

pub(crate) type Table = RoutingTableId<Ipv4, DeviceId<Bindings>, Bindings>;

pub(crate) struct Second {
    pub(crate) device: EthernetDeviceId<Bindings>,
    pub(crate) config: Config,
    pub(crate) link: bool,
    /// One for each link, for traffic from its address.
    pub(crate) tables: [Table; 2],
}

/// Connections from one address to anywhere but this host, including passive children not yet accepted.
struct SourceFlows {
    address: [u8; 4],
    locals: [[u8; 4]; 2],
}
impl<C> netstack3_base::IpSocketPropertiesMatcher<C> for SourceFlows {
    fn matches_ip_socket<S: netstack3_base::IpSocketProperties<C>>(&self, socket: &S) -> bool {
        use netstack3_base::{
            AddressMatcher, AddressMatcherEither, AddressMatcherType, BoundAddressMatcherEither,
        };
        let v4 = |a, prefix| {
            BoundAddressMatcherEither::Bound(AddressMatcherEither::V4(AddressMatcher {
                matcher: AddressMatcherType::Subnet(SubnetMatcher(
                    Subnet::new(Ipv4Addr::new(a), prefix).unwrap(),
                )),
                invert: false,
            }))
        };
        if socket.dst_addr_matches(&BoundAddressMatcherEither::Unbound)
            || !socket.src_addr_matches(&v4(self.address, 32))
            || socket.dst_addr_matches(&v4([127, 0, 0, 0], 8))
        {
            return false;
        }
        !self.locals.iter().any(|&a| a != [0; 4] && socket.dst_addr_matches(&v4(a, 32)))
    }
}

/// One TCP connection's figures, for link health.
#[derive(Clone, Copy, Debug)]
pub struct TcpSample {
    pub socket: SocketId,
    pub link: usize,
    /// Its peer is on the link's own subnet, so its round trip is the link's alone.
    pub on_link: bool,
    pub retransmits: u64,
    pub segments: u64,
    /// The smoothed round trip, in nanoseconds.
    pub rtt: Option<u64>,
}

/// What one link is, for routing.
#[derive(Clone, Copy)]
pub(crate) struct Link {
    pub(crate) config: Config,
    pub(crate) up: bool,
}
impl Link {
    fn addressed(&self) -> bool {
        self.config.address != [0; 4]
    }
}

impl Engine {
    /// Adds the second link, down and without an address. Only beside a first Ethernet link.
    pub fn add_ethernet(&mut self, mac: [u8; 6], mtu: u32) -> Result<(), Error> {
        if self.second.is_some()
            || !matches!(self.external, Some(External::Ethernet(_)))
            || !(576..=2000).contains(&mtu)
            || (self.primary_present && mac == self.config.mac)
        {
            return Err(Error::Invalid);
        }
        let unicast = UnicastAddr::new(Mac::new(mac)).ok_or(Error::Invalid)?;
        let max_frame_size =
            MaxEthernetFrameSize::from_mtu(Mtu::new(mtu)).ok_or(Error::Invalid)?;
        let device = self.api().device::<EthernetLinkDevice>().add_device(
            Identifier(oscar_netstack3_native::SECOND_LINK),
            EthernetCreationProperties {
                mac: unicast,
                max_frame_size,
                tx_offload_spec: Default::default(),
            },
            RawMetric(200),
            DeviceState,
            TxAllocator,
        );
        let id: DeviceId<Bindings> = device.clone().into();
        if self
            .api()
            .device_ip::<Ipv4>()
            .update_configuration(
                &id,
                IpDeviceConfigurationUpdate { ip_enabled: Some(true), ..Default::default() }.into(),
            )
            .is_err()
        {
            drop(id);
            let _ = self.api().device::<EthernetLinkDevice>().remove_device(device);
            return Err(Error::Invalid);
        }
        drop(id);
        let tables = [self.api().routes::<Ipv4>().new_table(()), self.api().routes::<Ipv4>().new_table(())];
        self.second = Some(Second {
            device,
            config: Config { mac, address: [0; 4], prefix: 0, gateway: None, mtu },
            link: false,
            tables,
        });
        self.set_routes4();
        self.all_changed = true;
        Ok(())
    }
    pub fn links(&self) -> usize {
        1 + usize::from(self.second.is_some())
    }
    pub(crate) fn link_state(&self, link: usize) -> Link {
        match (link, &self.second) {
            (1, Some(s)) => Link { config: s.config, up: s.link },
            _ => Link { config: self.config, up: self.link },
        }
    }
    pub(crate) fn link_device(&self, link: usize) -> DeviceId<Bindings> {
        match (link, &self.second) {
            (1, Some(s)) => s.device.clone().into(),
            _ => self.external_id(),
        }
    }
    pub(crate) fn link_config_mut(&mut self, link: usize) -> &mut Config {
        match (link, &mut self.second) {
            (1, Some(s)) => &mut s.config,
            _ => &mut self.config,
        }
    }
    pub fn interface_on(&self, link: usize) -> Option<Interface> {
        (link < self.links()).then(|| {
            let l = self.link_state(link);
            Interface {
                mac: l.config.mac,
                up: l.up,
                mtu: l.config.mtu,
                address: l.config.address,
                prefix: l.config.prefix,
                gateway: l.config.gateway,
            }
        })
    }
    /// Whether some link that could carry it is up.
    pub(crate) fn reaches(&self, family: Family) -> bool {
        self.link || (family == Family::Ipv4 && self.second.as_ref().is_some_and(|s| s.link))
    }
    /// The link the default route leaves by: the first that is up with an address and a router. With no link up,
    /// the first link keeps its routes, as it did before there could be two.
    pub fn active_link(&self) -> Option<usize> {
        let links = [self.link_state(0), self.link_state(1)];
        let links = &links[..self.links()];
        if links.iter().any(|l| l.up && l.addressed()) {
            let usable = |k: &usize| links[*k].up && links[*k].addressed() && links[*k].config.gateway.is_some();
            (0..links.len()).filter(usable).find(|&k| Some(k) != self.avoid).or_else(|| (0..links.len()).find(usable))
        } else {
            (links[0].addressed() && links[0].config.gateway.is_some()).then_some(0)
        }
    }
    /// Moves new connections, the default route and DNS off `link` while the other link can take them, or back with
    /// None. Connections already made keep their link: each address has a table of its own.
    pub fn avoid_link(&mut self, link: Option<usize>) {
        if self.avoid != link {
            self.avoid = link;
            self.set_routes4();
            self.set_routes6();
        }
    }
    /// The figures of each IPv4 TCP connection from a link's address, for netd's link health: what is already known
    /// about a link, at no cost on the wire.
    pub fn tcp_samples(&mut self, out: &mut Vec<TcpSample>) {
        out.clear();
        let links: Vec<Link> = (0..self.links()).map(|k| self.link_state(k)).collect();
        for i in 0..self.sockets.len() {
            let CoreSocket::V4(core) = self.sockets[i].core.clone() else { continue };
            let SocketInfo::Connection(c) = self.api().tcp::<Ipv4>().get_info(&core) else { continue };
            let (local, remote) = (c.local_addr.ip.addr().ipv4_bytes(), c.remote_addr.ip.addr().ipv4_bytes());
            let Some(link) = links.iter().position(|l| l.addressed() && l.config.address == local) else { continue };
            let mask = |a: [u8; 4]| u32::from_be_bytes(a) & (!0u32).checked_shl(32 - links[link].config.prefix as u32).unwrap_or(0);
            let info = self.api().tcp::<Ipv4>().get_tcp_info(&core);
            if out.try_reserve(1).is_err() {
                return;
            }
            out.push(TcpSample {
                socket: self.sockets[i].id,
                link,
                on_link: mask(remote) == mask(local),
                retransmits: info.retransmits,
                segments: info.segs_out,
                rtt: info.rtt.map(|d| d.as_nanos() as u64),
            });
        }
    }
    /// A link's address and router, for a probe from one to the other, while it is up with both.
    pub fn probe_target(&self, link: usize) -> Option<([u8; 4], [u8; 4])> {
        if link >= self.links() {
            return None;
        }
        let l = self.link_state(link);
        (l.up && l.addressed()).then_some(())?;
        Some((l.config.address, l.config.gateway?))
    }
    /// The link whose settings, DNS among them, apply now: the default route's, else the first up with an address.
    pub fn preferred_link(&self) -> Option<usize> {
        self.active_link().or_else(|| {
            (0..self.links()).find(|&k| {
                let l = self.link_state(k);
                l.up && l.addressed()
            })
        })
    }
    /// Routes for one link: its subnet, and its router as a default.
    pub(crate) fn link_routes(&self, link: usize, default: bool, metric: u32) -> Vec<Entry<Ipv4Addr, DeviceId<Bindings>>> {
        let l = self.link_state(link);
        let mut routes = Vec::new();
        if !l.addressed() {
            return routes;
        }
        let device = self.link_device(link);
        let address = Ipv4Addr::new(l.config.address);
        routes.push(route(
            if link == 0 && self.raw_ip() {
                Subnet::new(Ipv4Addr::new([0; 4]), 0).unwrap()
            } else {
                Subnet::new(address.mask(l.config.prefix), l.config.prefix).unwrap()
            },
            device.clone(),
            None,
            metric,
        ));
        if link != 0 || !self.raw_ip() {
            // Send application multicast directly on the selected Ethernet link.
            routes.push(route(Subnet::new(Ipv4Addr::new([224, 0, 0, 0]), 4).unwrap(), device.clone(), None, metric));
        }
        if default {
            if let Some(gateway) = l.config.gateway.and_then(|g| SpecifiedAddr::new(Ipv4Addr::new(g))) {
                routes.push(route(Subnet::new(Ipv4Addr::new([0; 4]), 0).unwrap(), device, Some(gateway), metric));
            }
        }
        routes
    }
    /// With two links: a table per link, and rules choosing it by source address before the main table.
    pub(crate) fn set_link_tables(&mut self) {
        let Some(second) = self.second.as_ref() else {
            return;
        };
        let tables = second.tables.clone();
        let mut rules = Vec::new();
        for (link, table) in tables.iter().enumerate() {
            let routes = self.link_routes(link, true, 100);
            self.api().routes::<Ipv4>().set_routes(
                table,
                routes.into_iter().map(|e| e.with_generation(Generation::initial())).collect(),
            );
            let address = self.link_state(link).config.address;
            if address != [0; 4] {
                rules.push(Rule {
                    matcher: RuleMatcher {
                        source_address_matcher: Some(SubnetMatcher(
                            Subnet::new(Ipv4Addr::new(address), 32).unwrap(),
                        )),
                        traffic_origin_matcher: Some(TrafficOriginMatcher::Local { bound_device_matcher: None }),
                        mark_matchers: MarkMatchers::default(),
                    },
                    action: RuleAction::Lookup(table.clone()),
                });
            }
        }
        let main = self.api().routes::<Ipv4>().main_table_id();
        rules.push(Rule { matcher: RuleMatcher::match_all_packets(), action: RuleAction::Lookup(main) });
        self.api().routes::<Ipv4>().set_rules(rules);
    }
    /// Stops connections from one link's address to other hosts, as its link has gone down.
    pub(crate) fn link_lost(&mut self, address: [u8; 4]) {
        if address == [0; 4] {
            return;
        }
        let flows = SourceFlows {
            address,
            locals: [self.config.address, self.second.as_ref().map_or([0; 4], |s| s.config.address)],
        };
        self.api().tcp::<Ipv4>().disconnect_bound(&flows);
        for i in 0..self.sockets.len() {
            let CoreSocket::V4(core) = self.sockets[i].core.clone() else { continue };
            let local = match self.api().tcp::<Ipv4>().get_info(&core) {
                SocketInfo::Bound(x) => x.addr.map(|a| a.addr().ipv4_bytes()),
                SocketInfo::Connection(x) => Some(x.local_addr.ip.addr().ipv4_bytes()),
                SocketInfo::Unbound(_) => None,
            };
            if local == Some(address) && self.sockets[i].remote.is_some_and(|r| !self.is_local_ip(r)) {
                self.force(i);
                self.sockets[i].error = Some(Error::NoRoute);
            }
        }
        self.udp_link_lost(address);
    }
    pub(crate) fn set_second_link(&mut self, up: bool) {
        let Some(second) = self.second.as_mut() else {
            return;
        };
        let was = core::mem::replace(&mut second.link, up);
        let address = second.config.address;
        self.all_changed = true;
        if was && !up {
            self.link_lost(address);
        }
        if !up {
            // After the resets for what it stopped, which have nowhere to go.
            self.bindings.clear_output_on(1);
        }
        if was != up {
            self.set_routes4();
        }
    }
    pub(crate) fn remove_second(&mut self) {
        let Some(second) = self.second.take() else {
            return;
        };
        let main = self.api().routes::<Ipv4>().main_table_id();
        self.api()
            .routes::<Ipv4>()
            .set_rules(vec![Rule { matcher: RuleMatcher::match_all_packets(), action: RuleAction::Lookup(main) }]);
        for table in second.tables {
            self.api().routes::<Ipv4>().set_routes(&table, Vec::new());
            let _ = self.api().routes::<Ipv4>().remove_table(table);
        }
        let _ = self.api().device::<EthernetLinkDevice>().remove_device(second.device);
    }
}
