//! Native channel transport. Each kernel message is an atomic frame, including
//! its moved capabilities. One serialized writer preserves logical-message order.
//! Larger payloads travel in read-only Memory; capabilities use 64-entry batches.
#![allow(unsafe_code)]
use std::{collections::VecDeque, io, sync::{Arc, Condvar, Mutex, MutexGuard, atomic::{AtomicBool, AtomicU64, Ordering}}, thread::{self, JoinHandle}, time::Duration};
use dross_rt::{sys, Handle, Error, abi::{event, MSG_BYTES, MSG_HANDLES}};
use ladybird_dross_platform::{OwnedHandle, Memory, io_error};
use crate::{Attachment, MAX_MESSAGE_ATTACHMENT_COUNT};
pub use crate::receive_queue::ReceivedMessage;

// These are resource budgets, not wire-format limits. Backpressure applies before
// taking ownership; a single 16000-capability upstream message fits the budget.
const QUEUE_MESSAGES: usize = 256;
const QUEUE_BYTES: usize = 64 * 1024 * 1024;
const QUEUE_HANDLES: usize = 2 * MAX_MESSAGE_ATTACHMENT_COUNT;
const HEADER: usize = 24;
const INLINE: usize = MSG_BYTES - HEADER;
const POLL_MS: u64 = 10;
const MAGIC: u32 = u32::from_le_bytes(*b"LBNC");
const VERSION: u32 = 1;
pub type IncomingMessageObserver = Box<dyn Fn(&[u8]) + Send>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> { m.lock().unwrap_or_else(|e| e.into_inner()) }
fn wait<'a,T>(c: &Condvar, g: MutexGuard<'a,T>) -> MutexGuard<'a,T> { c.wait(g).unwrap_or_else(|e| e.into_inner()) }

#[derive(Default)]
struct Queue {
    messages: VecDeque<ReceivedMessage>,
    bytes: usize,
    handles: usize,
    active: bool,
}
impl Queue {
    fn fits(&self, bytes: usize, handles: usize) -> bool {
        self.messages.len() < QUEUE_MESSAGES && self.bytes + bytes <= QUEUE_BYTES && self.handles + handles <= QUEUE_HANDLES
    }
    fn push(&mut self, m: ReceivedMessage) {
        self.bytes += m.bytes().len(); self.handles += m.attachments.len(); self.messages.push_back(m);
    }
    fn pop(&mut self) -> Option<ReceivedMessage> {
        let m = self.messages.pop_front()?;
        self.bytes -= m.bytes().len(); self.handles -= m.attachments.len(); Some(m)
    }
}

struct Shared {
    channel: Mutex<Option<OwnedHandle>>,
    notify_send: OwnedHandle,
    notify_read: OwnedHandle,
    stop: AtomicBool,
    eof: AtomicBool,
    send_failed: AtomicBool,
    transfer: AtomicBool,
    receiver_paused: AtomicBool,
    interrupted: AtomicBool,
    parsed_frames: AtomicU64,
    barrier_requested: AtomicU64,
    empty_after_barrier: AtomicU64,
    send: Mutex<Queue>,
    received: Mutex<Queue>,
    changed: Condvar,
    sending: Condvar,
    observer: Mutex<Option<IncomingMessageObserver>>,
}
impl Shared {
    fn raw(&self) -> Handle { Handle(lock(&self.channel).as_ref().expect("live IO channel").as_raw() as u32) }
    fn notify(&self) {
        // A full notification channel already makes the event-loop source readable.
        let _ = sys::channel_write(Handle(self.notify_send.as_raw() as u32), &[1], &[]);
        let _guard = lock(&self.received);
        self.changed.notify_all();
    }
    fn finish(&self) {
        // The receiver publishes every complete earlier message before EOF.
        self.eof.store(true, Ordering::Release);
        if let Some(observer) = &*lock(&self.observer) { observer(&[]); }
        self.notify();
        let _guard = lock(&self.send);
        self.sending.notify_all();
    }
    fn cancelled(&self) -> bool { self.stop.load(Ordering::Acquire) }
    fn send_frame(&self, bytes: &[u8], handles: &[Handle]) -> io::Result<()> {
        let queue = sys::event_queue_create(2).map_err(io_error)?;
        let _queue = unsafe { OwnedHandle::from_raw(queue.0 as i32) };
        let subscription = sys::object_subscribe(queue, self.raw(), event::WRITABLE | event::PEER_CLOSED, 0).map_err(io_error)?;
        let mut first = true;
        loop {
            if self.cancelled() { return Err(io::ErrorKind::Interrupted.into()); }
            match sys::channel_write(self.raw(), bytes, handles) {
                Ok(()) => return Ok(()),
                Err(Error::ShouldWait) => {},
                Err(error) => return Err(io_error(error)),
            }
            let mut events = [dross_rt::abi::event::Event::default(); 2];
            match sys::event_wait(queue, if first { &[] } else { core::slice::from_ref(&subscription) }, &mut events, sys::after_ms(POLL_MS)) {
                Ok(_) | Err(Error::TimedOut | Error::ShouldWait) => {},
                Err(error) => return Err(io_error(error)),
            }
            first = false;
        }
    }
    fn send_message(&self, message: ReceivedMessage) -> io::Result<()> {
        let (payload, attachments) = message.into_parts();
        let is_shared = payload.len() > INLINE;
        let mut handles: Vec<OwnedHandle> = attachments.into_iter().map(Attachment::into_handle).collect();
        if is_shared { handles.push(Memory::copy_readonly(&payload)?); }
        self.send_remaining(payload, handles, 0, is_shared)
    }
    fn send_remaining(&self, payload: Vec<u8>, mut handles: Vec<OwnedHandle>, mut offset: usize, shared: bool) -> io::Result<()> {
        let total = offset + handles.len();
        loop {
            let count = handles.len().min(MSG_HANDLES);
            let last = count == handles.len();
            let kind = if !last { 0u32 } else if shared { 2 } else { 1 };
            let mut frame = Vec::with_capacity(HEADER + if last && !shared { payload.len() } else { 0 });
            for word in [MAGIC, VERSION, kind, payload.len() as u32, total as u32, offset as u32] { frame.extend_from_slice(&word.to_le_bytes()); }
            if last && !shared { frame.extend_from_slice(&payload); }
            let raw: Vec<_> = handles[..count].iter().map(|h| Handle(h.as_raw() as u32)).collect();
            self.send_frame(&frame, &raw)?;
            for h in handles.drain(..count) { let _ = h.into_raw(); }
            offset += count;
            if last { return Ok(()); }
        }
    }
}

/// Rust and C++ share this transport. Kernel operations run on two bounded IO
/// workers; the consumer is woken through a native channel, never a fake fd.
pub struct TransportNative {
    shared: Arc<Shared>,
    lifecycle: Mutex<()>,
    sender: Mutex<Option<JoinHandle<()>>>,
    receiver: Mutex<Option<JoinHandle<()>>>,
}
impl TransportNative {
    /// Adopt one uniquely owned native Channel endpoint.
    ///
    /// # Safety
    /// The caller transfers ownership of a valid channel capability; no other
    /// owner may close or transfer the same process-local handle slot.
    pub unsafe fn adopt_raw(raw: u32) -> io::Result<Self> {
        Self::new(unsafe { OwnedHandle::from_raw(raw as i32) })
    }
    pub fn create_paired() -> io::Result<(Self, OwnedHandle)> {
        let (a,b) = sys::channel_create().map_err(io_error)?;
        let (a,b) = unsafe { (OwnedHandle::from_raw(a.0 as i32), OwnedHandle::from_raw(b.0 as i32)) };
        Ok((Self::new(a)?, b))
    }
    pub fn new(channel: OwnedHandle) -> io::Result<Self> {
        let (a,b) = sys::channel_create().map_err(io_error)?;
        let shared = Arc::new(Shared {
            channel: Mutex::new(Some(channel)),
            notify_send: unsafe { OwnedHandle::from_raw(a.0 as i32) }, notify_read: unsafe { OwnedHandle::from_raw(b.0 as i32) },
            stop: AtomicBool::new(false), eof: AtomicBool::new(false), send_failed: AtomicBool::new(false), transfer: AtomicBool::new(false), receiver_paused: AtomicBool::new(false), interrupted: AtomicBool::new(false),
            parsed_frames: AtomicU64::new(0), barrier_requested: AtomicU64::new(0), empty_after_barrier: AtomicU64::new(0),
            send: Mutex::new(Queue::default()), received: Mutex::new(Queue::default()), changed: Condvar::new(), sending: Condvar::new(), observer: Mutex::new(None),
        });
        let tx = shared.clone();
        let sender = thread::Builder::new().name("Ladybird IPC send".into()).spawn(move || sender_loop(tx))?;
        let rx = shared.clone();
        let receiver = match thread::Builder::new().name("Ladybird IPC receive".into()).spawn(move || receiver_loop(rx)) {
            Ok(thread) => thread,
            Err(error) => {
                shared.stop.store(true, Ordering::Release);
                { let _guard = lock(&shared.send); shared.sending.notify_all(); }
                let _ = sender.join(); return Err(error);
            }
        };
        Ok(Self { shared, lifecycle: Mutex::new(()), sender: Mutex::new(Some(sender)), receiver: Mutex::new(Some(receiver)) })
    }
    pub fn is_open(&self) -> bool { !self.shared.cancelled() && !self.shared.eof.load(Ordering::Acquire) && !self.shared.send_failed.load(Ordering::Acquire) }
    /// Pending complete messages plus the message currently entering the kernel queue.
    pub fn pending_message_count(&self) -> usize {
        let queue = lock(&self.shared.send);
        queue.messages.len() + usize::from(queue.active)
    }
    pub fn incoming_eof(&self) -> bool {
        let queue = lock(&self.shared.received);
        self.shared.eof.load(Ordering::Acquire) && queue.messages.is_empty()
    }
    pub fn notification_handle(&self) -> i32 { self.shared.notify_read.as_raw() }
    pub fn set_incoming_message_observer(&self, observer: Option<IncomingMessageObserver>) { *lock(&self.shared.observer) = observer; }
    pub fn post_message(&self, bytes: Vec<u8>, attachments: Vec<Attachment>) -> io::Result<()> {
        self.post(bytes, attachments, false)
    }
    pub fn post_message_wait(&self, bytes: Vec<u8>, attachments: Vec<Attachment>) -> io::Result<()> {
        self.post(bytes, attachments, true)
    }
    fn post(&self, bytes: Vec<u8>, attachments: Vec<Attachment>, block: bool) -> io::Result<()> {
        crate::validate_message_size(bytes.len(), attachments.len())?;
        if bytes.len() > QUEUE_BYTES { return Err(io::ErrorKind::OutOfMemory.into()); }
        let mut queue = lock(&self.shared.send);
        while !queue.fits(bytes.len(), attachments.len()) && self.is_open() && !self.shared.transfer.load(Ordering::Acquire) {
            if !block { return Err(io::ErrorKind::WouldBlock.into()); }
            queue = wait(&self.shared.sending, queue);
        }
        if !self.is_open() || self.shared.transfer.load(Ordering::Acquire) { return Err(io::ErrorKind::BrokenPipe.into()); }
        queue.push(ReceivedMessage { bytes, attachments });
        self.shared.sending.notify_all(); Ok(())
    }
    pub fn flush(&self) {
        let mut queue = lock(&self.shared.send);
        while (!queue.messages.is_empty() || queue.active) && self.is_open() { queue = wait(&self.shared.sending, queue); }
    }
    pub fn wait_until_readable(&self, deadline_ns: Option<u64>) {
        let mut queue = lock(&self.shared.received);
        while queue.messages.is_empty() && !self.shared.cancelled() && !self.shared.eof.load(Ordering::Acquire) && !self.shared.interrupted.swap(false, Ordering::AcqRel) {
            if let Some(deadline) = deadline_ns {
                let now = sys::clock(); if now >= deadline { break; }
                queue = self.shared.changed.wait_timeout(queue, Duration::from_nanos(deadline - now)).unwrap_or_else(|e| e.into_inner()).0;
            } else { queue = wait(&self.shared.changed, queue); }
        }
    }
    pub fn interrupt_wait_until_readable(&self) {
        let _guard = lock(&self.shared.received);
        self.shared.interrupted.store(true, Ordering::Release); self.shared.changed.notify_all();
    }
    pub fn try_receive(&self) -> Option<ReceivedMessage> {
        let mut notification = [0; 1];
        while sys::channel_read_bytes(Handle(self.notification_handle() as u32), &mut notification, sys::clock()).is_ok() {}
        let message = lock(&self.shared.received).pop();
        self.shared.changed.notify_all();
        if !lock(&self.shared.received).messages.is_empty() { self.shared.notify(); }
        message
    }
    pub fn receive(&self) -> Option<ReceivedMessage> { self.wait_until_readable(None); self.try_receive() }
    /// Drain through a snapshot of the bounded kernel receive queue. The callback
    /// takes complete messages so application backpressure cannot deadlock this
    /// barrier. At most CHANNEL_DEPTH frames plus one currently being parsed can
    /// precede the call; FIFO preserves that bound even if the peer keeps sending.
    pub fn synchronize(&self, mut take: impl FnMut(ReceivedMessage)) {
        let target = self.shared.parsed_frames.load(Ordering::Acquire) + dross_rt::abi::CHANNEL_DEPTH as u64 + 1;
        let ticket = self.shared.barrier_requested.fetch_add(1, Ordering::AcqRel) + 1;
        loop {
            for _ in 0..QUEUE_MESSAGES { if let Some(message) = self.try_receive() { take(message); } else { break; } }
            if self.shared.parsed_frames.load(Ordering::Acquire) >= target
                || self.shared.empty_after_barrier.load(Ordering::Acquire) >= ticket
                || self.shared.eof.load(Ordering::Acquire) || self.shared.cancelled() {
                // A frame completing immediately before the acknowledgment belongs
                // to this snapshot too; publish it before returning.
                for _ in 0..QUEUE_MESSAGES { if let Some(message) = self.try_receive() { take(message); } else { break; } }
                return;
            }
            let queue = lock(&self.shared.received);
            let _ = self.shared.changed.wait_timeout(queue, Duration::from_millis(POLL_MS));
        }
    }
    fn join(&self) {
        if let Some(worker) = lock(&self.sender).take() { worker.join().expect("native IPC sender panicked"); }
        if let Some(worker) = lock(&self.receiver).take() { worker.join().expect("native IPC receiver panicked"); }
    }
    pub fn close(&self) {
        let _lifecycle = lock(&self.lifecycle);
        self.shared.stop.store(true, Ordering::Release);
        self.shared.notify();
        { let _guard = lock(&self.shared.send); self.shared.sending.notify_all(); }
        self.join();
        lock(&self.shared.channel).take();
        *lock(&self.shared.send) = Queue::default();
        self.shared.notify();
    }
    pub fn close_after_sending_all_pending_messages(&self) { self.flush(); self.close(); }
    /// Stop at a logical message boundary. Complete messages already received
    /// remain with this owner. A stalled partial peer frame is an explicit retry,
    /// rather than silently dropping capabilities or corrupting the new stream.
    pub fn release_for_transfer(&self) -> io::Result<OwnedHandle> {
        let _lifecycle = lock(&self.lifecycle);
        self.shared.transfer.store(true, Ordering::Release);
        self.flush();
        let deadline = sys::after_ms(1000);
        while !self.shared.receiver_paused.load(Ordering::Acquire) {
            if !self.is_open() || sys::clock() >= deadline {
                self.shared.transfer.store(false, Ordering::Release);
                return Err(io::ErrorKind::WouldBlock.into());
            }
            thread::sleep(Duration::from_millis(1));
        }
        self.shared.stop.store(true, Ordering::Release);
        { let _guard = lock(&self.shared.send); self.shared.sending.notify_all(); }
        self.shared.notify(); self.join();
        lock(&self.shared.channel).take().ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }
}
impl Drop for TransportNative { fn drop(&mut self) { self.close(); } }

fn sender_loop(shared: Arc<Shared>) {
    loop {
        let message = {
            let mut queue = lock(&shared.send);
            while queue.messages.is_empty() && !shared.cancelled() { queue = wait(&shared.sending, queue); }
            if shared.cancelled() { break; }
            queue.active = true;
            queue.pop().unwrap()
        };
        let sent = shared.send_message(message);
        lock(&shared.send).active = false; shared.sending.notify_all();
        if sent.is_err() {
            shared.send_failed.store(true, Ordering::Release);
            *lock(&shared.send) = Queue::default();
            shared.changed.notify_all(); shared.sending.notify_all(); break;
        }
    }
}

fn receiver_loop(shared: Arc<Shared>) {
    let mut attachments: Vec<OwnedHandle> = Vec::new();
    let mut expected: Option<(usize, usize)> = None;
    let mut frame = vec![0; MSG_BYTES];
    loop {
        if shared.cancelled() { break; }
        if shared.transfer.load(Ordering::Acquire) && expected.is_none() {
            shared.receiver_paused.store(true, Ordering::Release);
            while shared.transfer.load(Ordering::Acquire) && !shared.cancelled() { thread::sleep(Duration::from_millis(1)); }
            shared.receiver_paused.store(false, Ordering::Release); continue;
        }
        let mut raw = [Handle(0); MSG_HANDLES];
        let observed_barrier = shared.barrier_requested.load(Ordering::Acquire);
        let (length, count) = match sys::channel_read(shared.raw(), &mut frame, &mut raw, sys::after_ms(POLL_MS)) {
            Ok(result) => result,
            Err(Error::TimedOut | Error::ShouldWait) => {
                // The channel read just observed its queue empty after all prior
                // frames were parsed. Publish the latest requested barrier.
                shared.empty_after_barrier.store(observed_barrier, Ordering::Release);
                shared.changed.notify_all(); continue;
            },
            Err(_) => break,
        };
        let received: Vec<_> = raw[..count].iter().map(|h| unsafe { OwnedHandle::from_raw(h.0 as i32) }).collect();
        if length < HEADER { break; }
        let word = |i| u32::from_le_bytes(frame[i..i+4].try_into().unwrap()) as usize;
        let (magic, version, kind, payload, total, offset) = (word(0), word(4), word(8), word(12), word(16), word(20));
        if magic != MAGIC as usize || version != VERSION as usize || kind > 2 || payload > QUEUE_BYTES
            || total > MAX_MESSAGE_ATTACHMENT_COUNT + 1 || offset != attachments.len()
            || offset + count > total || expected.is_some_and(|value| value != (payload,total)) { break; }
        expected = Some((payload,total)); attachments.extend(received);
        if kind == 0 {
            if count == 0 || length != HEADER || attachments.len() >= total { break; }
            shared.parsed_frames.fetch_add(1, Ordering::Release);
            continue;
        }
        if attachments.len() != total || (kind == 2 && total == 0) || total - usize::from(kind == 2) > MAX_MESSAGE_ATTACHMENT_COUNT { break; }
        let bytes = if kind == 1 {
            if payload != length - HEADER { break; }
            frame[HEADER..length].to_vec()
        } else {
            if length != HEADER || payload <= INLINE { break; }
            let Some(memory) = attachments.pop() else { break; };
            let Ok(memory) = Memory::from_handle(memory) else { break; };
            let Ok(mapping) = memory.map(false) else { break; };
            if mapping.bytes().len() < payload { break; }
            mapping.bytes()[..payload].to_vec()
        };
        let message = ReceivedMessage { bytes, attachments: core::mem::take(&mut attachments).into_iter().map(Attachment::from_handle).collect() };
        expected = None;
        if let Some(observer) = &*lock(&shared.observer) { observer(message.bytes()); }
        let mut queue = lock(&shared.received);
        while !queue.fits(message.bytes().len(), message.attachments.len()) && !shared.cancelled() { queue = wait(&shared.changed, queue); }
        if shared.cancelled() { break; }
        queue.push(message); drop(queue);
        shared.parsed_frames.fetch_add(1, Ordering::Release); shared.notify();
    }
    // Dropping any incomplete message releases every capability accumulated so far.
    drop(attachments);
    if !shared.transfer.load(Ordering::Acquire) { shared.finish(); }
}
