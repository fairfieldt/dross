// SPDX-License-Identifier: GPL-2.0-only
//! One fixed PAS13 lifecycle. Discovery and MMIO observations never establish
//! power/recovery ownership. The provider requires the admitted finite guard.
#[path = "qcom_pas_model.rs"]
mod model;
use super::qcom_scm::Engine;
use crate::{
    memory::Memory,
    resource::{Kind, Resource},
};
use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU8, Ordering};
use dross_abi::{Error, io};
use qcom_mdt::{
    Plan, Region,
    scm::{Outcome, Request, Response, State},
};
use spin::Mutex;
pub(super) const AUTHORITY: u64 = 13;
const SESSION_NS: u64 = 2_000_000_000;
const FRESH: u8 = 0;
const PREPARING: u8 = 1;
const RUNNING: u8 = 2;
const AUTHENTICATED: u8 = 3;
const QUARANTINED: u8 = 4;
static SLOT: AtomicU8 = AtomicU8::new(FRESH);
static DESCRIPTOR: Mutex<Option<Descriptor>> = Mutex::new(None);
static PROVIDER: Mutex<Option<fn() -> Result<Qualification, Error>>> = Mutex::new(None);
static RETAINED: Mutex<Option<Arc<PinnedSession>>> = Mutex::new(None);
struct Descriptor {
    _private: (),
}
/// # Safety
/// Implemented only by a kernel broker's actual acknowledged, exclusive GPU
/// power-ownership lease. It must retain its epoch/rails/clocks across all SMC
/// continuations, staging and authenticated CP startup. Reading registers or
/// holding a cold Physical resource alone cannot implement this proof.
pub(super) unsafe trait AcknowledgedGpuPower: Send {
    fn verify_epoch(&self) -> Result<(), Error>;
}
/// # Safety
/// Owns a physically accepted watchdog/recovery route and its live armed owner.
/// It must cover one synchronous, potentially stuck SMC without a CPU/IRQ pet
/// loop. Dropping an unissued guard releases only that reference safely; issued
/// sessions retain the guard until reset. This is not RecoveryPermit, whose
/// purpose is first physical qualification rather than an accepted recovery.
pub(super) unsafe trait QualifiedWatchdogRecovery: Send {
    fn verify_deadline(&self, now: u64, deadline: u64) -> Result<(), Error>;
    /// Only after definitive PAS13 AuthAndReset success: explicitly disarm
    /// the finite watchdog or transfer it to the live platform runtime owner.
    /// Failure keeps recovery armed/uncertain; Drop never performs this action.
    fn complete_after_definitive_auth(&mut self) -> Result<(), Error>;
}
pub(super) struct Qualification {
    power: Box<dyn AcknowledgedGpuPower>,
    watchdog: Box<dyn QualifiedWatchdogRecovery>,
}
impl Qualification {
    pub(super) fn from_owners(
        power: Box<dyn AcknowledgedGpuPower>,
        watchdog: Box<dyn QualifiedWatchdogRecovery>,
    ) -> Self {
        Self { power, watchdog }
    }
    fn verify(&self, deadline: u64) -> Result<(), Error> {
        self.power.verify_epoch()?;
        self.watchdog
            .verify_deadline(crate::time::now_ns(), deadline)
    }
    fn complete_after_definitive_auth(&mut self) -> Result<(), Error> {
        self.power.verify_epoch()?;
        self.watchdog.complete_after_definitive_auth()
    }
}
/// # Safety
/// Only the platform coordinator may install this after physical WDT recovery
/// acceptance AND the broker's ownership-acknowledgement lifecycle are wired.
/// No bootstrap parameter, userspace resource or register query installs it.
/// Installation is possible only from the admitted finite watchdog owner.
pub(super) unsafe fn install_qualified_provider(
    provider: fn() -> Result<Qualification, Error>,
) -> Result<(), Error> {
    if SLOT.load(Ordering::Acquire) != FRESH {
        return Err(Error::Busy);
    }
    let mut slot = PROVIDER.lock();
    if slot.is_some() {
        return Err(Error::Busy);
    }
    *slot = Some(provider);
    Ok(())
}
fn compatible(n: &fdt::node::FdtNode<'_, '_>, name: &str) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|s| s == name))
}
fn extent(n: &fdt::node::FdtNode<'_, '_>, base: u64, bytes: usize) -> bool {
    n.reg()
        .and_then(|mut r| r.next())
        .is_some_and(|r| r.starting_address as u64 == base && r.size == Some(bytes))
}
/// Descriptor admission performs no MMIO, SMC, staging or power assertion.
pub(super) fn admit(fdt: &fdt::Fdt<'_>) -> bool {
    if !fdt.root().compatible().all().any(|s| s == "qcom,sdm845") {
        return false;
    }
    let reservation = fdt.find_node("/reserved-memory").and_then(|p| {
        p.children().find(|n| {
            n.property("no-map").is_some()
                && extent(n, Region::GPU_ZAP.base, Region::GPU_ZAP.size as usize)
        })
    });
    let Some(reservation) = reservation else {
        return false;
    };
    let Some(phandle) = reservation.property("phandle").and_then(|p| p.as_usize()) else {
        return false;
    };
    let pil = fdt.all_nodes().any(|n| {
        compatible(&n, "qcom,pil-tz-generic")
            && n.property("qcom,pas-id").and_then(|p| p.as_usize()) == Some(13)
            && n.property("qcom,firmware-name")
                .is_some_and(|p| p.value == b"a630_zap\0")
            && n.property("memory-region").and_then(|p| p.as_usize()) == Some(phandle)
    });
    let gpu = fdt.all_nodes().any(|n| {
        compatible(&n, "qcom,kgsl-3d0")
            && extent(&n, 0x5000000, 0x40000)
            && n.property("qcom,chipid").and_then(|p| p.as_usize()) == Some(0x06030001)
    });
    let gmu = fdt
        .all_nodes()
        .any(|n| compatible(&n, "qcom,gpu-gmu") && extent(&n, 0x506a000, 0x30000));
    let clocks = fdt
        .all_nodes()
        .any(|n| compatible(&n, "qcom,gpucc-sdm845-v2") && extent(&n, 0x5090000, 0x9000));
    if !pil || !gpu || !gmu || !clocks {
        return false;
    }
    let mut descriptor = DESCRIPTOR.lock();
    if descriptor.is_none() {
        *descriptor = Some(Descriptor { _private: () });
    }
    true
}
struct Reservation {
    committed: bool,
}
impl Reservation {
    fn claim() -> Result<Self, Error> {
        SLOT.compare_exchange(FRESH, PREPARING, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Busy)?;
        Ok(Self { committed: false })
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.committed {
            SLOT.store(FRESH, Ordering::Release);
        }
    }
}
struct PinnedSession {
    _image: Arc<Memory>,
    metadata: Arc<Memory>,
    proof: Arc<Mutex<Qualification>>,
    plan: Plan,
    deadline: u64,
}
fn map_error(error: qcom_mdt::Error) -> Error {
    match error {
        qcom_mdt::Error::Busy => Error::Busy,
        qcom_mdt::Error::Deadline => Error::TimedOut,
        qcom_mdt::Error::Uncertain => Error::AccessDenied,
        _ => Error::InvalidArgs,
    }
}
struct Native<'a> {
    session: &'a PinnedSession,
    issued: bool,
    calls: u8,
    last_request: Option<Request>,
    last_state: Option<State>,
    last_response: Option<Response>,
    last_outcome: Option<Outcome>,
}
impl Native<'_> {
    fn diagnose(&self, error: Error) {
        // Called after execute returns, never between an SMC and its firmware
        // continuation. These are already-captured values; no extra accesses.
        let request = match self.last_request {
            None => "none", Some(Request::Probe64) => "Probe64",
            Some(Request::Supported) => "Supported", Some(Request::InitImage {..}) => "InitImage",
            Some(Request::MemSetup {..}) => "MemSetup", Some(Request::AuthAndReset) => "AuthAndReset",
            Some(Request::Shutdown) => "Shutdown",
        };
        crate::println!("qcom-pas: failed {error:?} calls={} last={request} state={:?} outcome={:?} issued={}",
            self.calls, self.last_state, self.last_outcome, self.issued);
        if let Some(r) = self.last_response {
            crate::println!("qcom-pas: returned A0={:016x} A1={:016x} A2={:016x} A3={:016x} A6={:016x}",
                r.a0, r.a1, r.a2, r.a3, r.a6);
        }
    }
    fn qualify(&self) -> Result<(), Error> {
        self.session.proof.lock().verify(self.session.deadline)?;
        // Actual acknowledged power ownership is prerequisite to these MMIO
        // checks. Nothing below is reachable from a cold resource handle alone.
        let read = |address: u64| {
            io::read32(crate::mem::map_mmio(address & !4095, 4096) + (address & 4095))
        };
        for address in [0x171004, 0x17100c] {
            if read(address) & 0x80000001 != 1 {
                return Err(Error::Busy);
            }
        }
        if read(0x5091540) & (1 << 31) == 0 {
            return Err(Error::Busy);
        }
        for address in [0x5091098, 0x509109c] {
            if read(address) & 0x80000001 != 1 {
                return Err(Error::Busy);
            }
        }
        // This handler is called after GMU boot/CP_ME_INIT, under GPU_SET OOB.
        if read(qcom_platform::adreno::addresses::CM3_SYSRESET) & 1 != 0 {
            return Err(Error::Busy);
        }
        Ok(())
    }
}
impl model::Operations for Native<'_> {
    fn call(&mut self, request: Request) -> Result<Outcome, Error> {
        self.calls = self.calls.saturating_add(1);
        self.last_request = Some(request);
        self.last_state = None;
        self.last_response = None;
        self.last_outcome = None;
        self.qualify()?;
        let now = crate::time::now_ns();
        let mut call = unsafe {
            Engine::begin(
                request,
                qcom_mdt::scm::GPU_PAS,
                self.session.metadata.clone(),
                self.session.proof.clone(),
                now,
                self.session.deadline,
            )
        }
        .map_err(map_error)?;
        loop {
            self.qualify()?;
            // Commit before entering secure world, not after it returns. A
            // stuck first SMC therefore retains all pins and closes the slot.
            let result = call.step(crate::time::now_ns());
            self.issued |= call.ever_issued();
            self.last_state = Some(call.state());
            self.last_response = call.last_response();
            self.last_outcome = call.outcome();
            match result.map_err(map_error)? {
                State::Complete | State::Rejected(_) | State::NeverIssuedDeadline => {
                    return call.outcome().ok_or(Error::AccessDenied);
                }
                State::Quarantined => return Err(Error::AccessDenied),
                _ => crate::sched::preemption_window(),
            }
        }
    }
    fn stage(&mut self, plan: &Plan) -> Result<(), Error> {
        self.qualify()?;
        // Only this parsed image footprint is touched; the remaining reserved
        // page is neither cleared nor used as a staging/identity-DMA fallback.
        let at = unsafe { crate::paging::map_pas13_staging(plan.footprint)? };
        unsafe {
            core::ptr::write_bytes(at as *mut u8, 0, plan.footprint as usize);
        }
        for segment in &plan.segments {
            let offset = segment
                .destination
                .checked_sub(Region::GPU_ZAP.base)
                .ok_or(Error::OutOfRange)?;
            unsafe {
                core::ptr::copy_nonoverlapping(
                    segment.data.as_ptr(),
                    (at + offset) as *mut u8,
                    segment.data.len(),
                );
            }
        }
        crate::dma_noncached::barrier();
        for segment in &plan.segments {
            let offset = segment.destination - Region::GPU_ZAP.base;
            for (i, want) in segment.data.iter().enumerate() {
                if unsafe { ((at + offset + i as u64) as *const u8).read_volatile() } != *want {
                    return Err(Error::AccessDenied);
                }
            }
        }
        Ok(())
    }
    fn complete_after_definitive_auth(&mut self) -> Result<(), Error> {
        self.session.proof.lock().complete_after_definitive_auth()
    }
}
/// Exact authority and immutable full OEM Memory only. Unsupported qualification
/// returns before slot mutation, allocation, MMIO, SMC or reserved-memory writes.
pub(crate) fn authenticate(authority: &Resource, image: Arc<Memory>) -> Result<(), Error> {
    if authority.kind != Kind::GpuZapAuth {
        return Err(Error::WrongType);
    }
    if authority.base != AUTHORITY || authority.size != 1 {
        return Err(Error::AccessDenied);
    }
    if !image.is_immutable() || image.writable() {
        return Err(Error::AccessDenied);
    }
    if DESCRIPTOR.lock().is_none() {
        crate::println!("qcom-pas: admission refused: fixed board/reservation descriptor unavailable");
        return Err(Error::NotSupported);
    }
    let provider = PROVIDER.lock().as_ref().copied().ok_or_else(|| {
        crate::println!("qcom-pas: admission refused: qualified finite-guard provider unavailable");
        Error::NotSupported
    })?;
    let mut reservation = Reservation::claim()?;
    if image.size() != (model::ELF_BYTES as u64).next_multiple_of(4096) {
        return Err(Error::InvalidArgs);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(model::ELF_BYTES)
        .map_err(|_| Error::NoMemory)?;
    bytes.resize(model::ELF_BYTES, 0);
    image.read(0, &mut bytes)?;
    let plan = model::validate_elf(&bytes)?;
    let metadata = Arc::new(Memory::dma_noncached(model::METADATA_ALLOCATION)?);
    metadata.write(0, &plan.metadata)?;
    let address = metadata
        .dma_noncached_physical()
        .ok_or(Error::AccessDenied)?;
    let proof = Arc::new(Mutex::new(provider().map_err(|error| {
        crate::println!("qcom-pas: acknowledged power/live guard qualification refused {error:?}");
        error
    })?));
    let deadline = crate::time::now_ns()
        .checked_add(SESSION_NS)
        .ok_or(Error::OutOfRange)?;
    let session = Arc::new(PinnedSession {
        _image: image,
        metadata,
        proof,
        plan,
        deadline,
    });
    // Pin before publishing the first metadata address to secure world. Pins
    // remain even after definitive per-call completions and successful auth.
    let mut native = Native {
        session: &session,
        issued: false,
        calls: 0,
        last_request: None,
        last_state: None,
        last_response: None,
        last_outcome: None,
    };
    *RETAINED.lock() = Some(session.clone());
    SLOT.store(RUNNING, Ordering::Release);
    let result = model::execute(&mut native, &session.plan, address);
    if let Err(error) = result {
        native.diagnose(error);
    }
    let issued = native.issued;
    if issued {
        reservation.committed = true;
        SLOT.store(
            if result.is_ok() {
                AUTHENTICATED
            } else {
                QUARANTINED
            },
            Ordering::Release,
        );
    } else {
        RETAINED.lock().take();
    }
    result
}

#[cfg(test)]
pub(super) fn test_admit_descriptor() {
    *DESCRIPTOR.lock() = Some(Descriptor { _private: () });
}
#[cfg(test)]
pub(super) fn test_slot_is_fresh() -> bool {
    SLOT.load(Ordering::Acquire) == FRESH
}
