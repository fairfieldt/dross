// SPDX-License-Identifier: GPL-2.0-only
//! One kernel-owned APSS RSC and actual process/epoch-bound platform power leases.
//! No user process owns shared writable GCC/RSC/GPUCC. ACK owners and uncertain custody live until reset.
use crate::{
    memory::Memory,
    process::Process,
    resource::{Kind, Resource},
};
use alloc::{
    boxed::Box,
    sync::{Arc, Weak},
    vec,
    vec::Vec,
};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::{Error, io};
use qcom_platform::{
    self as common, Block, Registers,
    cmd_db::Database,
    coordinator::{Coordinator, Held, Profile, State},
    ledger::Ledger,
    rpmh::Layout,
    ufs::UfsPower,
    ufs_handoff::{Controller, Stopped, Stopper},
};
use spin::Mutex;

pub const UFS: u64 = 1;
pub const GPU: u64 = 2;
pub type LeaseArc = Arc<Lease>;
static QUARANTINED: AtomicBool = AtomicBool::new(false);
static ACQUISITION_GATE: common::publication::AdmissionGate =
    common::publication::AdmissionGate::new();
/// # Safety
/// This guard represents a physically accepted finite reset route, armed before any platform operation.
/// Completion must acknowledge a known healthy disarm; Drop must NEVER disarm an uncertain operation.
pub unsafe trait OperationGuard: Send {
    fn complete_after_healthy_publication(&mut self) -> Result<(), Error>;
}
pub type OperationGuardProvider = fn(u64) -> Result<Box<dyn OperationGuard>, Error>;
static GUARD_PROVIDER: Mutex<Option<OperationGuardProvider>> = Mutex::new(None);
/// # Safety
/// Install only after measured reset-route acceptance. Provider errors must retain any uncertain armed custody.
pub unsafe fn install_operation_guard_provider(
    provider: OperationGuardProvider,
) -> Result<(), Error> {
    let mut current = GUARD_PROVIDER.lock();
    if current.is_some() {
        return Err(Error::Busy);
    }
    *current = Some(provider);
    Ok(())
}
static ADMITTED: AtomicBool = AtomicBool::new(false);
static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);
struct Registration {
    snapshot: Arc<Memory>,
    bytes: u64,
    ufs: bool,
    gpu: bool,
}
struct Registry {
    registration: Option<Registration>,
    owner: Option<Owner>,
}
static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    registration: None,
    owner: None,
});

/// Metadata admission only; caller has validated exact stock GCC/RSC/controller FDT extents.
/// No MMIO is read here and no power-ready state is manufactured.
pub fn register(snapshot: Arc<Memory>, bytes: u64, ufs: bool, gpu: bool) -> Result<(), Error> {
    if bytes < 144 || bytes > 0x20000 || bytes % 4 != 0 || bytes > snapshot.size() {
        return Err(Error::InvalidArgs);
    }
    let mut registry = REGISTRY.lock();
    if registry.registration.is_some() {
        return Err(Error::Busy);
    }
    registry.registration = Some(Registration {
        snapshot,
        bytes,
        ufs,
        gpu,
    });
    ADMITTED.store(true, Ordering::Release);
    Ok(())
}

pub struct KernelRegisters;
impl KernelRegisters {
    fn address(block: Block, offset: u32, write: bool) -> common::Result<u64> {
        if offset % 4 != 0 {
            return Err(common::Error::Mapping);
        }
        match block {
            Block::Rsc if offset < 0x4000 => {
                Ok(crate::mem::map_mmio(0x179e0000, 0x4000) + offset as u64)
            }
            Block::Gcc => {
                let page = offset & !4095;
                if ![0, 0x44000, 0x52000, 0x71000, 0x77000, 0x82000, 0x8c000].contains(&page)
                    || write && page == 0
                {
                    return Err(common::Error::Mapping);
                }
                Ok(crate::mem::map_mmio(0x100000 + page as u64, 4096) + (offset - page) as u64)
            }
            _ => Err(common::Error::Mapping),
        }
    }
}
impl Registers for KernelRegisters {
    fn read(&self, b: Block, o: u32) -> common::Result<u32> {
        Ok(io::read32(Self::address(b, o, false)?))
    }
    fn write(&mut self, b: Block, o: u32, v: u32) -> common::Result<()> {
        io::write32(Self::address(b, o, true)?, v);
        Ok(())
    }
    fn now_us(&self) -> u64 {
        crate::time::now_ns() / 1000
    }
    fn pause(&mut self) {
        core::hint::spin_loop();
    }
}
struct UfsController;
impl Controller for UfsController {
    fn read(&self, o: u32) -> common::Result<u32> {
        if ![0, 8, 0x20, 0x30, 0x34, 0x58, 0x60, 0x78, 0x80].contains(&o) {
            return Err(common::Error::Mapping);
        }
        Ok(io::read32(crate::mem::map_mmio(0x1d84000, 4096) + o as u64))
    }
    fn stop_list(&mut self, o: u32) -> common::Result<()> {
        if o != 0x60 && o != 0x80 {
            return Err(common::Error::BadCommand);
        }
        io::write32(crate::mem::map_mmio(0x1d84000, 4096) + o as u64, 0);
        Ok(())
    }
    fn now_us(&self) -> u64 {
        crate::time::now_ns() / 1000
    }
    fn pause(&mut self) {
        core::hint::spin_loop();
    }
}
struct Owner {
    database: Vec<u8>,
    coordinator: Coordinator<KernelRegisters>,
    ufs: Option<UfsPower>,
    gpu: bool,
    host: UfsController,
    stopper: Stopper,
    leases: [Option<LeaseArc>; 2],
}
enum Receipt {
    Ufs(Held<Stopped>),
    Gpu(Held<super::qcom_gpu_power::GpuHeld>),
}
pub struct Lease {
    ready: common::publication::Publication,
    owner: Weak<Process>,
    epoch: u64,
    profile: u64,
    receipt: Receipt,
}
impl Lease {
    fn bound(&self, process: &Arc<Process>) -> Result<(), Error> {
        if self
            .owner
            .upgrade()
            .is_none_or(|owner| !Arc::ptr_eq(&owner, process))
        {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
    pub fn verify_gpu_owner(&self, process: &Arc<Process>) -> Result<(), Error> {
        self.bound(process)?;
        if self.profile != GPU {
            return Err(Error::WrongType);
        }
        with_existing_owner(|owner| {
            owner.verify(self)?;
            match &self.receipt {
                Receipt::Gpu(held) => held.receipt().verify_held(),
                _ => Err(Error::WrongType),
            }
        })
    }
}
fn common_error(e: common::Error) -> Error {
    match e {
        common::Error::Busy | common::Error::Poisoned | common::Error::HandoffChanged => {
            Error::Busy
        }
        common::Error::Timeout(..) | common::Error::ControllerTimeout(..) => Error::TimedOut,
        common::Error::BadCommand | common::Error::MalformedDb => Error::InvalidArgs,
        _ => Error::NotSupported,
    }
}
impl Owner {
    fn new(r: &Registration) -> Result<Self, Error> {
        let mut database = vec![0; r.bytes as usize];
        r.snapshot.read(0, &mut database)?;
        let db = Database::parse(&database).map_err(common_error)?;
        let ufs = if r.ufs {
            Some(UfsPower::prepare(&db).map_err(common_error)?)
        } else {
            None
        };
        let mut ledger = Ledger::new();
        if let Some(plan) = &ufs {
            plan.register_boot_policy(&db, &mut ledger)
                .map_err(common_error)?;
        }
        let gpu = if r.gpu {
            match common::adreno::Plan::prepare(&db) {
                Ok(plan) => {
                    plan.register_boot_policy(&db, &mut ledger)
                        .map_err(common_error)?;
                    true
                }
                Err(_) => false,
            }
        } else {
            false
        };
        let epoch = NEXT_EPOCH
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| v.checked_add(1))
            .map_err(|_| Error::NoResources)?;
        let coordinator = Coordinator::new(
            KernelRegisters,
            Layout {
                driver: 2,
                tcs_offset: 0xd00,
                active_first: 0,
                active_count: 2,
                total_count: 8,
            },
            ledger,
            epoch,
        )
        .map_err(common_error)?;
        Ok(Self {
            database,
            coordinator,
            ufs,
            gpu,
            host: UfsController,
            stopper: Stopper::new(),
            leases: [None, None],
        })
    }
    fn index(profile: u64) -> Result<usize, Error> {
        match profile {
            UFS => Ok(0),
            GPU => Ok(1),
            _ => Err(Error::NotSupported),
        }
    }
    fn state_profile(profile: u64) -> Result<Profile, Error> {
        match profile {
            UFS => Ok(Profile::Ufs),
            GPU => Ok(Profile::Adreno),
            _ => Err(Error::NotSupported),
        }
    }
    fn verify(&self, lease: &Lease) -> Result<(), Error> {
        let index = Self::index(lease.profile)?;
        if !lease.ready.ready()
            || QUARANTINED.load(Ordering::Acquire)
            || lease.epoch != self.coordinator.epoch()
            || self.coordinator.poisoned()
            || self.coordinator.state(Self::state_profile(lease.profile)?) != State::Held
            || !self.leases[index]
                .as_ref()
                .is_some_and(|active| core::ptr::eq(Arc::as_ptr(active), lease))
        {
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn acquire(&mut self, profile: u64, process: &Arc<Process>) -> Result<LeaseArc, Error> {
        let index = Self::index(profile)?;
        if let Some(lease) = &self.leases[index] {
            if lease.bound(process).is_err() {
                return Err(Error::Busy);
            }
            self.verify(lease)?;
            return Ok(lease.clone());
        }
        let receipt = match profile {
            UFS => {
                let plan = self.ufs.as_mut().ok_or(Error::NotSupported)?;
                // This read-only admission precedes every power mutation; never touch a cold/off bus.
                let admitted = self
                    .coordinator
                    .observe(|io| {
                        common::inventory::if_inherited_ufs_readable(io, || {
                            self.stopper.admit(&self.host)
                        })
                    })
                    .map_err(common_error)?
                    .ok_or(Error::Busy)?;
                let host = &mut self.host;
                let stopper = &mut self.stopper;
                // SAFETY: this kernel singleton owns the only writer, retains actual acknowledged power,
                // and has issued no device/DMA lease or rebind before the stop returns a private receipt.
                let held = unsafe {
                    self.coordinator.acquire(Profile::Ufs, |io, rsc| {
                        plan.hold(io, rsc)?;
                        if !plan.owned() {
                            return Err(common::Error::Poisoned);
                        }
                        stopper.stop(host, admitted)
                    })
                }
                .map_err(common_error)?;
                Receipt::Ufs(held)
            }
            GPU => {
                if !self.gpu {
                    return Err(Error::NotSupported);
                }
                let db = Database::parse(&self.database).map_err(common_error)?;
                let mut exact_error = None;
                // SAFETY: fixed source-qualified GPU adapter runs under the same exclusive ACK owner.
                let held = unsafe {
                    self.coordinator.acquire(Profile::Adreno, |io, rsc| {
                        super::qcom_gpu_power::acquire(io, rsc, &db).map_err(|e| {
                            exact_error = Some(e);
                            common::Error::Mapping
                        })
                    })
                };
                Receipt::Gpu(held.map_err(|e| exact_error.unwrap_or_else(|| common_error(e)))?)
            }
            _ => return Err(Error::NotSupported),
        };
        let lease = Arc::new(Lease {
            ready: common::publication::Publication::new(),
            owner: Arc::downgrade(process),
            epoch: self.coordinator.epoch(),
            profile,
            receipt,
        });
        self.leases[index] = Some(lease.clone());
        crate::println!(
            "qcom-power: profile{profile} held, epoch{}, {} RPMh acknowledgements",
            self.coordinator.epoch(),
            self.coordinator.completed()
        );
        Ok(lease)
    }
}
fn with_owner<T>(operation: impl FnOnce(&mut Owner) -> Result<T, Error>) -> Result<T, Error> {
    let mut registry = REGISTRY.lock();
    if registry.owner.is_none() {
        let registration = registry.registration.as_ref().ok_or(Error::NotSupported)?;
        registry.owner = Some(Owner::new(registration)?);
    }
    operation(registry.owner.as_mut().unwrap())
}
struct LeasePublication(LeaseArc);
impl common::publication::Owner for LeasePublication {
    fn publication(&self) -> &common::publication::Publication {
        &self.0.ready
    }
}
pub struct Acquisition {
    attempt: common::publication::Attempt<LeasePublication>,
    guard: Option<core::mem::ManuallyDrop<Box<dyn OperationGuard>>>,
    ticket: Option<common::publication::Ticket<'static>>,
}
impl Acquisition {
    pub fn lease(&self) -> LeaseArc {
        self.attempt.owner().0.clone()
    }
    /// Called only after the actual opaque handle entry was installed. Readiness remains false until completion.
    pub fn complete_after_install(mut self) -> Result<(), Error> {
        let lease = self.lease();
        let mut registry = REGISTRY.lock();
        let owner = registry.owner.as_mut().ok_or(Error::AccessDenied)?;
        if self.attempt.pending_fresh() {
            if QUARANTINED.load(Ordering::Acquire)
                || owner.coordinator.poisoned()
                || lease.epoch != owner.coordinator.epoch()
                || owner
                    .coordinator
                    .state(Owner::state_profile(lease.profile)?)
                    != State::Held
                || !owner.leases[Owner::index(lease.profile)?]
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &lease))
            {
                return Err(Error::Busy);
            }
            self.guard
                .as_mut()
                .ok_or(Error::AccessDenied)?
                .complete_after_healthy_publication()?;
        } else {
            owner.verify(&lease)?;
        }
        // SAFETY: the entry is installed, the new finite guard completed healthy, and the registry lock
        // excludes any simultaneous retained operation changing this owner before readiness publication.
        unsafe { self.attempt.finish_after_guard_and_install() }.map_err(common_error)?;
        if let Some(mut guard) = self.guard.take() {
            unsafe {
                core::mem::ManuallyDrop::drop(&mut guard);
            }
        }
        if let Some(ticket) = self.ticket.take() {
            unsafe {
                ticket.complete_healthy();
            }
        }
        Ok(())
    }
}
impl Drop for Acquisition {
    fn drop(&mut self) {
        if self.attempt.pending_fresh() {
            // No recursive REGISTRY acquisition from failure destructors. Every access checks this sticky flag.
            QUARANTINED.store(true, Ordering::Release);
            self.attempt.owner().0.ready.quarantine();
        }
        // ManuallyDrop deliberately retains an armed/uncertain guard. No Drop disarm.
    }
}
fn existing(process: &Arc<Process>, profile: u64) -> Result<Option<LeaseArc>, Error> {
    if QUARANTINED.load(Ordering::Acquire) {
        return Err(Error::Busy);
    }
    let registry = REGISTRY.lock();
    let Some(owner) = &registry.owner else {
        return Ok(None);
    };
    let Some(lease) = owner.leases[Owner::index(profile)?].as_ref() else {
        return Ok(None);
    };
    if lease.bound(process).is_err() {
        return Err(Error::Busy);
    }
    owner.verify(lease)?;
    Ok(Some(lease.clone()))
}
pub fn acquire(process: &Arc<Process>, authority: &Resource) -> Result<Acquisition, Error> {
    if authority.kind != Kind::PlatformPower || authority.size != 1 {
        return Err(Error::WrongType);
    }
    Owner::index(authority.base)?;
    if let Some(lease) = existing(process, authority.base)? {
        return Ok(Acquisition {
            attempt: common::publication::Attempt::new(LeasePublication(lease), false),
            guard: None,
            ticket: None,
        });
    }
    let ticket = ACQUISITION_GATE.claim().map_err(common_error)?;
    // Another acquisition may have finished between lookup and claiming the admission ticket.
    match existing(process, authority.base) {
        Ok(Some(lease)) => {
            unsafe {
                ticket.cancel_before_guard_arm();
            }
            return Ok(Acquisition {
                attempt: common::publication::Attempt::new(LeasePublication(lease), false),
                guard: None,
                ticket: None,
            });
        }
        Err(e) => {
            unsafe {
                ticket.cancel_before_guard_arm();
            }
            return Err(e);
        }
        _ => {}
    }
    let Some(provider) = *GUARD_PROVIDER.lock() else {
        unsafe {
            ticket.cancel_before_guard_arm();
        }
        return Err(Error::NotSupported);
    };
    let guard = match provider(authority.base) {
        Ok(guard) => guard,
        Err(e) => {
            QUARANTINED.store(true, Ordering::Release);
            return Err(e);
        }
    };
    let retained = core::mem::ManuallyDrop::new(guard);
    let lease = match with_owner(|owner| owner.acquire(authority.base, process)) {
        Ok(lease) => lease,
        Err(e) => {
            QUARANTINED.store(true, Ordering::Release);
            let _guard = retained;
            return Err(e);
        }
    };
    Ok(Acquisition {
        attempt: common::publication::Attempt::new(LeasePublication(lease), true),
        guard: Some(retained),
        ticket: Some(ticket),
    })
}

fn with_existing_owner<T>(
    operation: impl FnOnce(&mut Owner) -> Result<T, Error>,
) -> Result<T, Error> {
    if QUARANTINED.load(Ordering::Acquire) {
        return Err(Error::Busy);
    }
    let mut registry = REGISTRY.lock();
    operation(registry.owner.as_mut().ok_or(Error::AccessDenied)?)
}

fn require(process: &Arc<Process>, profile: u64) -> Result<LeaseArc, Error> {
    with_existing_owner(|owner| {
        let lease = owner.leases[Owner::index(profile)?]
            .as_ref()
            .ok_or(Error::AccessDenied)?;
        lease.bound(process)?;
        owner.verify(lease)?;
        Ok(lease.clone())
    })
}
pub fn require_ufs_owner(process: &Arc<Process>) -> Result<(), Error> {
    let lease = require(process, UFS)?;
    match &lease.receipt {
        Receipt::Ufs(held)
            if held.receipt().after().transfer_run == 0 && held.receipt().after().task_run == 0 =>
        {
            Ok(())
        }
        _ => Err(Error::AccessDenied),
    }
}
pub fn require_gpu_owner(process: &Arc<Process>) -> Result<(), Error> {
    gpu_lease_for(process).map(|_| ())
}
pub fn gpu_lease_for(process: &Arc<Process>) -> Result<LeaseArc, Error> {
    let lease = require(process, GPU)?;
    lease.verify_gpu_owner(process)?;
    Ok(lease)
}
pub fn ensure_gx_retention(lease: &LeaseArc, process: &Arc<Process>) -> Result<(), Error> {
    lease.bound(process)?;
    if lease.profile != GPU {
        return Err(Error::WrongType);
    }
    with_existing_owner(|owner| {
        owner.verify(lease)?;
        match &lease.receipt {
            Receipt::Gpu(held) => {
                let mut exact_error = None;
                let result = unsafe {
                    owner
                        .coordinator
                        .retained_operation(Profile::Adreno, |_, _| {
                            held.receipt().ensure_gx_retention().map_err(|e| {
                                exact_error = Some(e);
                                common::Error::Mapping
                            })
                        })
                };
                result.map_err(|e| exact_error.unwrap_or_else(|| common_error(e)))
            }
            _ => Err(Error::WrongType),
        }
    })
}
/// Shared controls are never obtainable through a broader physical capability. Read-only Memory grants
/// are constructed separately by the kernel and retain their permission ceiling.
pub fn kernel_mmio_owned(physical: u64, bytes: u64) -> bool {
    if !ADMITTED.load(Ordering::Acquire) {
        return false;
    }
    let end = physical.checked_add(bytes).unwrap_or(u64::MAX);
    [
        (0x100000u64, 4096u64),
        (0x144000, 4096),
        (0x152000, 4096),
        (0x171000, 4096),
        (0x177000, 4096),
        (0x182000, 4096),
        (0x18c000, 4096),
        (0x179e0000, 0x4000),
        (0x5090000, 0x9000),
    ]
    .iter()
    .any(|&(base, len)| physical < base + len && end > base)
}

#[cfg(feature = "audit-test")]
pub fn audit_test() {
    // A no-provider audit is valid on QEMU/M2 and before SDM845 resource registration. No fake success or MMIO.
    if ADMITTED.load(Ordering::Acquire) || GUARD_PROVIDER.lock().is_some() {
        return;
    }
    let process =
        Process::new_in("power-refusal-audit", crate::account::Account::new(1 << 20)).unwrap();
    let authority = Resource {
        kind: Kind::PlatformPower,
        base: UFS,
        size: 1,
    };
    for _ in 0..2 {
        assert!(matches!(
            acquire(&process, &authority),
            Err(Error::NotSupported)
        ));
        assert!(!QUARANTINED.load(Ordering::Acquire));
        let ticket = ACQUISITION_GATE.claim().unwrap();
        unsafe {
            ticket.cancel_before_guard_arm();
        }
    }
    assert_eq!(require_ufs_owner(&process), Err(Error::AccessDenied));
    assert!(matches!(gpu_lease_for(&process), Err(Error::AccessDenied)));
    assert!(
        REGISTRY.lock().owner.is_none(),
        "unguarded query initialized hardware owner"
    );
    crate::println!("qcom-power: uninstalled guard refuses without hardware or poisoned admission");
}
