// SPDX-License-Identifier: GPL-2.0-only
//! Permanent private root custody. No Memory, address-export or reclaim API.
//! Native enrollment derives the exact PMGR writer/route from held kernel objects.
//! Publication and address/Memory export remain unavailable.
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
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

pub(super) struct Held {
    pub process: Arc<Process>,
    pub resource: Arc<Resource>,
    pub key: Key,
    pub epoch: Epoch,
    pub denied: [u32; 54],
}
/// Kernel-derived actual writer/owner/route, never a caller scalar attestation.
pub(super) struct PmgrSession {
    owner: Arc<Process>,
    resource: Arc<Resource>,
    slot: u32,
    epoch: Epoch,
    route: Arc<ChannelEnd>,
    route_slot: u32,
    closing: AtomicBool,
    writer: Option<&'static crate::board::pmgr_owner::Writer>,
    floor: u64,
    deadline: u64,
}
impl PmgrSession {
    pub(super) fn matches(&self, h: &Held) -> bool {
        Arc::ptr_eq(&self.owner, &h.process)
            && Arc::ptr_eq(&self.resource, &h.resource)
            && self.slot == h.key.slot
            && self.epoch == h.epoch
            && self
                .writer
                .is_none_or(|w| w.belongs(&h.process) && w.live())
    }
    pub(super) fn deadline_is(&self, d: u64) -> bool {
        self.deadline == d
    }
    pub(super) fn bound(&self, now: u64) -> Result<Bound, Fault> {
        Bound::new(self.floor, self.deadline, now)
    }
    pub(super) fn live(&self) -> Result<(), Fault> {
        if self.closing.load(Ordering::Acquire)
            || self.owner.is_dying()
            || self.route.peer_closed()
            || self.writer.is_some_and(|w| !w.live())
        {
            Err(Fault::Closed)
        } else {
            Ok(())
        }
    }
    pub(super) fn native(
        h: &Held,
        writer: &'static crate::board::pmgr_owner::Writer,
        route: Arc<ChannelEnd>,
        route_slot: u32,
        floor: u64,
        deadline: u64,
    ) -> Result<Self, Fault> {
        if !writer.belongs(&h.process) || !writer.live() {
            return Err(Fault::Binding);
        }
        Bound::new(floor, deadline, floor)?;
        Ok(Self {
            owner: h.process.clone(),
            resource: h.resource.clone(),
            slot: h.key.slot,
            epoch: h.epoch,
            route,
            writer: Some(writer),
            route_slot,
            closing: AtomicBool::new(false),
            floor,
            deadline,
        })
    }
    pub(super) fn context(
        &self,
        w: &'static crate::board::pmgr_owner::Writer,
        r: &Arc<ChannelEnd>,
    ) -> bool {
        self.writer.is_some_and(|mine| core::ptr::eq(mine, w)) && Arc::ptr_eq(&self.route, r)
    }
    #[cfg(feature = "audit-test")]
    pub(super) fn fixture(h: &Held, route: Arc<ChannelEnd>, floor: u64, deadline: u64) -> Self {
        Self {
            owner: h.process.clone(),
            resource: h.resource.clone(),
            slot: h.key.slot,
            epoch: h.epoch,
            route,
            writer: None,
            route_slot: 0,
            closing: AtomicBool::new(false),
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
    FreshGuardRetained,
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
    watermark: Option<super::fresh::Watermark>,
    pending: Option<(u64, u64)>,
    capture: Option<super::fresh::Capture>,
}
/// The sole native registry is a static fixed slot. Reservation requires a
/// static receiver, so custody/charge cannot fall out of scope on an Err path.
/// CPU fixtures leak isolated registries; no backing constructor is exported.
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
                watermark: None,
                pending: None,
                capture: None,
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
        c.pending = None;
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
    pub(super) fn handle_closed(&self, p: &Process, h: u32, e: &crate::object::Entry) {
        let s = self.slot.lock();
        if let Some(c) = s.as_ref() {
            if core::ptr::eq(p, &*c.held.process)
                && h == c.session.route_slot
                && matches!(&e.object,crate::object::Object::Channel(r) if Arc::ptr_eq(r,&c.session.route))
            {
                c.session.closing.store(true, Ordering::Release);
            }
        }
    }
    pub(super) fn session(
        &self,
        h: &Held,
        w: &'static crate::board::pmgr_owner::Writer,
        r: &Arc<ChannelEnd>,
    ) -> Result<Arc<PmgrSession>, Fault> {
        let s = self.slot.lock();
        let c = s.as_ref().ok_or(Fault::Binding)?;
        if !c.session.matches(h) || !c.session.context(w, r) {
            return Err(Fault::Binding);
        }
        Ok(c.session.clone())
    }
    pub(super) fn begin_fresh(&self) -> Result<(super::fresh::Watermark, [u32; 54]), Fault> {
        let mut s = self.slot.lock();
        let c = s.as_mut().ok_or(Fault::Binding)?;
        if let Some(f) = c.fault {
            return Err(f);
        }
        if !matches!(
            c.stage,
            Stage::RootRetainedAwaitingFreshGuard | Stage::FreshGuardRetained
        ) || c.pending.is_some()
        {
            return Err(Fault::Reused);
        }
        let mut state = c
            .watermark
            .unwrap_or_else(|| super::fresh::Watermark::new(c.bound, c.bound.last()));
        state.bound = c.bound;
        state.end = c.bound.last();
        if state.generation >= 2 {
            return Err(Fault::Reused);
        }
        c.pending = Some((state.generation + 1, state.end));
        Ok((state, c.held.denied))
    }
    pub(super) fn finish_fresh(
        &self,
        state: super::fresh::Watermark,
        v: super::fresh::Capture,
    ) -> Result<(), Fault> {
        let mut s = self.slot.lock();
        let c = s.as_mut().ok_or(Fault::Binding)?;
        if let Some(f) = c.fault {
            return Err(f);
        }
        if c.pending != Some((v.generation, v.previous_end))
            || state.generation != v.generation
            || state.end != v.finished
            || state.bound.last() != v.finished
            || v.started < v.previous_end
            || v.finished < v.started
        {
            drop(s);
            return self.fail(Fault::Clock);
        }
        c.bound = state.bound;
        c.watermark = Some(state);
        c.capture = Some(v);
        c.pending = None;
        c.stage = Stage::FreshGuardRetained;
        Ok(())
    }
    pub(super) fn report(
        &self,
    ) -> Result<
        (
            u64,
            u64,
            u64,
            u64,
            Option<Fault>,
            Option<super::fresh::Capture>,
        ),
        Fault,
    > {
        let s = self.slot.lock();
        let c = s.as_ref().ok_or(Fault::Binding)?;
        Ok((
            c.bound.floor(),
            c.bound.deadline(),
            c.charge.as_ref().map_or(0, Charge::amount),
            c.physical.is_some() as u64,
            c.fault,
            c.capture,
        ))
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
