//! Named RAM inodes retain their quota until their last open reference ends.
use core::sync::atomic::{AtomicUsize, Ordering};

pub(super) struct Quota {
    used: AtomicUsize,
    limit: usize,
}

pub(super) struct Charge<'a>(&'a Quota);

impl Quota {
    pub(super) const fn new(limit: usize) -> Self {
        Self { used: AtomicUsize::new(0), limit }
    }

    pub(super) fn used(&self) -> usize {
        self.used.load(Ordering::Relaxed)
    }

    pub(super) fn acquire(&self) -> Option<Charge<'_>> {
        self.used
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                (used < self.limit).then(|| used + 1)
            })
            .ok()
            .map(|_| Charge(self))
    }
}

impl Drop for Charge<'_> {
    fn drop(&mut self) {
        let previous = self.0.used.fetch_sub(1, Ordering::Relaxed);
        debug_assert!(previous > 0);
    }
}

#[cfg(test)]
mod tests {
    use super::Quota;
    use std::sync::Arc;

    #[test]
    fn an_open_reference_keeps_the_inode_charged_until_its_last_owner_exits() {
        let quota = Quota::new(1);
        let node = Arc::new(quota.acquire().unwrap());
        let open = node.clone();
        drop(node);
        assert_eq!(quota.used(), 1);
        assert!(quota.acquire().is_none());
        drop(open);
        assert_eq!(quota.used(), 0);
        assert!(quota.acquire().is_some());
        assert_eq!(quota.used(), 0);
    }

    #[test]
    fn simultaneous_admissions_cannot_exceed_the_limit() {
        let quota = Quota::new(4);
        let held = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..16).map(|_| scope.spawn(|| quota.acquire())).collect();
            threads.into_iter().map(|thread| thread.join().unwrap()).collect::<Vec<_>>()
        });
        assert_eq!(held.iter().filter(|charge| charge.is_some()).count(), 4);
        assert_eq!(quota.used(), 4);
        drop(held);
        assert_eq!(quota.used(), 0);
    }

    #[test]
    fn a_zero_budget_does_not_charge_a_rejected_inode() {
        let quota = Quota::new(0);
        assert!(quota.acquire().is_none());
        assert_eq!(quota.used(), 0);
    }
}
