// SPDX-License-Identifier: GPL-2.0-or-later
//! Preallocated control incarnations. Kernel handle/process hooks supply
//! identities; none of these values is accepted from userspace. An incarnation
//! is single-use; a new one may begin only after the previous one is retired:
//! closed by its owner's loss and its cut proven low under the Gate (`retire`).
//! Publish the candidate key while handles.lock still excludes removal, then
//! release existing locks before entering Gate. A closing tombstone is never
//! cleared, including when no core Epoch has been published yet.
use super::core::{Actuator, Core, Epoch, Error};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
/// Shared incarnation protocol. Low-only diagnostic epochs need no invented
/// protection profile; the protected Core supplies the same typed transitions.
pub trait EpochControl<A: Actuator> {
    fn prepare_epoch(&mut self, owner: u64, io: &mut A) -> Result<Epoch, Error>;
    fn owner_lost(&mut self, owner: u64, epoch: Epoch, io: &mut A) -> Result<bool, Error>;
}
impl<A: Actuator> EpochControl<A> for Core {
    fn prepare_epoch(&mut self, owner: u64, io: &mut A) -> Result<Epoch, Error> {
        Core::prepare_epoch(self, owner, io)
    }
    fn owner_lost(&mut self, owner: u64, epoch: Epoch, io: &mut A) -> Result<bool, Error> {
        Core::owner_lost(self, owner, epoch, io)
    }
}

const NEVER: u8 = 0;
const RESERVING: u8 = 1;
const PENDING: u8 = 2;
const ACTIVE: u8 = 3;
const CLOSED: u8 = 4;
/// Closed, and its cut proven low: a new claim may start the next incarnation.
const RETIRED: u8 = 5;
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
    pub fn begin_claim(&self, key: Key) -> Result<Claim, Error> {
        self.begin_claim_inner(key, || {})
    }
    fn begin_claim_inner(&self, key: Key, after_reserve: impl FnOnce()) -> Result<Claim, Error> {
        if !key.valid() {
            return Err(Error::Owner);
        }
        if self
            .stage
            .compare_exchange(NEVER, RESERVING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.stage
                .compare_exchange(RETIRED, RESERVING, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| Error::Closed)?;
            // A fresh incarnation: no published epoch until prepare, not closing.
            // Stale callbacks still carry the retired key and cannot match.
            self.epoch.store(0, Ordering::Release);
            self.closing.store(false, Ordering::Release);
        }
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
    #[cfg(feature = "audio-cutoff-fixture")]
    pub fn begin_claim_fixture(&self, key: Key, point: impl FnOnce()) -> Result<Claim, Error> {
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
    /// mean physical low completed. Close/death then waits for close_under_gate.
    pub fn mark_lost(&self, key: Key) -> bool {
        if !self.matches(key) || self.stage.load(Ordering::Acquire) == RETIRED {
            return false;
        }
        self.closing.store(true, Ordering::Release);
        self.stage.store(CLOSED, Ordering::Release);
        true
    }
    pub fn mark_principal_dying(&self, principal: u64) -> bool {
        if !(PENDING..=CLOSED).contains(&self.stage.load(Ordering::Acquire))
            || self.principal.load(Ordering::Relaxed) != principal
        {
            return false;
        }
        self.closing.store(true, Ordering::Release);
        self.stage.store(CLOSED, Ordering::Release);
        true
    }
    /// Under the Gate, after close_under_gate for `key` and with the cut proven
    /// low by the caller. Only a closed incarnation of exactly this key retires.
    pub fn retire(&self, key: Key) -> bool {
        self.matches(key)
            && self
                .stage
                .compare_exchange(CLOSED, RETIRED, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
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
    pub fn prepare<A: Actuator, C: EpochControl<A>>(
        &self,
        claim: Claim,
        core: &mut C,
        io: &mut A,
        mut owner_dying: impl FnMut() -> bool,
    ) -> Result<Lease, Error> {
        if !self.open_claim(claim) || owner_dying() {
            self.mark_lost(claim.key);
            return Err(Error::Closed);
        }
        let epoch = match core.prepare_epoch(claim.key.lease, io) {
            Ok(e) => e,
            Err(e) => {
                self.mark_lost(claim.key);
                return Err(e);
            }
        };
        if !self.open_claim(claim) || owner_dying() {
            self.mark_lost(claim.key);
            let _ = core.owner_lost(claim.key.lease, epoch, io);
            return Err(Error::Closed);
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
            let _ = core.owner_lost(claim.key.lease, epoch, io);
            return Err(Error::Closed);
        }
        Ok(lease)
    }
    /// Before/after the complete synchronous Core operation, still under Gate.
    /// A high operation racing admission closure must repair low, return failure
    /// and never hand the caller an authorization/arm receipt.
    pub fn run_live<A: Actuator, C: EpochControl<A>, T>(
        &self,
        lease: Lease,
        core: &mut C,
        io: &mut A,
        mut owner_dying: impl FnMut() -> bool,
        call: impl FnOnce(&mut C, &mut A) -> Result<T, Error>,
    ) -> Result<T, Error> {
        // A public epoch is correlation, not a teardown event. In particular a
        // guessed epoch while CLAIM is PENDING must not poison its publication.
        if !self.matches(lease.key) {
            return Err(Error::Owner);
        }
        if self.closing.load(Ordering::Acquire) || owner_dying() {
            // Repair the published current epoch, never the untrusted operand.
            let _ = self.close_under_gate(lease.key, core, io);
            return Err(Error::Closed);
        }
        if !self.valid(lease) {
            return Err(Error::Epoch);
        }
        let result = call(core, io);
        if !self.valid(lease) || owner_dying() {
            let _ = self.close_under_gate(lease.key, core, io);
            return Err(Error::Closed);
        }
        result
    }
    /// Kernel hook AFTER marking closing and acquiring Gate outside all existing
    /// locks. Captured exact lease key prevents an old object's close/death from
    /// affecting a new control incarnation. Completion is NOT a codec-mute proof.
    pub fn close_under_gate<A: Actuator, C: EpochControl<A>>(
        &self,
        key: Key,
        core: &mut C,
        io: &mut A,
    ) -> Result<bool, Error> {
        if !self.mark_lost(key) {
            return Ok(false);
        }
        let epoch = self.epoch.load(Ordering::Acquire);
        if epoch == 0 {
            return Ok(false);
        } // Pending claimant repairs/closes before releasing Gate.
        core.owner_lost(key.lease, Epoch::from_untrusted_raw(epoch), io)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    struct Io {
        now: u64,
        high: bool,
        high_count: u32,
    }
    impl Actuator for Io {
        fn now_ns(&mut self) -> u64 {
            self.now
        }
        fn home_cpu(&self) -> bool {
            true
        }
        fn read_latch(&mut self) -> Result<bool, Error> {
            Ok(self.high)
        }
        fn set_latch(&mut self, high: bool) -> Result<(), Error> {
            self.high = high;
            if high {
                self.high_count += 1
            }
            Ok(())
        }
        fn arm_by(&mut self, _: u64) -> Result<(), Error> {
            Ok(())
        }
    }
    fn setup() -> (Admission, Core, Io, Key) {
        let a = Admission::new();
        let limits = unsafe {
            super::super::core::QualifiedLimits::from_native_evidence(
                200_000_000,
                1000,
                1000,
                1000,
                42,
            )
            .unwrap()
        };
        (
            a,
            Core::new(limits),
            Io {
                now: 1,
                high: false,
                high_count: 0,
            },
            Key {
                lease: 1,
                principal: 11,
                resource: 21,
                slot: 31,
            },
        )
    }
    #[test]
    fn a_retired_incarnation_admits_one_fresh_claim_and_ignores_stale_callbacks() {
        let (a, mut c, mut io, k) = setup();
        let lease = a.prepare(a.begin_claim(k).unwrap(), &mut c, &mut io, || false).unwrap();
        // Not retirable while live, nor before its close completed.
        assert!(!a.retire(k));
        assert!(a.begin_claim(Key { principal: 12, ..k }).is_err());
        assert!(a.close_under_gate(k, &mut c, &mut io).unwrap());
        assert!(!io.high);
        assert!(!a.retire(Key { slot: 32, ..k }));
        assert!(a.retire(k));
        assert!(!a.retire(k));
        // The old owner's late close/death cannot close the next incarnation.
        let next = Key { principal: 12, ..k };
        let claim = a.begin_claim(next).unwrap();
        assert!(!a.mark_lost(k));
        assert!(!a.mark_principal_dying(11));
        assert_eq!(a.published_epoch(next), Some(0));
        let second = a.prepare(claim, &mut c, &mut io, || false).unwrap();
        assert!(second.epoch.raw() > lease.epoch.raw());
        assert!(a.valid(second) && !a.valid(lease));
        // Only one claim per retirement.
        assert!(a.begin_claim(Key { principal: 13, ..k }).is_err());
    }
    #[test]
    fn close_in_claim_gap_is_permanent_without_needing_an_epoch() {
        let (a, mut c, mut io, k) = setup();
        let claim = a.begin_claim(k).unwrap();
        assert!(a.mark_lost(k));
        assert!(matches!(
            a.prepare(claim, &mut c, &mut io, || false),
            Err(Error::Closed)
        ));
        assert!(a.begin_claim(k).is_err());
        assert!(!io.high);
        assert_eq!(io.high_count, 0);
    }
    #[test]
    fn death_before_or_during_claim_publication_cannot_publish_a_live_control() {
        for mid in [false, true] {
            let (a, mut c, mut io, k) = setup();
            let claim = a.begin_claim(k).unwrap();
            let checks = Cell::new(0);
            assert!(matches!(
                a.prepare(claim, &mut c, &mut io, || {
                    let n = checks.get();
                    checks.set(n + 1);
                    !mid || n >= 1
                }),
                Err(Error::Closed)
            ));
            assert!(!io.high);
            assert_eq!(io.high_count, 0);
            assert!(a.begin_claim(k).is_err());
        }
    }
    #[test]
    fn queued_begin_cannot_use_a_prevalidated_control_after_handle_close() {
        let (a, mut c, mut io, k) = setup();
        let claim = a.begin_claim(k).unwrap();
        let lease = a.prepare(claim, &mut c, &mut io, || false).unwrap();
        assert!(a.valid(lease));
        a.mark_lost(k);
        assert!(matches!(
            a.run_live(
                lease,
                &mut c,
                &mut io,
                || false,
                |c, io| c.begin_muted_init(k.lease, lease.epoch, io)
            ),
            Err(Error::Closed)
        ));
        assert!(!io.high);
        assert_eq!(io.high_count, 0);
        a.close_under_gate(k, &mut c, &mut io).unwrap();
    }
    #[test]
    fn close_during_high_repairs_low_and_discards_receipt_before_close_completion() {
        let (a, mut c, mut io, k) = setup();
        let claim = a.begin_claim(k).unwrap();
        let lease = a.prepare(claim, &mut c, &mut io, || false).unwrap();
        let r = a.run_live(
            lease,
            &mut c,
            &mut io,
            || false,
            |c, io| {
                let r = c.begin_muted_init(k.lease, lease.epoch, io);
                a.mark_lost(k);
                r
            },
        );
        assert!(matches!(r, Err(Error::Closed)));
        assert_eq!(io.high_count, 1);
        assert!(!io.high);
        a.close_under_gate(k, &mut c, &mut io).unwrap();
        assert!(!a.valid(lease));
    }
    #[test]
    fn stale_object_or_slot_identity_does_not_close_the_live_control() {
        let (a, mut c, mut io, k) = setup();
        let claim = a.begin_claim(k).unwrap();
        let lease = a.prepare(claim, &mut c, &mut io, || false).unwrap();
        for bad in [
            Key { lease: 2, ..k },
            Key { principal: 12, ..k },
            Key { resource: 22, ..k },
            Key { slot: 32, ..k },
        ] {
            assert!(!a.mark_lost(bad));
            assert!(a.valid(lease));
        }
        a.run_live(
            lease,
            &mut c,
            &mut io,
            || false,
            |c, io| c.begin_muted_init(k.lease, lease.epoch, io),
        )
        .unwrap();
        assert!(io.high);
    }
    #[test]
    fn death_in_reserving_before_identity_publication_is_not_lost() {
        let (a, mut c, mut io, k) = setup();
        let dying = AtomicBool::new(false);
        let claim = a
            .begin_claim_inner(k, || {
                assert_eq!(a.stage.load(Ordering::Acquire), RESERVING);
                dying.store(true, Ordering::Release);
                assert!(!a.mark_principal_dying(k.principal));
            })
            .unwrap();
        assert!(matches!(
            a.prepare(claim, &mut c, &mut io, || dying.load(Ordering::Acquire)),
            Err(Error::Closed)
        ));
        assert!(!io.high);
        assert_eq!(io.high_count, 0);
        assert!(a.begin_claim(k).is_err());
    }
    #[test]
    fn public_wrong_epochs_preserve_prepared_and_armed_current_admission() {
        let (a, mut c, mut io, k) = setup();
        let claim = a.begin_claim(k).unwrap();
        let lease = a.prepare(claim, &mut c, &mut io, || false).unwrap();
        for armed in [false, true] {
            if armed {
                a.run_live(
                    lease,
                    &mut c,
                    &mut io,
                    || false,
                    |c, io| c.begin_muted_init(k.lease, lease.epoch, io),
                )
                .unwrap();
            }
            let before = (c.phase(), c.deadline(), io.high, io.high_count);
            for raw in [0, 2, u64::MAX] {
                let bad = Lease {
                    epoch: Epoch::from_untrusted_raw(raw),
                    ..lease
                };
                let called = Cell::new(false);
                assert_eq!(
                    a.run_live(
                        bad,
                        &mut c,
                        &mut io,
                        || false,
                        |_, _| {
                            called.set(true);
                            Ok(())
                        }
                    ),
                    Err(Error::Epoch)
                );
                assert!(!called.get());
                assert!(a.valid(lease));
                assert_eq!((c.phase(), c.deadline(), io.high, io.high_count), before);
            }
        }
        a.run_live(
            lease,
            &mut c,
            &mut io,
            || false,
            |c, io| c.revoke(k.lease, lease.epoch, io),
        )
        .unwrap();
        assert!(!io.high);
    }
    #[test]
    fn pending_public_guessed_epochs_do_not_poison_later_claim_publication() {
        let (a, mut c, mut io, k) = setup();
        let claim = a.begin_claim(k).unwrap();
        for raw in [0, 1, 2, u64::MAX] {
            let guessed = Lease {
                key: k,
                epoch: Epoch::from_untrusted_raw(raw),
            };
            let called = Cell::new(false);
            assert_eq!(
                a.run_live(
                    guessed,
                    &mut c,
                    &mut io,
                    || false,
                    |_, _| {
                        called.set(true);
                        Ok(())
                    }
                ),
                Err(Error::Epoch)
            );
            assert!(!called.get());
            assert!(a.open_claim(claim));
            assert_eq!(a.published_epoch(k), Some(0));
        }
        let lease = a.prepare(claim, &mut c, &mut io, || false).unwrap();
        assert!(a.valid(lease));
        a.run_live(
            lease,
            &mut c,
            &mut io,
            || false,
            |c, io| c.begin_muted_init(k.lease, lease.epoch, io),
        )
        .unwrap();
        assert!(io.high);
    }
    #[test]
    fn real_teardown_with_wrong_public_epoch_repairs_published_current_epoch() {
        for dying in [false, true] {
            let (a, mut c, mut io, k) = setup();
            let claim = a.begin_claim(k).unwrap();
            let lease = a.prepare(claim, &mut c, &mut io, || false).unwrap();
            a.run_live(
                lease,
                &mut c,
                &mut io,
                || false,
                |c, io| c.begin_muted_init(k.lease, lease.epoch, io),
            )
            .unwrap();
            assert!(io.high);
            if !dying {
                assert!(a.mark_lost(k));
            }
            let bad = Lease {
                epoch: Epoch::from_untrusted_raw(if dying { 0 } else { 99 }),
                ..lease
            };
            let called = Cell::new(false);
            assert_eq!(
                a.run_live(
                    bad,
                    &mut c,
                    &mut io,
                    || dying,
                    |_, _| {
                        called.set(true);
                        Ok(())
                    }
                ),
                Err(Error::Closed)
            );
            assert!(!called.get());
            assert!(!io.high);
            assert_eq!(io.high_count, 1);
            assert!(!a.valid(lease));
            assert_eq!(c.deadline(), None);
            assert!(matches!(c.phase(), super::super::core::Phase::Closed(_)));
        }
    }
}
