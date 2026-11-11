use super::*;
use alloc::{
    collections::{BTreeMap, VecDeque},
    vec,
    vec::Vec,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Read32(u64),
    Read64(u64),
    Write32(u64, u32),
    Write64(u64, u64),
    Fence,
    Wait,
}
struct Fake {
    now: u64,
    busy_until: u64,
    events: Vec<Event>,
    jumps: BTreeMap<usize, u64>,
    clocks: usize,
    clock_jumps: BTreeMap<usize, u64>,
    rx: VecDeque<(u8, u64)>,
}
impl Fake {
    fn new() -> Self {
        Self {
            now: 1,
            busy_until: 0,
            events: Vec::new(),
            jumps: BTreeMap::new(),
            clocks: 0,
            clock_jumps: BTreeMap::new(),
            rx: VecDeque::new(),
        }
    }
    fn event(&mut self, e: Event) {
        self.events.push(e);
        if let Some(now) = self.jumps.remove(&self.events.len()) {
            self.now = now;
        }
    }
    fn tx(&self) -> Vec<(u64, u64)> {
        self.events
            .iter()
            .filter_map(|e| {
                if let Event::Write64(a, v) = e {
                    Some((*a, *v))
                } else {
                    None
                }
            })
            .collect()
    }
}
impl Io for Fake {
    fn now(&mut self) -> u64 {
        self.clocks += 1;
        if let Some(now) = self.clock_jumps.remove(&self.clocks) {
            self.now = now;
        }
        self.now
    }
    fn read32(&mut self, a: u64) -> u32 {
        let value = match a {
            0x110 => u32::from(self.now < self.busy_until) << 16,
            0x114 => u32::from(self.rx.is_empty()) << 17,
            _ => panic!("unexpected address"),
        };
        self.event(Event::Read32(a));
        value
    }
    fn read64(&mut self, a: u64) -> u64 {
        let value = match a {
            0x830 => self.rx.front().unwrap().1,
            0x838 => self.rx.pop_front().unwrap().0 as u64,
            _ => panic!("unexpected address"),
        };
        self.event(Event::Read64(a));
        value
    }
    fn write32(&mut self, a: u64, v: u32) {
        self.event(Event::Write32(a, v));
    }
    fn write64(&mut self, a: u64, v: u64) {
        self.event(Event::Write64(a, v));
    }
    fn fence(&mut self) {
        self.event(Event::Fence);
    }
    fn wait(&mut self) {
        self.now += 1;
        self.event(Event::Wait);
    }
}
#[test]
fn production_sender_orders_payload_status_and_both_tx_words() {
    let mut io = Fake::new();
    let mut clock = Clock::new();
    send(
        &mut io,
        0,
        0x20,
        0x6750306404049020,
        Some((0x1000, 3 << 24)),
        &mut clock,
        10,
    )
    .unwrap();
    assert_eq!(
        io.events,
        vec![
            Event::Write32(0x1000, 3 << 24),
            Event::Fence,
            Event::Read32(0x110),
            Event::Write64(0x800, 0x6750306404049020),
            Event::Fence,
            Event::Write64(0x808, 0x20),
            Event::Fence
        ]
    );
    assert_eq!(io.tx().len(), 2);
}
#[test]
fn busy_until_after_deadline_and_permanently_full_return_without_any_publication() {
    for busy_until in [11, u64::MAX] {
        let mut io = Fake::new();
        io.busy_until = busy_until;
        let mut clock = Clock::new();
        let error = send(&mut io, 0, 0x20, 1, None, &mut clock, 10).unwrap_err();
        assert_eq!(
            error,
            Error {
                fault: Fault::Deadline,
                may_have_published: false
            }
        );
        assert!(io.tx().is_empty());
        let events = io.events.clone();
        assert!(send(&mut io, 0, 0x20, 2, None, &mut clock, 100).is_err());
        assert_eq!(io.events, events);
    }
}
#[test]
fn delayed_or_regressed_clear_status_cannot_publish() {
    for now in [0, 10] {
        let mut io = Fake::new();
        io.jumps.insert(1, now);
        let mut clock = Clock::new();
        let error = send(&mut io, 0, 0x20, 1, None, &mut clock, 10).unwrap_err();
        assert_eq!(
            error.fault,
            if now == 0 {
                Fault::Clock
            } else {
                Fault::Deadline
            }
        );
        assert!(!error.may_have_published);
        assert!(io.tx().is_empty());
        assert_eq!(io.events, vec![Event::Read32(0x110)]);
    }
}
#[test]
fn sram_access_or_immediate_prepublication_clock_regression_prevents_tx() {
    let mut io = Fake::new();
    io.jumps.insert(1, 0);
    let mut clock = Clock::new();
    assert_eq!(
        send(
            &mut io,
            0,
            0x20,
            1,
            Some((0x1000, 0x01000001)),
            &mut clock,
            10
        )
        .unwrap_err(),
        Error {
            fault: Fault::Clock,
            may_have_published: false
        }
    );
    assert!(io.tx().is_empty());
    let mut io = Fake::new();
    io.clock_jumps.insert(4, 0);
    let mut clock = Clock::new();
    assert_eq!(
        send(&mut io, 0, 0x20, 1, None, &mut clock, 10)
            .unwrap_err()
            .fault,
        Fault::Clock
    );
    assert!(io.tx().is_empty());
}
#[test]
fn after_either_tx_word_expiry_or_regression_is_terminal_and_uncertain() {
    // Without payload: status event1, TX word0 event2, fence3, word1 event4.
    for event in [2, 3, 4, 5] {
        for now in [0, 10] {
            let mut io = Fake::new();
            io.jumps.insert(event, now);
            let mut clock = Clock::new();
            let error = send(&mut io, 0, 0x20, 0x1234, None, &mut clock, 10).unwrap_err();
            assert!(error.may_have_published);
            assert_eq!(
                error.fault,
                if now == 0 {
                    Fault::Clock
                } else {
                    Fault::Deadline
                }
            );
            assert_eq!(io.tx().len(), if event <= 3 { 1 } else { 2 });
            let before = io.events.clone();
            assert!(send(&mut io, 0, 0x20, 2, None, &mut clock, 100).is_err());
            assert_eq!(io.events, before);
        }
    }
}
#[test]
fn busy_clearing_just_before_deadline_publishes_exactly_once() {
    let mut io = Fake::new();
    io.busy_until = 9;
    let mut clock = Clock::new();
    send(&mut io, 0, 0x20, 0x1234, None, &mut clock, 10).unwrap();
    assert_eq!(io.now, 9);
    assert_eq!(io.tx(), vec![(0x800, 0x1234), (0x808, 0x20)]);
}
#[test]
fn failure_after_completed_housekeeping_ack_keeps_publication_uncertainty() {
    let mut kit = crate::Rtkit::new(0, None, (0, 0));
    let mut io = Fake::new();
    io.rx.extend([(0, 3 << 52), (0x20, 0x9000)]);
    io.jumps.insert(10, 10); // Next RX status, after both ACK words/fences.
    let mut clock = Clock::new();
    let error = kit.work_checked_with(&mut io, &mut clock, 10).unwrap_err();
    assert_eq!(error.fault, Fault::Deadline);
    assert!(error.may_have_published);
    assert_eq!(io.tx(), vec![(0x800, 4 << 52), (0x808, 0)]);
    assert!(kit.receive().is_none());
}
#[test]
fn persistent_clock_detects_between_transaction_regression_and_no_new_io() {
    let mut io = Fake::new();
    let mut clock = Clock::new();
    clock.observe(5).unwrap();
    io.now = 4;
    assert_eq!(
        send(&mut io, 0, 0x20, 1, None, &mut clock, 10)
            .unwrap_err()
            .fault,
        Fault::Clock
    );
    assert!(io.events.is_empty());
    assert_eq!(clock.observe(100), Err(Fault::Clock));
}
#[test]
fn checked_poststart_ping_and_log_ack_use_the_same_bounded_sender() {
    for (ep, msg) in [(0, 3 << 52), (2, 5 << 52), (4, 8 << 52), (8, 2 << 56)] {
        let mut kit = crate::Rtkit::new(0, None, (0, 0));
        let mut io = Fake::new();
        io.rx.push_back((ep, msg));
        let mut clock = Clock::new();
        kit.work_checked_with(&mut io, &mut clock, 10).unwrap();
        assert_eq!(
            io.tx(),
            vec![
                (0x800, if ep == 0 { 4 << 52 } else { msg }),
                (0x808, ep as u64)
            ]
        );
        let mut kit = crate::Rtkit::new(0, None, (0, 0));
        let mut io = Fake::new();
        io.rx.push_back((ep, msg));
        io.busy_until = 11;
        let mut clock = Clock::new();
        assert_eq!(
            kit.work_checked_with(&mut io, &mut clock, 10)
                .unwrap_err()
                .fault,
            Fault::Deadline
        );
        assert!(io.tx().is_empty());
    }
}
#[test]
fn checked_worker_does_not_renegotiate_allocate_or_use_legacy_fallback() {
    for (ep, msg) in [
        (0, 1 << 52),
        (0, 8 << 52),
        (1, 1 << 52),
        (2, 1 << 52),
        (8, 1 << 56),
        (8, (2 << 56) | (1 << 32)),
    ] {
        let mut kit = crate::Rtkit::new(0, None, (0, 0));
        let mut io = Fake::new();
        io.rx.push_back((ep, msg));
        let mut clock = Clock::new();
        assert_eq!(
            kit.work_checked_with(&mut io, &mut clock, 10)
                .unwrap_err()
                .fault,
            Fault::UnexpectedMessage
        );
        assert!(io.tx().is_empty());
        assert!(kit.buffers.is_empty());
    }
}
#[test]
fn checked_worker_catches_each_delayed_rx_boundary_and_preserves_application_reply() {
    for event in [1, 2, 3] {
        let mut kit = crate::Rtkit::new(0, None, (0, 0));
        let mut io = Fake::new();
        io.rx.push_back((0x20, 0x9000));
        io.jumps.insert(event, 10);
        let mut clock = Clock::new();
        assert_eq!(
            kit.work_checked_with(&mut io, &mut clock, 10)
                .unwrap_err()
                .fault,
            Fault::Deadline
        );
        assert!(kit.receive().is_none());
        assert!(io.tx().is_empty());
    }
    let mut kit = crate::Rtkit::new(0, None, (0, 0));
    let mut io = Fake::new();
    io.rx.push_back((0x20, 0x9000));
    let mut clock = Clock::new();
    kit.work_checked_with(&mut io, &mut clock, 10).unwrap();
    assert_eq!(kit.receive(), Some((0x20, 0x9000)));
    assert!(io.tx().is_empty());
}
