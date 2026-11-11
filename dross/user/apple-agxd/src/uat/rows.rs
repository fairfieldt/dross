// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded CPU-only receipts. Absence is never successful retirement.
pub(super) const RECEIPT_CAPACITY: usize = 256;
pub(super) struct Recent {
    ids: [u64; RECEIPT_CAPACITY],
    next: usize,
    len: usize,
}
impl Recent {
    pub(super) fn new() -> Self {
        Self {
            ids: [0; RECEIPT_CAPACITY],
            next: 0,
            len: 0,
        }
    }
    pub(super) fn contains(&self, id: u64) -> bool {
        id != 0 && self.ids.contains(&id)
    }
    pub(super) fn record(&mut self, id: u64) {
        if id == 0 || self.contains(id) {
            return;
        }
        self.ids[self.next] = id;
        self.next = (self.next + 1) % RECEIPT_CAPACITY;
        self.len = (self.len + 1).min(RECEIPT_CAPACITY);
    }
    pub(super) fn len(&self) -> usize {
        self.len
    }
}
/// Internal native qualification diagnostics, never a wire/UI structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LedgerCounts {
    pub backing_rows: usize,
    pub active_backings: usize,
    /// Conservative dynamic private custody, including partial/orphan requests.
    pub backing_bytes: u64,
    /// Owner-only subset of backing_bytes; do not add it a second time.
    pub owner_backing_bytes: u64,
    pub orphan_backings: usize,
    pub orphan_backing_bytes: u64,
    pub binding_rows: usize,
    pub active_bindings: usize,
    pub retirement_rows: usize,
    pub pending_retirements: usize,
    pub vm_rows: usize,
    pub active_vms: usize,
    pub va_rows: usize,
    pub recent_backing_receipts: usize,
    pub recent_unmap_receipts: usize,
    pub receipt_capacity: usize,
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receipts_are_bounded_and_replays_do_not_evict_other_proofs() {
        let mut receipts = Recent::new();
        receipts.record(0);
        assert!(!receipts.contains(0));
        assert_eq!(receipts.len(), 0);
        for id in 1..=RECEIPT_CAPACITY as u64 {
            receipts.record(id);
        }
        for _ in 0..1024 {
            receipts.record(1);
        }
        assert!(receipts.contains(1));
        assert!(receipts.contains(RECEIPT_CAPACITY as u64));
        receipts.record(RECEIPT_CAPACITY as u64 + 1);
        assert!(!receipts.contains(1));
        assert!(receipts.contains(2));
        assert_eq!(receipts.len(), RECEIPT_CAPACITY);
    }
}
