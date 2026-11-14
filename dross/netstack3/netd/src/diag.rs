//! DIAGNOSTIC ONLY (scratch commit, dropped after the TUN stall is found): every 5 s, each link's queued output, the
//! run-time links' driver queues, request and try-again counts, and each datagram connection's state.
use crate::service::{Daemon, Role};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_rt::sys;

static REQUESTS: AtomicU64 = AtomicU64::new(0);
static AGAIN_SEND: AtomicU64 = AtomicU64::new(0);
static AGAIN_RECEIVE: AtomicU64 = AtomicU64::new(0);
static LAST: AtomicU64 = AtomicU64::new(0);
static LOOPS: AtomicU64 = AtomicU64::new(0);

pub fn count(op: Option<u32>, reply: Option<&dross_rt::owned::Message>) {
    REQUESTS.fetch_add(1, Ordering::Relaxed);
    if crate::legacy::left_unchanged(op, reply) {
        match op {
            Some(12) => AGAIN_SEND.fetch_add(1, Ordering::Relaxed),
            Some(13) => AGAIN_RECEIVE.fetch_add(1, Ordering::Relaxed),
            _ => 0,
        };
    }
}

pub fn report(d: &Daemon) {
    LOOPS.fetch_add(1, Ordering::Relaxed);
    let now = sys::clock();
    let last = LAST.load(Ordering::Relaxed);
    if last == 0 {
        LAST.store(now, Ordering::Relaxed);
        return;
    }
    if now.saturating_sub(last) < 5_000_000_000 {
        return;
    }
    LAST.store(now, Ordering::Relaxed);
    let (frames, dropped) = d.engine.frame_counts();
    let mut line = alloc::format!(
        "netd: DIAG {} ms loops {} requests {} again send {} receive {} frames {:?} dropped {}{}",
        (now - last) / 1_000_000,
        LOOPS.swap(0, Ordering::Relaxed),
        REQUESTS.swap(0, Ordering::Relaxed),
        AGAIN_SEND.swap(0, Ordering::Relaxed),
        AGAIN_RECEIVE.swap(0, Ordering::Relaxed),
        frames,
        dropped,
        d.links.diag()
    );
    d.connections.each(|c| {
        if matches!(c.role, Role::Legacy(crate::service::Phase::Datagram)) {
            let usage = d.engine.udp_queue_usage(c.socket).ok();
            line.push_str(&alloc::format!(
                " | udp {} reply {} readable {} wait {:#x} published {:#x?} queue {:?}",
                c.slot,
                c.reply.is_some(),
                c.readable,
                c.wait.as_ref().map_or(0, |w| w.signals()),
                c.published,
                usage
            ));
        }
    });
    sys::log(&line);
}
