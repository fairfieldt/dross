//! `/dev/net/tun`: TUNSETIFF makes an ONET 4 raw-IP link in netd (netd/LINKS.md), and this file plays the OIPL driver
//! for it (unix/ip-link/PROTOCOL.md): each write is one IP packet into netd, each read one packet out. Closing the last
//! descriptor ends the channel, which removes the link with its addresses and routes.
//!
//! With IFF_VNET_HDR and TCP offloads (TUNSETOFFLOAD), each packet comes after a virtio-net header, and TCP moves up to
//! 64 KiB a call, as Linux's GSO and GRO do: a written TCP super-packet is cut into segments for netd, and a read joins
//! the segments of one TCP stream that netd has queued. wireguard-go reads and writes this way when TUNGETIFF says the
//! device has the header.
use super::links::{self, Backend, Link, ARPHRD_NONE, EBUSY};
use super::*;
use crate::ipc::{ChannelEnd, Message, ReadError};
use oscar_ip_link as oipl;

const IFF_TUN: u16 = 0x0001;
const IFF_TAP: u16 = 0x0002;
const IFF_MULTI_QUEUE: u16 = 0x0100;
const IFF_NO_PI: u16 = 0x1000;
const IFF_ONE_QUEUE: u16 = 0x2000;
/// A virtio-net header before each packet read and written.
const IFF_VNET_HDR: u16 = 0x4000;
const IFF_TUN_EXCL: u16 = 0x8000;
const TUNSETIFF: u64 = 0x400454ca;
const TUNSETPERSIST: u64 = 0x400454cb;
const TUNSETOWNER: u64 = 0x400454cc;
const TUNSETGROUP: u64 = 0x400454ce;
const TUNGETFEATURES: u64 = 0x800454cf;
const TUNSETOFFLOAD: u64 = 0x400454d0;
const TUNGETIFF: u64 = 0x800454d2;
const TUNSETSNDBUF: u64 = 0x400454d4;
const EBADFD: Errno = 77;
/// A new link's MTU, as Linux gives a TUN device and tailscaled sets. netd won't change it later.
const MTU: u32 = 1280;
/// OIPL's generation: one, since this driver's link never goes down while it is open.
const GENERATION: u64 = 1;
/// Ethertypes for the packet information header, without IFF_NO_PI.
const ETH_P_IP: u16 = 0x0800;
const ETH_P_IPV6: u16 = 0x86dd;
/// TUNSETOFFLOAD's: checksums left to the reader, and TCP segmentation over IPv4 and IPv6. Not UDP's.
const TUN_F_CSUM: u64 = 0x01;
const TUN_F_TSO4: u64 = 0x02;
const TUN_F_TSO6: u64 = 0x04;
/// struct virtio_net_hdr: flags, GSO type, header length, GSO size, checksum start and offset.
const VNET_HDR: usize = 10;
const VIRTIO_NET_HDR_F_NEEDS_CSUM: u8 = 1;
const VIRTIO_NET_HDR_GSO_NONE: u8 = 0;
const VIRTIO_NET_HDR_GSO_TCPV4: u8 = 1;
const VIRTIO_NET_HDR_GSO_TCPV6: u8 = 4;
/// The most segments a read joins.
const MOST_JOINED: usize = 64;
const TCP_FIN: u8 = 0x01;
const TCP_PSH: u8 = 0x08;
const TCP_ACK: u8 = 0x10;

struct Attached {
    endpoint: Arc<ChannelEnd>,
    name: [u8; 16],
    index: u32,
    /// The flags TUNGETIFF reports.
    flags: u16,
    /// Administratively up (`ip link set up`), which writes need, as Linux's do.
    up: AtomicBool,
    /// Packets read and written, writes refused because netd's channel was full, and what netd sent that wasn't a packet.
    counts: [AtomicU64; 4],
    /// TUNSETOFFLOAD's flags.
    offloads: AtomicU64,
    /// A packet taken from netd while joining segments that didn't belong, for the next read: its family and bytes.
    held: Mutex<Option<(u8, Vec<u8>)>>,
}
/// The attached TUN files, by name, for what rtnetlink sets on their links.
static ATTACHED: Mutex<Vec<Weak<Attached>>> = Mutex::new(Vec::new());

/// What rtnetlink or an ioctl set on a link, for the TUN file that made it.
pub fn changed(name: &[u8; 16], up: bool, _mtu: u32) {
    for attached in ATTACHED.lock().iter().filter_map(Weak::upgrade) {
        if attached.name == *name {
            attached.up.store(up, Ordering::Release);
        }
    }
}

/// DIAGNOSTIC ONLY (scratch): MagicDNS packets on this TUN: a query's id and when it was read, and when its answer was
/// written; printed when the file closes, after the lookups, so the console's load doesn't lose them.
static DNS_TRACE: Mutex<Vec<(u16, u64, u64)>> = Mutex::new(Vec::new());
fn dns_trace(read: bool, p: &[u8]) {
    if p.len() < 30 || p[0] >> 4 != 4 || p[9] != 17 {
        return;
    }
    let header = usize::from(p[0] & 15) * 4;
    let Some(udp) = p.get(header..header + 10) else { return };
    let (sport, dport) = (u16::from_be_bytes([udp[0], udp[1]]), u16::from_be_bytes([udp[2], udp[3]]));
    let magic = [100, 100, 100, 100];
    let id = u16::from_be_bytes([udp[8], udp[9]]);
    let now = time::now_ns();
    let mut trace = DNS_TRACE.lock();
    if read && dport == 53 && p[16..20] == magic {
        if trace.len() < 20000 { trace.push((id, now, 0)); }
    } else if !read && sport == 53 && p[12..16] == magic {
        if let Some(e) = trace.iter_mut().rev().find(|e| e.0 == id && e.2 == 0) { e.2 = now; }
    }
}
impl Drop for Attached {
    fn drop(&mut self) {
        for (id, read, wrote) in DNS_TRACE.lock().drain(..) {
            crate::println!("unixd: TUNDNS {id:04x} read {}.{:06} answered {}", read / 1_000_000_000, read / 1000 % 1_000_000,
                if wrote == 0 { alloc::string::String::from("never") } else { alloc::format!("+{} us", (wrote - read) / 1000) });
        }
        let [read, written, full, bad] = self.counts.each_ref().map(|c| c.load(Ordering::Relaxed));
        let end = self.name.iter().position(|&b| b == 0).unwrap_or(16);
        crate::println!(
            "unixd: tun {}: {read} packets read, {written} written, {full} writes found netd's channel full, {bad} not packets",
            core::str::from_utf8(&self.name[..end]).unwrap_or("?")
        );
        ATTACHED.lock().retain(|weak| weak.strong_count() != 0);
        links::link_gone(&self.name);
        super::netlink::link_removed(&Link {
            index: self.index,
            flags: 0,
            mtu: MTU,
            kind: ARPHRD_NONE,
            mac: [0; 6],
            name: self.name,
        });
        crate::ipc::request_collection();
    }
}

#[derive(Default)]
pub struct Tun {
    attached: Mutex<Option<Arc<Attached>>>,
}

/// Opens `/dev/net/tun`, which only root may.
pub fn open(p: &Process, path: &str, flags: u32) -> Option<Result<Arc<super::super::fs::File>, Errno>> {
    if path != "/dev/net/tun" {
        return None;
    }
    if state(p).credentials.lock().uid[1] != 0 {
        return Some(Err(EPERM));
    }
    Some(Ok(super::super::fs::File::new(
        super::super::fs::Kind::Tun(Arc::new(Tun::default())),
        flags & !0x80000,
    )))
}

fn valid_name(name: &[u8]) -> bool {
    (1..=15).contains(&name.len()) && name.iter().all(|&b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'))
}

impl Tun {
    fn attached(&self) -> Result<Arc<Attached>, Errno> {
        self.attached.lock().clone().ok_or(EBADFD)
    }

    pub fn ioctl(&self, p: &Arc<Process>, request: u64, arg: u64) -> R {
        match request {
            TUNSETIFF => {
                let ifreq = read_user(p, arg, 40)?;
                let flags = u16::from_le_bytes([ifreq[16], ifreq[17]]);
                let end = ifreq[..16].iter().position(|&b| b == 0).unwrap_or(16);
                self.attach(&ifreq[..end], flags)?;
                // The name it got, as "tun%d" becomes "tun0".
                write_user(p, arg, &self.attached()?.name)?;
                Ok(0)
            }
            TUNGETIFF => {
                let attached = self.attached()?;
                let mut ifreq = [0u8; 40];
                ifreq[..16].copy_from_slice(&attached.name);
                ifreq[16..18].copy_from_slice(&attached.flags.to_le_bytes());
                write_user(p, arg, &ifreq)?;
                Ok(0)
            }
            TUNGETFEATURES => {
                write_u32(p, arg, u32::from(IFF_TUN | IFF_NO_PI | IFF_ONE_QUEUE | IFF_VNET_HDR | IFF_TUN_EXCL))?;
                Ok(0)
            }
            // TCP's offloads and not UDP's, so wireguard-go doesn't write UDP super-packets.
            TUNSETOFFLOAD => {
                let attached = self.attached()?;
                if arg & !(TUN_F_CSUM | TUN_F_TSO4 | TUN_F_TSO6) != 0 {
                    return Err(EINVAL);
                }
                attached.offloads.store(arg, Ordering::Release);
                Ok(0)
            }
            // No device that outlives its file.
            TUNSETPERSIST => if arg == 0 { Ok(0) } else { Err(EINVAL) },
            // Only root opens it, so who else may attach doesn't arise; the send buffer is netd's channel.
            TUNSETOWNER | TUNSETGROUP | TUNSETSNDBUF => Ok(0),
            _ => Err(EINVAL),
        }
    }

    /// TUNSETIFF: makes the link in netd and starts OIPL on it.
    fn attach(&self, requested: &[u8], flags: u16) -> Result<(), Errno> {
        let mut slot = self.attached.lock();
        if slot.is_some() {
            return Err(EINVAL);
        }
        let known = IFF_TUN | IFF_NO_PI | IFF_ONE_QUEUE | IFF_VNET_HDR | IFF_TUN_EXCL;
        if flags & (IFF_TAP | IFF_MULTI_QUEUE) != 0 || flags & !known != 0 || flags & IFF_TUN == 0 {
            return Err(EINVAL);
        }
        let template = if requested.is_empty() { &b"tun%d"[..] } else { requested };
        let names: Vec<Vec<u8>> = match template.windows(2).position(|w| w == b"%d") {
            Some(at) => {
                let taken: Vec<Vec<u8>> = links::Netd.links().unwrap_or_default().iter().map(|l| l.name().to_vec()).collect();
                (0..8u8)
                    .map(|n| {
                        let mut name = template[..at].to_vec();
                        name.extend_from_slice(alloc::format!("{n}").as_bytes());
                        name.extend_from_slice(&template[at + 2..]);
                        name
                    })
                    .filter(|name| !taken.contains(name))
                    .take(1)
                    .collect()
            }
            None => alloc::vec![template.to_vec()],
        };
        let name = names.into_iter().next().ok_or(EBUSY)?;
        if !valid_name(&name) {
            return Err(EINVAL);
        }
        let mut payload = MTU.to_le_bytes().to_vec();
        payload.extend_from_slice(&name);
        let endpoint = super::net::open(4, &payload).map_err(|e| if e == EAFNOSUPPORT { links::ENODEV } else { e })?;
        // netd answers with the link's index or an errno; one without ONET 4 closes the channel unanswered.
        let deadline = time::now_ns() + 2_000_000_000;
        let reply = match endpoint.read_reply(64, 1, deadline) {
            Ok(reply) => reply,
            Err(ReadError::PeerClosed) => return Err(links::ENODEV),
            Err(_) => return Err(EIO),
        };
        let status = i64::from_le_bytes(reply.bytes.get(..8).ok_or(EIO)?.try_into().unwrap());
        if reply.bytes.len() != 8 || !reply.handles.is_empty() {
            return Err(EIO);
        }
        if status < 0 {
            // A name in use is EBUSY from Linux's TUNSETIFF.
            return Err(if -status == EEXIST { EBUSY } else { -status });
        }
        let info = oipl::Info { mtu: MTU, families: 3, up: true, generation: GENERATION };
        let mut out = [0u8; oipl::HEADER];
        let encoded = oipl::encode(oipl::Message::Info(info), &mut out).map_err(|_| EINVAL)?;
        endpoint.write(Message::new(encoded.to_vec(), Vec::new())).map_err(|_| EIO)?;
        let attached = Arc::new(Attached {
            endpoint,
            name: links::padded(&name),
            index: status as u32,
            flags: flags & known,
            up: AtomicBool::new(false),
            counts: Default::default(),
            offloads: AtomicU64::new(0),
            held: Mutex::new(None),
        });
        ATTACHED.lock().push(Arc::downgrade(&attached));
        *slot = Some(attached);
        drop(slot);
        super::netlink::link_changed(&links::Netd, status as u32);
        Ok(())
    }

    fn information(&self, attached: &Attached) -> bool {
        attached.flags & IFF_NO_PI == 0
    }

    /// The next packet from netd: its family and bytes.
    fn next(&self, attached: &Attached, nonblocking: bool) -> Result<(u8, Vec<u8>), Errno> {
        loop {
            let message = match attached.endpoint.read(
                dross_abi::MSG_BYTES,
                dross_abi::MSG_HANDLES,
                if nonblocking { 0 } else { u64::MAX },
            ) {
                Ok(message) => message,
                // netd removed the link.
                Err(ReadError::PeerClosed) => return Err(EBADFD),
                Err(ReadError::Wait(WaitError::TimedOut)) => return Err(EAGAIN),
                Err(ReadError::Wait(_)) => return Err(EINTR),
                Err(ReadError::TooSmall(..)) => return Err(EIO),
            };
            // Anything but a packet of this generation is a protocol error from netd, which this drops.
            let Ok(oipl::Message::Packet { generation: GENERATION, family, bytes }) = oipl::decode(&message.bytes) else {
                attached.counts[3].fetch_add(1, Ordering::Relaxed);
                continue;
            };
            if !message.handles.is_empty() {
                continue;
            }
            attached.counts[0].fetch_add(1, Ordering::Relaxed);
            dns_trace(true, bytes);
            return Ok((family, bytes.to_vec()));
        }
    }

    /// One packet from netd, cut to `len` as Linux does a short read. With the virtio-net header and TCP offloads, the
    /// segments of its TCP stream that follow it in netd's channel join it, as many as `len` holds.
    pub fn read(&self, len: usize, nonblocking: bool) -> Result<Vec<u8>, Errno> {
        let attached = self.attached()?;
        let vnet = attached.flags & IFF_VNET_HDR != 0;
        let before = if self.information(&attached) { 4 } else { 0 } + if vnet { VNET_HDR } else { 0 };
        if len < before {
            return Err(EINVAL);
        }
        let held = attached.held.lock().take();
        let (family, first) = match held {
            Some(held) => held,
            None => self.next(&attached, nonblocking)?,
        };
        let mut packet = Vec::with_capacity(before + first.len());
        if self.information(&attached) {
            packet.extend_from_slice(&[0, 0]);
            packet.extend_from_slice(&(if family == 4 { ETH_P_IP } else { ETH_P_IPV6 }).to_be_bytes());
        }
        let tso = TUN_F_CSUM | TUN_F_TSO4;
        if !vnet {
            packet.extend_from_slice(&first);
        } else if family == 4 && attached.offloads.load(Ordering::Acquire) & tso == tso {
            let held = join(first, len - before, &mut packet, || self.next(&attached, true).ok());
            *attached.held.lock() = held;
        } else {
            packet.extend_from_slice(&[0; VNET_HDR]);
            packet.extend_from_slice(&first);
        }
        packet.truncate(len);
        Ok(packet)
    }

    /// One IP packet into netd, or with the virtio-net header and a TCP GSO type, a super-packet cut into segments. EIO
    /// while the link is down, which wireguard-go's empty writes look for, and EINVAL for anything that isn't an IPv4 or
    /// IPv6 packet.
    pub fn write(&self, data: &[u8], nonblocking: bool) -> Result<usize, Errno> {
        let attached = self.attached()?;
        if !attached.up.load(Ordering::Acquire) {
            return Err(EIO);
        }
        let mut packet = data;
        if self.information(&attached) {
            packet = packet.get(4..).ok_or(EINVAL)?;
        }
        if attached.flags & IFF_VNET_HDR == 0 {
            self.send(&attached, packet, nonblocking)?;
            return Ok(data.len());
        }
        let hdr = packet.get(..VNET_HDR).ok_or(EINVAL)?;
        let packet = &packet[VNET_HDR..];
        let field = |at: usize| u16::from_le_bytes([hdr[at], hdr[at + 1]]) as usize;
        let (size, csum_start, csum_offset) = (field(4), field(6), field(8));
        match hdr[1] {
            VIRTIO_NET_HDR_GSO_NONE if hdr[0] & VIRTIO_NET_HDR_F_NEEDS_CSUM != 0 => {
                // The checksum from `csum_start` on, over the sum already where it goes.
                let at = csum_start + csum_offset;
                if at + 2 > packet.len() {
                    return Err(EINVAL);
                }
                let mut whole = packet.to_vec();
                let initial = u16::from_be_bytes([whole[at], whole[at + 1]]);
                whole[at..at + 2].fill(0);
                let checksum = !fold(sum(u64::from(initial), &whole[csum_start..]));
                whole[at..at + 2].copy_from_slice(&checksum.to_be_bytes());
                self.send(&attached, &whole, nonblocking)?;
            }
            VIRTIO_NET_HDR_GSO_NONE => self.send(&attached, packet, nonblocking)?,
            gso @ (VIRTIO_NET_HDR_GSO_TCPV4 | VIRTIO_NET_HDR_GSO_TCPV6) => {
                // To netd as few packets as a channel message each holds, each joined from `size`-byte segments,
                // which its TCP takes whole and acknowledges once. Once the first is in, the rest follow it, waiting
                // for room if they must.
                let v6 = gso == VIRTIO_NET_HDR_GSO_TCPV6;
                let header = headers(packet, v6).ok_or(EINVAL)?;
                if size == 0 || size > MTU as usize {
                    return Err(EINVAL);
                }
                let joined = ((oipl::MAX_COALESCED - oipl::HEADER - header) / size).max(1);
                let mut first = true;
                segment(packet, v6, size * joined, |one| {
                    let result = if one.len() - header > size {
                        self.send_coalesced(&attached, one, size as u16, nonblocking && first)
                    } else {
                        self.send(&attached, one, nonblocking && first)
                    };
                    first = false;
                    result
                })?
            }
            _ => return Err(EINVAL),
        }
        Ok(data.len())
    }

    /// A TCP packet joined from segments of `segment` bytes into netd's channel as one Coalesced message, waiting for
    /// room unless nonblocking.
    fn send_coalesced(&self, attached: &Attached, packet: &[u8], segment: u16, nonblocking: bool) -> Result<(), Errno> {
        let family = if packet[0] >> 4 == 6 { 6 } else { 4 };
        let mut out = Vec::new();
        out.try_reserve_exact(oipl::HEADER + packet.len()).map_err(|_| ENOMEM)?;
        out.resize(oipl::HEADER + packet.len(), 0);
        let length = oipl::encode(oipl::Message::Coalesced { generation: GENERATION, family, segment, bytes: packet }, &mut out)
            .map_err(|_| EINVAL)?
            .len();
        out.truncate(length);
        self.submit(attached, out, nonblocking)
    }

    /// One IP packet into netd's channel, waiting for room unless nonblocking.
    fn send(&self, attached: &Attached, packet: &[u8], nonblocking: bool) -> Result<(), Errno> {
        let (family, length) = match packet.first().map(|b| b >> 4) {
            Some(4) if packet.len() >= 20 => (4, u16::from_be_bytes([packet[2], packet[3]]) as usize),
            Some(6) if packet.len() >= 40 => (6, 40 + u16::from_be_bytes([packet[4], packet[5]]) as usize),
            _ => return Err(EINVAL),
        };
        // As the kernel trims what follows the IP length; jumbograms and short packets are refused.
        if length > packet.len() || length > MTU as usize || (family == 6 && length == 40 && packet[6] == 0) {
            return Err(EINVAL);
        }
        dns_trace(false, &packet[..length]);
        let mut out = [0u8; oipl::MAX_PACKET];
        let encoded = oipl::encode(
            oipl::Message::Packet { generation: GENERATION, family, bytes: &packet[..length] },
            &mut out,
        )
        .map_err(|_| EINVAL)?;
        self.submit(attached, encoded.to_vec(), nonblocking)
    }

    /// One OIPL message into netd's channel, waiting for room unless nonblocking.
    fn submit(&self, attached: &Attached, bytes: Vec<u8>, nonblocking: bool) -> Result<(), Errno> {
        let mut message = Message::new(bytes, Vec::new());
        loop {
            match attached.endpoint.write(message) {
                Ok(()) => {
                    attached.counts[1].fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
                Err((dross_abi::Error::ShouldWait, back)) if !nonblocking => {
                    attached.counts[2].fetch_add(1, Ordering::Relaxed);
                    sched::sleep_ns(1_000_000).map_err(|_| EINTR)?;
                    message = back;
                }
                Err((dross_abi::Error::ShouldWait, _)) => {
                    attached.counts[2].fetch_add(1, Ordering::Relaxed);
                    return Err(EAGAIN);
                }
                Err(_) => return Err(EBADFD),
            }
        }
    }

    pub fn poll(&self, me: &Arc<dyn sched::Waiter>, events: u16) -> u16 {
        let Ok(attached) = self.attached() else {
            return 8 & (events | 0x18);
        };
        // A packet held back by the last read can be read now.
        let held = u16::from(attached.held.lock().is_some());
        let end = attached.endpoint.clone();
        end.signals().poll(me, |_| (end.readiness() | held) & (events | 0x18))
    }
    pub fn unpoll(&self, me: &Arc<dyn sched::Waiter>) {
        if let Ok(attached) = self.attached() {
            attached.endpoint.signals().unregister(me);
        }
    }
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes[..4].try_into().unwrap())
}

/// A virtio-net header and `first` onto `out`, with the TCP segments from `next` that continue its stream, as one
/// packet of at most `room` bytes. The packet from `next` that didn't continue it, if any, for the next read.
fn join(
    first: Vec<u8>,
    room: usize,
    out: &mut Vec<u8>,
    mut next: impl FnMut() -> Option<(u8, Vec<u8>)>,
) -> Option<(u8, Vec<u8>)> {
    let start = out.len();
    out.extend_from_slice(&[0; VNET_HDR]);
    out.extend_from_slice(&first);
    let (ip, tcp) = tcp4_segment(&first).filter(|_| first.len() <= room)?;
    let header = ip + tcp;
    let size = first.len() - header;
    let mut next_seq = be32(&first[ip + 4..]).wrapping_add(size as u32);
    let (mut last_flags, mut last_size, mut joined) = (first[ip + 13], size, 1);
    let mut held = None;
    // As Linux's GRO: every segment but the last is full-sized, and PSH ends the run.
    while joined < MOST_JOINED && last_size == size && last_flags & TCP_PSH == 0 {
        let Some((family, packet)) = next() else { break };
        let continues = family == 4
            && tcp4_segment(&packet) == Some((ip, tcp))
            && same_stream(&first[..header], &packet[..header], ip)
            && be32(&packet[ip + 4..]) == next_seq
            && packet.len() - header <= size
            && out.len() - start - VNET_HDR + packet.len() - header <= room.min(65535);
        if !continues {
            held = Some((family, packet));
            break;
        }
        last_size = packet.len() - header;
        last_flags = packet[ip + 13];
        next_seq = next_seq.wrapping_add(last_size as u32);
        joined += 1;
        out.extend_from_slice(&packet[header..]);
    }
    if joined == 1 {
        return held;
    }
    // As Linux gives a GSO packet: the last segment's flags, the whole one's IP length and header checksum, and the
    // pseudo-header's sum where the TCP checksum goes, which the reader completes.
    let packet = &mut out[start + VNET_HDR..];
    let total = packet.len();
    packet[ip + 13] = last_flags;
    packet[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    packet[10..12].fill(0);
    let checksum = !fold(sum(0, &packet[..ip]));
    packet[10..12].copy_from_slice(&checksum.to_be_bytes());
    let pseudo = fold(pseudo_sum(&packet[12..16], &packet[16..20], (total - ip) as u32, false));
    packet[ip + 16..ip + 18].copy_from_slice(&pseudo.to_be_bytes());
    let hdr = &mut out[start..start + VNET_HDR];
    hdr[0] = VIRTIO_NET_HDR_F_NEEDS_CSUM;
    hdr[1] = VIRTIO_NET_HDR_GSO_TCPV4;
    hdr[2..4].copy_from_slice(&(header as u16).to_le_bytes());
    hdr[4..6].copy_from_slice(&(size as u16).to_le_bytes());
    hdr[6..8].copy_from_slice(&(ip as u16).to_le_bytes());
    hdr[8..10].copy_from_slice(&16u16.to_le_bytes());
    held
}

/// A TCP packet's IP and TCP header length, if it is one `segment` can cut.
fn headers(packet: &[u8], v6: bool) -> Option<usize> {
    let ip = match v6 {
        true if packet.len() >= 40 && packet[0] >> 4 == 6 && packet[6] == 6 => 40,
        false if packet.len() >= 20 && packet[0] >> 4 == 4 && packet[9] == 6 => usize::from(packet[0] & 15) * 4,
        _ => return None,
    };
    let tcp = usize::from(*packet.get(ip + 12)? >> 4) * 4;
    (ip >= 20 && tcp >= 20 && ip + tcp <= packet.len()).then_some(ip + tcp)
}

/// A TCP super-packet as segments of `size` bytes to `each`, as Linux's GSO cuts them: each with its own copy of the
/// headers, sequence number, lengths, IPv4 identifier and checksums, and FIN and PSH only on the last.
fn segment(packet: &[u8], v6: bool, size: usize, mut each: impl FnMut(&[u8]) -> Result<(), Errno>) -> Result<(), Errno> {
    let ip = match v6 {
        true if packet.len() >= 40 && packet[0] >> 4 == 6 && packet[6] == 6 => 40,
        false if packet.len() >= 20 && packet[0] >> 4 == 4 && packet[9] == 6 => usize::from(packet[0] & 15) * 4,
        _ => return Err(EINVAL),
    };
    let tcp = usize::from(*packet.get(ip + 12).ok_or(EINVAL)? >> 4) * 4;
    let header = ip + tcp;
    if ip < 20 || tcp < 20 || header > packet.len() || size == 0 {
        return Err(EINVAL);
    }
    let seq = be32(&packet[ip + 4..]);
    let id = u16::from_be_bytes([packet[4], packet[5]]);
    let (source, destination) = if v6 { (&packet[8..24], &packet[24..40]) } else { (&packet[12..16], &packet[16..20]) };
    let payload = &packet[header..];
    let count = payload.len().div_ceil(size).max(1);
    let mut out = Vec::with_capacity(header + size);
    for i in 0..count {
        out.clear();
        out.extend_from_slice(&packet[..header]);
        out.extend_from_slice(&payload[(i * size).min(payload.len())..((i + 1) * size).min(payload.len())]);
        let length = out.len();
        if v6 {
            out[4..6].copy_from_slice(&((length - 40) as u16).to_be_bytes());
        } else {
            out[2..4].copy_from_slice(&(length as u16).to_be_bytes());
            out[4..6].copy_from_slice(&id.wrapping_add(i as u16).to_be_bytes());
            out[10..12].fill(0);
            let checksum = !fold(sum(0, &out[..ip]));
            out[10..12].copy_from_slice(&checksum.to_be_bytes());
        }
        out[ip + 4..ip + 8].copy_from_slice(&seq.wrapping_add((i * size) as u32).to_be_bytes());
        if i + 1 < count {
            out[ip + 13] &= !(TCP_FIN | TCP_PSH);
        }
        out[ip + 16..ip + 18].fill(0);
        let checksum = !fold(sum(pseudo_sum(source, destination, (length - ip) as u32, v6), &out[ip..]));
        out[ip + 16..ip + 18].copy_from_slice(&checksum.to_be_bytes());
        each(&out)?;
    }
    Ok(())
}

/// An IPv4 TCP segment a read may join to others, as Linux's GRO would: no IP options or fragments, some data, and no
/// flag but ACK and PSH. Its IP and TCP header lengths.
fn tcp4_segment(packet: &[u8]) -> Option<(usize, usize)> {
    if packet.len() < 40 || packet[0] != 0x45 || packet[9] != 6 {
        return None;
    }
    if usize::from(u16::from_be_bytes([packet[2], packet[3]])) != packet.len() || u16::from_be_bytes([packet[6], packet[7]]) & 0x3fff != 0 {
        return None;
    }
    let tcp = usize::from(packet[32] >> 4) * 4;
    if tcp < 20 || 20 + tcp >= packet.len() || packet[33] & !TCP_PSH != TCP_ACK {
        return None;
    }
    Some((20, tcp))
}

/// Whether two segments' headers differ only where segments of one stream may: IP length, identifier and checksum, and
/// TCP sequence number, checksum and PSH. All else must match, TCP options included, as Linux's GRO wants.
fn same_stream(a: &[u8], b: &[u8], ip: usize) -> bool {
    a[..2] == b[..2]
        && a[6..10] == b[6..10]
        && a[12..ip] == b[12..ip]
        && a[ip..ip + 4] == b[ip..ip + 4]
        && a[ip + 8..ip + 13] == b[ip + 8..ip + 13]
        && a[ip + 13] & !TCP_PSH == b[ip + 13] & !TCP_PSH
        && a[ip + 14..ip + 16] == b[ip + 14..ip + 16]
        && a[ip + 18..] == b[ip + 18..]
}

/// The one's complement sum of `bytes` as big-endian 16-bit words, onto `initial`, before folding.
fn sum(initial: u64, bytes: &[u8]) -> u64 {
    let mut words = bytes.chunks_exact(4);
    let mut total = initial;
    for word in &mut words {
        total += u64::from(u32::from_be_bytes(word.try_into().unwrap()));
    }
    let mut tail = [0u8; 4];
    tail[..words.remainder().len()].copy_from_slice(words.remainder());
    total + u64::from(u32::from_be_bytes(tail))
}

fn fold(mut total: u64) -> u16 {
    while total >> 16 != 0 {
        total = (total & 0xffff) + (total >> 16);
    }
    total as u16
}

/// The TCP pseudo-header's sum, for IPv4 or IPv6.
fn pseudo_sum(source: &[u8], destination: &[u8], length: u32, v6: bool) -> u64 {
    let total = sum(sum(6, source), destination);
    if v6 { total + u64::from(length >> 16) + u64::from(length & 0xffff) } else { total + u64::from(length) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_match_a_known_ipv4_header() {
        // A header whose checksum field is b861.
        let header = [0x45, 0, 0, 0x73, 0, 0, 0x40, 0, 0x40, 0x11, 0, 0, 0xc0, 0xa8, 0, 1, 0xc0, 0xa8, 0, 0xc7];
        assert_eq!(!fold(sum(0, &header)), 0xb861);
    }

    /// An IPv4 TCP segment from 100.64.0.1:5201 to 100.64.0.2:40000 with a timestamp option, sequence `seq`, IP
    /// identifier `id`, `flags` and `data`, with correct checksums.
    fn segment4(seq: u32, id: u16, flags: u8, data: &[u8]) -> Vec<u8> {
        let mut p = alloc::vec![0x45, 0];
        p.extend_from_slice(&((52 + data.len()) as u16).to_be_bytes());
        p.extend_from_slice(&id.to_be_bytes());
        p.extend_from_slice(&[0x40, 0, 64, 6, 0, 0, 100, 64, 0, 1, 100, 64, 0, 2]);
        p.extend_from_slice(&[0x14, 0x51, 0x9c, 0x40]);
        p.extend_from_slice(&seq.to_be_bytes());
        p.extend_from_slice(&[0, 0, 0x10, 0, 0x80, flags, 0x01, 0xf5, 0, 0, 0, 0]);
        p.extend_from_slice(&[1, 1, 8, 10, 0, 0, 0, 7, 0, 0, 0, 9]);
        p.extend_from_slice(data);
        let ip = !fold(sum(0, &p[..20]));
        p[10..12].copy_from_slice(&ip.to_be_bytes());
        let tcp = !fold(sum(pseudo_sum(&p[12..16], &p[16..20], (p.len() - 20) as u32, false), &p[20..]));
        p[36..38].copy_from_slice(&tcp.to_be_bytes());
        p
    }

    fn data(n: usize, at: usize) -> Vec<u8> {
        (0..n).map(|i| (i + at) as u8 ^ 0x5a).collect()
    }

    #[test]
    fn joined_segments_cut_back_into_the_same_ones() {
        let size = 1188;
        let mut stream: Vec<Vec<u8>> = (0..5)
            .map(|i| segment4(1000 + (i * size) as u32, 7 + i as u16, if i == 4 { TCP_ACK | TCP_PSH } else { TCP_ACK }, &data(if i == 4 { 300 } else { size }, i * size)))
            .collect();
        // Another stream's segment after them stays for the next read.
        let other = segment4(5, 1, TCP_ACK, &data(10, 0));
        let mut queue: Vec<(u8, Vec<u8>)> = stream.iter().skip(1).cloned().map(|p| (4, p)).collect();
        queue.push((4, other.clone()));
        queue.reverse();
        let mut out = Vec::new();
        let held = join(stream[0].clone(), 65535, &mut out, || queue.pop());
        assert_eq!(held, None, "PSH ends the run before the other stream's segment is taken");
        assert_eq!(queue.len(), 1);
        assert_eq!(out[1], VIRTIO_NET_HDR_GSO_TCPV4);
        assert_eq!(u16::from_le_bytes([out[4], out[5]]) as usize, size);
        assert_eq!(out.len(), VNET_HDR + 52 + 4 * size + 300);
        let mut cut = Vec::new();
        segment(&out[VNET_HDR..], false, size, |one| {
            cut.push(one.to_vec());
            Ok(())
        })
        .unwrap();
        // The identifiers count up from the first's, as GSO makes them.
        for (i, p) in stream.iter_mut().enumerate() {
            *p = segment4(be32(&p[24..]), 7 + i as u16, p[33], &p[52..]);
        }
        assert_eq!(cut, stream);
    }

    #[test]
    fn a_segment_of_another_stream_is_held() {
        let first = segment4(1000, 1, TCP_ACK, &data(100, 0));
        let mut other = segment4(1100, 2, TCP_ACK, &data(100, 100));
        other[23] ^= 1; // another destination port
        let mut queue = alloc::vec![(4u8, other.clone())];
        let mut out = Vec::new();
        let held = join(first.clone(), 65535, &mut out, || queue.pop());
        assert_eq!(held, Some((4, other)));
        assert_eq!(&out[..VNET_HDR], &[0; VNET_HDR]);
        assert_eq!(&out[VNET_HDR..], &first[..]);
    }

    #[test]
    fn a_read_too_short_for_two_takes_one() {
        let first = segment4(1000, 1, TCP_ACK, &data(100, 0));
        let second = segment4(1100, 2, TCP_ACK, &data(100, 100));
        let mut queue = alloc::vec![(4u8, second.clone())];
        let mut out = Vec::new();
        let held = join(first.clone(), first.len() + 50, &mut out, || queue.pop());
        assert_eq!(held, Some((4, second)));
        assert_eq!(&out[VNET_HDR..], &first[..]);
    }
}
