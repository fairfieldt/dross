// SPDX-License-Identifier: GPL-2.0-or-later
//! Proposed preallocated, single-use control incarnation. Kernel handle/process
//! hooks supply identities; none of these values is accepted from userspace.
//! Publish the candidate key while handles.lock still excludes removal, then
//! release existing locks before entering Gate. A closing tombstone is never
//! cleared, including when no core Epoch has been published yet.
use super::core::{Engine, Epoch, Fault, Io, Principal};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
const NEVER: u8 = 0;
const RESERVING: u8 = 1;
const PENDING: u8 = 2;
const ACTIVE: u8 = 3;
const CLOSED: u8 = 4;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub lease: u64,
    pub principal: u64,
    pub resource: u64,
    pub slot: u32,
}
impl Key {
    fn valid(self) -> bool {
        self.lease != 0 && self.principal != 0 && self.resource != 0 && self.slot != 0
    }
}
#[derive(Clone, Copy)]
pub struct Claim {
    key: Key,
}
#[derive(Clone, Copy, Debug)]
pub struct Lease {
    pub key: Key,
    pub epoch: Epoch,
}
pub struct Admission {
    stage: AtomicU8,
    closing: AtomicBool,
    lease: AtomicU64,
    principal: AtomicU64,
    resource: AtomicU64,
    slot: AtomicU32,
    epoch: AtomicU64,
}
impl Admission {
    pub const fn new() -> Self {
        Self {
            stage: AtomicU8::new(NEVER),
            closing: AtomicBool::new(false),
            lease: AtomicU64::new(0),
            principal: AtomicU64::new(0),
            resource: AtomicU64::new(0),
            slot: AtomicU32::new(0),
            epoch: AtomicU64::new(0),
        }
    }
    /// Handle-table serialized preparation, scalar stores only. No Gate/IO here.
    /// Process death during RESERVING is caught by the permanent Process.dying
    /// check in prepare; HANDLE_CLOSE cannot remove this slot until publication.
    pub fn begin_claim(&self, key: Key) -> Result<Claim, Fault> {
        self.begin_claim_inner(key, || {})
    }
    fn begin_claim_inner(&self, key: Key, after_reserve: impl FnOnce()) -> Result<Claim, Fault> {
        if !key.valid() {
            return Err(Fault::Binding);
        }
        self.stage
            .compare_exchange(NEVER, RESERVING, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Fault::OwnerLost)?;
        // Private no-op in native code; tests interleave permanent process death at
        // the exact unpublished-identity boundary rather than guessing scheduling.
        after_reserve();
        self.lease.store(key.lease, Ordering::Relaxed);
        self.principal.store(key.principal, Ordering::Relaxed);
        self.resource.store(key.resource, Ordering::Relaxed);
        self.slot.store(key.slot, Ordering::Relaxed);
        self.stage.store(PENDING, Ordering::Release);
        Ok(Claim { key })
    }
    #[cfg(test)]
    pub fn begin_claim_fixture(&self, key: Key, point: impl FnOnce()) -> Result<Claim, Fault> {
        self.begin_claim_inner(key, point)
    }
    pub fn published_epoch(&self, key: Key) -> Option<u64> {
        if self.matches(key) {
            Some(self.epoch.load(Ordering::Acquire))
        } else {
            None
        }
    }
    fn matches(&self, key: Key) -> bool {
        let stage = self.stage.load(Ordering::Acquire);
        stage >= PENDING
            && self.lease.load(Ordering::Relaxed) == key.lease
            && self.principal.load(Ordering::Relaxed) == key.principal
            && self.resource.load(Ordering::Relaxed) == key.resource
            && self.slot.load(Ordering::Relaxed) == key.slot
    }
    /// Immediate admission linearization, before waiting for Gate. This does NOT
    /// mean deny completion completed. Close/death then waits for close_under_gate.
    pub fn mark_lost(&self, key: Key) -> bool {
        if !self.matches(key) {
            return false;
        }
        self.closing.store(true, Ordering::Release);
        self.stage.store(CLOSED, Ordering::Release);
        true
    }
    pub fn mark_principal_dying(&self, principal: u64) -> bool {
        if self.stage.load(Ordering::Acquire) < PENDING
            || self.principal.load(Ordering::Relaxed) != principal
        {
            return false;
        }
        self.closing.store(true, Ordering::Release);
        self.stage.store(CLOSED, Ordering::Release);
        true
    }
    fn open_claim(&self, claim: Claim) -> bool {
        self.matches(claim.key)
            && self.stage.load(Ordering::Acquire) == PENDING
            && !self.closing.load(Ordering::Acquire)
    }
    pub fn valid(&self, lease: Lease) -> bool {
        self.matches(lease.key)
            && self.stage.load(Ordering::Acquire) == ACTIVE
            && !self.closing.load(Ordering::Acquire)
            && self.epoch.load(Ordering::Acquire) == lease.epoch.raw()
    }
    /// Already under the one Gate; owner_dying reads the held exact Process Arc's
    /// permanent dying flag. No process lock/handle lookup or allocation allowed.
    pub fn prepare(
        &self,
        claim: Claim,
        core: &mut Engine,
        io: &mut impl Io,
        mut owner_dying: impl FnMut() -> bool,
    ) -> Result<Lease, Fault> {
        if !self.open_claim(claim) || owner_dying() {
            self.mark_lost(claim.key);
            return Err(Fault::OwnerLost);
        }
        let epoch = match unsafe { core.claim_after_containment(principal(claim.key), io.now()) } {
            Ok(e) => e,
            Err(e) => {
                self.mark_lost(claim.key);
                return Err(e);
            }
        };
        if !self.open_claim(claim) || owner_dying() {
            self.mark_lost(claim.key);
            let _ = core.owner_lost(principal(claim.key), epoch);
            return Err(Fault::OwnerLost);
        }
        self.epoch.store(epoch.raw(), Ordering::Release);
        self.stage.store(ACTIVE, Ordering::Release);
        let lease = Lease {
            key: claim.key,
            epoch,
        };
        // If teardown raced the ACTIVE publication, closing remains authoritative.
        if !self.valid(lease) || owner_dying() {
            self.mark_lost(claim.key);
            let _ = core.owner_lost(principal(claim.key), epoch);
            return Err(Fault::OwnerLost);
        }
        Ok(lease)
    }
    /// Before/after the complete synchronous Core operation, still under Gate.
    /// A deny operation racing admission closure must refuse publication, return failure
    /// and never hand the caller an successful receipt.
    pub fn run_live<A: Io, T>(
        &self,
        lease: Lease,
        core: &mut Engine,
        io: &mut A,
        mut owner_dying: impl FnMut() -> bool,
        call: impl FnOnce(&mut Engine, &mut A) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        // A public epoch is correlation, not a teardown event. In particular a
        // guessed epoch while CLAIM is PENDING must not poison its publication.
        if !self.matches(lease.key) {
            return Err(Fault::Binding);
        }
        if self.closing.load(Ordering::Acquire) || owner_dying() {
            // Repair the published current epoch, never the untrusted operand.
            let _ = self.close_under_gate(lease.key, core, io);
            return Err(Fault::OwnerLost);
        }
        if !self.valid(lease) {
            return Err(Fault::Binding);
        }
        let result = call(core, io);
        if !self.valid(lease) || owner_dying() {
            let _ = self.close_under_gate(lease.key, core, io);
            return Err(Fault::OwnerLost);
        }
        result
    }
    /// Kernel hook AFTER marking closing and acquiring Gate outside all existing
    /// locks. Captured exact lease key prevents an old object's close/death from
    /// affecting a new control incarnation. Completion is NOT a DMA drain or physical mute proof.
    pub fn close_under_gate(
        &self,
        key: Key,
        core: &mut Engine,
        _io: &mut impl Io,
    ) -> Result<bool, Fault> {
        if !self.mark_lost(key) {
            return Ok(false);
        }
        let epoch = self.epoch.load(Ordering::Acquire);
        if epoch == 0 {
            return Ok(false);
        } // Pending claimant repairs/closes before releasing Gate.
        Ok(core.owner_lost(principal(key), Epoch::from_wire(epoch).unwrap()))
    }
}

fn principal(key: Key) -> Principal {
    Principal {
        process: key.principal,
        incarnation: key.resource,
    }
}
