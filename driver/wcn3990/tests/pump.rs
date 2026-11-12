//! The order one channel's two producers are written in.
//!
//! This is the invariant the WLFW path had implicitly while it kept two frame
//! queues, and lost when it was given one: a firmware file transfer must never
//! sit in front of a control reply the modem is waiting for, and must never
//! interleave with one. The first pump commit passed every existing test and
//! still failed on a phone (results/oneplus-6/port-20261111/gps-gate-3), so the
//! order is written down here rather than left to be inferred from the queues.
extern crate alloc;
use alloc::vec;
use alloc::vec::Vec;
use wcn3990::{Error, Result, glink, pump::Edge, pump::Pump};

/// An edge that accepts what it has room for, then refuses, and remembers what
/// it was given. Room is the only thing it models; the point is the order.
struct Script {
    written: Vec<Vec<u8>>,
    room: usize,
    reads: usize,
    /// Bytes the peer has put in our FIFO, read through available/peek/consume.
    inbound: Vec<u8>,
}

impl Script {
    fn new(room: usize) -> Self {
        Self { written: Vec::new(), room, reads: 0, inbound: Vec::new() }
    }
}

impl Edge for Script {
    fn write(&mut self, frame: &[u8]) -> Result<()> {
        if self.room < frame.len() {
            return Err(Error::Busy);
        }
        self.room -= frame.len();
        self.written.push(frame.to_vec());
        Ok(())
    }
    fn read_notification(&mut self) -> Result<()> {
        self.reads += 1;
        Ok(())
    }
    fn available(&mut self) -> Result<usize> {
        Ok(self.inbound.len())
    }
    fn peek(&mut self, offset: usize, bytes: usize) -> Result<Vec<u8>> {
        Ok(self.inbound[offset..offset + bytes].to_vec())
    }
    fn consume(&mut self, bytes: usize) -> Result<()> {
        self.inbound.drain(..bytes);
        Ok(())
    }
    fn kick(&mut self) -> Result<()> {
        Ok(())
    }
}

fn pump() -> Pump {
    // The endpoint is never opened here: the queue order does not depend on it,
    // and keeping it out of the test keeps the test about the order.
    Pump::new(wcn3990::glink::Endpoint::new(1).unwrap(), glink::wire_size)
}

/// A control reply queued after bulk is still written first, and the bulk that
/// was queued first follows it in its own order.
#[test]
fn bulk_never_overtakes_a_control_reply_queued_after_it() {
    let mut pump = pump();
    let mut edge = Script::new(4096);
    pump.queue_bulk(vec![b"bulk-1".to_vec(), b"bulk-2".to_vec()], Some(7)).unwrap();
    // The transport's own answer, and a QRTR reply, both arrive afterwards.
    pump.queue(vec![b"ctrl-a".to_vec()]).unwrap();
    pump.queue(vec![b"ctrl-b".to_vec()]).unwrap();
    let completed = pump.flush(&mut edge).unwrap();
    let names: Vec<&str> = edge.written.iter().map(|f| core::str::from_utf8(f).unwrap()).collect();
    assert_eq!(names, vec!["ctrl-a", "ctrl-b", "bulk-1", "bulk-2"]);
    // Only the bulk frame carried the caller's token, and it is the last of all.
    assert_eq!(completed, vec![7]);
}

/// While the primary stream holds anything, a bulk producer must not start:
/// that is the yield the WLFW path relied on to keep control custody.
#[test]
fn a_bulk_producer_yields_while_the_primary_stream_owes_anything() {
    let mut pump = pump();
    assert!(!pump.pending());
    assert!(!pump.pending_all());
    pump.queue_bulk(vec![b"bulk".to_vec()], None).unwrap();
    // Bulk alone: the producer may run, and the run is not drained.
    assert!(!pump.pending());
    assert!(pump.pending_all());
    pump.queue(vec![b"ctrl".to_vec()]).unwrap();
    // With a control reply queued, no bulk may be written this turn.
    assert!(pump.pending());
    assert!(pump.pending_all());
}

/// A refused write leaves the order exactly as it was, and one read
/// notification is asked for, not one per stream.
#[test]
fn a_refused_write_keeps_the_order_and_asks_for_one_notification() {
    let mut pump = pump();
    let mut edge = Script::new(6); // room for exactly one of these frames
    pump.queue_bulk(vec![b"bulk-1".to_vec()], None).unwrap();
    pump.queue(vec![b"ctrl-a".to_vec(), b"ctrl-b".to_vec()]).unwrap();
    let completed = pump.flush(&mut edge).unwrap();
    assert_eq!(completed, Vec::new());
    assert_eq!(edge.written, vec![b"ctrl-a".to_vec()]);
    assert_eq!(edge.reads, 1);
    // The next turn finishes the same queue, in the same order.
    edge.room = 4096;
    let completed = pump.flush(&mut edge).unwrap();
    assert_eq!(edge.written[1..], vec![b"ctrl-b".to_vec(), b"bulk-1".to_vec()]);
    assert_eq!(completed, Vec::new());
    assert!(!pump.pending_all());
}

/// The frame that a run fails on is the frame it reports.
///
/// `last_glink` used to be updated only after a successful read, so a run that
/// failed named the last frame that had worked. On gps-gate-5 that produced a
/// combination the endpoint cannot make — `state=Open`, nothing partially
/// received, and a fresh command 9 refused — and we both spent a boot reading it
/// as a fact about the intent path, when the frame it named had already been
/// completed and the one that refused was the next one, unseen.
#[test]
fn a_refused_frame_is_the_frame_recorded() {
    let mut pump = pump();
    let mut edge = Script::new(4096);
    // A TX_DATA naming an intent on a channel that has not opened: the endpoint
    // refuses it, and the pump must still say which frame it tried.
    let mut frame = glink::Header { command: 9, channel: 2, value: 4 }.encode();
    frame.extend_from_slice(&0u32.to_le_bytes()); // chunk
    frame.extend_from_slice(&0u32.to_le_bytes()); // left
    edge.inbound = frame;
    // Which error it is does not matter here and is not pinned: what the run
    // needs is that the frame it tried is the frame it reports.
    let error = pump.read(&mut edge).err().expect("a command 9 on a closed channel is refused");
    assert_eq!(pump.last_header, Some((9, 2, 4)));
    // Nothing was taken off the edge: the caller may still read it again.
    assert_eq!(edge.inbound.len(), 16);
    assert_eq!(pump.rx, 0);
}

/// Bulk the peer will not take does not make the link unusable.
///
/// This is the term the publish condition used to rest on twice. A firmware
/// block that cannot be written stays in the pump's bulk queue for as long as
/// the peer's rx side is full, and a run that asked that queue whether it was
/// allowed to go on asking waited for the one thing peer pressure decides. The
/// link's own readiness - open, and nothing owed on the primary stream - is what
/// the publish asks, and it does not change because bulk is waiting.
#[test]
fn bulk_the_peer_will_not_take_leaves_the_link_ready_for_its_protocol() {
    let mut pump = pump();
    // The channel is open as far as the queues are concerned: only the peer's
    // willingness is being simulated here.
    let mut edge = Script::new(0);
    pump.queue_bulk(vec![b"firmware-block".to_vec()], Some(3)).unwrap();
    // Nothing goes out: the peer has no room. One read notification is asked
    // for, and the step returns.
    assert_eq!(pump.flush(&mut edge).unwrap(), Vec::new());
    assert_eq!(edge.reads, 1);
    // The primary stream is empty, so a caller whose protocol wants to start a
    // conversation is not blocked by the firmware still in the queue...
    assert!(!pump.pending());
    // ...while the run as a whole is correctly reported as not drained.
    assert!(pump.pending_all());
}
