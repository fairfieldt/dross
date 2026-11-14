use crate::{ethernet::Ethernet, ip_link::IpLink, seed::Seed, transport::Transport};
use alloc::vec::Vec;
use dross_rt::{
    Error, Handle,
    deadline::Deadline,
    owned::{self, EventQueue, Message, OwnedHandle},
    sys,
};
use oscar_netstack3_engine::{Engine, Error as NetError, IpEndpoint, SocketId};

pub const MAX_CONNECTIONS: usize = 1024;
/// A provider whose clients get resolver factories rather than network ones.
pub const RESOLVE: u32 = 5;
/// Resolver factories at once: one per program with network reach, as the launcher starts them.
pub const MAX_RESOLVERS: usize = 64;
pub const CHANNEL_RIGHTS: u32 = dross_abi::rights::READ
    | dross_abi::rights::WRITE
    | dross_abi::rights::WAIT
    | dross_abi::rights::TRANSFER;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    New,
    Stream,
    Listen,
    /// UDP, which has no port until it is bound or sends.
    DatagramNew,
    Datagram,
    /// ICMP echo, which has no identifier until it is bound or sends.
    EchoNew,
    Echo,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Legacy(Phase),
    Stream { rights: u32 },
    Listener { rights: u32, accepted: u32 },
    Datagram { rights: u32 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Snapshot {
    pub signals: u32,
    pub error: i32,
    pub local: Option<IpEndpoint>,
    pub peer: Option<IpEndpoint>,
}
pub struct Connection {
    pub endpoint: OwnedHandle,
    pub socket: SocketId,
    pub role: Role,
    pub reply: Option<Message>,
    pub error: Option<NetError>,
    pub connecting: bool,
    pub connect_deadline: Option<u64>,
    pub revision: u64,
    pub snapshot: Snapshot,
    pub observer: Option<crate::native::Observer>,
    pub dead: bool,
    pub engine_alive: bool,
    pub retire_after_reply: bool,
    pub last_id: u64,
    pub wait: Option<crate::wait::Registration>,
    /// Its channel may hold a request. Set by its event and cleared when it holds none: an armed registration
    /// fires at once if there is one already, so asking only then misses nothing and costs no system call per wake.
    pub readable: bool,
    /// What its client's channel was last told, for a socket that publishes it.
    pub published: Option<u64>,
    /// Where it is in `Connections`.
    pub slot: u32,
}
/// Clients by slot, so that an event or a changed socket finds its connection with no search, and a wake only goes over
/// the connections it has to do with.
pub struct Connections {
    slots: Vec<Option<Connection>>,
    free: Vec<u32>,
    live: usize,
    /// In order of socket.
    sockets: Vec<(SocketId, u32)>,
    /// To look at next, and which those are.
    pub active: Vec<u32>,
    is_active: Vec<bool>,
    /// To register again before waiting, and which those are.
    pub waiting: Vec<u32>,
    is_waiting: Vec<bool>,
}
impl Connections {
    fn new() -> Result<Self, Error> {
        fn reserved<T>() -> Result<Vec<T>, Error> {
            let mut v = Vec::new();
            v.try_reserve_exact(MAX_CONNECTIONS)
                .map_err(|_| Error::NoMemory)?;
            Ok(v)
        }
        Ok(Self {
            slots: reserved()?,
            free: reserved()?,
            live: 0,
            sockets: reserved()?,
            active: reserved()?,
            is_active: reserved()?,
            waiting: reserved()?,
            is_waiting: reserved()?,
        })
    }
    pub fn len(&self) -> usize {
        self.live
    }
    /// DIAGNOSTIC: every live connection.
    pub fn each(&self, mut f: impl FnMut(&Connection)) {
        for c in self.slots.iter().flatten() {
            f(c);
        }
    }
    pub fn is_empty(&self) -> bool {
        self.live == 0
    }
    /// The event key of the next connection added.
    pub fn next_key(&self) -> u64 {
        u64::from(self.free.last().copied().unwrap_or(self.slots.len() as u32)) + 1
    }
    fn add(&mut self, mut connection: Connection) -> u32 {
        let slot = self.next_key() as u32 - 1;
        connection.slot = slot;
        let at = self.sockets.partition_point(|s| s.0 < connection.socket);
        self.sockets.insert(at, (connection.socket, slot));
        if self.free.pop().is_some() {
            self.slots[slot as usize] = Some(connection);
        } else {
            self.slots.push(Some(connection));
            self.is_active.push(false);
            self.is_waiting.push(false);
        }
        self.live += 1;
        self.touch(slot);
        slot
    }
    pub fn get_mut(&mut self, slot: u32) -> Option<&mut Connection> {
        self.slots.get_mut(slot as usize)?.as_mut()
    }
    /// While it is being dealt with, which can add others. Goes back with `put` or `remove`.
    pub fn take(&mut self, slot: u32) -> Option<Connection> {
        let connection = self.slots.get_mut(slot as usize)?.take()?;
        self.live -= 1;
        Some(connection)
    }
    pub fn put(&mut self, slot: u32, connection: Connection) {
        self.slots[slot as usize] = Some(connection);
        self.live += 1;
    }
    pub fn remove(&mut self, slot: u32, socket: SocketId) {
        if let Ok(at) = self.sockets.binary_search_by_key(&socket, |s| s.0) {
            self.sockets.remove(at);
        }
        self.free.push(slot);
    }
    pub fn touch(&mut self, slot: u32) {
        if let Some(flag) = self.is_active.get_mut(slot as usize) {
            if !*flag {
                *flag = true;
                self.active.push(slot);
            }
        }
    }
    pub fn untouch(&mut self, slot: u32) {
        self.is_active[slot as usize] = false;
    }
    pub fn needs_wait(&mut self, slot: u32) {
        if !self.is_waiting[slot as usize] {
            self.is_waiting[slot as usize] = true;
            self.waiting.push(slot);
        }
    }
    pub fn waited(&mut self, slot: u32) {
        self.is_waiting[slot as usize] = false;
    }
    fn touch_socket(&mut self, socket: SocketId) {
        if let Ok(at) = self.sockets.binary_search_by_key(&socket, |s| s.0) {
            self.touch(self.sockets[at].1);
        }
    }
    fn touch_all(&mut self) {
        for slot in 0..self.slots.len() as u32 {
            if self.slots[slot as usize].is_some() {
                self.touch(slot);
            }
        }
    }
}
impl Connection {
    pub fn new(
        endpoint: OwnedHandle,
        socket: SocketId,
        role: Role,
        wait: crate::wait::Registration,
    ) -> Self {
        Self {
            endpoint,
            socket,
            role,
            reply: None,
            error: None,
            connecting: false,
            connect_deadline: None,
            revision: 1,
            snapshot: Snapshot::default(),
            observer: None,
            dead: false,
            engine_alive: true,
            retire_after_reply: false,
            last_id: 0,
            wait: Some(wait),
            readable: true,
            published: None,
            slot: 0,
        }
    }
    pub fn refresh(&mut self, engine: &mut Engine) {
        if !self.engine_alive {
            return;
        }
        let readiness = match engine.readiness(self.socket) {
            Ok(r) => r,
            Err(_) => {
                self.dead = true;
                return;
            }
        };
        if readiness.error {
            if let Ok(Some(e)) = engine.peek_error(self.socket) {
                if self.error.is_none() {
                    self.error = Some(e);
                }
            }
        }
        if readiness.connected || readiness.error || readiness.hangup {
            self.connecting = false;
            self.connect_deadline = None;
        }
        let mut signals = 0;
        if matches!(
            self.role,
            Role::Listener { .. } | Role::Legacy(Phase::Listen)
        ) {
            if readiness.accept {
                signals |= 8
            }
        } else {
            if readiness.readable {
                signals |= 1
            }
            if readiness.writable {
                signals |= 2
            }
            if readiness.connected && !matches!(self.role, Role::Datagram { .. }) {
                signals |= 4
            }
        }
        if readiness.hangup {
            signals |= 16
        }
        if self.error.is_some() {
            signals |= 32
        }
        let snapshot = Snapshot {
            signals,
            error: self.error.map(crate::native::status).unwrap_or(0),
            local: engine.local_addr_ip(self.socket).ok(),
            peer: engine.peer_addr_ip(self.socket).ok(),
        };
        if snapshot != self.snapshot {
            self.snapshot = snapshot;
            match self.revision.checked_add(1) {
                Some(r) => self.revision = r,
                None => self.dead = true,
            }
        }
    }
    pub fn expire_connect(&mut self, engine: &mut Engine, now: u64) {
        if self.connecting && self.connect_deadline.is_some_and(|d| now >= d) {
            self.refresh(engine);
            if !self.connecting {
                return;
            }
            self.error = Some(NetError::TimedOut);
            let _ = engine.abort(self.socket);
            self.engine_alive = false;
            self.connecting = false;
            self.connect_deadline = None;
            self.snapshot.signals = 16 | 32;
            self.snapshot.error = crate::native::status(NetError::TimedOut);
            match self.revision.checked_add(1) {
                Some(r) => self.revision = r,
                None => self.dead = true,
            }
        }
    }
    pub fn flush_reply(&mut self) -> bool {
        if let Some(m) = self.reply.take() {
            match owned::try_send(self.endpoint.as_handle(), m) {
                Ok(()) => {}
                Err(e) if e.error == Error::ShouldWait => {
                    self.reply = Some(e.message);
                    return false;
                }
                Err(_) => {
                    self.dead = true;
                    return false;
                }
            }
        }
        if self.retire_after_reply {
            self.dead = true;
            return false;
        }
        true
    }
}
pub struct Factory {
    pub endpoint: OwnedHandle,
    pub rights: u32,
    pub reply: Option<Message>,
    pub last_id: u64,
    pub dead: bool,
    pub wait: Option<crate::wait::Registration>,
}
/// The broker's control channel for one of this daemon's services.
pub struct Provider {
    pub endpoint: OwnedHandle,
    pub rights: u32,
    pub wait: Option<crate::wait::Registration>,
}
pub struct Daemon {
    pub engine: Engine,
    /// The first link has a wired driver behind it, rather than being loopback alone.
    pub wired: bool,
    pub connections: Connections,
    /// Slots of those with a connection deadline.
    pub connecting: Vec<u32>,
    pub factories: Vec<Factory>,
    pub providers: Vec<Provider>,
    pub resolver: Option<oscar_resolver::Resolver>,
    /// Resolver factories: the seed's `native/resolver`, and one for each client of the broker's `net/resolve`.
    pub resolvers: Vec<Factory>,
    pub queries: Vec<crate::query::Query>,
    /// Links added at run time and their configuration channels (LINKS.md).
    pub links: crate::links::Links,
    pub next_observer: u64,
    pub processing: bool,
    // Last field: endpoint registrations drop before this owned queue.
    pub queue: EventQueue,
}
impl Daemon {
    pub fn admit(&mut self, connection: Connection) -> Result<(), Error> {
        if self.connections.len() + usize::from(self.processing) >= MAX_CONNECTIONS {
            return Err(Error::NoResources);
        }
        if connection.wait.is_none() {
            return Err(Error::InvalidArgs);
        }
        let connecting = connection.connect_deadline.is_some();
        let slot = self.connections.add(connection);
        if connecting {
            self.connecting.push(slot);
        }
        Ok(())
    }
    /// Marks the connections that have changed by themselves, as opposed to by what they asked for.
    fn look_at_changes(&mut self, sockets: &mut Vec<SocketId>) {
        if self.engine.take_changed(sockets) {
            self.connections.touch_all();
        }
        for socket in sockets.drain(..) {
            self.connections.touch_socket(socket);
        }
        let now = sys::clock();
        let mut at = 0;
        while at < self.connecting.len() {
            let slot = self.connecting[at];
            match self.connections.get_mut(slot) {
                Some(c) if c.connect_deadline.is_some() => {
                    let revision = c.revision;
                    c.expire_connect(&mut self.engine, now);
                    if c.revision != revision {
                        self.connections.touch(slot);
                    }
                    at += 1;
                }
                _ => {
                    self.connecting.swap_remove(at);
                }
            }
        }
    }
    pub fn observer_id(&mut self) -> Result<u64, Error> {
        let id = self.next_observer;
        self.next_observer = self
            .next_observer
            .checked_add(1)
            .ok_or(Error::NoResources)?;
        Ok(id)
    }
}
pub fn message_with_space(length: usize) -> Result<Message, Error> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| Error::NoMemory)?;
    bytes.resize(length, 0);
    Message::try_from_bytes(&bytes)
}
pub(crate) fn ipv4(s: &str) -> Result<[u8; 4], Error> {
    let mut result = [0; 4];
    let mut parts = s.split('.');
    for v in &mut result {
        *v = parts
            .next()
            .ok_or(Error::InvalidArgs)?
            .parse()
            .map_err(|_| Error::InvalidArgs)?;
    }
    if parts.next().is_some() {
        return Err(Error::InvalidArgs);
    }
    Ok(result)
}
fn ipv6(s: &str) -> Result<[u8; 16], Error> {
    s.parse::<core::net::Ipv6Addr>()
        .map(|ip| ip.octets())
        .map_err(|_| Error::InvalidArgs)
}
pub fn run(boot: Handle) -> Result<(), Error> {
    let mut seed = Seed::read(boot)?;
    let ethernet = seed.take("ethernet");
    let ip_link = seed.take("ip-link");
    // An optional second Ethernet link with settings of its own, as Wi-Fi beside wired.
    let ethernet2 = seed.take("ethernet2");
    if (ethernet2.is_some() && ip_link.is_some())
        || (ethernet2.is_none() && crate::second::Settings::named(&seed))
    {
        return Err(Error::InvalidArgs);
    }
    let mut second = match ethernet2 {
        Some(channel) => Some(crate::second::Second::new(channel, crate::second::Settings::read(&seed)?)),
        None => None,
    };
    let ready = seed.take("ready").ok_or(Error::BadHandle)?;
    let mut legacy = seed.take("service");
    let dhcp = seed.value("dhcp") == Some("1");
    if ethernet.is_some() && ip_link.is_some() {
        return Err(Error::InvalidArgs);
    }
    let ethernet = match ethernet.map(Ethernet::new).transpose() {
        Ok(nic) => nic,
        // USBD closes its endpoint when an undocked Deck has no NIC. Local
        // sockets must outlive that absence; malformed OETH still fails closed.
        Err(Error::PeerClosed) => {
            sys::log(if second.is_some() {
                "netd: no Ethernet driver; local sockets until link 2 comes"
            } else {
                "netd: no Ethernet driver; local sockets only"
            });
            None
        }
        Err(error) => return Err(error),
    };
    let (mut engine, mut nic, mut manager) = match (ethernet, ip_link) {
        (Some(nic), None) => {
            // `dhcp 1`: the address comes from a server for as long as the service runs. `gateway` still overrides the router.
            if dhcp && seed.value("ip").is_some() {
                return Err(Error::InvalidArgs);
            }
            let address = ipv4(seed.value("ip").unwrap_or("10.0.2.15"))?;
            let prefix = seed
                .value("prefix")
                .unwrap_or("24")
                .parse::<u8>()
                .map_err(|_| Error::InvalidArgs)?;
            if prefix > 32 {
                return Err(Error::InvalidArgs);
            }
            let gateway = seed
                .value("gateway")
                .or_else(|| {
                    if seed.value("ip").is_none() && !dhcp {
                        Some("10.0.2.2")
                    } else {
                        None
                    }
                })
                .map(ipv4)
                .transpose()?;
            let manager = dhcp.then(|| {
                let renew = seed.value("dhcp-renew-s").and_then(|s| s.parse::<u32>().ok());
                crate::address::Manager::new(nic.info.mac, gateway, renew, 0)
            });
            let mut engine = if dhcp {
                Engine::without_address(nic.info.mac, nic.info.mtu as u32, sys::clock())
            } else {
                Engine::new(
                    oscar_netstack3_engine::Config {
                        mac: nic.info.mac,
                        address,
                        prefix,
                        gateway,
                        mtu: nic.info.mtu as u32,
                    },
                    sys::clock(),
                )
            }
            .map_err(|_| Error::NoResources)?;
            let address6 = seed.value("ip6").map(ipv6).transpose()?;
            let prefix6 = seed
                .value("prefix6")
                .unwrap_or("64")
                .parse::<u8>()
                .map_err(|_| Error::InvalidArgs)?;
            if prefix6 > 128 {
                return Err(Error::InvalidArgs);
            }
            let gateway6 = seed.value("gateway6").map(ipv6).transpose()?;
            engine
                .configure_ipv6(oscar_netstack3_engine::Ipv6Config {
                    address: address6,
                    prefix: prefix6,
                    gateway: gateway6,
                })
                .map_err(|_| Error::InvalidArgs)?;
            engine.set_link(nic.info.link.up);
            (engine, Transport::Ethernet(nic), manager)
        }
        (None, Some(channel)) => {
            let nic = IpLink::new(channel)?;
            let address = seed.value("ip").map(ipv4).transpose()?;
            let address6 = seed.value("ip6").map(ipv6).transpose()?;
            if dhcp || seed.value("gateway").is_some()
                || seed.value("gateway6").is_some()
                || seed.value("prefix").is_some_and(|s| s != "32")
                || seed.value("prefix6").is_some_and(|s| s != "128")
                || (address.is_some() && !nic.info().supports(4))
                || (address6.is_some() && !nic.info().supports(6))
            {
                return Err(Error::InvalidArgs);
            }
            let mut engine = Engine::new_ip(
                oscar_netstack3_engine::IpConfig {
                    address,
                    address6,
                    mtu: nic.info().mtu,
                },
                sys::clock(),
            )
            .map_err(|_| Error::InvalidArgs)?;
            engine.set_link(nic.info().up);
            (engine, Transport::Ip(nic), None)
        }
        (None, None) => (
            Engine::loopback(sys::clock()).map_err(|_| Error::NoResources)?,
            Transport::Loopback,
            None,
        ),
        _ => return Err(Error::InvalidArgs),
    };
    // Every connection subscribes, and factories, providers and queries (two each, up to MAX_JOBS) besides.
    let queue = EventQueue::create(MAX_CONNECTIONS + 256 + MAX_RESOLVERS)?;
    if matches!(&nic, Transport::Ethernet(_)) {
        startup(&mut engine, &mut nic, manager.as_mut(), &queue)?;
    }
    let connections = Connections::new()?;
    let mut connecting = Vec::new();
    connecting
        .try_reserve_exact(MAX_CONNECTIONS)
        .map_err(|_| Error::NoMemory)?;
    let mut factories = Vec::new();
    for (name, rights) in [
        ("native/connect", 1),
        ("native/listen", 2),
        ("native/network", 3),
        ("native/datagram", 4),
    ] {
        if let Some(endpoint) = seed.take(name) {
            let wait = crate::wait::Registration::new(
                queue.as_handle().as_raw(),
                endpoint.as_handle(),
                dross_abi::event::READABLE | dross_abi::event::PEER_CLOSED,
            )?;
            factories.try_reserve(1).map_err(|_| Error::NoMemory)?;
            factories.push(Factory {
                endpoint,
                rights,
                reply: None,
                last_id: 0,
                dead: false,
                wait: Some(wait),
            });
        }
    }
    // `services`: an admin connection to the broker. Each client it sends gets a factory of its own.
    let mut providers = Vec::new();
    if let Some(admin) = seed.take("services") {
        let mut admin = dross_rt::protocol::directory::Client::new(admin);
        use dross_rt::protocol::schema::{PROTOCOL_NETWORK, PROTOCOL_RESOLVER};
        // net/resolve: name lookups through netd's resolver, so every program with network reach finds the same names
        // (tailnet names through MagicDNS among them) with no DNS or proxy settings of its own.
        for (name, rights, protocol) in [
            ("net/connect", 1, PROTOCOL_NETWORK),
            ("net/listen", 2, PROTOCOL_NETWORK),
            ("net/network", 3, PROTOCOL_NETWORK),
            ("net/datagram", 4, PROTOCOL_NETWORK),
            ("net/resolve", RESOLVE, PROTOCOL_RESOLVER),
        ] {
            let (ours, theirs) = dross_rt::owned::Channel::pair()?;
            let ours = ours.into_untyped();
            admin
                .register(
                    name,
                    protocol,
                    dross_rt::protocol::directory::ENDPOINT_RIGHTS,
                    theirs.into_untyped(),
                    Deadline::from_now(dross_rt::deadline::Duration::from_secs(10)),
                )
                .map_err(|_| Error::NoResources)?;
            let wait = crate::wait::Registration::new(
                queue.as_handle().as_raw(),
                ours.as_handle(),
                dross_abi::event::READABLE | dross_abi::event::PEER_CLOSED,
            )?;
            providers.try_reserve(1).map_err(|_| Error::NoMemory)?;
            providers.push(Provider {
                endpoint: ours,
                rights,
                wait: Some(wait),
            });
        }
    }
    let resolver_endpoint = seed.take("native/resolver");
    let mut dns = Dns {
        configured: [dns_server(&seed, "dns-server")?, dns_server(&seed, "dns-server2")?],
        current: None,
    };
    dns.current = dns.configured[0];
    let resolver = if resolver_endpoint.is_some() || !providers.is_empty() {
        Some(match dns.configured[0] {
            Some(server) => oscar_resolver::Resolver::new(server).map_err(|_| Error::InvalidArgs)?,
            // Lookups wait for a link with a server, from its configuration or its lease.
            None if dhcp || seed.value("dhcp2") == Some("1") || dns.configured[1].is_some() => {
                oscar_resolver::Resolver::without_server().map_err(|_| Error::NoMemory)?
            }
            None if resolver_endpoint.is_some() => return Err(Error::InvalidArgs),
            // net/resolve alone: lookups wait for a server, as with a lease.
            None => oscar_resolver::Resolver::without_server().map_err(|_| Error::NoMemory)?,
        })
    } else {
        None
    };
    let mut resolvers = Vec::new();
    resolvers.try_reserve_exact(MAX_RESOLVERS).map_err(|_| Error::NoMemory)?;
    let resolver_factory = resolver_endpoint
        .map(|endpoint| {
            let wait = crate::wait::Registration::new(
                queue.as_handle().as_raw(),
                endpoint.as_handle(),
                dross_abi::event::READABLE | dross_abi::event::PEER_CLOSED,
            )?;
            Ok::<_, Error>(Factory {
                endpoint,
                rights: 1,
                reply: None,
                last_id: 0,
                dead: false,
                wait: Some(wait),
            })
        })
        .transpose()?;
    let mut queries = Vec::new();
    queries
        .try_reserve_exact(oscar_resolver::MAX_JOBS)
        .map_err(|_| Error::NoMemory)?;
    if legacy.is_none()
        && factories.is_empty()
        && providers.is_empty()
        && resolver_factory.is_none()
    {
        return Err(Error::BadHandle);
    }
    if let Some(f) = resolver_factory {
        resolvers.push(f);
    }
    if seed.remaining() != 0 {
        return Err(Error::AccessDenied);
    }
    drop(seed);
    let mut daemon = Daemon {
        wired: matches!(&nic, Transport::Ethernet(_)),
        engine,
        connections,
        connecting,
        factories,
        providers,
        resolver,
        resolvers,
        queries,
        links: Default::default(),
        next_observer: 1,
        processing: false,
        queue,
    };
    let mut legacy_wait = None;
    let mut nic_wait = None;
    // What fired, and what to arm again.
    let mut delivered: Vec<u64> = Vec::new();
    delivered
        .try_reserve_exact(dross_abi::EVENT_BATCH_LIMIT)
        .map_err(|_| Error::NoMemory)?;
    let mut rearm: Vec<u64> = Vec::new();
    rearm
        .try_reserve_exact(dross_abi::EVENT_BATCH_LIMIT)
        .map_err(|_| Error::NoMemory)?;
    if let Some(root) = &legacy {
        crate::wait::Registration::update(
            &mut legacy_wait,
            daemon.queue.as_handle().as_raw(),
            root.as_handle(),
            dross_abi::event::READABLE | dross_abi::event::PEER_CLOSED,
            &[],
            &mut rearm,
        )?;
    }
    nic.wait(
        &mut nic_wait,
        daemon.queue.as_handle().as_raw(),
        &[],
        &mut rearm,
    )?;
    sys::channel_write(ready.as_handle().as_raw(), b"ready", &[])?;
    drop(ready);
    sys::log("netd: Netstack3 ready");
    let mut reported_dad_failure = false;
    let mut health = crate::health::Health::default();
    // Whether anything may have changed since the stack was last looked at. All that a wake for a request that changes
    // nothing has to do is answer it.
    let mut changed = true;
    let mut deadline = u64::MAX;
    let mut taken = [dross_abi::event::Event::default(); dross_abi::EVENT_BATCH_LIMIT];
    let mut taken_count = 0;
    let mut batch: Vec<u32> = Vec::new();
    batch
        .try_reserve_exact(MAX_CONNECTIONS)
        .map_err(|_| Error::NoMemory)?;
    let mut sockets: Vec<SocketId> = Vec::new();
    sockets
        .try_reserve_exact(MAX_CONNECTIONS)
        .map_err(|_| Error::NoMemory)?;
    loop {
        let mut client_events = 0;
        for event in &taken[..taken_count] {
            if event.key != 0 {
                let slot = (event.key - 1) as u32;
                if let Some(c) = daemon.connections.get_mut(slot) {
                    if c.wait
                        .as_ref()
                        .is_some_and(|wait| wait.id() == event.subscription)
                    {
                        c.readable = true;
                    }
                }
                daemon.connections.touch(slot);
                client_events += 1;
            }
        }
        let full = changed
            || client_events == 0
            || client_events != taken_count
            || sys::clock() >= deadline;
        changed = false;
        let mut more = false;
        crate::diag::report(&daemon);
        if full {
            more |= nic.service(&mut daemon.engine, manager.as_mut())?;
            if let (Some(manager), Transport::Ethernet(ethernet)) = (manager.as_mut(), &mut nic) {
                manager.poll(&mut daemon.engine, ethernet)?;
            }
            if let Some(second) = &mut second {
                more |= second.service(&mut daemon.engine);
            }
            more |= crate::links::service(&mut daemon);
            health.service(&mut daemon.engine, sys::clock());
            if let Some(resolver) = &mut daemon.resolver {
                dns.update(
                    resolver,
                    &daemon.engine,
                    [manager.as_ref(), second.as_ref().and_then(|s| s.manager.as_ref())],
                );
            }
            let progress = daemon.engine.pump(sys::clock());
            if progress.failed {
                return Err(Error::NoResources);
            }
            more |= progress.more_work;
            log_ipv6_addresses(&mut daemon.engine);
            if let Some(resolver) = &mut daemon.resolver {
                more |= resolver.pump(sys::clock(), &mut daemon.engine);
            }
            if let Some(root) = legacy.as_ref() {
                for batch in 0..8 {
                    match owned::receive(root.as_handle(), Deadline::IMMEDIATE) {
                        Ok(m) => {
                            crate::legacy::admit(&mut daemon, m)?;
                            if batch == 7 {
                                more = true;
                            }
                        }
                        Err(Error::ShouldWait | Error::TimedOut) => break,
                        Err(Error::PeerClosed) => {
                            legacy.take();
                            break;
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
            crate::native::providers(&mut daemon);
            crate::native::factories(&mut daemon)?;
            crate::query::process(&mut daemon)?;
            daemon.look_at_changes(&mut sockets);
        }
        core::mem::swap(&mut batch, &mut daemon.connections.active);
        for &slot in &batch {
            daemon.connections.untouch(slot);
            let Some(mut c) = daemon.connections.take(slot) else {
                continue;
            };
            daemon.processing = true;
            c.refresh(&mut daemon.engine);
            crate::native::notify(&mut c);
            crate::legacy::publish(&mut c);
            if !c.dead && c.flush_reply() && c.readable {
                match owned::receive(c.endpoint.as_handle(), Deadline::IMMEDIATE) {
                    Ok(m) => {
                        let op = m
                            .bytes()
                            .get(..4)
                            .map(|b| u32::from_le_bytes(b.try_into().unwrap()));
                        match c.role {
                            Role::Legacy(_) => {
                                crate::legacy::handle(&mut daemon, &mut c, m);
                                // DIAGNOSTIC: requests, and try-agains of sends (12) and receives (13).
                                crate::diag::count(op, c.reply.as_ref());
                                if !crate::legacy::left_unchanged(op, c.reply.as_ref()) {
                                    changed = true;
                                    // Before the answer, so that what it says and what's published agree.
                                    c.refresh(&mut daemon.engine);
                                    crate::legacy::publish(&mut c);
                                }
                            }
                            _ => {
                                crate::native::handle(&mut daemon, &mut c, m);
                                changed = true;
                                c.refresh(&mut daemon.engine);
                                crate::legacy::publish(&mut c);
                                // Again after the answer: a new observer of what is already so has an event to send,
                                // and nothing else about it has changed to bring it up.
                                daemon.connections.touch(slot);
                            }
                        }
                        // Now: later would mean another wake and a registration for writing, per request.
                        c.flush_reply();
                    }
                    Err(Error::ShouldWait | Error::TimedOut) => c.readable = false,
                    Err(_) => c.dead = true,
                }
            }
            daemon.processing = false;
            if !c.dead {
                daemon.connections.put(slot, c);
                daemon.connections.needs_wait(slot);
            } else {
                changed = true;
                if c.engine_alive {
                    let _ = daemon.engine.close(c.socket);
                }
                daemon.connections.remove(slot, c.socket);
            }
        }
        batch.clear();
        if full || changed {
            changed = false;
            let progress = daemon.engine.pump(sys::clock());
            if progress.failed {
                return Err(Error::NoResources);
            }
            more |= progress.more_work;
            if let Some(resolver) = &mut daemon.resolver {
                more |= resolver.pump(sys::clock(), &mut daemon.engine);
            }
            more |= nic.service(&mut daemon.engine, manager.as_mut())?;
            if let Some(second) = &mut second {
                more |= second.service(&mut daemon.engine);
            }
            more |= crate::links::service(&mut daemon);
            health.service(&mut daemon.engine, sys::clock());
            daemon.look_at_changes(&mut sockets);
            // What changed, and what was just made; those that die here are dealt with on their next turn.
            core::mem::swap(&mut batch, &mut daemon.connections.active);
            for &slot in &batch {
                daemon.connections.untouch(slot);
                let Some(c) = daemon.connections.get_mut(slot) else {
                    continue;
                };
                c.refresh(&mut daemon.engine);
                crate::native::notify(c);
                crate::legacy::publish(c);
                let dead = c.dead;
                daemon.connections.needs_wait(slot);
                if dead {
                    daemon.connections.touch(slot);
                    changed = true;
                }
            }
            batch.clear();
            crate::query::refresh_all(&mut daemon);
            deadline = daemon.engine.next_deadline().unwrap_or(u64::MAX).min(nic.deadline());
            if let Some(manager) = &manager {
                deadline = deadline.min(manager.deadline());
            }
            if let Some(second) = &second {
                deadline = deadline.min(second.deadline());
            }
            deadline = deadline.min(health.deadline());
            if let Some(resolver) = &daemon.resolver {
                if let Some(d) = resolver.next_deadline() {
                    deadline = deadline.min(d);
                }
            }
            for &slot in &daemon.connecting {
                if let Some(d) = daemon
                    .connections
                    .get_mut(slot)
                    .and_then(|c| c.connect_deadline)
                {
                    deadline = deadline.min(d)
                }
            }
        }
        if daemon.engine.ipv6_dad_failed() && !reported_dad_failure {
            sys::log("netd: IPv6 duplicate address detected; local and IPv4 service retained");
            reported_dad_failure = true;
        }
        if legacy.is_none()
            && daemon.factories.is_empty()
            && daemon.providers.is_empty()
            && daemon.connections.is_empty()
            && daemon.resolvers.is_empty()
            && daemon.queries.is_empty()
        {
            return Ok(());
        }
        if more {
            changed = true;
            sys::yield_now();
            continue;
        }
        use dross_abi::event::{PEER_CLOSED, READABLE, WRITABLE};
        let queue = daemon.queue.as_handle().as_raw();
        if let Some(root) = &legacy {
            crate::wait::Registration::update(
                &mut legacy_wait,
                queue,
                root.as_handle(),
                READABLE | PEER_CLOSED,
                &delivered,
                &mut rearm,
            )?;
        } else {
            legacy_wait.take();
        }
        nic.wait(&mut nic_wait, queue, &delivered, &mut rearm)?;
        if let Some(second) = &mut second {
            if let Err(e) = second.wait(queue, &delivered, &mut rearm) {
                second.stop(&mut daemon.engine, &alloc::format!("waiting on its driver: {e:?}"));
            }
        }
        crate::links::wait(&mut daemon, queue, &delivered, &mut rearm)?;
        let mut failed_endpoint = false;
        for p in &mut daemon.providers {
            if crate::wait::Registration::update(
                &mut p.wait,
                queue,
                p.endpoint.as_handle(),
                PEER_CLOSED | READABLE,
                &delivered,
                &mut rearm,
            )
            .is_err()
            {
                failed_endpoint = true;
            }
        }
        for f in &mut daemon.factories {
            let signals = PEER_CLOSED
                | if f.reply.is_some() {
                    WRITABLE
                } else {
                    READABLE
                };
            if crate::wait::Registration::update(
                &mut f.wait,
                queue,
                f.endpoint.as_handle(),
                signals,
                &delivered,
                &mut rearm,
            )
            .is_err()
            {
                f.dead = true;
                failed_endpoint = true;
            }
        }
        core::mem::swap(&mut batch, &mut daemon.connections.waiting);
        for &slot in &batch {
            daemon.connections.waited(slot);
            let Some(c) = daemon.connections.get_mut(slot) else {
                continue;
            };
            let signals = PEER_CLOSED
                | if c.reply.is_some() {
                    WRITABLE
                } else {
                    READABLE
                };
            if crate::wait::Registration::update(
                &mut c.wait,
                queue,
                c.endpoint.as_handle(),
                signals,
                &delivered,
                &mut rearm,
            )
            .is_err()
            {
                c.dead = true;
                failed_endpoint = true;
                daemon.connections.touch(slot);
                continue;
            }
            let bad_watch = c
                .observer
                .as_mut()
                .is_some_and(|o| o.wait(queue, &delivered, &mut rearm).is_err());
            if bad_watch {
                c.observer.take();
            }
        }
        batch.clear();
        failed_endpoint |= crate::query::wait(&mut daemon, &delivered, &mut rearm);
        // After a failed registration, look again straight away.
        changed |= failed_endpoint;
        let until = if failed_endpoint {
            0
        } else {
            Deadline::at_monotonic_ns(deadline).as_monotonic_ns()
        };
        delivered.clear();
        taken_count = 0;
        match sys::event_wait(daemon.queue.as_handle().as_raw(), &rearm, &mut taken, until) {
            Ok(count) => {
                taken_count = count;
                delivered.extend(taken[..count].iter().map(|event| event.subscription));
            }
            Err(Error::TimedOut) => {}
            Err(e) => return Err(e),
        }
        rearm.clear();
        delivered.sort_unstable();
    }
}

/// A DNS server from the configuration: an IPv4 or IPv6 literal, with `dns-port` and `dns-scope`.
fn dns_server(seed: &Seed, name: &str) -> Result<Option<IpEndpoint>, Error> {
    let Some(literal) = seed.value(name) else {
        return Ok(None);
    };
    let port = seed
        .value("dns-port")
        .unwrap_or("53")
        .parse::<u16>()
        .map_err(|_| Error::InvalidArgs)?;
    let scope = seed
        .value("dns-scope")
        .unwrap_or("0")
        .parse::<u32>()
        .map_err(|_| Error::InvalidArgs)?;
    Ok(Some(if literal.contains(':') {
        IpEndpoint::V6(oscar_netstack3_engine::Endpoint6 {
            address: ipv6(literal)?,
            port,
            scope_id: scope,
        })
    } else {
        if scope != 0 {
            return Err(Error::InvalidArgs);
        }
        IpEndpoint::V4(oscar_netstack3_engine::Endpoint {
            address: ipv4(literal)?,
            port,
        })
    }))
}
/// Where lookups go: the server of the link the stack prefers now, from its configuration or else its lease, and
/// failing that the other link's.
struct Dns {
    configured: [Option<IpEndpoint>; 2],
    current: Option<IpEndpoint>,
}
impl Dns {
    fn update(
        &mut self,
        resolver: &mut oscar_resolver::Resolver,
        engine: &Engine,
        managers: [Option<&crate::address::Manager>; 2],
    ) {
        let first = engine.preferred_link().unwrap_or(0);
        let leased = |k: usize| {
            managers[k].and_then(|m| m.dns()[0]).map(|address| {
                IpEndpoint::V4(oscar_netstack3_engine::Endpoint { address, port: 53 })
            })
        };
        let choice = [first, 1 - first]
            .into_iter()
            .filter(|&k| k < engine.links())
            .find_map(|k| self.configured[k].or_else(|| leased(k)));
        // With none at all, the last one stays: a link that is down may come back.
        let Some(choice) = choice else {
            return;
        };
        if Some(choice) == self.current {
            return;
        }
        if resolver.set_server(choice).is_ok() {
            match choice {
                IpEndpoint::V4(e) => sys::log(&alloc::format!(
                    "netd: DNS server {}.{}.{}.{}",
                    e.address[0], e.address[1], e.address[2], e.address[3]
                )),
                IpEndpoint::V6(e) => sys::log(&alloc::format!(
                    "netd: DNS server {}",
                    core::net::Ipv6Addr::from(e.address)
                )),
            }
            self.current = Some(choice);
        }
    }
}
fn log_ipv6_addresses(engine: &mut Engine) {
    if engine.take_ipv6_addresses_changed() {
        for address in engine.discovered_ipv6_addresses() {
            sys::log(&alloc::format!("netd: IPv6 address {} from a router", core::net::Ipv6Addr::from(*address)));
        }
    }
}
// DAD runs before registering client endpoints, so waiting here cannot consume
// and disarm a client's queued request event. Only real NIC/core deadlines wake.
// A first DHCP lease is waited for too, so that clients find an address, but not
// for ever: without a server the service still has loopback and IPv6.
fn startup(
    engine: &mut Engine,
    nic: &mut Transport,
    mut manager: Option<&mut crate::address::Manager>,
    queue: &EventQueue,
) -> Result<(), Error> {
    let deadline = sys::after_ms(5000);
    let lease_deadline = sys::after_ms(15000);
    let mut wait = None;
    let mut delivered = None::<u64>;
    loop {
        let mut more = nic.service(engine, manager.as_deref_mut())?;
        if let (Some(manager), Transport::Ethernet(ethernet)) = (manager.as_deref_mut(), &mut *nic) {
            manager.poll(engine, ethernet)?;
        }
        let p = engine.pump(sys::clock());
        if p.failed {
            return Err(Error::NoResources);
        }
        more |= p.more_work;
        if engine.ipv6_dad_failed() {
            sys::log("netd: IPv6 duplicate address detected during startup");
            return Err(Error::InvalidArgs);
        }
        let ipv6 = engine.ipv6_ready();
        let lease = manager.as_ref().is_none_or(|m| m.is_bound());
        if (ipv6 && lease) || !nic.up() {
            return Ok(());
        }
        if ipv6 && sys::clock() >= lease_deadline {
            sys::log("netd: no DHCP lease yet; still asking");
            return Ok(());
        }
        if !ipv6 && sys::clock() >= deadline {
            return Err(Error::TimedOut);
        }
        if more {
            sys::yield_now();
            continue;
        }
        let mut rearm = Vec::new();
        nic.wait(
            &mut wait,
            queue.as_handle().as_raw(),
            delivered.as_slice(),
            &mut rearm,
        )?;
        for id in rearm {
            sys::subscription_rearm(queue.as_handle().as_raw(), id)?;
        }
        delivered = None;
        let limit = if ipv6 { lease_deadline } else { deadline };
        let mut wake = engine.next_deadline().unwrap_or(limit).min(limit);
        if let Some(manager) = manager.as_ref() {
            wake = wake.min(manager.deadline());
        }
        match queue.wait_until(Deadline::at_monotonic_ns(wake)) {
            Ok(e) => delivered = Some(e.subscription),
            Err(Error::TimedOut) => {}
            Err(e) => return Err(e),
        }
    }
}
