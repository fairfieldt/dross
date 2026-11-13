//! Cumulative time spent in each owner call, for the client's own timing reports.
use apple_agx_service::wire::Op;
use core::sync::atomic::{AtomicU64, Ordering};

const SLOTS: usize = Op::BoImport as usize + 1;
static COUNT: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static TOTAL: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static MAX: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

pub(crate) fn record(op: Op, elapsed_ns: u64) {
    let slot = op as usize;
    COUNT[slot].fetch_add(1, Ordering::Relaxed);
    TOTAL[slot].fetch_add(elapsed_ns, Ordering::Relaxed);
    MAX[slot].fetch_max(elapsed_ns, Ordering::Relaxed);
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
            let slot = op as usize;
            let count = COUNT[slot].load(Ordering::Relaxed);
            (count > 0).then(|| {
                (op, count, TOTAL[slot].load(Ordering::Relaxed), MAX[slot].load(Ordering::Relaxed))
            })
        })
        .collect()
}
