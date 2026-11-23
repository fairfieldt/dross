//! Bounded dual-stack TCP/UDP engine, with IPv4 ICMP echo sockets, shared by native and compatibility service adapters.
//! The caller supplies monotonic nanoseconds and bounded Ethernet frames. No RPC,
//! Linux errno, NIC authority, or polling thread is part of this library.
#![no_std]
#![recursion_limit = "256"]
extern crate alloc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::num::{NonZeroU8, NonZeroU16, NonZeroU64, NonZeroUsize};
use net_types::ethernet::Mac;
use net_types::ip::IpVersion;
use net_types::ip::{AddrSubnet, IpAddress as _, Ipv4, Ipv4Addr, Ipv6, Ipv6Addr, Mtu, Subnet};
use net_types::{AddrAndZone, SpecifiedAddr, UnicastAddr, ZonedAddr};
use netstack3_base::{RngContext as _, TcpSocketState, WorkQueueReport};
use netstack3_core::ip::IidSecret;
use netstack3_core::socket::{IpSocketMatcher, ShutdownType, SocketCookieMatcher};
use netstack3_core::{CoreApi, StackState, StackStateBuilder};
use netstack3_device::ethernet::{
    EthernetCreationProperties, EthernetDeviceId, EthernetLinkDevice, MaxEthernetFrameSize,
    RecvEthernetFrameMeta,
};
use netstack3_device::loopback::{LoopbackCreationProperties, LoopbackDevice, LoopbackDeviceId};
use netstack3_device::pure_ip::{
    PureIpDevice, PureIpDeviceCreationProperties, PureIpDeviceId, PureIpDeviceReceiveFrameMetadata,
};
use netstack3_device::{DeviceId, WeakDeviceId};
use netstack3_ip::device::IpDeviceConfigurationUpdate;
use netstack3_ip::{Entry, Generation, Metric, RawMetric};
use netstack3_tcp::{
    AcceptError, BindError, ConnectError, ConnectionError, ListenError, SocketInfo, TcpSocketId,
};
pub use oscar_netstack3_native::Output;
use oscar_netstack3_native::buffers::{ClientBuffers, SocketExtra};
use oscar_netstack3_native::time::Instant;
use oscar_netstack3_native::{Bindings, DeviceState, Identifier, Ipv6Event, TxAllocator};
use packet::Buf;

pub const MAX_SOCKETS: usize = 1024;
pub const MAX_BACKLOG: usize = 128;
/// The window each direction of a connection can offer. Storage grows to it only while that much is waiting (see
/// oscar_netstack3_native::buffers). 128 KiB, fixed, held one connection to 5.8 Mb/s on a 180 ms path.
pub const BUFFER_BYTES: usize = oscar_netstack3_native::buffers::MAX_TCP_BYTES;
/// How long a closed socket waits for its peer to take more of its data, or to finish. Giving up sends a reset, which
/// loses what is undelivered, and shows a reader that hasn't reached the end yet an error instead.
const ABANDON_NS: u64 = 30_000_000_000;
const TIMER_BATCH: usize = 64;
const LOOPBACK_BATCH: usize = 8;
mod icmp;
mod ipv6;
mod second;
mod tun;
pub use tun::{LinkAddress, LinkInfo};
pub use second::TcpSample;
mod udp;
pub use icmp::ECHO_HEADER;
#[derive(Clone)]
enum CoreSocket {
    V4(TcpSocketId<Ipv4, WeakDeviceId<Bindings>, Bindings>),
    V6(TcpSocketId<Ipv6, WeakDeviceId<Bindings>, Bindings>),
}
macro_rules! tcp {
    ($this:expr, $core:expr, $method:ident($($arg:expr),* $(,)?)) => {
        match $core {
            CoreSocket::V4(id) => $this.api().tcp::<Ipv4>().$method(id, $($arg),*),
            CoreSocket::V6(id) => $this.api().tcp::<Ipv6>().$method(id, $($arg),*),
        }
    };
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Ipv4,
    Ipv6,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Endpoint6 {
    pub address: [u8; 16],
    pub port: u16,
    pub scope_id: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpEndpoint {
    V4(Endpoint),
    V6(Endpoint6),
}
impl IpEndpoint {
    pub fn family(self) -> Family {
        match self {
            Self::V4(_) => Family::Ipv4,
            Self::V6(_) => Family::Ipv6,
        }
    }
}
/// A TCP connection's state and estimates, in the units Linux's `struct tcp_info` uses so adapters can copy them.
/// Values the state machine doesn't have yet (no RTT sample, no MSS before the handshake) are 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TcpInfo {
    /// Linux's TCP_* numbering: 1 ESTABLISHED, 2 SYN_SENT, 3 SYN_RECV, 4 FIN_WAIT1, 5 FIN_WAIT2, 6 TIME_WAIT,
    /// 7 CLOSE, 8 CLOSE_WAIT, 9 LAST_ACK, 10 LISTEN, 11 CLOSING.
    pub state: u8,
    /// Linux's TCP_CA_*: 0 open, 1 disorder, 2 CWR, 3 recovery, 4 loss.
    pub ca_state: u8,
    pub rto_us: u32,
    /// Smoothed round-trip time and its variation.
    pub rtt_us: u32,
    pub rttvar_us: u32,
    pub snd_mss: u32,
    pub rcv_mss: u32,
    /// Congestion window and slow start threshold in segments of `snd_mss`; `ssthresh` is 0x7fffffff (Linux's
    /// TCP_INFINITE_SSTHRESH) until the first loss sets it.
    pub snd_cwnd: u32,
    pub snd_ssthresh: u32,
    /// Segments retransmitted, sent and received over the connection's life.
    pub retransmits: u64,
    pub segs_out: u64,
    pub segs_in: u64,
}
impl<I> From<netstack3_tcp::TcpSocketInfo<I>> for TcpInfo {
    fn from(info: netstack3_tcp::TcpSocketInfo<I>) -> Self {
        use netstack3_tcp::CongestionControlState as Ca;
        let us = |d: Option<core::time::Duration>| d.map_or(0, |d| d.as_micros().min(u32::MAX.into()) as u32);
        let snd_mss = info.snd_mss.unwrap_or(0);
        // Netstack3 keeps cwnd and ssthresh in bytes (CongestionWindow rounds cwnd down to a multiple of the MSS;
        // its tests expect 14600 + 1460 for MSS 1460); Linux reports segments.
        let segments = |bytes: u32| if snd_mss == 0 { 0 } else { bytes / snd_mss };
        Self {
            state: match info.state {
                TcpSocketState::Established => 1,
                TcpSocketState::SynSent => 2,
                TcpSocketState::SynRecv => 3,
                TcpSocketState::FinWait1 => 4,
                TcpSocketState::FinWait2 => 5,
                TcpSocketState::TimeWait => 6,
                TcpSocketState::Close => 7,
                TcpSocketState::CloseWait => 8,
                TcpSocketState::LastAck => 9,
                TcpSocketState::Listen => 10,
                TcpSocketState::Closing => 11,
            },
            ca_state: match info.ca_state {
                Ca::Open => 0,
                Ca::Disorder => 1,
                Ca::CongestionWindowReduced => 2,
                Ca::Recovery => 3,
                Ca::Loss => 4,
            },
            rto_us: us(info.rto),
            // A round trip netd measures within one pass of its loop (loopback) reads 0; Linux reports a sampled
            // one as at least 1, and 0 means none yet, which is what programs take it to mean.
            rtt_us: info.rtt.map_or(0, |rtt| (rtt.as_micros().min(u32::MAX as u128) as u32).max(1)),
            rttvar_us: us(info.rtt_var),
            snd_mss,
            rcv_mss: info.rcv_mss.unwrap_or(0),
            snd_cwnd: segments(info.snd_cwnd),
            // Netstack3's u32::MAX is "not set yet".
            snd_ssthresh: if info.snd_ssthresh == u32::MAX { 0x7fff_ffff } else { segments(info.snd_ssthresh) },
            retransmits: info.retransmits,
            segs_out: info.segs_out,
            segs_in: info.segs_in,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Ipv6Config {
    pub address: Option<[u8; 16]>,
    pub prefix: u8,
    pub gateway: Option<[u8; 16]>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DatagramRead {
    pub copied: usize,
    pub original_len: usize,
    pub truncated: bool,
    pub sender: IpEndpoint,
    pub local: IpEndpoint,
    pub interface: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SocketId(u64);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Endpoint {
    pub address: [u8; 4],
    pub port: u16,
}
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub mac: [u8; 6],
    pub address: [u8; 4],
    pub prefix: u8,
    pub gateway: Option<[u8; 4]>,
    pub mtu: u32,
}
/// Where IPv4 stands, which an address manager may change while sockets are open.
/// What the Ethernet interface is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    pub mac: [u8; 6],
    pub up: bool,
    pub mtu: u32,
    pub address: [u8; 4],
    pub prefix: u8,
    pub gateway: Option<[u8; 4]>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ipv4Settings {
    pub address: [u8; 4],
    pub prefix: u8,
    pub gateway: Option<[u8; 4]>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    WouldBlock,
    Invalid,
    WrongState,
    AddressInUse,
    AddressUnavailable,
    NoRoute,
    Refused,
    Reset,
    TimedOut,
    NoResources,
    NotConnected,
    BrokenPipe,
    BadSocket,
    MessageTooLarge,
    PermissionDenied,
    Unsupported,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shutdown {
    Read,
    Write,
    Both,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Readiness {
    pub readable: bool,
    pub writable: bool,
    pub accept: bool,
    pub connected: bool,
    pub hangup: bool,
    pub error: bool,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Pump {
    pub more_work: bool,
    pub failed: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    New,
    Bound,
    Listening(usize),
    Connecting,
    Connected,
}
struct Closing {
    deadline: u64,
    /// Bytes its peer hasn't acknowledged.
    unsent: usize,
}
struct Socket {
    id: SocketId,
    core: CoreSocket,
    extra: SocketExtra,
    buffers: Option<ClientBuffers>,
    mode: Mode,
    remote: Option<IpEndpoint>,
    error: Option<Error>,
    send_closed: bool,
    receive_closed: bool,
    /// Whether a connection was last reported waiting to be accepted, for a listener.
    accept_reported: bool,
    /// Its peer finished sending. A reset after that doesn't change where a reader's stream ends.
    peer_finished: bool,
    closing: Option<Closing>,
}

#[derive(Clone)]
enum External {
    Ethernet(EthernetDeviceId<Bindings>),
    Ip(PureIpDeviceId<Bindings>),
}
impl External {
    fn id(&self) -> DeviceId<Bindings> {
        match self {
            Self::Ethernet(d) => d.clone().into(),
            Self::Ip(d) => d.clone().into(),
        }
    }
}
/// Provider-assigned host addresses. Defaults route directly to the IP link.
#[derive(Clone, Copy, Debug)]
pub struct IpConfig {
    pub address: Option<[u8; 4]>,
    pub address6: Option<[u8; 16]>,
    pub mtu: u32,
}
/// Matches external peers, including passive children that have not been accepted.
/// Listeners have no destination and local peers retain their loopback lifetime.
struct ExternalFlows {
    address: [u8; 4],
    address6: Option<[u8; 16]>,
    link_local: [u8; 16],
}
impl<C> netstack3_base::IpSocketPropertiesMatcher<C> for ExternalFlows {
    fn matches_ip_socket<S: netstack3_base::IpSocketProperties<C>>(&self, socket: &S) -> bool {
        use netstack3_base::{
            AddressMatcher, AddressMatcherEither, AddressMatcherType, BoundAddressMatcherEither,
            SubnetMatcher,
        };
        if socket.dst_addr_matches(&BoundAddressMatcherEither::Unbound) {
            return false;
        }
        let v4 = |a, prefix| {
            BoundAddressMatcherEither::Bound(AddressMatcherEither::V4(AddressMatcher {
                matcher: AddressMatcherType::Subnet(SubnetMatcher(
                    Subnet::new(Ipv4Addr::new(a), prefix).unwrap(),
                )),
                invert: false,
            }))
        };
        let v6 = |a| {
            BoundAddressMatcherEither::Bound(AddressMatcherEither::V6(AddressMatcher {
                matcher: AddressMatcherType::Range(
                    Ipv6Addr::from_bytes(a)..=Ipv6Addr::from_bytes(a),
                ),
                invert: false,
            }))
        };
        !socket.dst_addr_matches(&v4([127, 0, 0, 0], 8))
            && !socket.dst_addr_matches(&v4(self.address, 32))
            && !socket.dst_addr_matches(&v6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]))
            && !self
                .address6
                .is_some_and(|a| socket.dst_addr_matches(&v6(a)))
            && !(self.link_local != [0; 16] && socket.dst_addr_matches(&v6(self.link_local)))
    }
}

pub struct Engine {
    core: StackState<Bindings>,
    bindings: Bindings,
    external: Option<External>,
    primary_present: bool,
    /// A second Ethernet link, IPv4 only.
    second: Option<second::Second>,
    /// A link new connections should leave by only when the other can't take them: netd's health probe found it
    /// much worse (`avoid_link`).
    avoid: Option<usize>,
    /// Raw-IP links added at run time (a TUN device).
    tuns: [Option<tun::Tun>; oscar_netstack3_native::TUN_LINKS],
    loopback: Option<LoopbackDeviceId<Bindings>>,
    sockets: Vec<Socket>,
    datagrams: Vec<udp::DatagramSocket>,
    /// ICMP echo sockets.
    echoes: Vec<icmp::EchoSocket>,
    ipv6: Option<Ipv6Config>,
    ipv6_loopback: bool,
    link_local: [u8; 16],
    /// From router advertisements. Plain data: the routing table is built from it, for the one device with neighbors.
    discovered_routes: Vec<(Subnet<Ipv6Addr>, Option<SpecifiedAddr<Ipv6Addr>>)>,
    discovered_addresses: Vec<[u8; 16]>,
    addresses_changed: bool,
    dad_failed: bool,
    /// Scratch for what NDP has found out.
    ipv6_events: Vec<Ipv6Event>,
    next_id: u64,
    config: Config,
    link: bool,
    now: u64,
    loopback_pending: bool,
    aliases: Vec<[u8; 4]>,
    /// Socket cookies, in order, as the stack names a socket by its cookie.
    cookies: Vec<(u64, SocketId)>,
    listeners: Vec<SocketId>,
    /// Closed sockets still finishing, and the earliest any of them gives up.
    closing: Vec<SocketId>,
    next_closing: u64,
    /// Scratch for cookies, to save allocating it for each pass.
    active: Vec<u64>,
    /// What to report: nothing else can have changed since the last report but sockets the caller just used.
    changed: Vec<SocketId>,
    all_changed: bool,
    /// Sockets last time aliases were looked at.
    alias_check: usize,
}
impl Engine {
    pub fn new(config: Config, now_ns: u64) -> Result<Self, Error> {
        if config.address == [0; 4] {
            return Err(Error::Invalid);
        }
        let mut engine = Self::without_address(config.mac, config.mtu, now_ns)?;
        engine.set_ipv4(Some(Ipv4Settings {
            address: config.address,
            prefix: config.prefix,
            gateway: config.gateway,
        }))?;
        Ok(engine)
    }
    /// With only loopback, until `set_ipv4` gives it an address.
    pub fn without_address(mac: [u8; 6], mtu: u32, now_ns: u64) -> Result<Self, Error> {
        let config = Config { mac, address: [0; 4], prefix: 0, gateway: None, mtu };
        Self::construct(config, None, now_ns)
    }
    /// Local sockets without a driver. The unaddressed backing device stays
    /// down; its private identifier never supplies external transport authority.
    pub fn loopback(now_ns: u64) -> Result<Self, Error> {
        let mut engine = Self::without_address([2, 0, 0, 0, 0, 1], 1500, now_ns)?;
        engine.configure_ipv6(Ipv6Config { address: None, prefix: 64, gateway: None })?;
        engine.set_link(false);
        engine.primary_present = false;
        Ok(engine)
    }
    /// Attach the first real adapter to an unaddressed, offline engine. Loopback and other links keep their sockets.
    pub fn attach_ethernet(&mut self, mac: [u8; 6], mtu: u32) -> Result<(), Error> {
        if self.primary_present || self.link || self.config.address != [0; 4] || self.raw_ip()
            || self.second.as_ref().is_some_and(|s| s.config.mac == mac)
            || !(1280..=2000).contains(&mtu) {
            return Err(Error::WrongState);
        }
        let mac_address = UnicastAddr::new(Mac::new(mac)).ok_or(Error::Invalid)?;
        let device = self.api().device::<EthernetLinkDevice>().add_device(
            Identifier(NonZeroU64::new(1).unwrap()),
            EthernetCreationProperties {
                mac: mac_address,
                max_frame_size: MaxEthernetFrameSize::from_mtu(Mtu::new(mtu)).ok_or(Error::Invalid)?,
                tx_offload_spec: Default::default(),
            }, RawMetric(100), DeviceState, TxAllocator,
        );
        let id: DeviceId<Bindings> = device.clone().into();
        if self.api().device_ip::<Ipv4>().update_configuration(&id,
            IpDeviceConfigurationUpdate { ip_enabled: Some(true), ..Default::default() }.into()
        ).is_err() {
            drop(id);
            let _ = self.api().device::<EthernetLinkDevice>().remove_device(device);
            return Err(Error::Invalid);
        }
        drop(id);
        let old = self.external.replace(External::Ethernet(device));
        self.primary_present = true;
        self.config.mac = mac;
        self.config.mtu = mtu;
        self.ipv6 = None;
        self.link_local = [0; 16];
        self.set_routes4();
        if let Some(External::Ethernet(old)) = old {
            let _ = self.api().device::<EthernetLinkDevice>().remove_device(old);
        }
        self.all_changed = true;
        Ok(())
    }
    pub fn new_ip(config: IpConfig, now_ns: u64) -> Result<Self, Error> {
        if (config.address.is_none() && config.address6.is_none()) || config.address == Some([0; 4]) {
            return Err(Error::Invalid);
        }
        let mut engine = Self::construct(
            Config {
                mac: [0; 6],
                address: [0; 4],
                prefix: 0,
                gateway: None,
                mtu: config.mtu,
            },
            Some(config),
            now_ns,
        )?;
        if let Some(address) = config.address {
            engine.set_ipv4(Some(Ipv4Settings { address, prefix: 32, gateway: None }))?;
        }
        if let Some(address) = config.address6 {
            engine.configure_ipv6(Ipv6Config {
                address: Some(address),
                prefix: 128,
                gateway: None,
            })?;
        }
        Ok(engine)
    }
    fn raw_ip(&self) -> bool {
        matches!(self.external, Some(External::Ip(_)))
    }
    fn external_id(&self) -> DeviceId<Bindings> {
        self.external.as_ref().unwrap().id()
    }
    fn construct(config: Config, ip: Option<IpConfig>, now_ns: u64) -> Result<Self, Error> {
        if config.prefix > 32
            || config.mtu < 576
            || config.mtu > 2000
        {
            return Err(Error::Invalid);
        }
        let mac = if ip.is_none() {
            Some(UnicastAddr::new(Mac::new(config.mac)).ok_or(Error::Invalid)?)
        } else {
            None
        };
        let mut sockets = Vec::new();
        sockets
            .try_reserve_exact(MAX_SOCKETS)
            .map_err(|_| Error::NoResources)?;
        let mut bindings = Bindings::with_tcp_bytes(BUFFER_BYTES);
        bindings.set_now(Instant(now_ns));
        let mut builder = StackStateBuilder::default();
        builder
            .ipv6_builder()
            .slaac_stable_secret_key(IidSecret::new_random(&mut bindings.rng()));
        let core = builder.build_with_ctx(&mut bindings);
        let external = if ip.is_some() {
            External::Ip(core.api(&mut bindings).device::<PureIpDevice>().add_device(
                Identifier(NonZeroU64::new(1).unwrap()),
                PureIpDeviceCreationProperties {
                    mtu: Mtu::new(config.mtu),
                    tx_offload_spec: Default::default(),
                },
                RawMetric(100),
                DeviceState,
                TxAllocator,
            ))
        } else {
            External::Ethernet(
                core.api(&mut bindings)
                    .device::<EthernetLinkDevice>()
                    .add_device(
                        Identifier(NonZeroU64::new(1).unwrap()),
                        EthernetCreationProperties {
                            mac: mac.unwrap(),
                            max_frame_size: MaxEthernetFrameSize::from_mtu(Mtu::new(config.mtu))
                                .ok_or(Error::Invalid)?,
                            tx_offload_spec: Default::default(),
                        },
                        RawMetric(100),
                        DeviceState,
                        TxAllocator,
                    ),
            )
        };
        let loopback = core
            .api(&mut bindings)
            .device::<LoopbackDevice>()
            .add_device(
                Identifier(NonZeroU64::new(2).unwrap()),
                LoopbackCreationProperties {
                    mtu: Mtu::new(config.mtu),
                },
                RawMetric(0),
                DeviceState,
                netstack3_device::queue::BufVecU8Allocator,
            );
        for device in [external.id(), DeviceId::from(loopback.clone())] {
            core.api(&mut bindings)
                .device_ip::<Ipv4>()
                .update_configuration(
                    &device,
                    IpDeviceConfigurationUpdate {
                        ip_enabled: Some(true),
                        ..Default::default()
                    }
                    .into(),
                )
                .map_err(|_| Error::Invalid)?;
        }
        core.api(&mut bindings)
            .device_ip::<Ipv4>()
            .add_ip_addr_subnet(
                &loopback.clone().into(),
                AddrSubnet::new(Ipv4Addr::new([127, 0, 0, 1]), 8).map_err(|_| Error::Invalid)?,
            )
            .map_err(|_| Error::Invalid)?;
        Ok(Self {
            core,
            bindings,
            external: Some(external),
            primary_present: true,
            second: None,
            avoid: None,
            tuns: Default::default(),
            loopback: Some(loopback),
            sockets,
            datagrams: Vec::new(),
            echoes: Vec::new(),
            ipv6: None,
            ipv6_loopback: false,
            link_local: [0; 16],
            discovered_routes: Vec::new(),
            discovered_addresses: Vec::new(),
            addresses_changed: false,
            dad_failed: false,
            ipv6_events: Vec::new(),
            next_id: 1,
            config,
            link: true,
            now: now_ns,
            loopback_pending: false,
            aliases: Vec::new(),
            cookies: Vec::new(),
            listeners: Vec::new(),
            closing: Vec::new(),
            next_closing: u64::MAX,
            active: Vec::new(),
            changed: Vec::new(),
            all_changed: false,
            alias_check: 0,
        })
        .map(|mut engine: Self| {
            engine.set_routes4();
            engine
        })
    }
    /// Changes the IPv4 address, or gives it up. Sockets using an address that has gone fail, with no route.
    /// Settings that are the same as before change nothing, as when a lease is renewed.
    pub fn interface(&self) -> Interface {
        Interface {
            mac: self.config.mac,
            up: self.link,
            mtu: self.config.mtu,
            address: self.config.address,
            prefix: self.config.prefix,
            gateway: self.config.gateway,
        }
    }
    pub fn set_ipv4(&mut self, settings: Option<Ipv4Settings>) -> Result<(), Error> {
        self.set_ipv4_on(0, settings)
    }
    /// `set_ipv4` for one link: 0 for the first, 1 for the one `add_ethernet` added. No two links share an address.
    pub fn set_ipv4_on(&mut self, link: usize, settings: Option<Ipv4Settings>) -> Result<(), Error> {
        let next = settings.unwrap_or(Ipv4Settings { address: [0; 4], prefix: 0, gateway: None });
        if link >= self.links()
            || next.prefix > 32
            || (self.raw_ip() && settings.is_some_and(|s| s.address == [0; 4] || s.prefix != 32 || s.gateway.is_some()))
        {
            return Err(Error::Invalid);
        }
        let current = self.link_state(link).config;
        let old = Ipv4Settings {
            address: current.address,
            prefix: current.prefix,
            gateway: current.gateway,
        };
        if old == next {
            return Ok(());
        }
        if next.address != [0; 4]
            && (0..self.links()).any(|k| k != link && self.link_state(k).config.address == next.address)
        {
            return Err(Error::Invalid);
        }
        let ethernet: DeviceId<Bindings> = self.link_device(link);
        let loopback: DeviceId<Bindings> = self.loopback.as_ref().unwrap().clone().into();
        if old.address != next.address || old.prefix != next.prefix {
            if old.address != [0; 4] {
                let address = SpecifiedAddr::new(Ipv4Addr::new(old.address)).unwrap();
                for device in [&ethernet, &loopback] {
                    self.api()
                        .device_ip::<Ipv4>()
                        .del_ip_addr(device, address)
                        .map_err(|_| Error::Invalid)?;
                }
            }
            if next.address != [0; 4] {
                let address = Ipv4Addr::new(next.address);
                self.api()
                    .device_ip::<Ipv4>()
                    .add_ip_addr_subnet(
                        &ethernet,
                        AddrSubnet::new(address, next.prefix).map_err(|_| Error::Invalid)?,
                    )
                    .map_err(|_| Error::Invalid)?;
                self.api()
                    .device_ip::<Ipv4>()
                    .add_ip_addr_subnet(
                        &loopback,
                        AddrSubnet::new(address, 32).map_err(|_| Error::Invalid)?,
                    )
                    .map_err(|_| Error::Invalid)?;
            }
        }
        drop(ethernet);
        drop(loopback);
        let config = self.link_config_mut(link);
        config.address = next.address;
        config.prefix = next.prefix;
        config.gateway = next.gateway;
        self.set_routes4();
        if old.address != next.address && old.address != [0; 4] {
            self.sockets_lost_address4(old.address);
        }
        self.all_changed = true;
        Ok(())
    }
    fn set_routes4(&mut self) {
        let loopback: DeviceId<Bindings> = self.loopback.as_ref().unwrap().clone().into();
        let mut routes = vec![route(
            Subnet::new(Ipv4Addr::new([127, 0, 0, 0]), 8).unwrap(),
            loopback.clone(),
            None,
            0,
        )];
        // A link that is down keeps its routes only while no link is up, as a single link always did.
        let any_up = (0..self.links()).any(|k| {
            let l = self.link_state(k);
            l.up && l.config.address != [0; 4]
        });
        let default = self.active_link();
        for link in 0..self.links() {
            let l = self.link_state(link);
            if l.config.address == [0; 4] {
                continue;
            }
            if l.up || !any_up {
                let avoided = if self.avoid == Some(link) { 1000 } else { 0 };
                routes.extend(self.link_routes(link, default == Some(link), 100 * (link as u32 + 1) + avoided));
            }
            routes.push(route(Subnet::new(Ipv4Addr::new(l.config.address), 32).unwrap(), loopback.clone(), None, 0));
        }
        self.tun_routes4(&mut routes, &loopback);
        drop(loopback);
        let table = self.api().routes::<Ipv4>().main_table_id();
        self.api().routes::<Ipv4>().set_routes(
            &table,
            routes
                .into_iter()
                .map(|entry| entry.with_generation(Generation::initial()))
                .collect(),
        );
        drop(table);
        self.set_link_tables();
    }
    fn sockets_lost_address4(&mut self, address: [u8; 4]) {
        for i in 0..self.sockets.len() {
            let CoreSocket::V4(core) = self.sockets[i].core.clone() else { continue };
            let local = match self.api().tcp::<Ipv4>().get_info(&core) {
                SocketInfo::Bound(x) => x.addr.map(|a| a.addr().ipv4_bytes()),
                SocketInfo::Connection(x) => Some(x.local_addr.ip.addr().ipv4_bytes()),
                SocketInfo::Unbound(_) => None,
            };
            if local == Some(address) {
                self.force(i);
                self.sockets[i].error = Some(Error::NoRoute);
            }
        }
        self.udp_lost_address(address);
        self.echo_lost_address(address);
    }
    fn api(&mut self) -> CoreApi<'_, &mut Bindings> {
        self.core.api(&mut self.bindings)
    }
    fn index(&self, id: SocketId) -> Result<usize, Error> {
        // In order of id: new ones go last and `remove` keeps the order.
        self.sockets
            .binary_search_by_key(&id.0, |s| s.id.0)
            .ok()
            .filter(|&i| self.sockets[i].closing.is_none())
            .ok_or(Error::BadSocket)
    }
    fn accounted(&self) -> usize {
        self.sockets.len()
            + self.datagrams.len()
            + self.echoes.len()
            + self
                .sockets
                .iter()
                .map(|s| {
                    if let Mode::Listening(n) = s.mode {
                        n
                    } else {
                        0
                    }
                })
                .sum::<usize>()
    }
    fn allocate(
        &mut self,
        core: CoreSocket,
        extra: SocketExtra,
        buffers: Option<ClientBuffers>,
        mode: Mode,
        remote: Option<IpEndpoint>,
    ) -> Result<SocketId, Error> {
        let id = SocketId(self.next_id);
        self.next_id = self.next_id.checked_add(1).ok_or(Error::NoResources)?;
        let cookie = match &core {
            CoreSocket::V4(c) => c.socket_cookie().export_value(),
            CoreSocket::V6(c) => c.socket_cookie().export_value(),
        };
        let at = self.cookies.partition_point(|c| c.0 < cookie);
        self.cookies.insert(at, (cookie, id));
        self.sockets.push(Socket {
            id,
            core,
            extra,
            buffers,
            mode,
            remote,
            error: None,
            send_closed: false,
            receive_closed: false,
            accept_reported: false,
            peer_finished: false,
            closing: None,
        });
        Ok(id)
    }
    pub fn create(&mut self) -> Result<SocketId, Error> {
        self.create_tcp(Family::Ipv4)
    }
    pub fn create_tcp(&mut self, family: Family) -> Result<SocketId, Error> {
        if family == Family::Ipv6 && self.ipv6.is_none() {
            return Err(Error::Unsupported);
        }
        if self.accounted() >= MAX_SOCKETS || self.bindings.failed() {
            return Err(Error::NoResources);
        }
        let extra = SocketExtra::default();
        let core = match family {
            Family::Ipv4 => CoreSocket::V4(self.api().tcp::<Ipv4>().create(extra.clone())),
            Family::Ipv6 => {
                let c = self.api().tcp::<Ipv6>().create(extra.clone());
                self.api()
                    .tcp::<Ipv6>()
                    .set_dual_stack_enabled(&c, false)
                    .map_err(|_| Error::Invalid)?;
                CoreSocket::V6(c)
            }
        };
        self.allocate(core, extra, None, Mode::New, None)
    }
    /// TCP settings shared by the native engine and the Unix adapter.
    /// 0: keepalive enabled, 1: idle seconds, 2: interval seconds,
    /// 3: probe count, 4: disable Nagle, 5: IPv4 type of service.
    pub fn tcp_option(&mut self, id: SocketId, option: u32) -> Result<u32, Error> {
        let core = self.sockets[self.index(id)?].core.clone();
        // 6: SO_REUSEADDR, the socket's sharing rather than one of its options.
        if option == 6 {
            return Ok(u32::from(tcp!(self, &core, reuseaddr())));
        }
        tcp!(
            self,
            &core,
            with_socket_options(|o| match option {
                0 => Ok(u32::from(o.keep_alive.enabled)),
                1 => Ok(core::time::Duration::from(o.keep_alive.idle).as_secs() as u32),
                2 => Ok(core::time::Duration::from(o.keep_alive.interval).as_secs() as u32),
                3 => Ok(u32::from(o.keep_alive.count.get())),
                4 => Ok(u32::from(!o.nagle_enabled)),
                5 => Ok(u32::from(o.ip_options.ipv4_dscp_and_ecn.unwrap_or_default().dscp()) << 2),
                _ => Err(Error::Unsupported),
            })
        )
    }
    pub fn set_tcp_option(&mut self, id: SocketId, option: u32, value: u32) -> Result<(), Error> {
        // 6: SO_REUSEADDR. A listener may then take a port that connections it or an earlier listener accepted still
        // use, as Dropbear's does when it starts again under its open sessions.
        if option == 6 {
            let core = self.sockets[self.index(id)?].core.clone();
            // Linux takes it on a connected socket too, where it changes nothing: so does this.
            return match tcp!(self, &core, set_reuseaddr(value != 0)) {
                Ok(()) | Err(netstack3_core::tcp::SetReuseAddrError::NotSupported) => Ok(()),
                Err(netstack3_core::tcp::SetReuseAddrError::AddrInUse) => Err(Error::AddressInUse),
            };
        }
        match option {
            0 | 4 => {}
            1 | 2 if (1..=32767).contains(&value) => {}
            3 if (1..=127).contains(&value) => {}
            5 if value <= 255 => {}
            5 => return Err(Error::Invalid),
            1..=3 => return Err(Error::Invalid),
            _ => return Err(Error::Unsupported),
        }
        let core = self.sockets[self.index(id)?].core.clone();
        tcp!(
            self,
            &core,
            with_socket_options_mut(|o| match option {
                0 => o.keep_alive.enabled = value != 0,
                1 =>
                    o.keep_alive.idle =
                        packet_formats::utils::NonZeroDuration::from_secs(value.into()).unwrap(),
                2 =>
                    o.keep_alive.interval =
                        packet_formats::utils::NonZeroDuration::from_secs(value.into()).unwrap(),
                3 => o.keep_alive.count = NonZeroU8::new(value as u8).unwrap(),
                4 => o.nagle_enabled = value == 0,
                5 =>
                    o.ip_options.ipv4_dscp_and_ecn =
                        Some(packet_formats::ip::DscpAndEcn::new((value >> 2) as u8, 0)),
                _ => unreachable!(),
            })
        );
        Ok(())
    }
    /// What the TCP state machine knows about a connection, for diagnosing it; works in every state.
    pub fn tcp_info(&mut self, id: SocketId) -> Result<TcpInfo, Error> {
        let core = self.sockets[self.index(id)?].core.clone();
        Ok(TcpInfo::from(tcp!(self, &core, get_tcp_info())))
    }
    pub fn bind(&mut self, id: SocketId, address: Endpoint) -> Result<(), Error> {
        self.bind_ip(id, IpEndpoint::V4(address))
    }
    pub fn bind_ip(&mut self, id: SocketId, address: IpEndpoint) -> Result<(), Error> {
        if let IpEndpoint::V6(e) = address {
            return self.bind6(id, e);
        }
        let IpEndpoint::V4(address) = address else {
            unreachable!()
        };
        let i = self.index(id)?;
        if self.sockets[i].mode != Mode::New {
            return Err(Error::WrongState);
        }
        if address.address != [0; 4] && !self.is_local(address.address) {
            return Err(Error::AddressUnavailable);
        }
        self.ensure_local_alias(address.address)?;
        let CoreSocket::V4(core) = self.sockets[i].core.clone() else {
            return Err(Error::Invalid);
        };
        let addr = SpecifiedAddr::new(Ipv4Addr::new(address.address)).map(ZonedAddr::Unzoned);
        self.api()
            .tcp::<Ipv4>()
            .bind(&core, addr, NonZeroU16::new(address.port))
            .map_err(bind_error)?;
        self.sockets[i].mode = Mode::Bound;
        Ok(())
    }
    pub fn listen(&mut self, id: SocketId, backlog: usize) -> Result<(), Error> {
        let i = self.index(id)?;
        let backlog = backlog.clamp(1, MAX_BACKLOG);
        if self.sockets[i].mode == Mode::New {
            let address = match self.sockets[i].core {
                CoreSocket::V4(_) => IpEndpoint::V4(Endpoint::default()),
                CoreSocket::V6(_) => IpEndpoint::V6(Endpoint6::default()),
            };
            self.bind_ip(id, address)?;
        }
        if self.sockets[i].mode != Mode::Bound {
            return Err(Error::WrongState);
        }
        if self.accounted() + backlog > MAX_SOCKETS {
            return Err(Error::NoResources);
        }
        let core = self.sockets[i].core.clone();
        tcp!(self, &core, listen(NonZeroUsize::new(backlog).unwrap())).map_err(|e| match e {
            ListenError::ListenerExists => Error::AddressInUse,
            _ => Error::WrongState,
        })?;
        self.sockets[i].mode = Mode::Listening(backlog);
        self.listeners.push(self.sockets[i].id);
        Ok(())
    }
    pub fn connect(&mut self, id: SocketId, remote: Endpoint) -> Result<(), Error> {
        self.connect_ip(id, IpEndpoint::V4(remote))
    }
    pub fn connect_ip(&mut self, id: SocketId, remote: IpEndpoint) -> Result<(), Error> {
        if let IpEndpoint::V6(e) = remote {
            return self.connect6(id, e);
        }
        let IpEndpoint::V4(remote) = remote else {
            unreachable!()
        };
        let i = self.index(id)?;
        if remote.port == 0 || remote.address == [0; 4] {
            return Err(Error::Invalid);
        }
        if !self.reaches(Family::Ipv4) && !self.is_local(remote.address) {
            return Err(Error::NoRoute);
        }
        if matches!(self.sockets[i].mode, Mode::Listening(_)) {
            return Err(Error::WrongState);
        }
        if let Some(old) = self.sockets[i].remote {
            if old != IpEndpoint::V4(remote) {
                return Err(Error::Invalid);
            }
        }
        self.refresh(i);
        if let Some(error) = self.sockets[i].error {
            return Err(error);
        }
        if self.sockets[i].mode == Mode::Connected {
            return Ok(());
        }
        self.ensure_local_alias(remote.address)?;
        // Preserve the conventional loopback source when adding a 127/8 alias.
        if remote.address[0] == 127 && self.sockets[i].mode == Mode::New {
            self.bind(
                id,
                Endpoint {
                    address: [127, 0, 0, 1],
                    port: 0,
                },
            )?;
        }
        let CoreSocket::V4(core) = self.sockets[i].core.clone() else {
            return Err(Error::Invalid);
        };
        let result = self.api().tcp::<Ipv4>().connect(
            &core,
            Some(ZonedAddr::Unzoned(
                SpecifiedAddr::new(Ipv4Addr::new(remote.address)).ok_or(Error::Invalid)?,
            )),
            NonZeroU16::new(remote.port).unwrap(),
        );
        self.sockets[i].remote = Some(IpEndpoint::V4(remote));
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
            Err(error) => {
                let error = connect_error(error);
                self.sockets[i].error = Some(error);
                Err(error)
            }
        }
    }
    pub fn accept(&mut self, id: SocketId) -> Result<(SocketId, Endpoint), Error> {
        if !matches!(self.sockets[self.index(id)?].core, CoreSocket::V4(_)) {
            return Err(Error::Invalid);
        }
        let (id, address) = self.accept_ip(id)?;
        match address {
            IpEndpoint::V4(e) => Ok((id, e)),
            IpEndpoint::V6(_) => {
                let _ = self.abort(id);
                Err(Error::Invalid)
            }
        }
    }
    pub fn accept_ip(&mut self, id: SocketId) -> Result<(SocketId, IpEndpoint), Error> {
        if matches!(self.sockets[self.index(id)?].core, CoreSocket::V6(_)) {
            return self.accept6(id);
        }
        let i = self.index(id)?;
        if !matches!(self.sockets[i].mode, Mode::Listening(_)) {
            return Err(Error::WrongState);
        }
        if self.accounted() >= MAX_SOCKETS {
            return Err(Error::NoResources);
        }
        let CoreSocket::V4(core) = self.sockets[i].core.clone() else {
            unreachable!()
        };
        // A retired passive child can remain in the upstream accept queue.
        // Drain closed entries within the listener's bounded backlog budget.
        let mut accepted = None;
        for _ in 0..MAX_BACKLOG {
            let (child, peer, buffers) =
                self.api()
                    .tcp::<Ipv4>()
                    .accept(&core)
                    .map_err(|e| match e {
                        AcceptError::WouldBlock => Error::WouldBlock,
                        _ => Error::WrongState,
                    })?;
            if self.api().tcp::<Ipv4>().get_tcp_info(&child).state == TcpSocketState::Close {
                self.api().tcp::<Ipv4>().close(child);
                if !self.reaches(Family::Ipv4) && !self.is_local(peer.ip.addr().ipv4_bytes()) {
                    return Err(Error::NoRoute);
                }
                continue;
            }
            accepted = Some((child, peer, buffers));
            break;
        }
        let (child, peer, buffers) = accepted.ok_or(Error::WouldBlock)?;
        let remote = Endpoint {
            address: peer.ip.addr().ipv4_bytes(),
            port: peer.port.get(),
        };
        if !self.reaches(Family::Ipv4) && !self.is_local(remote.address) {
            let cookie = child.socket_cookie().export_value();
            self.api()
                .tcp::<Ipv4>()
                .disconnect_bound(&IpSocketMatcher::<()>::Cookie(SocketCookieMatcher {
                    cookie,
                    invert: false,
                }));
            self.api().tcp::<Ipv4>().close(child);
            return Err(Error::NoRoute);
        }
        let child = self.allocate(
            CoreSocket::V4(child),
            SocketExtra::default(),
            Some(buffers),
            Mode::Connected,
            Some(IpEndpoint::V4(remote)),
        )?;
        Ok((child, IpEndpoint::V4(remote)))
    }
    fn attach_buffers(&mut self, i: usize) {
        if self.sockets[i].buffers.is_none() {
            self.sockets[i].buffers = self.sockets[i].extra.take();
        }
    }
    fn refresh(&mut self, i: usize) {
        let core = self.sockets[i].core.clone();
        if let Some(error) = tcp!(self, &core, get_socket_error()) {
            if self.sockets[i].error.is_none() {
                self.sockets[i].error = Some(connection_error(error));
            }
        }
        let state = tcp!(self, &core, get_tcp_info()).state;
        if eof(state) && state != TcpSocketState::Close {
            self.sockets[i].peer_finished = true;
        }
        if self.sockets[i].mode == Mode::Connecting && connected(state) {
            self.sockets[i].mode = Mode::Connected;
            self.attach_buffers(i);
        }
    }
    pub fn read(
        &mut self,
        id: SocketId,
        destination: &mut [u8],
        peek: bool,
    ) -> Result<usize, Error> {
        let i = self.index(id)?;
        self.refresh(i);
        if destination.is_empty() {
            return Ok(0);
        }
        if self.sockets[i].receive_closed {
            return Ok(0);
        }
        if let Some(buffers) = &self.sockets[i].buffers {
            let count = if peek {
                buffers.peek(destination)
            } else {
                buffers.read(destination)
            };
            if count > 0 {
                if !peek {
                    let core = self.sockets[i].core.clone();
                    tcp!(self, &core, on_receive_buffer_read());
                }
                return Ok(count);
            }
        }
        if self.sockets[i].peer_finished {
            return Ok(0);
        }
        if let Some(error) = self.sockets[i].error {
            return Err(error);
        }
        let core = self.sockets[i].core.clone();
        let state = tcp!(self, &core, get_tcp_info()).state;
        if eof(state) && matches!(self.sockets[i].mode, Mode::Connected) {
            Ok(0)
        } else if matches!(
            self.sockets[i].mode,
            Mode::New | Mode::Bound | Mode::Listening(_)
        ) {
            Err(Error::NotConnected)
        } else {
            Err(Error::WouldBlock)
        }
    }
    pub fn write(&mut self, id: SocketId, source: &[u8]) -> Result<usize, Error> {
        let i = self.index(id)?;
        self.refresh(i);
        if self.sockets[i].send_closed {
            return Err(Error::BrokenPipe);
        }
        if let Some(error) = self.sockets[i].error {
            return Err(error);
        }
        if self.sockets[i].mode != Mode::Connected {
            return Err(Error::NotConnected);
        }
        if source.is_empty() {
            return Ok(0);
        }
        let core = self.sockets[i].core.clone();
        let count = tcp!(
            self,
            &core,
            with_send_buffer(|buffer| buffer.enqueue(source))
        )
        .ok_or(Error::BrokenPipe)?;
        if count == 0 {
            return Err(Error::WouldBlock);
        }
        tcp!(self, &core, do_send());
        Ok(count)
    }
    pub fn shutdown(&mut self, id: SocketId, direction: Shutdown) -> Result<(), Error> {
        if self.udp_index(id).is_some() {
            return self.udp_shutdown(id, direction);
        }
        if self.echo_index(id).is_some() {
            return self.echo_shutdown(id, direction);
        }
        let i = self.index(id)?;
        self.refresh(i);
        if self.sockets[i].mode != Mode::Connected {
            return Err(Error::NotConnected);
        }
        let core = self.sockets[i].core.clone();
        let operation = match direction {
            Shutdown::Read => ShutdownType::Receive,
            Shutdown::Write => ShutdownType::Send,
            Shutdown::Both => ShutdownType::SendAndReceive,
        };
        tcp!(self, &core, shutdown(operation)).map_err(|_| Error::NotConnected)?;
        if matches!(direction, Shutdown::Read | Shutdown::Both) {
            self.sockets[i].receive_closed = true;
        }
        if matches!(direction, Shutdown::Write | Shutdown::Both) {
            self.sockets[i].send_closed = true;
        }
        Ok(())
    }
    pub fn readiness(&mut self, id: SocketId) -> Result<Readiness, Error> {
        if self.udp_index(id).is_some() {
            return self.udp_readiness(id);
        }
        if self.echo_index(id).is_some() {
            return self.echo_readiness(id);
        }
        let i = self.index(id)?;
        self.refresh(i);
        let socket = &self.sockets[i];
        if let Mode::Listening(_) = socket.mode {
            return Ok(Readiness {
                readable: socket.extra.accept_ready(),
                accept: socket.extra.accept_ready(),
                error: socket.error.is_some(),
                ..Default::default()
            });
        }
        let buffered = socket.buffers.as_ref().map_or(0, ClientBuffers::readable);
        let core = socket.core.clone();
        let state = tcp!(self, &core, get_tcp_info()).state;
        let writable = tcp!(
            self,
            &core,
            with_send_buffer(|buffer| {
                use netstack3_tcp::Buffer as _;
                let x = buffer.limits();
                x.len < x.capacity
            })
        )
        .unwrap_or(false);
        let socket = &self.sockets[i];
        let is_connected = socket.mode == Mode::Connected;
        Ok(Readiness {
            readable: buffered > 0 || (is_connected && (eof(state) || socket.receive_closed)),
            writable: (is_connected && !socket.send_closed && writable) || socket.error.is_some(),
            accept: false,
            connected: is_connected,
            hangup: matches!(socket.mode, Mode::Connected | Mode::Connecting)
                && state == TcpSocketState::Close,
            error: socket.error.is_some(),
        })
    }
    pub fn local_addr(&mut self, id: SocketId) -> Result<Endpoint, Error> {
        match self.local_addr_ip(id)? {
            IpEndpoint::V4(e) => Ok(e),
            _ => Err(Error::Invalid),
        }
    }
    pub fn local_addr_ip(&mut self, id: SocketId) -> Result<IpEndpoint, Error> {
        if self.udp_index(id).is_some() {
            return self.udp_local_addr(id);
        }
        if self.echo_index(id).is_some() {
            return self.echo_local_addr(id);
        }
        let i = self.index(id)?;
        let CoreSocket::V4(core) = self.sockets[i].core.clone() else {
            return self.local_addr6(id).map(IpEndpoint::V6);
        };
        Ok(IpEndpoint::V4(
            match self.api().tcp::<Ipv4>().get_info(&core) {
                SocketInfo::Unbound(_) => Endpoint::default(),
                SocketInfo::Bound(x) => Endpoint {
                    address: x.addr.map_or([0; 4], |a| a.addr().ipv4_bytes()),
                    port: x.port.get(),
                },
                SocketInfo::Connection(x) => Endpoint {
                    address: x.local_addr.ip.addr().ipv4_bytes(),
                    port: x.local_addr.port.get(),
                },
            },
        ))
    }
    pub fn peer_addr(&mut self, id: SocketId) -> Result<Endpoint, Error> {
        match self.peer_addr_ip(id)? {
            IpEndpoint::V4(e) => Ok(e),
            _ => Err(Error::Invalid),
        }
    }
    pub fn peer_addr_ip(&mut self, id: SocketId) -> Result<IpEndpoint, Error> {
        if let Some(i) = self.udp_index(id) {
            return self.datagrams[i].remote.ok_or(Error::NotConnected);
        }
        if self.echo_index(id).is_some() {
            return Err(Error::NotConnected);
        }
        Ok(self.sockets[self.index(id)?]
            .remote
            .ok_or(Error::NotConnected)?)
    }
    pub fn peek_error(&mut self, id: SocketId) -> Result<Option<Error>, Error> {
        if self.udp_index(id).is_some() {
            return self.udp_error(id, false);
        }
        if self.echo_index(id).is_some() {
            return self.echo_error(id, false);
        }
        let i = self.index(id)?;
        self.refresh(i);
        Ok(self.sockets[i].error)
    }
    pub fn take_error(&mut self, id: SocketId) -> Result<Option<Error>, Error> {
        if self.udp_index(id).is_some() {
            return self.udp_error(id, true);
        }
        if self.echo_index(id).is_some() {
            return self.echo_error(id, true);
        }
        let i = self.index(id)?;
        self.refresh(i);
        Ok(self.sockets[i].error.take())
    }
    pub fn close(&mut self, id: SocketId) -> Result<(), Error> {
        if self.udp_index(id).is_some() {
            return self.udp_close(id);
        }
        if self.echo_index(id).is_some() {
            return self.echo_close(id);
        }
        let i = self.index(id)?;
        if self.sockets[i].mode == Mode::Connecting {
            self.force(i);
            self.remove(i);
            return Ok(());
        }
        if matches!(
            self.sockets[i].mode,
            Mode::New | Mode::Bound | Mode::Listening(_)
        ) {
            self.remove(i);
            return Ok(());
        }
        // Data no one will read: its sender should know that now, as nothing else will tell it.
        if self.unread(i) != 0 {
            self.force(i);
            self.remove(i);
            return Ok(());
        }
        let core = self.sockets[i].core.clone();
        let _ = tcp!(self, &core, shutdown(ShutdownType::Send));
        self.sockets[i].send_closed = true;
        let unsent = self.unsent(i);
        let deadline = self.now.saturating_add(ABANDON_NS);
        self.sockets[i].closing = Some(Closing { deadline, unsent });
        self.closing.push(id);
        self.next_closing = self.next_closing.min(deadline);
        Ok(())
    }
    pub fn abort(&mut self, id: SocketId) -> Result<(), Error> {
        if self.udp_index(id).is_some() {
            return self.udp_close(id);
        }
        if self.echo_index(id).is_some() {
            return self.echo_close(id);
        }
        let i = self.index(id)?;
        self.force(i);
        self.remove(i);
        Ok(())
    }
    fn unread(&self, i: usize) -> usize {
        self.sockets[i]
            .buffers
            .as_ref()
            .map_or(0, ClientBuffers::readable)
    }
    fn unsent(&mut self, i: usize) -> usize {
        let core = self.sockets[i].core.clone();
        tcp!(
            self,
            &core,
            with_send_buffer(|buffer| {
                use netstack3_tcp::Buffer as _;
                buffer.limits().len
            })
        )
        .unwrap_or(0)
    }
    fn force(&mut self, i: usize) {
        let core = self.sockets[i].core.clone();
        let cookie = match &core {
            CoreSocket::V4(c) => c.socket_cookie().export_value(),
            CoreSocket::V6(c) => c.socket_cookie().export_value(),
        };
        let matcher = IpSocketMatcher::<()>::Cookie(SocketCookieMatcher {
            cookie,
            invert: false,
        });
        match core {
            CoreSocket::V4(_) => {
                self.api().tcp::<Ipv4>().disconnect_bound(&matcher);
            }
            CoreSocket::V6(_) => {
                self.api().tcp::<Ipv6>().disconnect_bound(&matcher);
            }
        }
    }
    fn remove(&mut self, i: usize) {
        let socket = self.sockets.remove(i);
        let cookie = match &socket.core {
            CoreSocket::V4(c) => c.socket_cookie().export_value(),
            CoreSocket::V6(c) => c.socket_cookie().export_value(),
        };
        if let Ok(at) = self.cookies.binary_search_by_key(&cookie, |c| c.0) {
            self.cookies.remove(at);
        }
        if matches!(socket.mode, Mode::Listening(_)) {
            self.listeners.retain(|l| *l != socket.id);
        }
        if socket.closing.is_some() {
            self.closing.retain(|c| *c != socket.id);
        }
        match socket.core {
            CoreSocket::V4(c) => self.api().tcp::<Ipv4>().close(c),
            CoreSocket::V6(c) => self.api().tcp::<Ipv6>().close(c),
        };
    }
    pub fn set_link(&mut self, up: bool) {
        self.set_link_on(0, up)
    }
    /// Whether one link is up: 0 for the first, 1 for the one `add_ethernet` added.
    pub fn set_link_on(&mut self, link: usize, up: bool) {
        if link == 1 {
            self.set_second_link(up);
            return;
        }
        if self.second.is_some() {
            let was = self.link;
            self.set_first_link(up);
            if was != up {
                self.set_routes4();
            }
            return;
        }
        self.set_first_link(up);
    }
    fn set_first_link(&mut self, up: bool) {
        self.all_changed = true;
        if self.link != up && self.ipv6.is_some() {
            let device = self.external_id();
            if self
                .api()
                .device_ip::<Ipv6>()
                .update_configuration(
                    &device,
                    IpDeviceConfigurationUpdate {
                        ip_enabled: Some(up),
                        ..Default::default()
                    }
                    .into(),
                )
                .is_err()
            {
                self.bindings.mark_failed();
            }
        }
        if self.link && !up && self.second.is_some() {
            // IPv6 is only on this link. For IPv4, the other link carries what doesn't use this link's address.
            self.discard_output();
            let external = ExternalFlows {
                address: self.config.address,
                address6: self.ipv6.and_then(|c| c.address),
                link_local: self.link_local,
            };
            self.api().tcp::<Ipv6>().disconnect_bound(&external);
            for i in 0..self.sockets.len() {
                if matches!(self.sockets[i].remote, Some(r @ IpEndpoint::V6(_)) if !self.is_local_ip(r)) {
                    self.force(i);
                    self.sockets[i].error = Some(Error::NoRoute);
                }
            }
            self.udp_link_down(Family::Ipv6);
            self.link_lost(self.config.address);
        } else if self.link && !up {
            self.discard_output();
            let external = ExternalFlows {
                address: self.config.address,
                address6: self.ipv6.and_then(|c| c.address),
                link_local: self.link_local,
            };
            self.api().tcp::<Ipv4>().disconnect_bound(&external);
            self.api().tcp::<Ipv6>().disconnect_bound(&external);
            for i in 0..self.sockets.len() {
                if self.sockets[i].remote.is_some_and(|r| !self.is_local_ip(r)) {
                    self.force(i);
                    self.sockets[i].error = Some(Error::NoRoute);
                }
            }
            self.udp_link_down(Family::Ipv4);
            self.udp_link_down(Family::Ipv6);
        }
        self.link = up;
        if !up {
            self.discard_output();
        }
    }
    pub fn is_local(&self, address: [u8; 4]) -> bool {
        address[0] == 127
            || (address != [0; 4]
                && (address == self.config.address
                    || self.second.as_ref().is_some_and(|s| s.config.address == address)
                    || self.tun_has4(address)))
    }
    fn ensure_local_alias(&mut self, address: [u8; 4]) -> Result<(), Error> {
        if address[0] != 127 || address == [127, 0, 0, 1] || self.aliases.contains(&address) {
            return Ok(());
        }
        self.prune_aliases();
        if self.aliases.len() >= MAX_SOCKETS {
            return Err(Error::NoResources);
        }
        self.aliases
            .try_reserve(1)
            .map_err(|_| Error::NoResources)?;
        let device = self.loopback.as_ref().unwrap().clone().into();
        self.api()
            .device_ip::<Ipv4>()
            .add_ip_addr_subnet(
                &device,
                AddrSubnet::new(Ipv4Addr::new(address), 32).map_err(|_| Error::Invalid)?,
            )
            .map_err(|_| Error::AddressUnavailable)?;
        self.aliases.push(address);
        Ok(())
    }
    fn prune_aliases(&mut self) {
        let mut n = 0;
        while n < self.aliases.len() {
            let alias = self.aliases[n];
            let mut used = false;
            for i in 0..self.sockets.len() {
                let CoreSocket::V4(core) = self.sockets[i].core.clone() else {
                    continue;
                };
                let local = match self.api().tcp::<Ipv4>().get_info(&core) {
                    SocketInfo::Bound(x) => x.addr.map(|x| x.addr().ipv4_bytes()),
                    SocketInfo::Connection(x) => Some(x.local_addr.ip.addr().ipv4_bytes()),
                    _ => None,
                };
                if local == Some(alias)
                    || self.sockets[i]
                        .remote
                        .is_some_and(|x| matches!(x,IpEndpoint::V4(e) if e.address == alias))
                {
                    used = true;
                    break;
                }
            }
            if !used {
                used = self.udp_uses_alias(alias) || self.echo_uses_alias(alias);
            }
            if used {
                n += 1
            } else {
                let device = self.loopback.as_ref().unwrap().clone().into();
                let _ = self
                    .api()
                    .device_ip::<Ipv4>()
                    .del_ip_addr(&device, SpecifiedAddr::new(Ipv4Addr::new(alias)).unwrap());
                self.aliases.swap_remove(n);
            }
        }
    }
    pub fn discard_output(&mut self) {
        self.bindings.clear_output();
    }
    pub fn take_output(&mut self) -> Option<Output> {
        self.bindings.pop_output()
    }
    pub fn receive_ip(&mut self, family: Family, packet: &[u8]) -> Result<(), Error> {
        let Some(External::Ip(device)) = self.external.as_ref() else {
            return Err(Error::Invalid);
        };
        if !self.link
            || packet.len() > self.config.mtu as usize
            || !valid_ip(family, packet)
            || (family == Family::Ipv6 && self.ipv6.is_none())
            || (family == Family::Ipv4 && self.config.address == [0; 4])
        {
            return Err(Error::Invalid);
        }
        let device = device.clone();
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(packet.len())
            .map_err(|_| Error::NoResources)?;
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
    pub fn receive_ethernet(&mut self, frame: &[u8]) -> Result<(), Error> {
        self.receive_ethernet_on(0, frame)
    }
    /// A frame from one link: 0 for the first, 1 for the one `add_ethernet` added, which takes no IPv6.
    pub fn receive_ethernet_on(&mut self, link: usize, frame: &[u8]) -> Result<(), Error> {
        if link >= self.links() {
            return Err(Error::Invalid);
        }
        let l = self.link_state(link);
        if !l.up
            || frame.len() < 14
            || frame.len() > l.config.mtu as usize + 18
            || frame.len() > 2048
        {
            return Err(Error::Invalid);
        }
        let ip = &frame[14..];
        if frame[12..14] == [8, 0] {
            if ip.len() < 20 {
                return Err(Error::Invalid);
            }
            let len = u16::from_be_bytes([ip[2], ip[3]]) as usize;
            if len > ip.len() || !valid_ip(Family::Ipv4, &ip[..len]) {
                return Err(Error::Invalid);
            }
        } else if frame[12..14] == [0x86, 0xdd] {
            if link != 0 || self.ipv6.is_none() || ip.len() < 40 {
                return Err(Error::Invalid);
            }
            let len = 40 + u16::from_be_bytes([ip[4], ip[5]]) as usize;
            if len > ip.len() || !valid_ip(Family::Ipv6, &ip[..len]) {
                return Err(Error::Invalid);
            }
        } else if frame[12..14] != [8, 6] {
            return Err(Error::Invalid);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(frame.len())
            .map_err(|_| Error::NoResources)?;
        bytes.extend_from_slice(frame);
        let device = match (link, self.external.as_ref(), self.second.as_ref()) {
            (0, Some(External::Ethernet(device)), _) => device.clone(),
            (1, _, Some(second)) => second.device.clone(),
            _ => return Err(Error::Invalid),
        };
        self.api().device::<EthernetLinkDevice>().receive_frame(
            RecvEthernetFrameMeta {
                device_id: device,
                parsing_context: Default::default(),
                gso_info: None,
            },
            Buf::new(bytes, ..),
        );
        Ok(())
    }
    /// Bounded metadata diagnostics; no client identifiers or packet payloads.
    pub fn resources(&mut self) -> Resources {
        let mut resources = Resources::default();
        self.api().filter().inspect_state(&mut ResourceInspector {
            result: &mut resources,
            ipv4: false,
            conntrack: false,
        });
        resources.queued_frames = self.bindings.frame_count();
        resources.dropped_frames = self.bindings.frames_dropped();
        resources.scheduled_timers = self.bindings.timer_count();
        resources
    }
    pub fn take_ethernet(&mut self) -> Option<Vec<u8>> {
        self.bindings.pop_frame().map(|f| f.0)
    }
    /// The next frame for one link to send.
    pub fn take_ethernet_on(&mut self, link: usize) -> Option<Vec<u8>> {
        if link >= self.links() {
            return None;
        }
        self.bindings.pop_frame_on(link).map(|f| f.0)
    }
    pub fn next_deadline(&self) -> Option<u64> {
        self.bindings
            .next_deadline()
            .map(|x| x.0)
            .into_iter()
            .chain((!self.closing.is_empty()).then_some(self.next_closing))
            .min()
    }
    /// A closed socket: true once it is gone.
    fn finish_closing(&mut self, i: usize) -> bool {
        self.refresh(i);
        let unsent = self.unsent(i);
        let now = self.now;
        let closing = self.sockets[i].closing.as_mut().unwrap();
        if unsent < closing.unsent {
            closing.unsent = unsent;
            closing.deadline = now.saturating_add(ABANDON_NS);
        }
        let deadline = closing.deadline;
        let core = self.sockets[i].core.clone();
        let state = tcp!(self, &core, get_tcp_info()).state;
        // By TIME_WAIT everything sent has been acknowledged. Waiting there holds a slot for nothing: the peer has
        // finished too, and all a retransmitted FIN can get is a reset.
        if matches!(state, TcpSocketState::Close | TcpSocketState::TimeWait)
            || deadline <= self.now
            || self.unread(i) != 0
        {
            if state != TcpSocketState::Close {
                self.force(i)
            }
            self.remove(i);
            return true;
        }
        false
    }
    /// Goes through the sockets that activity has reached, which is all that can have changed by itself.
    fn collect_activity(&mut self) {
        // No one has asked for a while, as a test needn't.
        if self.changed.len() >= MAX_SOCKETS {
            self.changed.clear();
            self.all_changed = true;
        }
        let mut active = core::mem::take(&mut self.active);
        self.all_changed |= self.bindings.take_active_sockets(&mut active);
        active.sort_unstable();
        active.dedup();
        for cookie in active.drain(..) {
            let Ok(at) = self.cookies.binary_search_by_key(&cookie, |c| c.0) else {
                continue;
            };
            let id = self.cookies[at].1;
            let Ok(i) = self.sockets.binary_search_by_key(&id.0, |s| s.id.0) else {
                continue;
            };
            if self.sockets[i].closing.is_some() {
                self.finish_closing(i);
            } else {
                self.refresh(i);
                self.changed.push(id);
            }
        }
        self.active = active;
        for at in 0..self.listeners.len() {
            let id = self.listeners[at];
            let Ok(i) = self.sockets.binary_search_by_key(&id.0, |s| s.id.0) else {
                continue;
            };
            let ready = self.sockets[i].extra.accept_ready();
            if ready != self.sockets[i].accept_reported {
                self.sockets[i].accept_reported = ready;
                self.changed.push(id);
            }
        }
        // A datagram can arrive for any of these, with nothing saying which. There are few.
        for d in &self.datagrams {
            self.changed.push(d.id);
        }
        for e in &self.echoes {
            self.changed.push(e.id);
        }
    }
    /// Adds the sockets whose readiness may have changed since this was last asked, not counting what the caller did to
    /// them itself. True if that could be any socket.
    pub fn take_changed(&mut self, into: &mut Vec<SocketId>) -> bool {
        self.collect_activity();
        into.append(&mut self.changed);
        core::mem::take(&mut self.all_changed)
    }
    pub fn pump(&mut self, now_ns: u64) -> Pump {
        self.now = self.now.max(now_ns);
        self.bindings.set_now(Instant(self.now));
        let mut timer_work = 0;
        while timer_work < TIMER_BATCH {
            let Some((dispatch, unique)) = self.bindings.take_due_timer() else {
                break;
            };
            self.api().handle_timer(dispatch, unique);
            timer_work += 1;
        }
        self.loopback_pending |= self.bindings.take_rx_pending();
        if self.loopback_pending {
            for _ in 0..LOOPBACK_BATCH {
                let id = self.loopback.as_ref().unwrap().clone();
                match self.api().receive_queue().handle_queued_frames(&id) {
                    WorkQueueReport::AllDone => {
                        self.loopback_pending = false;
                        break;
                    }
                    WorkQueueReport::Pending => {}
                }
            }
        }
        self.loopback_pending |= self.bindings.take_rx_pending();
        self.apply_ipv6_events();
        self.collect_activity();
        if self.now >= self.next_closing {
            self.next_closing = u64::MAX;
            let closing = core::mem::take(&mut self.closing);
            for id in &closing {
                if let Ok(i) = self.sockets.binary_search_by_key(&id.0, |s| s.id.0) {
                    if !self.finish_closing(i) {
                        let deadline = self.sockets[i].closing.as_ref().unwrap().deadline;
                        self.next_closing = self.next_closing.min(deadline);
                    }
                }
            }
            // `remove` found none in the list, which was empty: those still here go back.
            self.closing = closing;
            let sockets = &self.sockets;
            self.closing
                .retain(|id| sockets.binary_search_by_key(&id.0, |s| s.id.0).is_ok());
        }
        let sockets = self.sockets.len() + self.datagrams.len() + self.echoes.len();
        if !self.aliases.is_empty() && sockets < self.alias_check {
            self.prune_aliases();
        }
        self.alias_check = sockets;
        Pump {
            more_work: self.loopback_pending
                || self
                    .bindings
                    .next_deadline()
                    .is_some_and(|x| x.0 <= self.now),
            failed: self.bindings.failed(),
        }
    }
}
fn route(
    subnet: Subnet<Ipv4Addr>,
    device: DeviceId<Bindings>,
    gateway: Option<SpecifiedAddr<Ipv4Addr>>,
    metric: u32,
) -> Entry<Ipv4Addr, DeviceId<Bindings>> {
    Entry {
        subnet,
        device,
        gateway,
        metric: Metric::ExplicitMetric(RawMetric(metric)),
        route_preference: Default::default(),
    }
}
fn connected(state: TcpSocketState) -> bool {
    matches!(
        state,
        TcpSocketState::Established
            | TcpSocketState::FinWait1
            | TcpSocketState::FinWait2
            | TcpSocketState::CloseWait
            | TcpSocketState::Closing
            | TcpSocketState::LastAck
            | TcpSocketState::TimeWait
    )
}
fn eof(state: TcpSocketState) -> bool {
    matches!(
        state,
        TcpSocketState::CloseWait
            | TcpSocketState::Closing
            | TcpSocketState::LastAck
            | TcpSocketState::TimeWait
            | TcpSocketState::Close
    )
}
fn bind_error(error: BindError) -> Error {
    match error {
        BindError::AlreadyBound => Error::WrongState,
        BindError::LocalAddressError(netstack3_core::error::LocalAddressError::AddressInUse) => {
            Error::AddressInUse
        }
        BindError::LocalAddressError(
            netstack3_core::error::LocalAddressError::FailedToAllocateLocalPort,
        ) => Error::NoResources,
        _ => Error::AddressUnavailable,
    }
}
fn connect_error(error: ConnectError) -> Error {
    match error {
        ConnectError::NoPort => Error::NoResources,
        ConnectError::NoRoute => Error::NoRoute,
        ConnectError::Pending => Error::WouldBlock,
        ConnectError::ConnectionExists => Error::AddressInUse,
        ConnectError::ConnectionError(error) => connection_error(error),
        ConnectError::Aborted => Error::Refused,
        _ => Error::WrongState,
    }
}
fn connection_error(error: ConnectionError) -> Error {
    match error {
        ConnectionError::ConnectionRefused => Error::Refused,
        ConnectionError::ConnectionReset | ConnectionError::Aborted => Error::Reset,
        ConnectionError::TimedOut => Error::TimedOut,
        _ => Error::NoRoute,
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        while !self.sockets.is_empty() {
            self.force(0);
            self.remove(0);
        }
        while let Some(socket) = self.datagrams.last() {
            let id = socket.id;
            let _ = self.udp_close(id);
        }
        while let Some(socket) = self.echoes.last() {
            let id = socket.id;
            let _ = self.echo_close(id);
        }
        self.remove_second();
        self.remove_tuns();
        let table6 = self.api().routes::<Ipv6>().main_table_id();
        self.api().routes::<Ipv6>().set_routes(&table6, Vec::new());
        drop(table6);
        let table = self.api().routes::<Ipv4>().main_table_id();
        self.api().routes::<Ipv4>().set_routes(&table, Vec::new());
        drop(table);
        if let Some(device) = self.external.take() {
            match device {
                External::Ethernet(d) => {
                    let _ = self.api().device::<EthernetLinkDevice>().remove_device(d);
                }
                External::Ip(d) => {
                    let _ = self.api().device::<PureIpDevice>().remove_device(d);
                }
            }
        }
        if let Some(device) = self.loopback.take() {
            let _ = self.api().device::<LoopbackDevice>().remove_device(device);
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Resources {
    pub conntrack_entries: usize,
    pub conntrack_capacity: usize,
    pub conntrack_limit_hits: u64,
    pub conntrack_limit_drops: u64,
    pub connection_object_bytes: usize,
    pub connection_alignment: usize,
    pub tuple_bytes: usize,
    pub queued_frames: usize,
    /// Output frames lost to a full link queue since the engine started.
    pub dropped_frames: u64,
    pub scheduled_timers: usize,
    pub ipv6_conntrack_entries: usize,
    pub ipv6_conntrack_capacity: usize,
    pub ipv6_conntrack_limit_hits: u64,
    pub ipv6_conntrack_limit_drops: u64,
    pub ipv6_connection_object_bytes: usize,
    pub ipv6_tuple_bytes: usize,
}
struct ResourceInspector<'a> {
    result: &'a mut Resources,
    ipv4: bool,
    conntrack: bool,
}
impl netstack3_core::inspect::Inspector for ResourceInspector<'_> {
    type ChildInspector<'a> = ResourceInspector<'a>;
    fn record_child<F: FnOnce(&mut Self::ChildInspector<'_>)>(&mut self, name: &str, f: F) {
        if self.conntrack && name == "connections" {
            return;
        }
        let ipv4 = if name == "IPv4" {
            true
        } else if name == "IPv6" {
            false
        } else {
            self.ipv4
        };
        let conntrack = self.conntrack || name == "conntrack";
        f(&mut ResourceInspector {
            result: self.result,
            ipv4,
            conntrack,
        });
    }
    fn record_unnamed_child<F: FnOnce(&mut Self::ChildInspector<'_>)>(&mut self, _f: F) {}
    fn record_usize<T: Into<usize>>(&mut self, name: &str, value: T) {
        if !self.conntrack {
            return;
        }
        let value = value.into();
        if !self.ipv4 {
            match name {
                "num_entries" => self.result.ipv6_conntrack_entries = value,
                "table_capacity" => self.result.ipv6_conntrack_capacity = value,
                "connection_object_bytes" => self.result.ipv6_connection_object_bytes = value,
                "tuple_bytes" => self.result.ipv6_tuple_bytes = value,
                _ => {}
            }
            return;
        }
        match name {
            "num_entries" => self.result.conntrack_entries = value,
            "table_capacity" => self.result.conntrack_capacity = value,
            "connection_object_bytes" => self.result.connection_object_bytes = value,
            "connection_alignment" => self.result.connection_alignment = value,
            "tuple_bytes" => self.result.tuple_bytes = value,
            _ => {}
        }
    }
    fn record_uint<T: Into<u64>>(&mut self, name: &str, value: T) {
        if !self.conntrack {
            return;
        }
        if !self.ipv4 {
            match name {
                "table_limit_hits" => self.result.ipv6_conntrack_limit_hits = value.into(),
                "table_limit_drops" => self.result.ipv6_conntrack_limit_drops = value.into(),
                _ => {}
            }
            return;
        }
        match name {
            "table_limit_hits" => self.result.conntrack_limit_hits = value.into(),
            "table_limit_drops" => self.result.conntrack_limit_drops = value.into(),
            _ => {}
        }
    }
    fn record_int<T: Into<i64>>(&mut self, _: &str, _: T) {}
    fn record_double<T: Into<f64>>(&mut self, _: &str, _: T) {}
    fn record_str(&mut self, _: &str, _: &str) {}
    fn record_string(&mut self, _: &str, _: String) {}
    fn record_bool(&mut self, _: &str, _: bool) {}
}

/// Structural checks shared by raw ingress; transport checksums remain core's responsibility.
pub fn valid_ip(family: Family, p: &[u8]) -> bool {
    match family {
        Family::Ipv4 => {
            p.len() >= 20
                && p[0] >> 4 == 4
                && (p[0] as usize & 15) * 4 >= 20
                && (p[0] as usize & 15) * 4 <= p.len()
                && u16::from_be_bytes([p[2], p[3]]) as usize == p.len()
                && u16::from_be_bytes([p[6], p[7]]) & 0x3fff == 0
        }
        Family::Ipv6 => {
            ipv6::valid_packet(p) && u16::from_be_bytes([p[4], p[5]]) as usize + 40 == p.len()
        }
    }
}
