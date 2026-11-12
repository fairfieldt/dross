// SPDX-License-Identifier: GPL-2.0-only
//! Separate private enrollment/read transaction. ABI118 remains deny/off only.
use super::{
    control::Controller,
    core::Io,
    empty::{PmgrSession, ROOT, Registry},
    empty_guard::Fault,
    fresh::ReadIo,
};
use crate::{object::Object, process::Process};
use alloc::sync::Arc;
use dross_abi::{rights, sio_admac_guard as abi};
impl<A: Io + ReadIo> Controller<A> {
    pub(super) fn guard_request(
        &self,
        p: &Arc<Process>,
        r: abi::Request,
    ) -> Result<abi::Reply, Fault> {
        self.guard_in(&ROOT, &crate::board::pmgr_owner::LEDGER, p, r)
    }
    fn guard_in(
        &self,
        root: &'static Registry,
        ledger: &'static crate::board::pmgr_owner::Ledger,
        p: &Arc<Process>,
        r: abi::Request,
    ) -> Result<abi::Reply, Fault> {
        Self::home().map_err(|_| Fault::Binding)?;
        let writer = ledger.authenticate(p, r.pmgr).map_err(|_| Fault::Binding)?;
        let route = {
            let h = p.handles.lock();
            let e = h.get(r.route).map_err(|_| Fault::Binding)?;
            if e.rights & (rights::READ | rights::WRITE) != (rights::READ | rights::WRITE) {
                return Err(Fault::Binding);
            }
            let Object::Channel(c) = &e.object else {
                return Err(Fault::Binding);
            };
            c.clone()
        };
        let held = self.empty_held(p, r.deny, r.deny_epoch)?;
        if r.op == abi::ENROLL {
            if r.epoch != 0 {
                return Err(Fault::Binding);
            }
            let now = crate::time::now_ns();
            let session = Arc::new(PmgrSession::native(
                &held, writer, route, r.route, now, r.deadline,
            )?);
            self.prepare_empty_inner(root, p, r.deny, r.deny_epoch, session, |_| {})?;
        } else {
            if r.epoch != 1 {
                return Err(Fault::Binding);
            }
            let session = root.session(&held, writer, &route)?;
            if !session.deadline_is(r.deadline) {
                return Err(Fault::Binding);
            }
            if r.op == abi::CAPTURE {
                self.empty_check(root, p, r.deny, r.deny_epoch, &session, false)
                    .or_else(|f| root.fail(f))?;
                let mut gate = self.gate.try_lock().ok_or(Fault::Busy)?;
                let (mut state, cached) = root.begin_fresh()?;
                let live = || {
                    if self.latch.closed() || p.is_dying() {
                        return Err(Fault::Closed);
                    }
                    if self.latch.pending() {
                        return Err(Fault::Irq);
                    }
                    session.live()
                };
                let capture = match state.capture(&mut gate.1, &cached, live) {
                    Ok(v) => v,
                    Err(f) => return root.fail(f),
                };
                live().or_else(|f| root.fail(f))?;
                root.finish_fresh(state, capture)?;
                // No hardware work follows the final time/liveness postcheck.
                root.check(ReadIo::now(&mut gate.1))
                    .or_else(|f| root.fail(f))?;
                live().or_else(|f| root.fail(f))?;
            } else if r.op != abi::QUERY {
                return Err(Fault::Binding);
            }
        }
        let (floor, deadline, root_bytes, allocated, fault, capture) = root.report()?;
        let mut reply = abi::Reply::default();
        reply.epoch = 1;
        reply.deny_epoch = r.deny_epoch;
        reply.floor = floor;
        reply.deadline = deadline;
        reply.root_bytes = root_bytes;
        reply.error = fault.map_or(0, |f| f as u64 + 1);
        reply.phase = if fault.is_some() {
            abi::PHASE_FAULT_RETAINED
        } else if capture.is_some() {
            abi::PHASE_FRESH_RETAINED
        } else {
            abi::PHASE_ROOT_RETAINED
        };
        if allocated != 1 && fault.is_none() {
            return root.fail(Fault::Allocation);
        }
        if let Some(v) = capture {
            reply.generation = v.generation;
            reply.previous_end = v.previous_end;
            reply.started = v.started;
            reply.finished = v.finished;
            reply.loads = v.loads;
            reply.words = v.words;
        }
        Ok(reply)
    }
    pub(super) fn guard_output_failed(&self) {
        let _: Result<(), _> = ROOT.fail(Fault::Guard);
    }
    #[cfg(feature = "audit-test")]
    pub(super) fn fixture_guard(
        &self,
        root: &'static Registry,
        ledger: &'static crate::board::pmgr_owner::Ledger,
        p: &Arc<Process>,
        r: abi::Request,
    ) -> Result<abi::Reply, Fault> {
        self.guard_in(root, ledger, p, r)
    }
}
