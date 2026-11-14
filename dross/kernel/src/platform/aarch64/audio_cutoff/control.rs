// SPDX-License-Identifier: GPL-2.0-or-later
//! Actual capability/lifecycle wrappers. No IPC, usercopy or pre-existing lock
//! is held at the Gate. Strong identities are retained for the current lease;
//! a protected lease whose owner is gone and whose cut is proven low retires,
//! so a restarted owner holding the same capsule can claim the next one.
use super::{
    admission::{Admission, EpochControl, Key, Lease},
    core::{self, Actuator, Core, Epoch, Error},
    gate::{Entry, Gate},
    low::{Low, LowActuator},
};
use crate::{
    object::{Entry as HandleEntry, Object},
    process::Process,
    resource::{Kind, Resource},
};
use ::core::sync::atomic::{AtomicU64, Ordering};
use alloc::sync::Arc;
use dross_abi::{Error as AbiError, audio_cutoff as abi, rights};
use spin::Mutex;

pub enum Mode {
    Low(Low),
    Protected(Core),
}
impl<A: LowActuator> EpochControl<A> for Mode {
    fn prepare_epoch(&mut self, owner: u64, io: &mut A) -> Result<Epoch, Error> {
        match self {
            Self::Low(s) => s.prepare_epoch(owner, io),
            Self::Protected(s) => s.prepare_epoch(owner, io),
        }
    }
    fn owner_lost(&mut self, owner: u64, e: Epoch, io: &mut A) -> Result<bool, Error> {
        match self {
            Self::Low(s) => s.owner_lost(owner, e, io),
            Self::Protected(s) => s.owner_lost(owner, e, io),
        }
    }
}
impl Mode {
    /// The protected lease is closed, no pin, clock or timer fault was ever
    /// recorded (an owner's late or bad feedback is not one: its cut completed),
    /// and AP88 reads low now. Low-check leases stay single-use.
    fn retirable(&self, io: &mut impl LowActuator) -> bool {
        match self {
            Self::Low(_) => false,
            Self::Protected(s) => {
                matches!(s.phase(), core::Phase::Closed(_))
                    && s.fault().is_none_or(core::protocol_only)
                    && io.read_latch() == Ok(false)
            }
        }
    }
    fn deadline(&self) -> Option<u64> {
        match self {
            Self::Low(s) => s.deadline(),
            Self::Protected(s) => s.deadline(),
        }
    }
    fn action(
        &mut self,
        op: u64,
        owner: u64,
        epoch: Epoch,
        feedback: Option<abi::Feedback>,
        io: &mut impl LowActuator,
    ) -> Result<u64, Error> {
        match (self, op) {
            (Self::Low(s), abi::LOW_CHECK) => s.arm(epoch, io),
            (Self::Low(s), abi::REVOKE) => s.revoke(io),
            (Self::Protected(s), abi::BEGIN_MUTED_INIT) => s
                .begin_muted_init(owner, epoch, io)
                .and_then(|r| r.deadline_ns.ok_or(Error::Timer)),
            (Self::Protected(s), abi::RENEW) => {
                let f = feedback.ok_or(Error::Feedback)?;
                if f.gain_mask > 15 {
                    return Err(Error::Feedback);
                }
                s.renew(
                    owner,
                    epoch,
                    core::Feedback {
                        sequence: f.sequence,
                        command_serial: f.command_serial,
                        started_ns: f.started_ns,
                        completed_ns: f.completed_ns,
                        gains_observed_ns: f.gains_observed_ns,
                        gain_mask: f.gain_mask as u8,
                    },
                    io,
                )
                .and_then(|r| r.deadline_ns.ok_or(Error::Timer))
            }
            (Self::Protected(s), abi::REVOKE) => {
                s.revoke(owner, epoch, io).map(|r| r.observed_ns)
            }
            _ => Err(Error::Unqualified),
        }
    }
    fn timer(&mut self, io: &mut impl LowActuator, entry: Entry, irq_entry_ns: u64) {
        match self {
            Self::Low(s) => {
                let _ = s.timer(io, entry, irq_entry_ns);
            }
            Self::Protected(s) => {
                let _ = s.timer_irq(io);
            }
        }
    }
    fn snapshot(&self, io: &impl LowActuator) -> abi::Snapshot {
        match self {
            Self::Low(s) => s.snapshot(io),
            Self::Protected(s) => {
                let mut r = abi::Snapshot::default();
                r.version = abi::VERSION;
                r.armed_deadline_ns = s.deadline().unwrap_or(0);
                r.phase = match s.phase() {
                    core::Phase::Cold => 0,
                    core::Phase::Prepared => 1,
                    core::Phase::MutedInit => 2,
                    core::Phase::Protected => 6,
                    core::Phase::Closed(_) => 4,
                    core::Phase::Fault => 5,
                };
                r.error = s.fault().map_or(0, super::low::error_code);
                (r.low_writes, r.high_writes) = io.counts();
                r.armed_ns = s.init_high_ns();
                if let Some(c) = s.last_cut() {
                    r.last_deadline_ns = c.deadline_ns.unwrap_or(0);
                    r.low_started_ns = c.started_ns;
                    r.low_completed_ns = c.observed_ns;
                    // reserved[0]: 1 expired, 2 owner lost, 3 revoke, 4 reset, 5 fault.
                    r.reserved[0] = match c.reason {
                        core::Reason::Expired => 1,
                        core::Reason::OwnerLost => 2,
                        core::Reason::Revoke => 3,
                        core::Reason::Reset => 4,
                        core::Reason::Fault => 5,
                    };
                }
                r
            }
        }
    }
}
#[derive(Clone)]
struct Binding {
    process: Arc<Process>,
    resource: Arc<Resource>,
    key: Key,
}
pub struct Controller<A> {
    scope: u64,
    flags: u64,
    admission: Admission,
    binding: Mutex<Option<Binding>>,
    gate: Gate<Mode, A>,
    armed: AtomicU64,
}
impl<A: LowActuator> Controller<A> {
    pub fn new(scope: u64, flags: u64, mode: Mode, io: A) -> Self {
        Self {
            scope,
            flags,
            admission: Admission::new(),
            binding: Mutex::new(None),
            gate: Gate::new(mode, io),
            armed: AtomicU64::new(0),
        }
    }
    fn home() -> Result<(), AbiError> {
        if crate::cpu::index() != 0 {
            Err(AbiError::AccessDenied)
        } else {
            Ok(())
        }
    }
    fn checked_entry(&self, e: &HandleEntry, need: u32) -> Result<Arc<Resource>, AbiError> {
        if e.rights & need != need {
            return Err(AbiError::AccessDenied);
        }
        let Object::Resource(r) = &e.object else {
            return Err(AbiError::WrongType);
        };
        if r.kind != Kind::AudioCutoff {
            return Err(AbiError::WrongType);
        }
        if r.audio_cutoff_scope()? != self.scope {
            return Err(AbiError::AccessDenied);
        }
        Ok(r.clone())
    }
    fn claim(&self, p: &Arc<Process>, h: u32) -> Result<u64, AbiError> {
        Self::home()?;
        if p.is_dying() {
            return Err(AbiError::PeerClosed);
        }
        let claim = {
            let mut table = p.handles.lock();
            let e = table.get_mut(h)?;
            let resource = self.checked_entry(e, rights::WRITE)?;
            let key = Key {
                lease: self.scope,
                principal: Arc::as_ptr(p) as u64,
                resource: Arc::as_ptr(&resource) as u64,
                slot: h,
            };
            #[cfg(feature = "audio-cutoff-fixture")]
            let claim = self
                .admission
                .begin_claim_fixture(key, || {
                    super::fixture::point(self.scope, super::fixture::RESERVING, p, h)
                })
                .map_err(map_error)?;
            #[cfg(not(feature = "audio-cutoff-fixture"))]
            let claim = self.admission.begin_claim(key).map_err(map_error)?;
            // Authority can move to its owner; claim makes this exact slot
            // nontransferable and unduplicable. No MAP/DMA/IRQ rights exist.
            e.rights &= !(rights::TRANSFER | rights::DUPLICATE);
            let mut bound = self.binding.lock();
            debug_assert!(bound.is_none());
            *bound = Some(Binding {
                process: p.clone(),
                resource,
                key,
            });
            claim
        };
        #[cfg(feature = "audio-cutoff-fixture")]
        super::fixture::point(self.scope, super::fixture::CLAIM_PUBLISHED, p, h);
        // Kill/close can complete in the gap above. The permanent tombstone and
        // Process.dying Acquire read forbid publication of a live stale lease.
        self.locked(|state, io, _| {
            self.admission
                .prepare(claim, state, io, || p.is_dying())
                .map(|l| l.epoch.raw())
        })
        .map_err(map_error)
    }
    fn lookup(&self, p: &Arc<Process>, h: u32, need: u32) -> Result<Binding, AbiError> {
        // Preserve handle->binding order. An Arc and tombstone cover removal
        // after this table check; neither lock crosses the Gate acquisition.
        let resource = {
            let table = p.handles.lock();
            self.checked_entry(table.get(h)?, need)?
        };
        let bound = self.binding.lock();
        let b = bound.as_ref().ok_or(AbiError::AccessDenied)?;
        if !Arc::ptr_eq(p, &b.process) || !Arc::ptr_eq(&resource, &b.resource) || h != b.key.slot {
            return Err(AbiError::AccessDenied);
        }
        Ok(b.clone())
    }
    pub fn request(
        &self,
        p: &Arc<Process>,
        h: u32,
        op: u64,
        epoch: u64,
        feedback: Option<abi::Feedback>,
    ) -> Result<u64, AbiError> {
        Self::home()?;
        if op == abi::CLAIM {
            return if epoch == 0 && feedback.is_none() {
                self.claim(p, h)
            } else {
                Err(AbiError::InvalidArgs)
            };
        }
        if !matches!(
            op,
            abi::BEGIN_MUTED_INIT | abi::RENEW | abi::REVOKE | abi::LOW_CHECK
        ) {
            return Err(AbiError::InvalidArgs);
        }
        let b = self.lookup(p, h, rights::WRITE)?;
        let lease = Lease {
            key: b.key,
            epoch: Epoch::from_untrusted_raw(epoch),
        };
        #[cfg(feature = "audio-cutoff-fixture")]
        super::fixture::point(self.scope, super::fixture::OP_VALIDATED, p, h);
        self.locked(|state, io, _| {
            self.admission.run_live(
                lease,
                state,
                io,
                || p.is_dying(),
                |state, io| state.action(op, b.key.lease, lease.epoch, feedback, io),
            )
        })
        .map_err(map_error)
    }
    pub fn query(&self, p: &Arc<Process>, h: u32, epoch: u64) -> Result<abi::Snapshot, AbiError> {
        Self::home()?;
        let b = self.lookup(p, h, rights::READ)?;
        if epoch == 0 || epoch != self.epoch_for(b.key) {
            return Err(AbiError::AccessDenied);
        }
        let mut s = self.locked(|state, io, _| state.snapshot(io));
        s.scope = self.scope;
        s.epoch = epoch;
        s.flags = self.flags;
        self.gate.metrics(&mut s);
        Ok(s)
    }
    fn epoch_for(&self, key: Key) -> u64 {
        self.admission.published_epoch(key).unwrap_or(0)
    }
    fn close_key(&self, key: Key) -> Result<(), AbiError> {
        self.admission.mark_lost(key);
        #[cfg(feature = "audio-cutoff-fixture")]
        super::fixture::loss_marked(key);
        let retired = self
            .locked(|state, io, _| {
                self.admission
                    .close_under_gate(key, state, io)
                    .map(|_| state.retirable(io) && self.admission.retire(key))
            })
            .map_err(map_error)?;
        if retired {
            // Drop the old identities outside the Gate and binding lock.
            let old = {
                let mut bound = self.binding.lock();
                if bound.as_ref().is_some_and(|b| b.key == key) {
                    bound.take()
                } else {
                    None
                }
            };
            drop(old);
        }
        Ok(())
    }
    pub fn handle_closed(&self, p: &Process, h: u32, e: &HandleEntry) -> Result<(), AbiError> {
        let Object::Resource(r) = &e.object else {
            return Ok(());
        };
        // Clone before Gate so identity lifetimes and destruction stay outside.
        let b = {
            let lock = self.binding.lock();
            lock.as_ref()
                .filter(|b| {
                    ::core::ptr::eq(p, &*b.process)
                        && Arc::ptr_eq(r, &b.resource)
                        && h == b.key.slot
                })
                .cloned()
        };
        if let Some(b) = b {
            self.close_key(b.key)
        } else {
            Ok(())
        }
    }
    pub fn process_dying(&self, p: &Process) {
        let b = {
            let lock = self.binding.lock();
            lock.as_ref()
                .filter(|b| ::core::ptr::eq(p, &*b.process))
                .cloned()
        };
        if let Some(b) = b {
            // Even an unpublished Epoch takes the Gate; a delayed old callback
            // carries the exact retained object/principal/slot incarnation.
            self.admission.mark_principal_dying(b.key.principal);
            let _ = self.close_key(b.key);
        }
    }
    fn locked<T>(&self, call: impl FnOnce(&mut Mode, &mut A, Entry) -> T) -> T {
        self.gate.with_lock(|state, io, entry| {
            // Only CPU0 may re-arm its comparator. Remote close/death keeps
            // synchronous low authority and notifies this pending work on exit.
            if crate::cpu::index() == 0 {
                if let Some(stamp) = self.gate.take_pending() {
                    state.timer(io, entry, stamp);
                }
            }
            let result = call(state, io, entry);
            self.armed
                .store(state.deadline().unwrap_or(0), Ordering::Release);
            result
        })
    }
    pub fn armed(&self) -> bool {
        self.armed.load(Ordering::Acquire) != 0
    }
    pub fn timer(&self, irq_entry_ns: u64) {
        if crate::cpu::index() == 0 {
            self.gate
                .try_timer(irq_entry_ns, |state, io, entry, stamp| {
                    state.timer(io, entry, stamp);
                    self.armed
                        .store(state.deadline().unwrap_or(0), Ordering::Release);
                });
        }
    }
    pub fn service_pending(&self) {
        let stamp = self.gate.pending_entry();
        if stamp != 0 {
            self.timer(stamp)
        }
    }
    #[cfg(feature = "audio-cutoff-fixture")]
    pub fn fixture_snapshot(&self) -> abi::Snapshot {
        let mut s = self.locked(|state, io, _| state.snapshot(io));
        s.flags = self.flags;
        self.gate.metrics(&mut s);
        s
    }
}
fn map_error(e: Error) -> AbiError {
    match e {
        Error::Unqualified => AbiError::NotSupported,
        Error::Bounds | Error::Feedback => AbiError::InvalidArgs,
        Error::Owner | Error::Epoch | Error::Replay => AbiError::AccessDenied,
        Error::Closed => AbiError::PeerClosed,
        Error::Expired | Error::LateHigh | Error::LateCutoff => AbiError::TimedOut,
        Error::Exhausted => AbiError::NoResources,
        Error::Clock | Error::Hardware | Error::Timer => AbiError::Busy,
    }
}
