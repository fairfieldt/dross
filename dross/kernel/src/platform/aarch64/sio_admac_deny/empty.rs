// SPDX-License-Identifier: GPL-2.0-only
//! Permanent private root custody. No Memory, address-export or reclaim API.
//! No production constructor exists for PmgrSession: enrollment of the exact
//! trusted PMGR route is a deliberately unavailable boundary, not a wire flag.
use super::{
    admission::Key,
    core::Epoch,
    empty_guard::{Bound, Fault, ROOT_BYTES},
};
use crate::{
    account::{Account, Charge},
    ipc::ChannelEnd,
    process::Process,
    resource::Resource,
};
use alloc::sync::Arc;
use spin::Mutex;

pub(super) struct Held {
    pub process: Arc<Process>,
    pub resource: Arc<Resource>,
    pub key: Key,
    pub epoch: Epoch,
    pub denied: [u32; 54],
}
/// Constructible only by the CPU fixture until exact private boot/service
/// enrollment is reviewed. Values here correlate a held route, not attestation.
pub(super) struct PmgrSession {
    owner: Arc<Process>,
    resource: Arc<Resource>,
    slot: u32,
    epoch: Epoch,
    route: Arc<ChannelEnd>,
    source: [u8; 32],
    nonce: u64,
    power_session: u64,
    floor: u64,
    deadline: u64,
}
impl PmgrSession {
    pub(super) fn matches(&self, h: &Held) -> bool {
        Arc::ptr_eq(&self.owner, &h.process)
            && Arc::ptr_eq(&self.resource, &h.resource)
            && self.slot == h.key.slot
            && self.epoch == h.epoch
            && self.source != [0; 32]
            && self.nonce != 0
            && self.power_session != 0
    }
    pub(super) fn bound(&self, now: u64) -> Result<Bound, Fault> {
        Bound::new(self.floor, self.deadline, now)
    }
    pub(super) fn live(&self) -> Result<(), Fault> {
        if self.owner.is_dying() || self.route.peer_closed() {
            Err(Fault::Closed)
        } else {
            Ok(())
        }
    }
    #[cfg(feature = "audit-test")]
    pub(super) fn fixture(h: &Held, route: Arc<ChannelEnd>, floor: u64, deadline: u64) -> Self {
        Self {
            owner: h.process.clone(),
            resource: h.resource.clone(),
            slot: h.key.slot,
            epoch: h.epoch,
            route,
            source: [0xa5; 32],
            nonce: 1,
            power_session: 1,
            floor,
            deadline,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Reserved,
    Charged,
    Allocating,
    Allocated,
    Zeroing,
    RootRetainedAwaitingFreshGuard,
    FaultRetained,
}
struct RootPin {
    held: Held,
    session: Arc<PmgrSession>,
    _account: Arc<Account>,
    charge: Option<Charge>,
    bound: Bound,
    stage: Stage,
    fault: Option<Fault>,
    // Raw pmm allocation has no freeing Drop. Recorded before any zero or check.
    physical: Option<u64>,
}
/// The sole native registry is a static fixed slot. Reservation requires a
/// static receiver, so custody/charge cannot fall out of scope on an Err path.
/// CPU fixtures leak isolated registries; no native constructor is exported.
pub(super) struct Registry {
    slot: Mutex<Option<RootPin>>,
}
pub(super) static ROOT: Registry = Registry::new();
impl Registry {
    const fn new() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }
    pub(super) fn reserve(
        &'static self,
        h: Held,
        session: Arc<PmgrSession>,
        now: u64,
    ) -> Result<(), Fault> {
        if !session.matches(&h) {
            return Err(Fault::Binding);
        }
        session.live()?;
        let bound = session.bound(now)?;
        let account = h.process.account.clone();
        {
            let mut s = self.slot.lock();
            if s.is_some() {
                return Err(Fault::Reused);
            }
            // Permanent non-handle custody is visible to the IPC collector too.
            session.route.hold();
            *s = Some(RootPin {
                held: h,
                session,
                _account: account.clone(),
                charge: None,
                bound,
                stage: Stage::Reserved,
                fault: None,
                physical: None,
            });
        }
        // Registry owns Process/account/route before any budget or frame attempt.
        // reserve() performs only bounded ancestor atomic accounting, no frame allocation.
        let charge = match account.reserve(ROOT_BYTES) {
            Ok(c) => c,
            Err(_) => return self.fail(Fault::Budget),
        };
        let mut s = self.slot.lock();
        let c = s.as_mut().unwrap();
        c.charge = Some(charge);
        c.stage = Stage::Charged;
        Ok(())
    }
    pub(super) fn check(&self, now: u64) -> Result<(), Fault> {
        let mut s = self.slot.lock();
        let c = s.as_mut().ok_or(Fault::Binding)?;
        if let Some(f) = c.fault {
            return Err(f);
        }
        let r = c.session.live().and_then(|_| c.bound.tick(now));
        if let Err(f) = r {
            c.fault = Some(f);
            c.stage = Stage::FaultRetained;
            return Err(f);
        }
        Ok(())
    }
    pub(super) fn fail<T>(&self, f: Fault) -> Result<T, Fault> {
        let mut s = self.slot.lock();
        let c = s.as_mut().ok_or(Fault::Binding)?;
        let first = *c.fault.get_or_insert(f);
        c.stage = Stage::FaultRetained;
        Err(first)
    }
    /// Called only outside the controller Gate. Budget and permanent owner are
    /// already retained; None also consumes the attempt and keeps the charge.
    pub(super) fn allocate(&self) -> Result<(), Fault> {
        {
            let mut s = self.slot.lock();
            let c = s.as_mut().ok_or(Fault::Binding)?;
            if c.fault.is_some() || c.stage != Stage::Charged {
                return Err(c.fault.unwrap_or(Fault::Reused));
            }
            c.stage = Stage::Allocating;
        }
        let physical = crate::mem::alloc_phys(4, ROOT_BYTES, 1 << 36);
        {
            let mut s = self.slot.lock();
            let c = s.as_mut().unwrap();
            c.physical = physical;
            if let Some(p) = physical {
                if p == 0
                    || p % ROOT_BYTES != 0
                    || p.checked_add(ROOT_BYTES).is_none_or(|end| end > 1 << 36)
                {
                    drop(s);
                    return self.fail(Fault::Allocation);
                }
                c.stage = Stage::Allocated;
            } else {
                drop(s);
                return self.fail(Fault::Allocation);
            }
        }
        Ok(())
    }
    pub(super) fn zero(&self) -> Result<(), Fault> {
        let physical = {
            let mut s = self.slot.lock();
            let c = s.as_mut().ok_or(Fault::Binding)?;
            if c.fault.is_some() || c.stage != Stage::Allocated {
                return Err(c.fault.unwrap_or(Fault::Reused));
            }
            c.stage = Stage::Zeroing;
            c.physical.ok_or(Fault::Allocation)?
        };
        // Ordinary kernel-owned RAM only; no Memory object/address publication.
        crate::mem::zero_phys(physical, 4);
        Ok(())
    }
    pub(super) fn ready(&self) -> Result<(), Fault> {
        let mut s = self.slot.lock();
        let c = s.as_mut().ok_or(Fault::Binding)?;
        if let Some(f) = c.fault {
            return Err(f);
        }
        if c.stage != Stage::Zeroing {
            return Err(Fault::Reused);
        }
        c.stage = Stage::RootRetainedAwaitingFreshGuard;
        Ok(())
    }
    pub(super) fn same(&self, h: &Held, session: &Arc<PmgrSession>) -> bool {
        self.slot.lock().as_ref().is_some_and(|c| {
            Arc::ptr_eq(&c.held.process, &h.process)
                && Arc::ptr_eq(&c.held.resource, &h.resource)
                && c.held.key == h.key
                && c.held.epoch == h.epoch
                && Arc::ptr_eq(&c.session, session)
        })
    }
    #[cfg(feature = "audit-test")]
    pub(super) fn fixture_new() -> &'static Self {
        alloc::boxed::Box::leak(alloc::boxed::Box::new(Self::new()))
    }
    #[cfg(feature = "audit-test")]
    pub(super) fn fixture_predicate(&self, sample: &[u32; 54]) -> Result<(), Fault> {
        super::empty_guard::post_deny(&self.slot.lock().as_ref().unwrap().held.denied, sample)
    }
    #[cfg(feature = "audit-test")]
    pub(super) fn fixture_reserved(&self) -> bool {
        self.slot.lock().is_some()
    }
    #[cfg(feature = "audit-test")]
    pub(super) fn fixture_state(&self) -> (Stage, Option<Fault>, u64, Option<u64>) {
        let s = self.slot.lock();
        let c = s.as_ref().unwrap();
        (
            c.stage,
            c.fault,
            c.charge.as_ref().map_or(0, Charge::amount),
            c.physical,
        )
    }
}
