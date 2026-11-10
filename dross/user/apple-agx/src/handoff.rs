// SPDX-License-Identifier: GPL-2.0-or-later
//! Passive G13/G14 handoff layout from m1n1 fw/agx/handoff.py cf37927d and Aurora mmu.rs fc0a0695.
//!
//! The owner must supply bounded lock/wait operations, CPU/device barriers, cache maintenance and TLB invalidation.
use crate::uat::{ContextId, PageRange};

pub const PPL_MAGIC: u64 = 0x4b1d000000000002;
pub const MAGIC_AP: usize = 0x0;
pub const MAGIC_FW: usize = 0x8;
pub const LOCK_AP: usize = 0x10;
pub const LOCK_FW: usize = 0x11;
pub const TURN: usize = 0x14;
pub const CURRENT_CONTEXT: usize = 0x18;
pub const FLUSH_BASE: usize = 0x20;
pub const FLUSH_BYTES: usize = 0x18;
pub const FLUSH_SLOTS: usize = 65;
pub const UNK2: usize = 0x638;
pub const UNK3: usize = 0x640;
pub const REGION_BYTES: usize = 0x648;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlushSlot(u8);
impl FlushSlot {
    pub const fn context(context: ContextId) -> Self {
        Self(context.number())
    }
    pub const fn global() -> Self {
        Self(64)
    }
    pub const fn index(self) -> usize {
        self.0 as usize
    }
    pub const fn offset(self) -> usize {
        FLUSH_BASE + self.index() * FLUSH_BYTES
    }
}

/// Payload for one flush slot, not an operational publication primitive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlushRecord {
    state: u64,
    address: u64,
    size: u64,
}
impl FlushRecord {
    pub const fn cache_flush(range: PageRange) -> Self {
        Self {
            state: 1,
            address: range.start().canonical(),
            size: range.size(),
        }
    }
    pub const fn unmap(range: PageRange) -> Self {
        Self {
            state: 2,
            address: 0xdead000000000000 | (range.start().canonical() & 0xffffffffffff),
            size: range.size(),
        }
    }
    pub const fn state(self) -> u64 {
        self.state
    }
    pub const fn address(self) -> u64 {
        self.address
    }
    pub const fn size(self) -> u64 {
        self.size
    }
    /// For snapshots/offline validation. A live owner publishes address/size before state under the handoff lock.
    pub fn to_le_bytes(self) -> [u8; FLUSH_BYTES] {
        let mut bytes = [0; FLUSH_BYTES];
        bytes[..8].copy_from_slice(&self.state.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.address.to_le_bytes());
        bytes[16..].copy_from_slice(&self.size.to_le_bytes());
        bytes
    }
}
