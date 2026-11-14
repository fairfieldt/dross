//! `/dev/net/tun`: TUNSETIFF makes an ONET 4 raw-IP link in netd (netd/LINKS.md), and this file plays the OIPL driver
//! for it (unix/ip-link/PROTOCOL.md): each write is one IP packet into netd, each read one packet out. Closing the last
//! descriptor ends the channel, which removes the link with its addresses and routes.
use super::links::{self, Backend, Link, ARPHRD_NONE, EBUSY};
use super::*;
use crate::ipc::{ChannelEnd, Message, ReadError};
use oscar_ip_link as oipl;

const IFF_TUN: u16 = 0x0001;
const IFF_TAP: u16 = 0x0002;
const IFF_MULTI_QUEUE: u16 = 0x0100;
const IFF_NO_PI: u16 = 0x1000;
const IFF_ONE_QUEUE: u16 = 0x2000;
/// virtio-net headers with offloads. Accepted but not given: TUNGETIFF leaves it out, which tells wireguard-go to read
/// and write plain packets, one at a time.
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
    /// DIAGNOSTIC: read calls, reads that found nothing, polls, polls that found it readable.
    diag: [AtomicU64; 4],
}
/// The attached TUN files, by name, for what rtnetlink sets on their links.
static ATTACHED: Mutex<Vec<Weak<Attached>>> = Mutex::new(Vec::new());

/// DIAGNOSTIC ONLY (scratch commit): logs each IPv4 UDP packet to or from 100.100.100.100:53 with its DNS id.
fn dns_trace(way: &str, p: &[u8]) {
    if p.len() < 30 || p[0] >> 4 != 4 || p[9] != 17 {
        return;
    }
    let header = usize::from(p[0] & 15) * 4;
    let Some(udp) = p.get(header..header + 10) else { return };
    let (sport, dport) = (u16::from_be_bytes([udp[0], udp[1]]), u16::from_be_bytes([udp[2], udp[3]]));
    let magic = [100, 100, 100, 100];
    if (dport == 53 && p[16..20] == magic) || (sport == 53 && p[12..16] == magic) {
        crate::println!("unixd: TUNDNS {way} {} id {:04x}", if dport == 53 { "query" } else { "answer" }, u16::from_be_bytes([udp[8], udp[9]]));
    }
}
/// DIAGNOSTIC ONLY (scratch commit): each TUN file's counts so far and its channel's bits.
pub fn diag() -> alloc::string::String {
    let mut out = alloc::string::String::new();
    for a in ATTACHED.lock().iter().filter_map(Weak::upgrade) {
        let [read, written, full, bad] = a.counts.each_ref().map(|c| c.load(Ordering::Relaxed));
        let (bits, actual, waiters, watched) = a.endpoint.signals().diag();
        let [calls, empty, polls, pollin] = a.diag.each_ref().map(|c| c.load(Ordering::Relaxed));
        let [changes, notified] = a.endpoint.signals().diag_counts.each_ref().map(|c| c.load(Ordering::Relaxed));
        out.push_str(&alloc::format!(
            " | tun read {read} written {written} full {full} bad {bad} bits {bits:#x} actual {actual:#x} waiters {waiters} watched {watched} calls {calls} empty {empty} polls {polls} pollin {pollin} changes {changes} notified {notified}"
        ));
    }
    out
}
/// What rtnetlink or an ioctl set on a link, for the TUN file that made it.
pub fn changed(name: &[u8; 16], up: bool, _mtu: u32) {
    for attached in ATTACHED.lock().iter().filter_map(Weak::upgrade) {
        if attached.name == *name {
            attached.up.store(up, Ordering::Release);
        }
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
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
                write_u32(p, arg, u32::from(IFF_TUN | IFF_NO_PI | IFF_ONE_QUEUE | IFF_TUN_EXCL))?;
                Ok(0)
            }
            // No offloads, nor a device that outlives its file.
            TUNSETOFFLOAD | TUNSETPERSIST => if arg == 0 { Ok(0) } else { Err(EINVAL) },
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
            flags: flags & (IFF_TUN | IFF_NO_PI | IFF_ONE_QUEUE | IFF_TUN_EXCL),
            up: AtomicBool::new(false),
            counts: Default::default(),
            diag: Default::default(),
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

    /// One packet from netd, cut to `len` as Linux does a short read.
    pub fn read(&self, len: usize, nonblocking: bool) -> Result<Vec<u8>, Errno> {
        let attached = self.attached()?;
        attached.diag[0].fetch_add(1, Ordering::Relaxed);
        loop {
            let message = match attached.endpoint.read(
                dross_abi::MSG_BYTES,
                dross_abi::MSG_HANDLES,
                if nonblocking { 0 } else { u64::MAX },
            ) {
                Ok(message) => message,
                // netd removed the link.
                Err(ReadError::PeerClosed) => return Err(EBADFD),
                Err(ReadError::Wait(WaitError::TimedOut)) => {
                    attached.diag[1].fetch_add(1, Ordering::Relaxed);
                    return Err(EAGAIN);
                }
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
            let mut packet = Vec::with_capacity(bytes.len() + 4);
            if self.information(&attached) {
                packet.extend_from_slice(&[0, 0]);
                packet.extend_from_slice(&(if family == 4 { ETH_P_IP } else { ETH_P_IPV6 }).to_be_bytes());
            }
            packet.extend_from_slice(bytes);
            dns_trace("read", bytes);
            packet.truncate(len);
            attached.counts[0].fetch_add(1, Ordering::Relaxed);
            return Ok(packet);
        }
    }

    /// One IP packet into netd. EIO while the link is down, which wireguard-go's empty writes look for, and EINVAL for
    /// anything that isn't an IPv4 or IPv6 packet.
    pub fn write(&self, data: &[u8], nonblocking: bool) -> Result<usize, Errno> {
        let attached = self.attached()?;
        if !attached.up.load(Ordering::Acquire) {
            return Err(EIO);
        }
        let mut packet = data;
        if self.information(&attached) {
            packet = packet.get(4..).ok_or(EINVAL)?;
        }
        let (family, length) = match packet.first().map(|b| b >> 4) {
            Some(4) if packet.len() >= 20 => (4, u16::from_be_bytes([packet[2], packet[3]]) as usize),
            Some(6) if packet.len() >= 40 => (6, 40 + u16::from_be_bytes([packet[4], packet[5]]) as usize),
            _ => return Err(EINVAL),
        };
        // As the kernel trims what follows the IP length; jumbograms and short packets are refused.
        if length > packet.len() || length > MTU as usize || (family == 6 && length == 40 && packet[6] == 0) {
            return Err(EINVAL);
        }
        dns_trace("write", &packet[..length]);
        let mut out = [0u8; oipl::MAX_PACKET];
        let encoded = oipl::encode(
            oipl::Message::Packet { generation: GENERATION, family, bytes: &packet[..length] },
            &mut out,
        )
        .map_err(|_| EINVAL)?;
        loop {
            match attached.endpoint.write(Message::new(encoded.to_vec(), Vec::new())) {
                Ok(()) => {
                    attached.counts[1].fetch_add(1, Ordering::Relaxed);
                    return Ok(data.len());
                }
                Err((dross_abi::Error::ShouldWait, _)) if !nonblocking => {
                    attached.counts[2].fetch_add(1, Ordering::Relaxed);
                    sched::sleep_ns(1_000_000).map_err(|_| EINTR)?;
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
        let end = attached.endpoint.clone();
        attached.diag[2].fetch_add(1, Ordering::Relaxed);
        let found = end.signals().poll(me, |_| end.readiness() & (events | 0x18));
        if found & 1 != 0 {
            attached.diag[3].fetch_add(1, Ordering::Relaxed);
        }
        found
    }
    pub fn unpoll(&self, me: &Arc<dyn sched::Waiter>) {
        if let Ok(attached) = self.attached() {
            attached.endpoint.signals().unregister(me);
        }
    }
}
