//! Bounded, whole-datagram receive storage shared with the engine: UDP datagrams and ICMP echo replies.
use crate::sync::Mutex;
use alloc::{collections::VecDeque, sync::Arc, vec::Vec};
use core::fmt;
use net_types::ip::Ip;
use netstack3_datagram::PendingDatagramSocketError;
use netstack3_udp::UdpPacketMeta;
/// About what Linux's default receive buffer (212992 bytes) holds of full-sized datagrams. Sixteen dropped 370 of
/// tailscaled's WireGuard datagrams in a 10 s tailnet iperf3 receive, each one lost to TCP inside the tunnel
/// (results/net-tailnet-throughput/pipe-diag-1/).
pub const MAX_DATAGRAMS: usize = 256;
pub const MAX_DATAGRAM_BYTES: usize = 256 * 1024;
/// Where an echo reply came from and the local address it was sent to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EchoMeta<I: Ip> {
    pub src: I::Addr,
    pub dst: I::Addr,
}
pub struct Datagram<M> {
    pub meta: M,
    pub interface: u32,
    pub body: Vec<u8>,
}
struct Queue<M> {
    packets: VecDeque<Datagram<M>>,
    bytes: usize,
    error: Option<PendingDatagramSocketError>,
    drops: u64,
    closed: bool,
}
/// One socket's received datagrams: at most `MAX_DATAGRAMS`, and `MAX_DATAGRAM_BYTES` of them.
pub struct Rx<M>(Arc<Mutex<Queue<M>>>);
/// A UDP socket's datagrams.
pub type UdpRx<I> = Rx<UdpPacketMeta<I>>;
/// An ICMP echo socket's replies, each its ICMP header and data.
pub type EchoRx<I> = Rx<EchoMeta<I>>;
impl<M> Clone for Rx<M> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<M> fmt::Debug for Rx<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Rx")
    }
}
impl<M> Default for Rx<M> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Queue {
            packets: VecDeque::new(),
            bytes: 0,
            error: None,
            drops: 0,
            closed: false,
        })))
    }
}
impl<M: Clone> Rx<M> {
    /// False if it was dropped: the queue was full or closed, or there was no memory for it.
    pub(crate) fn push(&self, meta: M, interface: u32, body: &[u8]) -> bool {
        let mut q = self.0.lock();
        if q.closed || q.packets.len() >= MAX_DATAGRAMS || body.len() > MAX_DATAGRAM_BYTES - q.bytes
        {
            q.drops = q.drops.saturating_add(1);
            return false;
        }
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(body.len()).is_err() || q.packets.try_reserve(1).is_err() {
            q.drops = q.drops.saturating_add(1);
            return false;
        }
        bytes.extend_from_slice(body);
        q.bytes += bytes.len();
        q.packets.push_back(Datagram {
            meta,
            interface,
            body: bytes,
        });
        true
    }
    pub(crate) fn set_error(&self, e: PendingDatagramSocketError) {
        self.0.lock().error = Some(e);
    }
    pub fn error(&self, take: bool) -> Option<PendingDatagramSocketError> {
        let mut q = self.0.lock();
        if take { q.error.take() } else { q.error }
    }
    pub fn readable(&self) -> bool {
        !self.0.lock().packets.is_empty()
    }
    pub fn shutdown_receive(&self) {
        let mut q = self.0.lock();
        q.closed = true;
        q.packets.clear();
        q.bytes = 0;
    }
    pub fn clear(&self) {
        let mut q = self.0.lock();
        q.packets.clear();
        q.bytes = 0;
    }
    pub fn counters(&self) -> (usize, usize, u64) {
        let q = self.0.lock();
        (q.packets.len(), q.bytes, q.drops)
    }
    /// Copy only the requested prefix; consuming a truncated datagram discards its tail.
    pub fn receive(&self, out: &mut [u8], peek: bool) -> Option<(M, u32, usize, usize)> {
        let mut q = self.0.lock();
        let p = q.packets.front()?;
        let n = out.len().min(p.body.len());
        out[..n].copy_from_slice(&p.body[..n]);
        let result = (p.meta.clone(), p.interface, n, p.body.len());
        if !peek {
            let p = q.packets.pop_front().unwrap();
            q.bytes -= p.body.len();
        }
        Some(result)
    }
}
