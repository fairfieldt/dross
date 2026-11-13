// SPDX-License-Identifier: GPL-2.0-or-later
//! Exact factory slot/Resource/Process binding around the real Group. No I/O
//! under handle or binding locks. Diagnostics never renew or check a deadline.
use super::{
    core::{Backend, SCOPE},
    owner::{ColdDenyOnlyV1, Group},
};
use crate::{
    object::{Entry, Object},
    process::Process,
    resource::{Kind, Resource},
};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::{Error, pcie_cold_deny as abi, rights};
use spin::{Mutex, Once};
struct DiagnosticBinding {
    process: Arc<Process>,
    resource: Arc<Resource>,
    slot: u32,
}
struct Binding {
    process: Arc<Process>,
    resource: Arc<Resource>,
    slot: u32,
    deadline: u64,
}
pub struct Controller<B: Backend + 'static> {
    group: &'static Group<B>,
    started: AtomicBool,
    progress: AtomicU64,
    diagnostic_started: AtomicBool,
    diagnostic_binding: Once<DiagnosticBinding>,
    lost: AtomicBool,
    binding: Once<Binding>,
    view: Mutex<Option<ColdDenyOnlyV1<B>>>,
}
impl<B: Backend + 'static> Controller<B> {
    pub fn new(group: &'static Group<B>) -> Self {
        Self {
            group,
            started: AtomicBool::new(false),
            progress: AtomicU64::new(0),
            diagnostic_started: AtomicBool::new(false),
            diagnostic_binding: Once::new(),
            lost: AtomicBool::new(false),
            binding: Once::new(),
            view: Mutex::new(None),
        }
    }
    fn resource(e: &Entry, need: u32) -> Result<Arc<Resource>, Error> {
        if e.rights & need != need {
            return Err(Error::AccessDenied);
        }
        let Object::Resource(r) = &e.object else {
            return Err(Error::WrongType);
        };
        if r.kind != Kind::PcieColdDeny {
            return Err(Error::WrongType);
        }
        if r.base != abi::SCOPE || r.size != 1 {
            return Err(Error::AccessDenied);
        }
        Ok(r.clone())
    }
    fn lookup(&self, p: &Arc<Process>, h: u32, need: u32) -> Result<&Binding, Error> {
        let r = {
            let t = p.handles.lock();
            Self::resource(t.get(h)?, need)?
        };
        let b = self.binding.get().ok_or(Error::AccessDenied)?;
        if !Arc::ptr_eq(p, &b.process) || !Arc::ptr_eq(&r, &b.resource) || h != b.slot {
            return Err(Error::AccessDenied);
        }
        Ok(b)
    }
    fn progress_principal(p: &Arc<Process>) -> Result<(), Error> {
        if crate::sched::try_current_process_nonblocking()?
            .is_some_and(|current| Arc::ptr_eq(&current, p)) {
            Ok(())
        } else {
            Err(Error::AccessDenied)
        }
    }
    fn progress_binding(&self, p: &Arc<Process>, h: u32, r: &Arc<Resource>) -> Result<bool, Error> {
        if let Some(b) = self.binding.get() {
            if !Arc::ptr_eq(p, &b.process) || !Arc::ptr_eq(r, &b.resource) || h != b.slot {
                return Err(Error::AccessDenied);
            }
            return Ok(true);
        } else if self.started.load(Ordering::Acquire) {
            // Claim won but its immutable binding is not published yet.
            return Err(Error::Busy);
        }
        Ok(false)
    }
    fn diagnostic_owner(&self, p: &Arc<Process>, h: u32, r: &Arc<Resource>) -> Result<bool, Error> {
        if let Some(b) = self.diagnostic_binding.get() {
            if !Arc::ptr_eq(p, &b.process) || !Arc::ptr_eq(r, &b.resource) || h != b.slot {
                return Err(Error::AccessDenied);
            }
            Ok(true)
        } else if self.diagnostic_started.load(Ordering::Acquire) {
            Err(Error::Busy)
        } else {
            Ok(false)
        }
    }
    fn progress_snapshot(&self, p: &Arc<Process>, h: u32, epoch: u64) -> Result<u64, Error> {
        Self::progress_principal(p)?;
        let t = p.handles.try_lock().ok_or(Error::Busy)?;
        let r = Self::resource(t.get(h)?, rights::READ)?;
        if !self.progress_binding(p, h, &r)? { self.diagnostic_owner(p, h, &r)?; }
        let word = self.progress.load(Ordering::Acquire);
        // Binding is immutable, but may have appeared during the load. Never
        // return another factory's snapshot through a prebinding admission.
        let bound = self.progress_binding(p, h, &r)?;
        if bound {
            if epoch != abi::EPOCH { return Err(Error::AccessDenied); }
        } else {
            if epoch != 0 && epoch != abi::EPOCH { return Err(Error::AccessDenied); }
            // A read never claims a diagnostic owner. Without one only the
            // pristine value is visible, regardless of concurrent markers.
            if !self.diagnostic_owner(p, h, &r)? { return Ok(0); }
            if word as u8 > abi::PROGRESS_CLAIM_RETURN { return Err(Error::Busy); }
        }
        Ok(word)
    }
    fn publish_progress(&self, op: u64, stage: u8, outcome: u16) {
        let mut previous = self.progress.load(Ordering::Relaxed);
        // Diagnostics must not add an unbounded spin to the owner path.
        // Dropped markers are permitted; every visible word remains coherent.
        for _ in 0..8 {
            let revision = ((previous >> 32) as u32).wrapping_add(1);
            let next = ((revision as u64) << 32) | ((outcome as u64) << 16)
                | ((op as u8 as u64) << 8) | stage as u64;
            match self.progress.compare_exchange_weak(previous, next, Ordering::Release, Ordering::Relaxed) {
                Ok(_) => return,
                Err(actual) => previous = actual,
            }
        }
    }
    /// Boundary publication authenticates independently and never waits. All
    /// cached diagnostic reads are excluded, including PROGRESS itself.
    pub fn progress_boundary(&self, p: &Arc<Process>, h: u32, op: u64, epoch: u64, index: u64, stage: u8, outcome: u16) {
        if !matches!(op, abi::BEGIN | abi::CHECK | abi::TOPOLOGY | abi::PASSIVE1) { return; }
        if Self::progress_principal(p).is_err() { return; }
        let Some(t) = p.handles.try_lock() else { return; };
        let Ok(r) = t.get(h).and_then(|e| Self::resource(e, rights::READ)) else { return; };
        let Ok(bound) = self.progress_binding(p, h, &r) else { return; };
        if !bound {
            if op != abi::BEGIN || epoch != 0 || index != 0 { return; }
            let Ok(entry) = t.get(h) else { return; };
            if entry.rights & (rights::READ | rights::WRITE) != (rights::READ | rights::WRITE) { return; }
            match self.diagnostic_owner(p, h, &r) {
                Ok(true) => {},
                Ok(false) => {
                    if self.diagnostic_started.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() { return; }
                    // Only the elected writer calls Once, so publication never
                    // waits on another writer. Arc clones allocate no memory.
                    self.diagnostic_binding.call_once(|| DiagnosticBinding { process: p.clone(), resource: r.clone(), slot: h });
                },
                Err(_) => return,
            }
        }
        self.publish_progress(op, stage, outcome);
    }
    pub fn request(
        &self,
        p: &Arc<Process>,
        h: u32,
        op: u64,
        epoch: u64,
        arg: u64,
        index: u64,
        floor: u64,
    ) -> Result<u64, Error> {
        if op == abi::PROGRESS || op == abi::PROGRESS_LOG {
            if index != 0 || floor != 0 || (op == abi::PROGRESS && arg != 0) { return Err(Error::InvalidArgs); }
            if op == abi::PROGRESS_LOG && epoch != abi::EPOCH { return Err(Error::AccessDenied); }
            return self.progress_snapshot(p, h, epoch);
        }
        self.progress_boundary(p, h, op, epoch, index, abi::PROGRESS_CONTROLLER_ENTRY, abi::PROGRESS_PENDING);
        let result = self.request_inner(p, h, op, epoch, arg, index, floor);
        self.progress_boundary(p, h, op, epoch, index, abi::PROGRESS_CONTROLLER_RETURN,
            result.map_or_else(|error| error as i64 as u16, |_| abi::PROGRESS_SUCCESS));
        result
    }
    fn request_inner(
        &self,
        p: &Arc<Process>,
        h: u32,
        op: u64,
        epoch: u64,
        arg: u64,
        index: u64,
        floor: u64,
    ) -> Result<u64, Error> {
        if op != abi::BEGIN && op != abi::TOPOLOGY && op != abi::PASSIVE1 && floor != 0 {
            return Err(Error::InvalidArgs);
        }
        // The current syscall principal, never a caller-supplied Process tag.
        if !crate::sched::try_current_process().is_some_and(|current| Arc::ptr_eq(&current, p)) {
            return Err(Error::AccessDenied);
        }
        if op == abi::BEGIN {
            if epoch != 0 || index != 0 {
                return Err(Error::InvalidArgs);
            }
            if p.is_dying() {
                return Err(Error::PeerClosed);
            }
            {
                let mut t = p.handles.lock();
                let e = t.get_mut(h)?;
                let resource = Self::resource(e, rights::READ | rights::WRITE)?;
                self.started
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .map_err(|_| Error::Busy)?;
                // No duplication right was ever issued. Strip transfer before
                // publication; slot removal after this point cancels admission.
                e.rights &= !rights::TRANSFER;
                self.binding.call_once(|| Binding {
                    process: p.clone(),
                    resource,
                    slot: h,
                    deadline: arg,
                });
            }
            if self.lost.load(Ordering::Acquire) {
                return Err(Error::PeerClosed);
            }
            self.publish_progress(op, abi::PROGRESS_CLAIM_ENTRY, abi::PROGRESS_PENDING);
            let result =
                ColdDenyOnlyV1::consume_cancellable(self.group, p, SCOPE, arg, &self.lost, floor);
            self.publish_progress(op, abi::PROGRESS_CLAIM_RETURN,
                result.as_ref().map_or_else(|error| *error as i64 as u16, |_| abi::PROGRESS_SUCCESS));
            let view = match result {
                Ok(v) => v,
                Err(e) => return Err(e),
            };
            if self.lost.load(Ordering::Acquire) || p.is_dying() {
                view.close_for(p);
                return Err(Error::PeerClosed);
            }
            // Copy the successful policy's last checked sample; no fresh
            // clock history, deadline rebase or additional hardware access.
            let watermark = self.group.cached_info(p, 8)?;
            *self.view.lock() = Some(view);
            // Repair a close racing the publication above; no hardware access.
            if self.lost.load(Ordering::Acquire) || p.is_dying() {
                self.group.cold_handle_lost(p);
                return Err(Error::PeerClosed);
            }
            return Ok(watermark);
        }
        let b = self.lookup(
            p,
            h,
            if op == abi::CHECK || op == abi::TOPOLOGY || op == abi::PASSIVE1 {
                rights::WRITE
            } else {
                rights::READ
            },
        )?;
        if epoch != abi::EPOCH {
            return Err(Error::AccessDenied);
        }
        match op {
            abi::CHECK => {
                if arg != 0 || index != 0 {
                    return Err(Error::InvalidArgs);
                }
                if self.lost.load(Ordering::Acquire) {
                    return Err(Error::AccessDenied);
                }
                let view = self.view.lock();
                view.as_ref().ok_or(Error::AccessDenied)?.check(p)
            }
            abi::TOPOLOGY => {
                if arg != 0 || index != 0 { return Err(Error::InvalidArgs); }
                if self.lost.load(Ordering::Acquire) { return Err(Error::AccessDenied); }
                let view = self.view.lock();
                view.as_ref().ok_or(Error::AccessDenied)?.topology(p, floor)
            }
            abi::PASSIVE1=>{
                if arg!=0||index!=0{return Err(Error::InvalidArgs)}
                if self.lost.load(Ordering::Acquire){return Err(Error::AccessDenied)}
                let view=self.view.lock();
                view.as_ref().ok_or(Error::AccessDenied)?.passive1(p,floor)
            }
            abi::PASSIVE_WORD=>{
                if arg!=0{return Err(Error::InvalidArgs)}
                self.group.cached_passive_word(p,index)
            }
            abi::TOPOLOGY_WORD => {
                if arg != 0 { return Err(Error::InvalidArgs); }
                self.group.cached_topology_word(p, index)
            }
            abi::INFO => {
                if arg != 0 {
                    return Err(Error::InvalidArgs);
                }
                if index == 3 {
                    Ok(b.deadline)
                } else {
                    self.group.cached_info(p, index)
                }
            }
            abi::WORD => self.group.cached_word(p, arg, index),
            abi::FAULT => {
                if arg != 0 {
                    return Err(Error::InvalidArgs);
                }
                self.group.cached_fault(p, index)
            }
            _ => Err(Error::InvalidArgs),
        }
    }
    pub fn handle_closed(&self, p: &Process, h: u32, e: &Entry) {
        let Object::Resource(r) = &e.object else {
            return;
        };
        if self.binding.get().is_some_and(|b| {
            core::ptr::eq(p, &*b.process) && Arc::ptr_eq(r, &b.resource) && h == b.slot
        }) {
            self.lost.store(true, Ordering::Release);
            self.group.cold_handle_lost(p);
        }
        // An unconsumed factory owns no hardware. Dropping its unique last
        // transferable slot destroys that authority without disturbing legacy.
    }
}
