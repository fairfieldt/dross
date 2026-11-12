extern crate std;
use super::*;
use apple_sio_admac_deny_probe::model::image;
use std::vec::Vec;
struct Fake {
    calls: Vec<&'static str>,
    fail: Option<&'static str>,
    deadline: bool,
    expire_on_advance: bool,
    phase: u64,
    query_fail: bool,
    s: abi::Snapshot,
    epoch: u64,
}
impl Fake {
    fn new() -> Self {
        let before = image();
        let mut observed = before;
        observed[14] = 0x102;
        observed[21] = 4;
        observed[24] = 0;
        Self {
            calls: Vec::new(),
            fail: None,
            deadline: false,
            expire_on_advance: false,
            phase: 11,
            query_fail: false,
            epoch: 1,
            s: abi::Snapshot {
                epoch: 1,
                phase: 11,
                before,
                observed,
                ..Default::default()
            },
        }
    }
}
impl Ops for Fake {
    fn clock(&mut self) -> u64 {
        if self.deadline { 1000 } else { 100 }
    }
    fn claim(&mut self, _: u32) -> Result<u64, Error> {
        self.calls.push("claim");
        if self.fail == Some("claim") {
            Err(Error::AccessDenied)
        } else {
            Ok(self.epoch)
        }
    }
    fn info(&mut self, _: u32) -> Result<[u64; 6], Error> {
        self.calls.push("info");
        if self.fail == Some("info") {
            Err(Error::BadHandle)
        } else {
            Ok([
                8,
                (rights::READ | rights::WRITE) as u64,
                1,
                12,
                0,
                abi::SCOPE,
            ])
        }
    }
    fn advance(&mut self, _: u32, _: u64) -> Result<u64, Error> {
        self.calls.push("advance");
        if self.expire_on_advance {
            self.deadline = true;
        }
        if self.fail == Some("advance") {
            Err(Error::Busy)
        } else {
            Ok(self.phase)
        }
    }
    fn query(&mut self, _: u32, e: u64) -> Result<abi::Snapshot, Error> {
        assert_eq!(e, 1);
        self.calls.push("query");
        if self.fail == Some("query") || self.query_fail {
            Err(Error::PeerClosed)
        } else {
            Ok(self.s)
        }
    }
}
#[test]
fn advance_failure_carries_exact_site_and_cached_fault_without_retry() {
    let mut io = Fake::new();
    io.fail = Some("advance");
    io.s.phase = 12;
    io.s.error = 10;
    io.s.irq_seen = 1;
    io.s.irq_source = 769;
    io.s.irq_at_ns = 555;
    io.s.irq_duplicate = 1;
    io.s.attempted_store = 1;
    let mut d = Diagnostic::default();
    assert!(matches!(run(7, 1000, &mut d, &mut io), Err(Fault::Guard)));
    assert_eq!(io.calls, ["claim", "info", "advance", "query"]);
    assert_eq!(d.site, Site::DenyAdvance);
    assert_eq!((d.advances, d.advance_phase), (1, 0));
    assert_eq!(d.call_error, Error::Busy as u64);
    assert_eq!(
        (
            d.epoch,
            d.phase,
            d.error,
            d.irq_seen,
            d.irq_at,
            d.irq_duplicate,
            d.irq_source,
            d.attempted_store
        ),
        (1, 12, 10, 1, 555, 1, 769, 1)
    );
    assert_eq!(d.flags & 1, 1);
}
#[test]
fn unavailable_failed_or_expired_query_is_never_a_false_zero_or_a_retry() {
    for fail in ["claim", "info", "advance", "query"] {
        let mut io = Fake::new();
        io.fail = Some(fail);
        io.query_fail = true;
        let mut d = Diagnostic::default();
        assert!(run(7, 1000, &mut d, &mut io).is_err());
        assert_eq!(d.flags & 1, 0);
        assert_eq!((d.epoch, d.phase, d.error), (0, 0, 0));
        assert!(io.calls.iter().filter(|c| **c == "query").count() <= 1);
        assert!(io.calls.iter().filter(|c| **c == "advance").count() <= 1);
        assert_eq!(
            d.site,
            match fail {
                "claim" => Site::Claim,
                "info" => Site::ClaimedInfo,
                "advance" => Site::DenyAdvance,
                _ => Site::DenyQuery,
            }
        );
    }
    let mut io = Fake::new();
    io.deadline = true;
    let mut d = Diagnostic::default();
    assert!(matches!(
        run(7, 1000, &mut d, &mut io),
        Err(Fault::Deadline)
    ));
    assert!(io.calls.is_empty());
    assert_eq!(d.site, Site::ClaimDeadline);
}
#[test]
fn successful_and_invalid_deny_replies_keep_original_predicates() {
    let mut io = Fake::new();
    let mut d = Diagnostic::default();
    assert!(run(7, 1000, &mut d, &mut io).is_ok());
    assert_eq!(io.calls, ["claim", "info", "advance", "query"]);
    let mut io = Fake::new();
    io.s.error = 10;
    let mut d = Diagnostic::default();
    assert!(matches!(run(7, 1000, &mut d, &mut io), Err(Fault::Guard)));
    assert_eq!(d.site, Site::DenyMetadataReply);
    assert_eq!(d.error, 10);
    assert_eq!(io.calls.len(), 4);
    let mut io = Fake::new();
    io.s.observed[24] = 0x106;
    let mut d = Diagnostic::default();
    assert!(matches!(run(7, 1000, &mut d, &mut io), Err(Fault::Guard)));
    assert_eq!(d.site, Site::DenyAudit);
    assert_eq!((d.word, d.reference, d.raw), (25, 0, 0x106));
    assert_eq!(io.calls.len(), 4);
}

#[test]
fn error_at_deadline_skips_cache_query_and_bounded_stall_never_retries() {
    let mut io = Fake::new();
    io.expire_on_advance = true;
    io.fail = Some("advance");
    let mut d = Diagnostic::default();
    assert!(matches!(run(7, 1000, &mut d, &mut io), Err(Fault::Guard)));
    assert_eq!(io.calls, ["claim", "info", "advance"]);
    assert_eq!(d.flags & 1, 0);
    let mut io = Fake::new();
    io.phase = 1;
    let mut d = Diagnostic::default();
    assert!(matches!(run(7, 1000, &mut d, &mut io), Err(Fault::Polls)));
    assert_eq!(d.advances, 4096);
    assert_eq!(d.advance_phase, 1);
    assert_eq!(io.calls.iter().filter(|c| **c == "query").count(), 1);
}
