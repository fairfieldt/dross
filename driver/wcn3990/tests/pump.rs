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
}

impl Script {
    fn new(room: usize) -> Self {
        Self { written: Vec::new(), room, reads: 0 }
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
        Ok(0)
    }
    fn peek(&mut self, _: usize, bytes: usize) -> Result<Vec<u8>> {
        Ok(vec![0; bytes])
    }
    fn consume(&mut self, _: usize) -> Result<()> {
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
