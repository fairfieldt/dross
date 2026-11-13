//! A scripted owner for host tests and for running the app without a modem:
//! start-up for a while, then satellites, then (optionally) a fix.
use crate::{service::Backend, *};

pub struct Fake {
    pub ready: bool,
    /// How long the scripted modem start takes.
    pub startup_ns: u64,
    /// When, after Start, the fix comes; None for never.
    pub fix_after_ns: Option<u64>,
    pub starts: u32,
    pub stops: u32,
    started: Option<u64>,
}

impl Fake {
    pub fn new(startup_ns: u64, fix_after_ns: Option<u64>) -> Self {
        Self { ready: true, startup_ns, fix_after_ns, starts: 0, stops: 0, started: None }
    }
}

impl Backend for Fake {
    fn description(&self) -> Description {
        Description {
            backend: BackendKind::Fake,
            readiness: if self.ready { Readiness::Ready } else { Readiness::Unavailable },
        }
    }
    fn status(&self, now: u64) -> Status {
        let Some(at) = self.started else { return Status::default() };
        let since = now.saturating_sub(at);
        let since_start_ms = (since / 1_000_000).min(u32::MAX as u64 - 1) as u32;
        if since < self.startup_ns {
            return Status { state: State::Starting, since_start_ms, ..Status::default() };
        }
        let fixed = self.fix_after_ns.filter(|f| since >= *f);
        Status {
            state: if fixed.is_some() { State::Fix } else { State::Searching },
            in_view: 9,
            heard: 5,
            best_cn0: 31,
            since_start_ms,
            first_fix_ms: fixed.map(|f| (f / 1_000_000) as u32),
        }
    }
    fn start(&mut self, now: u64) -> Result<()> {
        self.starts += 1;
        self.started = Some(now);
        Ok(())
    }
    fn stop(&mut self, _now: u64) -> Result<()> {
        self.stops += 1;
        self.started = None;
        Ok(())
    }
}
