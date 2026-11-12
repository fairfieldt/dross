// SPDX-License-Identifier: GPL-2.0-only
//! After the port is authorized: DHCP (RFC 2131 DISCOVER/OFFER/REQUEST/ACK,
//! broadcast replies requested), ARP for the gateway (answering ARP requests
//! for our address), then one ICMP echo to the gateway. Frames go out as
//! native-wifi data that the firmware encrypts with the installed keys and
//! come back decrypted through HTT RX, as with ath10k.
use alloc::{collections::VecDeque, format, string::String, vec::Vec};
use dross_abi::Error;
use wcn3990::{htt_tx::{self, Llc}, net as n};

/// dhclient-like retransmission, shortened to fit the WLAN window.
const DHCP_RETRY_NS: u64 = 1_000_000_000;
const ARP_RETRY_NS: u64 = 500_000_000;
const PING_WAIT_NS: u64 = 1_000_000_000;
const TRIES: u32 = 3;
const DISCOVER_TRIES: u32 = 5;
const BROADCAST: [u8; 6] = [0xff; 6];
const PING_DATA: &[u8] = b"dross wlan ping";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Discover,
    Request,
    Arp,
    Ping,
    Done,
}
#[derive(Clone, Copy)]
struct Lease {
    ip: [u8; 4],
    router: [u8; 4],
}
pub(super) struct Net {
    mac: [u8; 6],
    bssid: [u8; 6],
    state: State,
    since: u64,
    tries: u32,
    xid: u32,
    offer: Option<([u8; 4], [u8; 4])>,
    lease: Option<Lease>,
    gateway_mac: Option<[u8; 6]>,
    ping_ident: u16,
    ip_ident: u16,
    out: VecDeque<(&'static str, Vec<u8>)>,
    outcome: Option<Result<(), Error>>,
    rx: u32,
    failed_step: &'static str,
    /// IPv4 frames by protocol (ICMP, IGMP, TCP, UDP, other) and UDP by
    /// destination port; DHCP server frames printed.
    proto: [u32; 5],
    udp_ports: Vec<(u16, u32)>,
    dhcp_seen: u32,
}
const DHCP_PRINT_LIMIT: u32 = 6;
fn ms(t: u64) -> u64 {
    t / 1_000_000
}
fn mac_text(m: [u8; 6]) -> String {
    m.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}
fn random_u32() -> u32 {
    let mut b = [0u8; 4];
    let _ = crate::random::fill(&mut b);
    u32::from_le_bytes(b)
}
fn prefix(mask: [u8; 4]) -> u32 {
    u32::from_be_bytes(mask).count_ones()
}
impl Net {
    pub(super) fn new(mac: [u8; 6], bssid: [u8; 6], now: u64) -> Self {
        let r = random_u32();
        let mut net = Self {
            mac,
            bssid,
            state: State::Discover,
            since: now,
            tries: 0,
            xid: r,
            offer: None,
            lease: None,
            gateway_mac: None,
            ping_ident: (r >> 16) as u16 ^ 0x5a5a,
            ip_ident: r as u16,
            out: VecDeque::new(),
            outcome: None,
            rx: 0,
            failed_step: "net",
            proto: [0; 5],
            udp_ports: Vec::new(),
            dhcp_seen: 0,
        };
        net.discover(now);
        net
    }
    pub(super) fn next_frame(&mut self) -> Option<(&'static str, Vec<u8>)> {
        self.out.pop_front()
    }
    pub(super) fn outcome(&self) -> Option<Result<(), Error>> {
        self.outcome
    }
    /// IPv4 protocol and UDP port histogram.
    pub(super) fn report(&self) {
        let ports: Vec<String> = self.udp_ports.iter().map(|(p, n)| format!("{p}x{n}")).collect();
        crate::println!(
            "wlan-net: ipv4 icmp/igmp/tcp/udp/other={}/{}/{}/{}/{} udp-dst {} dhcp-server-frames={}",
            self.proto[0],
            self.proto[1],
            self.proto[2],
            self.proto[3],
            self.proto[4],
            ports.join(" "),
            self.dhcp_seen
        );
    }
    pub(super) fn failed_step(&self) -> &'static str {
        self.failed_step
    }
    fn fail(&mut self, why: &'static str, e: Error) {
        self.failed_step = why;
        crate::println!("wlan-net: failed {why} state={:?} rx={}", self.state, self.rx);
        self.state = State::Done;
        self.outcome = Some(Err(e));
    }
    fn ip_frame(&mut self, name: &'static str, src: [u8; 4], dst: [u8; 4], protocol: u8, payload: &[u8], dst_mac: [u8; 6]) {
        self.ip_ident = self.ip_ident.wrapping_add(1);
        let ip = n::ipv4(src, dst, protocol, self.ip_ident, payload);
        self.out.push_back((name, htt_tx::llc_frame(self.bssid, self.mac, dst_mac, n::ETHERTYPE_IPV4, &ip)));
    }
    fn dhcp(&mut self, name: &'static str, message: &[u8]) {
        let udp = n::udp([0; 4], [255; 4], 68, 67, message);
        self.ip_frame(name, [0; 4], [255; 4], 17, &udp, BROADCAST);
    }
    fn discover(&mut self, now: u64) {
        self.state = State::Discover;
        self.tries += 1;
        self.since = now;
        let m = n::dhcp_discover(self.xid, self.mac);
        self.dhcp("dhcp discover", &m);
        crate::println!("wlan-net: dhcp discover xid={:#010x} try={} t={}ms", self.xid, self.tries, ms(now));
    }
    fn request(&mut self, now: u64) {
        let Some((ip, server)) = self.offer else { return };
        self.state = State::Request;
        self.tries += 1;
        self.since = now;
        let m = n::dhcp_request(self.xid, self.mac, ip, server);
        self.dhcp("dhcp request", &m);
    }
    fn arp_gateway(&mut self, now: u64) {
        let Some(l) = self.lease else { return };
        self.state = State::Arp;
        self.tries += 1;
        self.since = now;
        let a = n::arp_request(self.mac, l.ip, l.router);
        self.out.push_back(("arp request", htt_tx::llc_frame(self.bssid, self.mac, BROADCAST, n::ETHERTYPE_ARP, &a)));
    }
    fn ping(&mut self, now: u64) {
        let (Some(l), Some(gw)) = (self.lease, self.gateway_mac) else { return };
        self.state = State::Ping;
        self.tries += 1;
        self.since = now;
        let icmp = n::icmp_echo_request(self.ping_ident, self.tries as u16, PING_DATA);
        self.ip_frame("icmp echo", l.ip, l.router, 1, &icmp, gw);
    }
    /// A decrypted data frame from the AP.
    pub(super) fn rx(&mut self, l: Llc<'_>, now: u64) {
        // Unicast to us, broadcast or multicast (group-key frames).
        if l.dst != self.mac && l.dst[0] & 1 == 0 {
            return;
        }
        self.rx += 1;
        match l.ethertype {
            n::ETHERTYPE_ARP => self.arp(l, now),
            n::ETHERTYPE_IPV4 => {
                let Ok(ip) = n::parse_ipv4(l.payload) else { return };
                self.proto[match ip.protocol {
                    1 => 0,
                    2 => 1,
                    6 => 2,
                    17 => 3,
                    _ => 4,
                }] += 1;
                match ip.protocol {
                    17 => {
                        let Ok((u, checksum_ok)) = n::parse_udp_unchecked(&ip) else { return };
                        if let Some(e) = self.udp_ports.iter_mut().find(|e| e.0 == u.dst_port) {
                            e.1 += 1;
                        } else if self.udp_ports.len() < 12 {
                            self.udp_ports.push((u.dst_port, 1));
                        }
                        if u.src_port == 67 || u.dst_port == 68 {
                            self.dhcp_frame(&l, &ip, &u, checksum_ok, now);
                        }
                    }
                    1 => {
                        let Ok(e) = n::parse_icmp_echo(ip.payload) else { return };
                        let ours = self.lease.is_some_and(|x| ip.src == x.router && ip.dst == x.ip);
                        if e.kind == 0 && e.ident == self.ping_ident && ours && self.state == State::Ping {
                            let rtt = now.saturating_sub(self.since);
                            crate::println!(
                                "wlan-net: ping {} reply seq={} ttl={} bytes={} rtt={}.{:03}ms t={}ms",
                                n::ip_text(ip.src),
                                e.seq,
                                ip.ttl,
                                e.data.len(),
                                rtt / 1_000_000,
                                rtt / 1_000 % 1_000,
                                ms(now)
                            );
                            self.state = State::Done;
                            self.outcome = Some(Ok(()));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    fn arp(&mut self, l: Llc<'_>, now: u64) {
        let Ok(a) = n::parse_arp(l.payload) else { return };
        let Some(lease) = self.lease else { return };
        if a.op == 1 && a.target_ip == lease.ip {
            // Answer who-has for our address (RFC 826), unicast to the asker.
            let r = n::arp_reply(self.mac, lease.ip, a.sender_mac, a.sender_ip);
            self.out.push_back(("arp reply", htt_tx::llc_frame(self.bssid, self.mac, a.sender_mac, n::ETHERTYPE_ARP, &r)));
            crate::println!("wlan-net: arp who-has {} from {}; replied", n::ip_text(a.target_ip), n::ip_text(a.sender_ip));
        }
        if a.op == 2 && a.sender_ip == lease.router && self.state == State::Arp {
            crate::println!("wlan-net: arp gateway {} is-at {} t={}ms", n::ip_text(a.sender_ip), mac_text(a.sender_mac), ms(now));
            self.gateway_mac = Some(a.sender_mac);
            self.tries = 0;
            self.ping(now);
        }
    }
    /// A DHCP server frame (UDP source 67 or destination 68): its fields and
    /// the verdict, then the reply handling. A bad UDP checksum is reported
    /// but not fatal: the frame already passed the FCS and the CCMP MIC.
    fn dhcp_frame(&mut self, l: &Llc<'_>, ip: &n::Ipv4<'_>, u: &n::Udp<'_>, checksum_ok: bool, now: u64) {
        self.dhcp_seen += 1;
        let b = u.payload;
        let parsed = n::parse_dhcp(b);
        let verdict: String = match &parsed {
            Err(e) => format!("parse {e:?}"),
            Ok(d) if d.xid != self.xid => String::from("xid mismatch"),
            Ok(d) if d.chaddr != self.mac => String::from("chaddr mismatch"),
            Ok(d) if d.message_type == n::DHCP_OFFER && self.state != State::Discover => String::from("offer not awaited"),
            Ok(d) if d.message_type == n::DHCP_OFFER && d.server_id.is_none() => String::from("no option 54 (using IP source)"),
            Ok(d) if matches!(d.message_type, n::DHCP_ACK | n::DHCP_NAK) && self.state != State::Request => String::from("ack not awaited"),
            Ok(_) => String::from("ok"),
        };
        if self.dhcp_seen <= DHCP_PRINT_LIMIT {
            let field = |at: usize, n: usize| b.get(at..at + n).map_or(String::from("-"), |v| v.iter().map(|x| format!("{x:02x}")).collect());
            crate::println!(
                "wlan-dhcp: rx t={}ms {}->{} {}->{} l2dst={} csum={} op={} xid={} flags={} yiaddr={} chaddr={} type={} verdict={verdict}",
                ms(now),
                u.src_port,
                u.dst_port,
                n::ip_text(ip.src),
                n::ip_text(ip.dst),
                mac_text(l.dst),
                if checksum_ok { "ok" } else { "bad" },
                field(0, 1),
                field(4, 4),
                field(10, 2),
                field(16, 4),
                field(28, 6),
                parsed.as_ref().map_or(0, |d| d.message_type)
            );
            let head: String = l.payload.iter().take(64).map(|x| format!("{x:02x}")).collect();
            crate::println!("wlan-dhcp: head {head}");
        }
        if let Ok(mut d) = parsed {
            if d.server_id.is_none() {
                d.server_id = Some(ip.src);
            }
            self.dhcp_reply(d, now);
        }
    }
    fn dhcp_reply(&mut self, d: n::DhcpReply, now: u64) {
        if d.xid != self.xid || d.chaddr != self.mac {
            return;
        }
        match (self.state, d.message_type) {
            (State::Discover, n::DHCP_OFFER) => {
                let Some(server) = d.server_id else { return };
                crate::println!(
                    "wlan-net: dhcp offer {} from {} t={}ms",
                    n::ip_text(d.yiaddr),
                    n::ip_text(server),
                    ms(now)
                );
                self.offer = Some((d.yiaddr, server));
                self.tries = 0;
                self.request(now);
            }
            (State::Request, n::DHCP_ACK) => {
                let (Some(router), Some(mask)) = (d.router, d.subnet_mask) else {
                    return self.fail("ACK without router or subnet mask", Error::NotSupported);
                };
                let server = d.server_id.or(self.offer.map(|o| o.1)).unwrap_or([0; 4]);
                let dns: Vec<String> = d.dns.iter().map(|a| n::ip_text(*a)).collect();
                crate::println!(
                    "wlan-net: dhcp ack ip={}/{} netmask={} gateway={} lease={}s server={} dns={} t={}ms",
                    n::ip_text(d.yiaddr),
                    prefix(mask),
                    n::ip_text(mask),
                    n::ip_text(router),
                    d.lease_seconds.map_or(String::from("none"), |s| format!("{s}")),
                    n::ip_text(server),
                    dns.join(","),
                    ms(now)
                );
                self.lease = Some(Lease { ip: d.yiaddr, router });
                self.tries = 0;
                self.arp_gateway(now);
            }
            (State::Request, n::DHCP_NAK) => self.fail("DHCP NAK", Error::AccessDenied),
            _ => {}
        }
    }
    pub(super) fn poll(&mut self, now: u64) {
        let waited = now.saturating_sub(self.since);
        let retry = match self.state {
            State::Discover | State::Request => waited > DHCP_RETRY_NS,
            State::Arp => waited > ARP_RETRY_NS,
            State::Ping => waited > PING_WAIT_NS,
            State::Done => false,
        };
        if !retry {
            return;
        }
        // Discover keeps going while the WLAN window lasts (dhclient keeps
        // retransmitting); the other steps give up after TRIES.
        let limit = if self.state == State::Discover { DISCOVER_TRIES } else { TRIES };
        if self.tries >= limit {
            let what = match self.state {
                State::Discover => "no DHCP offer",
                State::Request => "no DHCP ack",
                State::Arp => "no ARP reply from the gateway",
                _ => "no echo reply from the gateway",
            };
            return self.fail(what, Error::TimedOut);
        }
        match self.state {
            State::Discover => self.discover(now),
            State::Request => self.request(now),
            State::Arp => self.arp_gateway(now),
            State::Ping => self.ping(now),
            State::Done => {}
        }
    }
}
