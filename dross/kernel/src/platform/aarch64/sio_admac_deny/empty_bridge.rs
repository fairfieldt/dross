// SPDX-License-Identifier: GPL-2.0-only
//! Same-owner, same-Gate RAM-only bridge. No syscall, grant, caller or MMIO.
use super::{
    admission::Lease,
    control::Controller,
    core::{Epoch, Io, Phase},
    empty::{Held, PmgrSession, ROOT, Registry},
    empty_guard::Fault,
};
use crate::process::Process;
use alloc::sync::Arc;
use dross_abi::rights;
impl<A: Io> Controller<A> {
    fn empty_held(&self, p: &Arc<Process>, h: u32, epoch: u64) -> Result<Held, Fault> {
        Self::home().map_err(|_| Fault::Binding)?;
        let b = self
            .lookup(p, h, rights::WRITE)
            .map_err(|_| Fault::Binding)?;
        let epoch = Epoch::from_wire(epoch).ok_or(Fault::Binding)?;
        let gate = self.gate.try_lock().ok_or(Fault::Busy)?;
        if self.latch.closed() || p.is_dying() {
            return Err(Fault::Closed);
        }
        // Existing latch history only: no new AIC/DART observation is made
        // for RAM custody, and this does not prove hardware fault quietness.
        if self.latch.pending() {
            return Err(Fault::Irq);
        }
        if !self.admission.valid(Lease { key: b.key, epoch }) {
            return Err(Fault::Binding);
        }
        if gate.0.phase() != Phase::DenyRetained || gate.0.fault().is_some() {
            return Err(Fault::Guard);
        }
        Ok(Held {
            process: b.process,
            resource: b.resource,
            key: b.key,
            epoch,
            denied: *gate.0.observed(),
        })
    }
    fn empty_check(
        &self,
        root: &Registry,
        p: &Arc<Process>,
        h: u32,
        epoch: u64,
        session: &Arc<PmgrSession>,
        ready: bool,
    ) -> Result<(), Fault> {
        // Existing lookup locks are released before acquiring the same Gate.
        let b = self
            .lookup(p, h, rights::WRITE)
            .map_err(|_| Fault::Closed)?;
        let epoch = Epoch::from_wire(epoch).ok_or(Fault::Binding)?;
        let _gate = self.gate.try_lock().ok_or(Fault::Busy)?;
        if self.latch.closed() || p.is_dying() {
            return Err(Fault::Closed);
        }
        if self.latch.pending() {
            return Err(Fault::Irq);
        }
        if !self.admission.valid(Lease { key: b.key, epoch }) {
            return Err(Fault::Closed);
        }
        let h = Held {
            process: b.process,
            resource: b.resource,
            key: b.key,
            epoch,
            denied: [0; 54],
        };
        if !root.same(&h, session) {
            return Err(Fault::Binding);
        }
        root.check(crate::time::now_ns())?;
        if ready {
            root.ready()?;
            // Retained bookkeeping is also inside the original session bound.
            root.check(crate::time::now_ns())?;
        }
        if self.latch.closed() || p.is_dying() {
            return Err(Fault::Closed);
        }
        if self.latch.pending() {
            return Err(Fault::Irq);
        }
        Ok(())
    }
    /// Session has no native producer. This path can allocate only one private
    /// RAM root; hardware publication and a fresh post-wake witness are absent.
    #[allow(dead_code)]
    pub(super) fn prepare_empty(
        &self,
        p: &Arc<Process>,
        h: u32,
        epoch: u64,
        session: Arc<PmgrSession>,
    ) -> Result<(), Fault> {
        self.prepare_empty_inner(&ROOT, p, h, epoch, session, |_| {})
    }
    fn prepare_empty_inner(
        &self,
        root: &'static Registry,
        p: &Arc<Process>,
        h: u32,
        epoch: u64,
        session: Arc<PmgrSession>,
        point: impl Fn(u8),
    ) -> Result<(), Fault> {
        let held = self.empty_held(p, h, epoch)?;
        root.reserve(held, session.clone(), crate::time::now_ns())?;
        point(0);
        if let Err(f) = self.empty_check(root, p, h, epoch, &session, false) {
            return root.fail(f);
        }
        // No Gate held during allocator/zero: revalidate tombstones under Gate
        // before and after each operation. No rollback/free on any tail error.
        point(1);
        if let Err(f) = self.empty_check(root, p, h, epoch, &session, false) {
            return root.fail(f);
        }
        root.allocate()?;
        point(2);
        if let Err(f) = self.empty_check(root, p, h, epoch, &session, false) {
            return root.fail(f);
        }
        root.zero()?;
        point(3);
        if let Err(f) = self.empty_check(root, p, h, epoch, &session, true) {
            return root.fail(f);
        }
        Ok(())
    }
    #[cfg(feature = "audit-test")]
    pub(super) fn fixture_empty(
        &self,
        root: &'static Registry,
        p: &Arc<Process>,
        h: u32,
        epoch: u64,
        session: Arc<PmgrSession>,
        point: impl Fn(u8),
    ) -> Result<(), Fault> {
        self.prepare_empty_inner(root, p, h, epoch, session, point)
    }
    #[cfg(feature = "audit-test")]
    pub(super) fn fixture_session(
        &self,
        p: &Arc<Process>,
        h: u32,
        epoch: u64,
        route: Arc<crate::ipc::ChannelEnd>,
        floor: u64,
        deadline: u64,
    ) -> Result<Arc<PmgrSession>, Fault> {
        Ok(Arc::new(PmgrSession::fixture(
            &self.empty_held(p, h, epoch)?,
            route,
            floor,
            deadline,
        )))
    }
}
