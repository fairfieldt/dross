// SPDX-License-Identifier: GPL-2.0-only
//! One permanent exact Process/resource/slot incarnation. No device work under
//! handle/binding locks, no allocation/usercopy in Gate, no reset or wake receipt.
use super::{
    admission::{Admission, Key, Lease},
    core::{Engine, Epoch, Fault, FaultLatch, Io, IrqRecord, Principal},
};
use crate::{
    object::{Entry, Object},
    process::Process,
    resource::{Kind, Resource},
};
use alloc::sync::Arc;
use dross_abi::{Error, rights, sio_admac_deny as abi};
use spin::Mutex;
// Process.dying is published before the loss callbacks. Earlier callbacks
// may wait elsewhere; per-raw-action checks must not wait for the SIO hook.
struct LiveIo<'a, A> {
    inner: &'a mut A,
    process: &'a Process,
    latch: &'a FaultLatch,
}
impl<A: Io> LiveIo<'_, A> {
    fn live(&self) -> Result<(), ()> {
        if self.process.is_dying() {
            self.latch.close();
            Err(())
        } else {
            Ok(())
        }
    }
}
impl<A: Io> Io for LiveIo<'_, A> {
    fn observe_fault(&mut self) { self.inner.observe_fault(); }
    fn now(&mut self) -> u64 {
        let _ = self.live();
        self.inner.now()
    }
    fn read(&mut self, r: super::core::Read) -> Result<u32, ()> {
        self.live()?;
        let result = self.inner.read(r);
        self.live()?;
        result
    }
    fn store(&mut self, s: super::core::Store) -> Result<(), ()> {
        self.live()?;
        let result = self.inner.store(s);
        self.live()?;
        result
    }
    fn barrier(&mut self, b: super::core::Barrier) -> Result<(), ()> {
        self.live()?;
        let result = self.inner.barrier(b);
        self.live()?;
        result
    }
}
#[derive(Clone)]
pub(super) struct Binding {
    pub(super) process: Arc<Process>,
    pub(super) resource: Arc<Resource>,
    pub(super) key: Key,
}
pub struct Controller<A> {
    pub(super) admission: Admission,
    pub(super) binding: Mutex<Option<Binding>>,
    pub(super) gate: Mutex<(Engine, A)>,
    pub(super) latch: &'static FaultLatch,
}
impl<A: Io> Controller<A> {
    pub fn new(io: A, latch: &'static FaultLatch) -> Self {
        Self {
            admission: Admission::new(),
            binding: Mutex::new(None),
            gate: Mutex::new((Engine::new(), io)),
            latch,
        }
    }
    pub fn home() -> Result<(), Error> {
        if crate::cpu::index() == 0 {
            Ok(())
        } else {
            Err(Error::AccessDenied)
        }
    }
    fn checked_entry(e: &Entry, need: u32) -> Result<Arc<Resource>, Error> {
        if e.rights & need != need {
            return Err(Error::AccessDenied);
        }
        let Object::Resource(r) = &e.object else {
            return Err(Error::WrongType);
        };
        if r.kind != Kind::SioAdmacDeny {
            return Err(Error::WrongType);
        }
        if r.sio_admac_deny_scope()? != abi::SCOPE {
            return Err(Error::AccessDenied);
        }
        Ok(r.clone())
    }
    fn claim(&self, p: &Arc<Process>, h: u32) -> Result<u64, Error> {
        Self::home()?;
        if p.is_dying() {
            return Err(Error::PeerClosed);
        }
        let (claim, key) = {
            let mut handles = p.handles.lock();
            let e = handles.get_mut(h)?;
            let resource = Self::checked_entry(e, rights::WRITE)?;
            let key = Key {
                lease: abi::SCOPE,
                principal: Arc::as_ptr(p) as u64,
                resource: Arc::as_ptr(&resource) as u64,
                slot: h,
            };
            #[cfg(test)]
            let claim = self
                .admission
                .begin_claim_fixture(key, || crate::fixture::point(1, p, h))
                .map_err(map_error)?;
            #[cfg(not(test))]
            let claim = self.admission.begin_claim(key).map_err(map_error)?;
            e.rights &= !rights::TRANSFER;
            *self.binding.lock() = Some(Binding {
                process: p.clone(),
                resource,
                key,
            });
            (claim, key)
        };
        #[cfg(test)]
        crate::fixture::point(2, p, h);
        let result = {
            let mut gate = self.gate.try_lock().ok_or(Error::Busy)?;
            let (state, io) = &mut *gate;
            io.observe_fault();
            if self.latch.pending() || self.latch.closed() {
                self.admission.mark_lost(key);
                Err(Fault::Irq)
            } else {
                self.admission
                    .prepare(claim, state, io, || p.is_dying())
                    .map(|l| l.epoch.raw())
            }
        };
        #[cfg(test)]
        crate::fixture::point(4, p, h);
        // Remote loss just before Gate unlock sees try_lock fail; after unlock
        // it can close immediately. This tail suppresses the raced receipt.
        if self.latch.closed() || p.is_dying() {
            self.close_key(key);
            return Err(Error::PeerClosed);
        }
        if self.latch.pending() {
            return Err(Error::Busy);
        }
        result.map_err(map_error)
    }
    pub(super) fn lookup(&self, p: &Arc<Process>, h: u32, need: u32) -> Result<Binding, Error> {
        let resource = {
            let handles = p.handles.lock();
            Self::checked_entry(handles.get(h)?, need)?
        };
        let bound = self.binding.lock();
        let b = bound.as_ref().ok_or(Error::AccessDenied)?;
        if !Arc::ptr_eq(p, &b.process) || !Arc::ptr_eq(&resource, &b.resource) || h != b.key.slot {
            return Err(Error::AccessDenied);
        }
        Ok(b.clone())
    }
    pub fn request(&self, p: &Arc<Process>, h: u32, op: u64, epoch: u64) -> Result<u64, Error> {
        Self::home()?;
        if op == abi::CLAIM {
            return if epoch == 0 {
                self.claim(p, h)
            } else {
                Err(Error::InvalidArgs)
            };
        }
        if op != abi::ADVANCE {
            return Err(Error::InvalidArgs);
        }
        let b = self.lookup(p, h, rights::WRITE)?;
        let epoch = Epoch::from_wire(epoch).ok_or(Error::AccessDenied)?;
        let lease = Lease { key: b.key, epoch };
        #[cfg(test)]
        crate::fixture::point(3, p, h);
        let result = {
            let mut gate = self.gate.try_lock().ok_or(Error::Busy)?;
            let (state, io) = &mut *gate;
            let result = self.admission.run_live(
                lease,
                state,
                io,
                || p.is_dying(),
                |state, io| {
                    let mut live = LiveIo {
                        inner: io,
                        process: p,
                        latch: self.latch,
                    };
                    state
                        .advance(
                            Principal {
                                process: b.key.principal,
                                incarnation: b.key.resource,
                            },
                            epoch,
                            &mut live,
                            &self.latch,
                        )
                        .map(|phase| phase as u64)
                },
            );
            io.observe_fault();
            result
        };
        #[cfg(test)]
        crate::fixture::point(4, p, h);
        if self.latch.closed() || p.is_dying() {
            self.close_key(b.key);
            return Err(Error::PeerClosed);
        }
        if self.latch.pending() {
            return Err(Error::Busy);
        }
        result.map_err(map_error)
    }
    pub fn query(&self, p: &Arc<Process>, h: u32, epoch: u64) -> Result<abi::Snapshot, Error> {
        Self::home()?;
        let b = self.lookup(p, h, rights::READ)?;
        if epoch == 0 || self.admission.published_epoch(b.key) != Some(epoch) {
            return Err(Error::AccessDenied);
        }
        let mut gate = self.gate.try_lock().ok_or(Error::Busy)?;
        let state = &gate.0;
        let mut s = abi::Snapshot::default();
        s.version = abi::VERSION;
        s.scope = abi::SCOPE;
        s.epoch = epoch;
        s.phase = state.phase() as u64;
        s.error = state.fault().map_or(0, |f| f as u64 + 1);
        (s.started_ns, s.last_ns, s.deadline_ns) = state.times();
        s.attempted_store = state.attempted_store() as u64;
        s.before = *state.before();
        s.observed = *state.observed();
        gate.1.observe_fault();
        if self.latch.closed() || p.is_dying() {
            s.phase = super::core::Phase::FaultRetained as u64;
            if s.error == 0 {
                s.error = Fault::OwnerLost as u64 + 1;
            }
        }
        if self.latch.pending() {
            s.phase = super::core::Phase::FaultRetained as u64;
            if s.error == 0 {
                s.error = Fault::Irq as u64 + 1;
            }
        }
        if let Some((record, duplicate)) = self.latch.receipt() {
            s.irq_source = record.source as u64;
            s.irq_at_ns = record.at_ns;
            s.irq_seen = 1;
            s.irq_duplicate = duplicate as u64;
        }
        // IRQ receipt deliberately contains no unsafely sampled DART error or
        // address. The shared fault is latched without any device access.
        Ok(s)
    }
    fn close_key(&self, key: Key) {
        if !self.admission.mark_lost(key) {
            return;
        }
        self.latch.close();
        // No remote CPU or interrupted IRQ spins on the device Gate. Core tick
        // sees this permanent cancellation before/after each raw guard read.
        if let Some(mut gate) = self.gate.try_lock() {
            let (state, io) = &mut *gate;
            let _ = self.admission.close_under_gate(key, state, io);
        }
    }
    pub fn handle_closed(&self, p: &Process, h: u32, e: &Entry) {
        let Object::Resource(r) = &e.object else {
            return;
        };
        let b = self
            .binding
            .lock()
            .as_ref()
            .filter(|b| {
                core::ptr::eq(p, &*b.process) && Arc::ptr_eq(r, &b.resource) && h == b.key.slot
            })
            .cloned();
        if let Some(b) = b {
            self.close_key(b.key)
        }
    }
    pub fn process_dying(&self, p: &Process) {
        let b = self
            .binding
            .lock()
            .as_ref()
            .filter(|b| core::ptr::eq(p, &*b.process))
            .cloned();
        if let Some(b) = b {
            self.close_key(b.key)
        }
        // RESERVING before binding publication is caught by the permanent exact
        // Process.dying Acquire load in prepare; hooks never clear that flag.
    }
    pub fn fault(&self, source: u32, at_ns: u64) {
        // Valid even before CLAIM. AIC acknowledged/masked the event first.
        // No lock, MMIO, ERROR ack, allocation, logging, or unmask occurs here.
        self.latch.record(IrqRecord {
            at_ns,
            source,
            error: 0,
            address_lo: 0,
            address_hi: 0,
        });
    }
}
fn map_error(f: Fault) -> Error {
    match f {
        Fault::Binding => Error::AccessDenied,
        Fault::Busy => Error::Busy,
        Fault::Clock | Fault::Deadline => Error::TimedOut,
        Fault::OwnerLost => Error::PeerClosed,
        _ => Error::Busy,
    }
}
