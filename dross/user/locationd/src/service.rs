//! The service between a modem and the apps that want to be found.
//!
//! A source is whatever can produce a position: today a scripted one in a test,
//! later a `qcom_loc::Client` over a QRTR port. What the service needs from it
//! is small and it is all synchronous, because the real thing must never block -
//! a step that waits on a modem is a step that will eventually be cancelled by a
//! watchdog, and a modem that is reset because an app wanted a position too
//! eagerly is a worse outcome than a late position.
//!
//! So: `step` is called as often as the caller is willing to be called, it does
//! what it can without waiting, and it says what came of it. Everything a source
//! cannot answer - who is listening, how often to tell them, what to say when
//! there is nothing to say - lives here.

use crate::protocol::{Message, Position, State};
use alloc::vec::Vec;

/// What came of one step of a source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Step {
    /// Nothing arrived. Normal, and expected most of the time: a step is not a
    /// request for a position, it is a chance for one to arrive.
    Nothing,
    /// A position.
    Position(Position),
    /// The source stopped being able to help: no session, a modem that
    /// restarted, a service that withdrew. The service reports
    /// `State::Unavailable` and keeps the source, because the ordinary next
    /// thing is for it to come back.
    Lost,
}

/// A position source: a modem, or something that behaves like one.
pub trait Source {
    /// Do what can be done without waiting, and say what came of it.
    fn step(&mut self, now_ms: u64) -> Step;

    /// Whether the source has any prospect of a position right now. This is the
    /// difference between `Searching`, which an app should wait out, and
    /// `Unavailable`, which it should not.
    fn available(&self) -> bool;

    /// Whether the source has a credible UTC to stamp a fix with. A fix without
    /// it is real but not reportable, and saying so is better than reporting a
    /// time that was guessed.
    fn time_certain(&self) -> bool;
}

/// One listener's interest, as it asked for it.
struct Listener {
    token: u64,
    report_ms: u32,
    /// The last moment a position was sent to *this* listener, so that a fast
    /// source cannot make the service talk faster than that listener asked it to.
    /// Per listener, because two apps that asked for different rates must not
    /// set each other's pace.
    since_ms: u64,
    /// What this listener was last told about the service standing, and the last
    /// position it was given. A state or a position it already has is not news,
    /// and sending it again is how a service becomes noise.
    told_state: Option<State>,
    told_position: Option<Position>,
}

/// The service: one source, any number of listeners, one set of words.
///
/// It does not own a socket and does not know what a QRTR port is. It decides
/// what may be said, to whom, and when - which is the part that is easy to get
/// wrong and impossible to test against a modem.
pub struct Service<S: Source> {
    source: S,
    listeners: Vec<Listener>,
    last_position: Option<Position>,
}

impl<S: Source> Service<S> {
    pub fn new(source: S) -> Self {
        Self {
            source,
            listeners: Vec::new(),
            last_position: None,
        }
    }

    /// The source, for the caller that has to drive it - a real daemon also has
    /// to step the link the source sits on, and it is the caller that knows what
    /// a bounded step means there.
    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }

    /// Admits a listener and returns the token its later messages must carry.
    ///
    /// The first thing a new listener receives is the service's state, not
    /// silence: an app that has just asked deserves to be told whether to wait,
    /// whether to say it cannot help yet, or whether there is nothing to wait
    /// for.
    pub fn subscribe(&mut self, token: u64, report_ms: u32, now_ms: u64, out: &mut Vec<Message>) {
        if self.listeners.iter().any(|l| l.token == token) {
            return;
        }
        let state = self.state();
        out.push(Message::Status { state });
        let mut told_position = None;
        // A position is only handed to a new listener if it could be shown at
        // all: the same rule as everywhere else, so that subscribing twice does
        // not make an unstampable fix reportable.
        if state != State::NoTime {
            if let Some(position) = self.last_position {
                out.push(Message::Position(position));
                told_position = Some(position);
            }
        }
        self.listeners.push(Listener {
            token,
            report_ms,
            since_ms: now_ms,
            told_state: Some(state),
            told_position,
        });
    }

    pub fn unsubscribe(&mut self, token: u64) {
        self.listeners.retain(|l| l.token != token);
    }

    /// Whether anyone would be told anything. A daemon holds a modem session for
    /// its listeners and for nothing else: a session is a radio, a radio is a
    /// battery, and an unattended position fix is a battery cost with no
    /// beneficiary.
    pub fn wants_session(&self) -> bool {
        !self.listeners.is_empty()
    }

    /// The state an app would be told now, whether or not it has been sent.
    pub fn state(&self) -> State {
        if !self.source.available() {
            return State::Unavailable;
        }
        // In this order, and not with "a fix is in hand" first. A position that
        // cannot be stamped is not reportable, and a service that said
        // "searching" while holding one would be describing the modem rather than
        // answering the app's question, which is "may I show this?".
        if !self.source.time_certain() {
            return State::NoTime;
        }
        State::Searching
    }

    /// One step of the whole service: advance the source, then say what may be
    /// said.
    ///
    /// A caller sends what comes back and asks again. Nothing here waits, and
    /// nothing here remembers a message it failed to deliver: the state is
    /// recomputed from the source every step, so a listener that missed a
    /// transition is told the current one on the next step rather than never.
    pub fn poll(&mut self, now_ms: u64, out: &mut Vec<Message>) {
        if self.listeners.is_empty() {
            // Nobody to tell, so nothing to ask for. The source is not stepped:
            // a modem that is not being listened to should not be being driven.
            return;
        }
        match self.source.step(now_ms) {
            Step::Position(position) => self.last_position = Some(position),
            Step::Lost => {
                self.last_position = None;
                // Nothing this service said before is something it stands behind
                // now. A listener that was told the modem had gone away has
                // heard that the position it holds is no longer current, and a
                // later fix with the same numbers is still new information - the
                // satellites were asked again, and answered.
                for listener in &mut self.listeners {
                    listener.told_position = None;
                }
            }
            Step::Nothing => {}
        }

        let state = self.state();
        for listener in &mut self.listeners {
            let interval = u64::from(listener.report_ms);
            let due = now_ms.saturating_sub(listener.since_ms) >= interval;
            if listener.told_state != Some(state) {
                // A change of standing is worth a message whatever the interval
                // says: an interval is a limit on routine reports, not on news.
                out.push(Message::Status { state });
                listener.told_state = Some(state);
            }
            if let Some(position) = self.last_position.filter(|_| state != State::NoTime) {
                // A position the listener does not have yet is sent at once; one
                // it has is only repeated on the interval it asked for, because
                // a fix that has not moved is still the answer to "where am I".
                if listener.told_position != Some(position) || due {
                    out.push(Message::Position(position));
                    listener.told_position = Some(position);
                    listener.since_ms = now_ms;
                }
            }
        }
    }
}
