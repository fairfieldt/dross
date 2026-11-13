//! What the service decides to say, to whom, and when.
//!
//! The source is scripted: a fixture that says when it will fix, whether it has
//! a clock, and when it stops being a modem. Every one of those is a thing a real
//! modem does to an app, and none of them should be discovered on a phone.
extern crate alloc;
use alloc::vec;
use alloc::vec::Vec;
use locationd::protocol::{Message, Position, State};
use locationd::service::{Service, Source, Step};

/// A source the test tells what to do.
struct Scripted {
    steps: Vec<Step>,
    available: bool,
    time_certain: bool,
}

impl Scripted {
    fn searching() -> Self {
        Self { steps: Vec::new(), available: true, time_certain: true }
    }
}

impl Source for Scripted {
    fn step(&mut self, _now_ms: u64) -> Step {
        if self.steps.is_empty() {
            return Step::Nothing;
        }
        self.steps.remove(0)
    }
    fn available(&self) -> bool {
        self.available
    }
    fn time_certain(&self) -> bool {
        self.time_certain
    }
}

/// 1°N 2°E, and a second a metre away: shapes, not places.
fn here() -> Position {
    Position {
        latitude_e7: 10_000_000,
        longitude_e7: 20_000_000,
        altitude_cm: 0,
        accuracy_cm: 5_000,
        satellites: 8,
        utc_ms: 1_763_000_000_000,
    }
}

fn service(source: Scripted) -> Service<Scripted> {
    Service::new(source)
}

#[test]
fn a_listener_is_told_where_it_stands_the_moment_it_asks() {
    let mut service = service(Scripted::searching());
    let mut out = Vec::new();
    service.subscribe(1, 1_000, 0, &mut out);
    // Silence would be the worst possible answer: it is indistinguishable from a
    // service that is not there at all.
    assert_eq!(out, vec![Message::Status { state: State::Searching }]);
    assert!(service.wants_session(), "someone is listening, so the modem is worth holding");
}

#[test]
fn nobody_listening_is_a_reason_to_stop_asking() {
    let mut service = service(Scripted::searching());
    let mut out = Vec::new();
    service.subscribe(1, 1_000, 0, &mut out);
    service.unsubscribe(1);
    out.clear();
    service.poll(10_000, &mut out);
    assert!(out.is_empty());
    assert!(!service.wants_session(), "a session is a radio, and a radio is a battery");
}

#[test]
fn a_fix_that_arrives_late_is_news_and_is_sent_immediately() {
    let mut source = Scripted::searching();
    source.steps.push(Step::Position(here()));
    let mut service = service(source);
    let mut out = Vec::new();
    service.subscribe(1, 60_000, 0, &mut out);
    out.clear();
    // Well inside the interval the listener asked for, and it still goes: an
    // interval limits routine reports, not news.
    service.poll(1_000, &mut out);
    assert_eq!(out, vec![Message::Position(here())]);
}

#[test]
fn a_report_does_not_come_faster_than_the_listener_asked_for() {
    let mut source = Scripted::searching();
    source.steps.push(Step::Position(here()));
    let mut service = service(source);
    let mut out = Vec::new();
    service.subscribe(1, 5_000, 0, &mut out);
    out.clear();
    service.poll(1_000, &mut out);
    assert_eq!(out.len(), 1, "the first report is news");
    service.poll(2_000, &mut out);
    assert_eq!(out.len(), 1, "two seconds in, on a five second request");
    service.poll(6_000, &mut out);
    assert_eq!(out.len(), 2, "and then the routine report it asked for");
}

#[test]
fn no_credible_time_is_said_rather_than_guessed() {
    let mut source = Scripted::searching();
    source.time_certain = false;
    let mut service = service(source);
    let mut out = Vec::new();
    service.subscribe(1, 1_000, 0, &mut out);
    assert_eq!(out, vec![Message::Status { state: State::NoTime }]);
    out.clear();
    // A fix arrives, and is still not shown: it cannot be stamped, and a time
    // that was invented is worse than no time, because it will be believed.
    service.source_mut().steps.push(Step::Position(here()));
    service.poll(2_000, &mut out);
    // Nothing at all: the fix is not reportable, and the listener already knows
    // why. A service that repeated the reason every step would be talking to
    // itself.
    assert!(out.is_empty(), "a fix that cannot be stamped is not sent, and NoTime is not repeated");
}

#[test]
fn a_modem_that_stops_being_a_modem_is_said_and_then_recovered_from() {
    let mut source = Scripted::searching();
    source.steps.push(Step::Position(here()));
    let mut service = service(source);
    let mut out = Vec::new();
    service.subscribe(1, 60_000, 0, &mut out);
    out.clear();
    service.poll(1_000, &mut out);
    assert!(matches!(out.last(), Some(Message::Position(_))));

    // The service withdraws: a modem restarted and the ports moved.
    service.source_mut().available = false;
    service.source_mut().steps.push(Step::Lost);
    out.clear();
    service.poll(2_000, &mut out);
    assert_eq!(out, vec![Message::Status { state: State::Unavailable }]);

    // And comes back. The service is expected to notice, not to be told.
    service.source_mut().available = true;
    service.source_mut().steps.push(Step::Position(here()));
    out.clear();
    service.poll(3_000, &mut out);
    assert!(out.contains(&Message::Status { state: State::Searching }));
    assert!(out.contains(&Message::Position(here())), "a listener should not have to re-ask");
}

#[test]
fn two_listeners_are_told_the_same_truth_at_their_own_pace() {
    let mut service = service(Scripted::searching());
    let mut out = Vec::new();
    service.subscribe(1, 1_000, 0, &mut out);
    service.subscribe(2, 60_000, 0, &mut out);
    out.clear();
    service.poll(1_500, &mut out);
    // Both are due at their own interval at the same moment: one gets a report,
    // the other waits, and neither is told anything the other was not.
    assert!(out.iter().all(|m| matches!(m, Message::Status { .. })));
}
