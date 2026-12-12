//! Fixed-capacity TCP payload buffers. Allocation happens at socket creation;
//! core's passive-open constructor is infallible, so process OOM can still abort.
use crate::sync::Mutex;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use netstack3_base::{FragmentedPayload, Payload};
use netstack3_tcp::{
    AcceptQueueChange, Buffer, BufferLimits, BufferSizes, IntoBuffers, ListenerNotifier,
    ReceiveBuffer, SendBuffer,
};

pub const TCP_BYTES: usize = 16 * 1024;
/// The most one direction of one connection may hold: the window it can offer. Storage grows to it only while that
/// much is waiting, as for a fast long path, and goes back to `START_BYTES` once empty. On a 180 ms path through a
/// 200 Mb/s link with a 1000-frame queue (engine/src/bin/window-test.rs), 1 MiB ran at 46 Mb/s with no loss; 2 MiB
/// overshot in slow start (485 frames lost) for the same speed, and 4 MiB stalled on retransmission timeouts, as
/// netstack3 has no HyStart or pacing to stop short of the queue.
pub const MAX_TCP_BYTES: usize = 1 << 20;
/// Storage a ring starts with and shrinks back to.
pub const START_BYTES: usize = 16 * 1024;
/// All rings' storage together, beyond their starting size. Past it a ring offers only the space it already has, so a
/// connection whose reader stops can't take the service's memory. A 32-bit machine may have 112 MB in all (the Sony
/// VAIO C1MSX), and its program heaps keep what they grow to: eight connections can grow to the most at once there.
#[cfg(target_pointer_width = "64")]
pub const BUDGET_BYTES: usize = 96 << 20;
#[cfg(target_pointer_width = "32")]
pub const BUDGET_BYTES: usize = 16 << 20;
/// Storage beyond `START_BYTES` held by all rings now.
static GROWN: AtomicUsize = AtomicUsize::new(0);

pub fn grown_bytes() -> usize {
    GROWN.load(Ordering::Relaxed)
}

#[derive(Debug)]
pub struct Ring {
    storage: Vec<u8>,
    head: usize,
    length: usize,
    /// Bytes from `head` that hold data, readable or not: a receive ring writes ahead of `length` out of order.
    filled: usize,
    /// The most it may hold.
    capacity: usize,
    /// The most `filled` reached since it last emptied: what it needed.
    peak: usize,
    wraps: usize,
}
impl Ring {
    fn new(requested: usize) -> Self {
        let capacity = requested.clamp(1, MAX_TCP_BYTES);
        Self {
            storage: vec![0; capacity.min(START_BYTES)],
            head: 0,
            length: 0,
            filled: 0,
            capacity,
            peak: 0,
            wraps: 0,
        }
    }
    /// What it may hold now: its storage, and as much more as the budget allows.
    fn offered(&self) -> usize {
        let base = self.storage.len().max(START_BYTES.min(self.capacity));
        let spare = BUDGET_BYTES.saturating_sub(GROWN.load(Ordering::Relaxed));
        self.capacity.min(self.storage.len() + spare).max(base)
    }
    /// Room for `needed` bytes from `head`, if the budget and memory allow: the data keeps its place relative to `head`.
    fn grow(&mut self, needed: usize) {
        let old = self.storage.len();
        if needed <= old {
            return;
        }
        let size = needed.next_power_of_two().min(self.offered());
        if size <= old {
            return;
        }
        let extra = size - old;
        if GROWN.fetch_add(extra, Ordering::Relaxed) + extra > BUDGET_BYTES {
            GROWN.fetch_sub(extra, Ordering::Relaxed);
            return;
        }
        let mut next = Vec::new();
        if next.try_reserve_exact(size).is_err() {
            GROWN.fetch_sub(extra, Ordering::Relaxed);
            return;
        }
        next.extend_from_slice(&self.storage[self.head..]);
        next.extend_from_slice(&self.storage[..self.head]);
        next.resize(size, 0);
        self.storage = next;
        self.head = 0;
    }
    /// Once empty, down to what it used since it last emptied, when that was a quarter of its storage or less: a
    /// steady stream keeps its storage, and an idle connection gives it back.
    fn shrink(&mut self) {
        if self.filled != 0 {
            return;
        }
        let start = START_BYTES.min(self.capacity);
        let used = core::mem::take(&mut self.peak);
        let size = used.next_power_of_two().max(start);
        if used * 4 > self.storage.len() || size >= self.storage.len() {
            return;
        }
        GROWN.fetch_sub(self.storage.len() - size, Ordering::Relaxed);
        self.storage = vec![0; size];
        self.head = 0;
    }
    fn write<P: Payload>(&mut self, offset: usize, payload: &P) -> usize {
        let wanted = self.length + offset + payload.len();
        self.grow(wanted.min(self.offered()));
        let free = self.storage.len() - self.length;
        if offset >= free {
            return 0;
        }
        let count = payload.len().min(free - offset);
        if count == 0 {
            return 0;
        }
        let start = (self.head + self.length + offset) % self.storage.len();
        let first = count.min(self.storage.len() - start);
        payload.partial_copy(0, &mut self.storage[start..start + first]);
        if first < count {
            self.wraps += 1;
            payload.partial_copy(first, &mut self.storage[..count - first]);
        }
        self.filled = self.filled.max(self.length + offset + count);
        self.peak = self.peak.max(self.filled);
        count
    }
    pub fn wraps(&self) -> usize {
        self.wraps
    }
    pub fn enqueue(&mut self, bytes: &[u8]) -> usize {
        let count = self.write(0, &bytes);
        self.length += count;
        count
    }
    pub fn read(&mut self, destination: &mut [u8]) -> usize {
        let count = self.peek(destination);
        self.discard(count);
        count
    }
    pub fn peek(&self, destination: &mut [u8]) -> usize {
        let count = self.length.min(destination.len());
        let first = count.min(self.storage.len() - self.head);
        destination[..first].copy_from_slice(&self.storage[self.head..self.head + first]);
        destination[first..count].copy_from_slice(&self.storage[..count - first]);
        count
    }
    fn discard(&mut self, count: usize) {
        assert!(count <= self.length);
        self.head = (self.head + count) % self.storage.len();
        self.length -= count;
        self.filled -= count;
        self.shrink();
    }
}
impl Drop for Ring {
    fn drop(&mut self) {
        let start = START_BYTES.min(self.capacity);
        GROWN.fetch_sub(self.storage.len().saturating_sub(start), Ordering::Relaxed);
    }
}
impl Buffer for Ring {
    fn limits(&self) -> BufferLimits {
        BufferLimits {
            capacity: self.offered(),
            len: self.length,
        }
    }
    fn target_capacity(&self) -> usize {
        self.capacity
    }
    fn request_capacity(&mut self, _size: usize) { /* Sized by the service, permitted by Buffer contract. */
    }
}
impl SendBuffer for Ring {
    type Payload<'a> = FragmentedPayload<'a, 2>;
    fn mark_read(&mut self, count: usize) {
        self.discard(count);
    }
    fn peek_with<'a, F, R>(&'a mut self, offset: usize, f: F) -> R
    where
        F: FnOnce(Self::Payload<'a>) -> R,
    {
        assert!(offset <= self.length);
        let start = (self.head + offset) % self.storage.len();
        let length = self.length - offset;
        let first = length.min(self.storage.len() - start);
        f(FragmentedPayload::new([
            &self.storage[start..start + first],
            &self.storage[..length - first],
        ]))
    }
}

#[derive(Debug, Clone)]
pub struct Rx(pub Arc<Mutex<Ring>>);
impl Buffer for Rx {
    fn limits(&self) -> BufferLimits {
        self.0.lock().limits()
    }
    fn target_capacity(&self) -> usize {
        self.0.lock().target_capacity()
    }
    fn request_capacity(&mut self, _size: usize) {}
}
impl ReceiveBuffer for Rx {
    fn write_at<P: Payload>(&mut self, offset: usize, data: &P) -> usize {
        self.0.lock().write(offset, data)
    }
    fn make_readable(&mut self, count: usize, _outstanding: bool) {
        let mut ring = self.0.lock();
        assert!(count <= ring.filled - ring.length);
        ring.length += count;
    }
}

#[derive(Clone, Debug)]
pub struct ClientBuffers {
    pub receive: Rx,
}
impl ClientBuffers {
    pub fn read(&self, destination: &mut [u8]) -> usize {
        self.receive.0.lock().read(destination)
    }
    pub fn peek(&self, destination: &mut [u8]) -> usize {
        self.receive.0.lock().peek(destination)
    }
    pub fn readable(&self) -> usize {
        self.receive.0.lock().limits().len
    }
}

#[derive(Clone)]
pub struct SocketExtra(pub Arc<Mutex<Option<ClientBuffers>>>, Arc<AtomicBool>);
impl Default for SocketExtra {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(None)), Arc::new(AtomicBool::new(false)))
    }
}
impl fmt::Debug for SocketExtra {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SocketExtra").finish_non_exhaustive()
    }
}
impl SocketExtra {
    pub fn take(&self) -> Option<ClientBuffers> {
        self.0.lock().take()
    }
    pub fn accept_ready(&self) -> bool {
        self.1.load(Ordering::Acquire)
    }
}
impl IntoBuffers<Rx, Ring> for SocketExtra {
    fn into_buffers(self, sizes: BufferSizes) -> (Rx, Ring) {
        let (receive, send, client) = new_buffers(sizes);
        *self.0.lock() = Some(client);
        (receive, send)
    }
}
impl ListenerNotifier for SocketExtra {
    fn accept_queue_changed(&mut self, change: AcceptQueueChange) {
        let ready = match change {
            AcceptQueueChange::ConnectionAdded { .. } => true,
            AcceptQueueChange::ConnectionRemoved { is_empty } => !is_empty,
        };
        self.1.store(ready, Ordering::Release);
    }
}
pub fn new_buffers(sizes: BufferSizes) -> (Rx, Ring, ClientBuffers) {
    let receive = Rx(Arc::new(Mutex::new(Ring::new(sizes.receive))));
    let client = ClientBuffers {
        receive: receive.clone(),
    };
    (receive, Ring::new(sizes.send), client)
}
