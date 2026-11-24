//! Cumulative time spent in each owner call, for the client's own timing reports.
use apple_agx_service::wire::Op;
use core::sync::atomic::{AtomicU64, Ordering};

const SLOTS: usize = Op::BoImport as usize + 1;
struct Counters {
    count: AtomicU64,
    total: AtomicU64,
    max: AtomicU64,
    successful_count: AtomicU64,
    successful_total: AtomicU64,
    successful_max: AtomicU64,
}
impl Counters {
    const fn new() -> Self {
        Self {
            count: AtomicU64::new(0),
            total: AtomicU64::new(0),
            max: AtomicU64::new(0),
            successful_count: AtomicU64::new(0),
            successful_total: AtomicU64::new(0),
            successful_max: AtomicU64::new(0),
        }
    }
    fn record(&self, elapsed_ns: u64, succeeded: bool) {
        self.count.fetch_add(1, Ordering::Relaxed);
        self.total.fetch_add(elapsed_ns, Ordering::Relaxed);
        self.max.fetch_max(elapsed_ns, Ordering::Relaxed);
        if succeeded {
            self.successful_count.fetch_add(1, Ordering::Relaxed);
            self.successful_total
                .fetch_add(elapsed_ns, Ordering::Relaxed);
            self.successful_max.fetch_max(elapsed_ns, Ordering::Relaxed);
        }
    }
    fn snapshot(&self, successful: bool) -> (u64, u64, u64) {
        let fields = if successful {
            [
                &self.successful_count,
                &self.successful_total,
                &self.successful_max,
            ]
        } else {
            [&self.count, &self.total, &self.max]
        };
        (
            fields[0].load(Ordering::Relaxed),
            fields[1].load(Ordering::Relaxed),
            fields[2].load(Ordering::Relaxed),
        )
    }
}
static CALLS: [Counters; SLOTS] = [const { Counters::new() }; SLOTS];

pub(crate) fn record(op: Op, elapsed_ns: u64, succeeded: bool) {
    CALLS[op as usize].record(elapsed_ns, succeeded);
}

/// One line per operation that has been called: `(op, count, total_ns, max_ns)`.
pub fn snapshot() -> Vec<(Op, u64, u64, u64)> {
    const OPS: [Op; SLOTS - 1] = [
        Op::Hello,
        Op::GetCap,
        Op::GetParams,
        Op::GetTime,
        Op::VmCreate,
        Op::VmDestroy,
        Op::VmBind,
        Op::BoCreate,
        Op::BoMap,
        Op::BoClose,
        Op::ObjectBind,
        Op::ObjectUnbind,
        Op::QueueCreate,
        Op::QueueDestroy,
        Op::Submit,
        Op::SyncCreate,
        Op::SyncDestroy,
        Op::SyncReset,
        Op::SyncSignal,
        Op::SyncTransfer,
        Op::SyncWait,
        Op::SyncQuery,
        Op::BoImport,
    ];
    OPS.into_iter()
        .filter_map(|op| {
            let (count, total, max) = CALLS[op as usize].snapshot(false);
            (count > 0).then_some((op, count, total, max))
        })
        .collect()
}

/// Accepted submissions and completed owner waits. Rejected requests, timeouts
/// and transport errors remain in `snapshot`, never in these success counters.
pub fn successful_work() -> [(u64, u64, u64); 2] {
    [
        CALLS[Op::Submit as usize].snapshot(true),
        CALLS[Op::SyncWait as usize].snapshot(true),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejected_and_timed_out_calls_are_not_successful_work() {
        let submit = Counters::new();
        submit.record(7, false);
        submit.record(11, true);
        submit.record(100, false);
        submit.record(13, true);
        assert_eq!(submit.snapshot(false), (4, 131, 100));
        assert_eq!(submit.snapshot(true), (2, 24, 13));
        let wait = Counters::new();
        wait.record(500, false);
        assert_eq!(wait.snapshot(true), (0, 0, 0));
        wait.record(17, true);
        assert_eq!(wait.snapshot(true), (1, 17, 17));
    }
    #[test]
    fn concurrent_successes_remain_counted_once() {
        let counts = std::sync::Arc::new(Counters::new());
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let counts = counts.clone();
                std::thread::spawn(move || {
                    for _ in 0..1000 {
                        counts.record(3, true);
                        counts.record(9, false);
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(counts.snapshot(false), (8000, 48000, 9));
        assert_eq!(counts.snapshot(true), (4000, 12000, 3));
    }
}
