// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded owner observations. These never alter admission or operation timeouts.
use apple_agx_service::wire::Op;
use core::sync::atomic::{AtomicU8, Ordering};

const SLOW_NS: u64 = 100_000_000;

/// Profile of job publication: begin_use+grow, per-command encoding, owner
/// leases, ring start, and the per-image/next-image path; calls and ns.
pub(crate) static PHASES: [core::sync::atomic::AtomicU64; 14] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 14];
pub(crate) const PHASE_NAMES: [&str; 7] = ["setup", "commands", "leases", "start", "next_image", "retire", "clean_sources"];
pub(crate) fn phase(index: usize, started_ns: u64) {
    PHASES[index * 2].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    PHASES[index * 2 + 1].fetch_add(clock().saturating_sub(started_ns), core::sync::atomic::Ordering::Relaxed);
}
pub(crate) fn phases() -> [(&'static str, u64, u64); 7] {
    core::array::from_fn(|i| (PHASE_NAMES[i], PHASES[i * 2].load(core::sync::atomic::Ordering::Relaxed), PHASES[i * 2 + 1].load(core::sync::atomic::Ordering::Relaxed)))
}
const REPORT_INTERVAL_NS: u64 = 2_000_000_000;
const MAX_SLOW_REPORTS: u8 = 64;
const MAX_FAILURE_REPORTS: u8 = 16;
static NATIVE_FAILURE_REPORTS: AtomicU8 = AtomicU8::new(0);

pub(crate) fn native_failure(
    site: &'static str,
    realm: u64,
    op: Op,
    request_id: u64,
    error: impl core::fmt::Debug,
) {
    if NATIVE_FAILURE_REPORTS
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < MAX_FAILURE_REPORTS).then(|| n + 1)
        })
        .is_ok()
    {
        #[cfg(not(test))]
        dross_rt::println!(
            "agx rpc: {site} failed realm={realm} op={op:?} request={request_id} error={error:?}"
        );
    }
    #[cfg(test)]
    let _ = (site, realm, op, request_id, error);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Record {
    pub site: &'static str,
    pub realm: u64,
    pub op: Option<Op>,
    pub request_id: u64,
    pub elapsed_ns: u64,
    pub finished_ns: u64,
    pub errno: Option<i32>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Observer {
    calls: u64,
    slow_calls: u64,
    failures: u64,
    clock_regressions: u64,
    maximum: Option<Record>,
    last_slow: Option<Record>,
    next_report_ns: u64,
    slow_reports: u8,
    failure_reports: u8,
    /// Profile: per site (name, calls, total ns, max ns), first 24 sites.
    sites: [(&'static str, u64, u64, u64); 24],
}
impl Observer {
    pub fn observe(
        &mut self,
        site: &'static str,
        realm: u64,
        op: Option<Op>,
        request_id: u64,
        started_ns: u64,
        finished_ns: u64,
        errno: Option<i32>,
    ) -> Option<Record> {
        self.calls = self.calls.saturating_add(1);
        let elapsed_ns = match finished_ns.checked_sub(started_ns) {
            Some(value) => value,
            None => {
                self.clock_regressions = self.clock_regressions.saturating_add(1);
                0
            }
        };
        if let Some(entry) = self
            .sites
            .iter_mut()
            .find(|e| e.0 == site || e.0.is_empty())
        {
            entry.0 = site;
            entry.1 += 1;
            entry.2 += elapsed_ns;
            entry.3 = entry.3.max(elapsed_ns);
        }
        let record = Record {
            site,
            realm,
            op,
            request_id,
            elapsed_ns,
            finished_ns,
            errno,
        };
        if self
            .maximum
            .is_none_or(|previous| elapsed_ns > previous.elapsed_ns)
        {
            self.maximum = Some(record);
        }
        if elapsed_ns >= SLOW_NS {
            self.slow_calls = self.slow_calls.saturating_add(1);
            self.last_slow = Some(record);
        }
        let failed = errno.is_some_and(|error| error != -16);
        if failed {
            self.failures = self.failures.saturating_add(1);
            if self.failure_reports < MAX_FAILURE_REPORTS {
                self.failure_reports += 1;
                return Some(record);
            }
        }
        if elapsed_ns >= SLOW_NS {
            if self.slow_reports < MAX_SLOW_REPORTS && finished_ns >= self.next_report_ns {
                self.slow_reports += 1;
                self.next_report_ns = finished_ns.saturating_add(REPORT_INTERVAL_NS);
                return Some(record);
            }
        }
        None
    }

    pub fn finish(
        &mut self,
        site: &'static str,
        realm: u64,
        op: Option<Op>,
        request_id: u64,
        started_ns: u64,
        errno: Option<i32>,
    ) {
        if let Some(record) = self.observe(site, realm, op, request_id, started_ns, clock(), errno)
        {
            #[cfg(not(test))]
            dross_rt::println!("agx latency: {record:?}");
            #[cfg(test)]
            let _ = record;
        }
    }
}

pub(crate) fn clock() -> u64 {
    #[cfg(all(not(test), target_os = "none"))]
    {
        dross_rt::sys::clock()
    }
    #[cfg(any(test, not(target_os = "none")))]
    {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_other_realm_does_not_hide_the_first_failed_reply_or_renew_a_budget() {
        let mut observer = Observer::default();
        let original_deadline = 1_000_000_000;
        assert!(
            observer
                .observe("poll", 6, None, 0, 0, 1_100_000_000, None)
                .is_some()
        );
        let failed = observer
            .observe(
                "send_reply",
                7,
                Some(Op::SyncWait),
                91,
                1_100_000_000,
                1_100_000_001,
                Some(-19),
            )
            .unwrap();
        assert_eq!(failed.realm, 7);
        assert_eq!(failed.op, Some(Op::SyncWait));
        assert_eq!(failed.request_id, 91);
        assert_eq!(failed.errno, Some(-19));
        assert!(failed.finished_ns > original_deadline);
        assert_eq!(observer.maximum.unwrap().site, "poll");
    }

    #[test]
    fn reporting_is_bounded_while_observations_keep_the_latest_slow_span() {
        let mut observer = Observer::default();
        let mut reports = 0;
        for n in 0..200 {
            let end = 3_000_000_000 * (n + 1);
            reports += usize::from(
                observer
                    .observe("poll", 6, None, 0, end - SLOW_NS, end, None)
                    .is_some(),
            );
        }
        assert_eq!(reports, MAX_SLOW_REPORTS as usize);
        assert_eq!(observer.slow_calls, 200);
        assert_eq!(observer.last_slow.unwrap().finished_ns, 600_000_000_000);
        let mut failures = 0;
        for n in 0..100 {
            failures += usize::from(
                observer
                    .observe(
                        "send_reply",
                        7,
                        Some(Op::BoMap),
                        n,
                        700_000_000_000,
                        700_000_000_001,
                        Some(-19),
                    )
                    .is_some(),
            );
        }
        assert_eq!(failures, MAX_FAILURE_REPORTS as usize);
        assert_eq!(observer.failures, 100);
        assert!(
            observer
                .observe("busy", 7, None, 0, 2, 1, Some(-16))
                .is_none()
        );
        assert_eq!(observer.clock_regressions, 1);
    }
}
