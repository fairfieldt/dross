//! Bounded, owner-local navigation intent and real engine admission tracking.
//! The accepted document identity is opaque; no URL or dispatch guess commits it.

const MAX_URL_BYTES: usize = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission<D> {
    Accepted(D),
    Busy,
    Closed,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Accepted,
    Busy,
    Closed,
    Rejected,
    Superseded,
}

enum Stage<D> {
    Queued,
    Busy(u64),
    Accepted(D),
}

struct Intent<D> {
    request: u64,
    url: String,
    stage: Stage<D>,
}

struct Flight {
    token: u64,
    request: u64,
    transition: u64,
}

pub struct Attempt {
    pub token: u64,
    pub url: String,
}

pub struct Navigation<D> {
    intent: Option<Intent<D>>,
    flight: Option<Flight>,
    next_token: u64,
    transition: u64,
    document: Option<D>,
    terminal: u64,
}

impl<D> Default for Navigation<D> {
    fn default() -> Self {
        Self {
            intent: None,
            flight: None,
            next_token: 0,
            transition: 0,
            document: None,
            terminal: 0,
        }
    }
}

impl<D: Copy + Eq> Navigation<D> {
    /// Retain exactly one latest intent. An outstanding engine response remains
    /// owned until received, but cannot adopt a newer intent's identity.
    pub fn queue(&mut self, request: u64, url: String) -> Result<Option<u64>, &'static str> {
        if request == 0 || url.capacity() > MAX_URL_BYTES {
            return Err("browser navigation intent limit");
        }
        let superseded = self.intent.replace(Intent {
            request,
            url,
            stage: Stage::Queued,
        });
        Ok(superseded.map(|intent| intent.request))
    }

    /// A later history action supersedes retained intent, not an already
    /// accepted engine load. Its outstanding admission reply is still drained.
    pub fn supersede(&mut self) -> Option<u64> {
        self.intent.take().map(|intent| intent.request)
    }

    /// Observe only actual committed-document and terminal-load transitions.
    /// Count a transition even while admission is in flight: Busy may arrive in
    /// the same engine pump after the prior document has already committed.
    pub fn observe(&mut self, document: Option<D>, terminal: u64) -> Result<(), &'static str> {
        if self.document != document || self.terminal != terminal {
            self.transition = self
                .transition
                .checked_add(1)
                .ok_or("browser navigation transition exhausted")?;
            self.document = document;
            self.terminal = terminal;
        }
        Ok(())
    }

    pub fn attempt(&mut self) -> Result<Option<Attempt>, &'static str> {
        if self.flight.is_some() {
            return Ok(None);
        }
        let Some(intent) = &self.intent else {
            return Ok(None);
        };
        match intent.stage {
            Stage::Accepted(_) => return Ok(None),
            Stage::Busy(transition) if transition == self.transition => return Ok(None),
            _ => {}
        }
        self.next_token = self
            .next_token
            .checked_add(1)
            .ok_or("browser navigation token exhausted")?;
        self.flight = Some(Flight {
            token: self.next_token,
            request: intent.request,
            transition: self.transition,
        });
        Ok(Some(Attempt {
            token: self.next_token,
            url: intent.url.clone(),
        }))
    }

    pub fn admit(&mut self, token: u64, result: Admission<D>) -> Option<(u64, Status)> {
        if self.flight.as_ref()?.token != token {
            return None;
        }
        let flight = self.flight.take().unwrap();
        let intent = self.intent.as_mut()?;
        if intent.request != flight.request {
            return None;
        }
        let request = intent.request;
        let status = match result {
            Admission::Accepted(document) => {
                intent.stage = Stage::Accepted(document);
                Status::Accepted
            }
            Admission::Busy => {
                intent.stage = Stage::Busy(flight.transition);
                Status::Busy
            }
            Admission::Closed => {
                self.intent = None;
                Status::Closed
            }
            Admission::Rejected => {
                self.intent = None;
                Status::Rejected
            }
        };
        Some((request, status))
    }

    /// Only the exact admitted document commits the latest request. Redirects
    /// and same-URL new documents need no special URL comparison.
    pub fn committed(&mut self, observed: Option<D>) -> Option<u64> {
        let intent = self.intent.as_ref()?;
        let Stage::Accepted(document) = intent.stage else {
            return None;
        };
        if self.document != Some(document) && observed != Some(document) {
            return None;
        }
        self.intent.take().map(|intent| intent.request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queued() -> Navigation<u64> {
        let mut state = Navigation::default();
        state
            .queue(10, "https://requested.example/".into())
            .unwrap();
        state
    }

    #[test]
    fn fast_new_tab_busy_waits_for_real_initial_commit_then_admits_requested_document() {
        let mut state = queued();
        let initial = state.attempt().unwrap().unwrap();
        assert_eq!(
            state.admit(initial.token, Admission::Busy),
            Some((10, Status::Busy))
        );
        for _ in 0..32 {
            assert!(state.attempt().unwrap().is_none());
        }
        state.observe(Some(1), 0).unwrap(); // genuine initial about:blank
        assert!(state.committed(None).is_none());
        let retry = state.attempt().unwrap().unwrap();
        assert!(retry.token > initial.token);
        state.admit(retry.token, Admission::Accepted(2));
        assert!(state.committed(None).is_none());
        state.observe(Some(2), 0).unwrap();
        assert_eq!(state.committed(None), Some(10));
    }

    #[test]
    fn transition_before_busy_callback_still_permits_exactly_one_retry() {
        let mut state = queued();
        let first = state.attempt().unwrap().unwrap();
        state.observe(Some(1), 0).unwrap();
        state.admit(first.token, Admission::Busy);
        let retry = state.attempt().unwrap().unwrap();
        assert!(state.attempt().unwrap().is_none());
        state.admit(retry.token, Admission::Busy);
        assert!(state.attempt().unwrap().is_none());
        state.observe(Some(1), 1).unwrap(); // genuine terminal callback
        assert!(state.attempt().unwrap().is_some());
    }

    #[test]
    fn superseded_attempt_cannot_admit_or_commit_newer_intent() {
        let mut state = queued();
        let old = state.attempt().unwrap().unwrap();
        assert_eq!(
            state.queue(11, "https://new.example/".into()).unwrap(),
            Some(10)
        );
        assert!(state.attempt().unwrap().is_none());
        assert!(state.admit(old.token, Admission::Accepted(1)).is_none());
        let new = state.attempt().unwrap().unwrap();
        assert_eq!(new.url, "https://new.example/");
        assert!(state.admit(old.token, Admission::Accepted(1)).is_none());
        state.observe(Some(1), 0).unwrap();
        assert!(state.committed(None).is_none());
        state.admit(new.token, Admission::Accepted(2));
        assert!(state.committed(None).is_none());
        state.observe(Some(2), 0).unwrap();
        assert_eq!(state.committed(None), Some(11));
    }

    #[test]
    fn earlier_commit_after_admission_cannot_complete_the_new_request() {
        let mut state = queued();
        let request = state.attempt().unwrap().unwrap();
        state.admit(request.token, Admission::Accepted(2));
        state.observe(Some(1), 1).unwrap();
        assert!(state.committed(None).is_none());
        state.observe(Some(2), 1).unwrap();
        assert_eq!(state.committed(None), Some(10));
    }

    #[test]
    fn redirect_and_same_url_new_document_commit_by_identity_only() {
        let mut state = queued();
        state.observe(Some(4), 0).unwrap();
        let request = state.attempt().unwrap().unwrap();
        state.admit(request.token, Admission::Accepted(5));
        state.observe(Some(5), 0).unwrap(); // URL may redirect or be unchanged
        assert_eq!(state.committed(None), Some(10));
        assert!(state.committed(None).is_none());
        assert!(state.attempt().unwrap().is_none());
    }

    #[test]
    fn admission_arriving_after_its_commit_is_not_lost() {
        let mut state = queued();
        let request = state.attempt().unwrap().unwrap();
        state.observe(Some(2), 0).unwrap();
        state.admit(request.token, Admission::Accepted(2));
        assert_eq!(state.committed(None), Some(10));
    }

    #[test]
    fn rejected_and_closed_results_are_terminal_and_do_not_retry() {
        for (result, status) in [
            (Admission::Rejected, Status::Rejected),
            (Admission::Closed, Status::Closed),
        ] {
            let mut state = queued();
            let request = state.attempt().unwrap().unwrap();
            assert_eq!(state.admit(request.token, result), Some((10, status)));
            state.observe(Some(9), 1).unwrap();
            assert!(state.committed(None).is_none());
            assert!(state.attempt().unwrap().is_none());
        }
    }

    #[test]
    fn history_action_supersedes_intent_but_retains_outstanding_reply_custody() {
        let mut state = queued();
        let old = state.attempt().unwrap().unwrap();
        assert_eq!(state.supersede(), Some(10));
        state.queue(11, "https://new.example/".into()).unwrap();
        assert!(state.attempt().unwrap().is_none());
        assert!(state.admit(old.token, Admission::Accepted(1)).is_none());
        state.observe(Some(1), 1).unwrap();
        assert!(state.committed(None).is_none());
        assert!(state.attempt().unwrap().is_some());
    }

    #[test]
    fn one_latest_intent_and_size_bound_preserve_previous_intent_on_error() {
        let mut state = queued();
        assert!(state.queue(11, "x".repeat(MAX_URL_BYTES + 1)).is_err());
        let request = state.attempt().unwrap().unwrap();
        assert_eq!(request.url, "https://requested.example/");
        state.admit(request.token, Admission::Accepted(3));
        state.observe(Some(3), 0).unwrap();
        assert_eq!(state.committed(None), Some(10));
    }
    #[test]
    fn exact_commit_observed_inside_a_pump_survives_a_later_real_document() {
        let mut state = queued();
        let request = state.attempt().unwrap().unwrap();
        state.admit(request.token, Admission::Accepted(2));
        state.observe(Some(3), 1).unwrap();
        assert!(state.committed(Some(1)).is_none());
        assert_eq!(state.committed(Some(2)), Some(10));
    }
}
