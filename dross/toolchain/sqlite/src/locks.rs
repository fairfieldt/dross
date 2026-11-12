use crate::ffi;
use dross_rt::protocol::filesystem::{LockMode, LockRange};

pub(crate) const PENDING_BYTE: u64 = 0x4000_0000;
const RESERVED_BYTE: u64 = PENDING_BYTE + 1;
const SHARED_FIRST: u64 = PENDING_BYTE + 2;
const SHARED_SIZE: u64 = 510;
pub(crate) const WAL_SLOTS: usize = 8;

fn range(offset: u64, length: u64, mode: LockMode) -> LockRange {
    LockRange {
        offset,
        length,
        mode,
    }
}

pub(crate) fn reserved_query() -> [LockRange; 1] {
    [range(RESERVED_BYTE, 1, LockMode::Shared)]
}

/// Return an ordered, nonoverlapping complete server set for a lock state.
pub(crate) fn database(state: i32, shared_pending: bool) -> Vec<LockRange> {
    let mut ranges = Vec::with_capacity(3);
    if state >= ffi::SQLITE_LOCK_PENDING {
        ranges.push(range(PENDING_BYTE, 1, LockMode::Exclusive));
    } else if shared_pending {
        ranges.push(range(PENDING_BYTE, 1, LockMode::Shared));
    }
    if state >= ffi::SQLITE_LOCK_RESERVED {
        ranges.push(range(RESERVED_BYTE, 1, LockMode::Exclusive));
    }
    if state >= ffi::SQLITE_LOCK_SHARED {
        ranges.push(range(
            SHARED_FIRST,
            SHARED_SIZE,
            if state == ffi::SQLITE_LOCK_EXCLUSIVE {
                LockMode::Exclusive
            } else {
                LockMode::Shared
            },
        ));
    }
    ranges
}

pub(crate) fn wal(slots: &[Option<LockMode>; WAL_SLOTS]) -> Vec<LockRange> {
    slots
        .iter()
        .enumerate()
        .filter_map(|(offset, mode)| mode.map(|mode| range(offset as u64, 1, mode)))
        .collect()
}
