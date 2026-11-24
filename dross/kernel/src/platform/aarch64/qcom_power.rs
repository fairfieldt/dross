// SPDX-License-Identifier: GPL-2.0-only
//! One kernel-owned APSS RSC and epoch-bound platform power leases.
//! No user process owns shared writable GCC/RSC/GPUCC. ACK owners and uncertain custody live until reset.
//! Authority follows the handle (DRIVER-RESTART.md section 3): a lease belongs to the process that holds it now, which is
//! whoever last acquired it with the grant or presented a handle to it. It is released when its last handle closes or
//! its holder has no threads left (`process_gone`); the next process with the grant (UFS, touch, USB, Bluetooth) or with
//! a handle (any profile, as a driver's handoff carries it) then holds it, with the power as it was. Release changes no
//! vote: no profile has an off sequence, so the power state needs no proof here. Device quiescence is proven where DMA
//! is admitted and released (smmu.rs `take_over`, `holder_gone`). The modem, ADSP and GPU leases carry sessions
//! TrustZone started once; the grant never passes them on, only their handle does.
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
use super::qcom_custody::{Claim, Holder, claim};

pub const UFS: u64 = 1;
pub const GPU: u64 = 2;
pub const MSS: u64 = 3;
/// Touchscreen power (qcom_touch_power.rs): the QUP wrapper 1 and SE12 clocks and votes, then BOB and LDO28.
/// The holder maps I2C12's registers; the driver (qcom-touchd) does the pins, the I2C and the sensor.
/// 5 was the kernel's own touch session (retired, not reused).
pub const TOUCH: u64 = 4;
/// Fixed ADSP load-state/proxy/bandwidth hold only, never PAS or DSP startup.
pub const ADSP: u64 = 6;
/// Fixed USB device-mode rails, bus vote, power domain, resets, rates and branches
/// (qcom_platform::usb); the controller, wrapper and PHY pages are the holder's.
pub const USB: u64 = 7;
/// Fixed Bluetooth power (qcom_platform::bt::BtPower): wrapper 0 bus clocks
/// and the SE6 clock, then L7A/L17A/L25A and rfclka2 with Wi-Fi's words. The pins, the SE6
/// rate and engine 6 are written only by qcom_bt_uart.rs under this lease.
/// 8, lease slot 6 and coordinator Profile::Bluetooth = 6, after USB's 7,
/// slot 5 and Profile::Usb = 5.
pub const BT: u64 = 8;
/// The 6T's pack gauge (qcom_gauge_power.rs): the QUP wrapper 1 and SE10 controller votes, no rail. The holder maps
/// I2C10's registers; the driver (qcom-gauged) does the pins, the I2C and the gauge. 9, lease slot 7 and coordinator
/// Profile::Gauge = 7, after Bluetooth's 8, slot 6 and Profile::Bluetooth = 6.
pub const GAUGE: u64 = 9;
pub type LeaseArc = Arc<Lease>;
static QUARANTINED: AtomicBool = AtomicBool::new(false);
static ACQUISITION_GATE: common::publication::AdmissionGate =
    common::publication::AdmissionGate::new();
/// # Safety
/// This guard represents a physically accepted finite reset route, armed before any platform operation.
/// Completion verifies healthy custody return to the armed whole-boot guard. Neither completion
/// nor Drop may pet or disarm that guard; uncertainty remains retained until reset.
pub unsafe trait OperationGuard: Send {
    fn deadline(&self) -> u64;
    fn verify_deadline(&self, now: u64, deadline: u64) -> Result<(), Error>;
    fn complete_after_healthy_publication(&mut self) -> Result<(), Error>;
}
pub type OperationGuardProvider = fn(u64) -> Result<Box<dyn OperationGuard>, Error>;
/// Profiles acquired under a `DeadlineGuard` rather than a borrow of the probe watchdog.
const UNGUARDED: [u64; 2] = [TOUCH, GAUGE];
/// How long an unguarded acquisition may take: the votes, their acknowledgements and the clock checks.
const UNGUARDED_BUDGET_NS: u64 = 5_000_000_000;
/// A fixed deadline from the boot clock, checked at each step like a watchdog borrow's, with nothing to pet or return.
struct DeadlineGuard {
    deadline: u64,
}
impl DeadlineGuard {
    fn new() -> Result<Self, Error> {
        let deadline = crate::time::now_ns().checked_add(UNGUARDED_BUDGET_NS).ok_or(Error::OutOfRange)?;
        Ok(Self { deadline })
    }
}
// SAFETY: a plain deadline over the boot clock; it arms nothing, so completion and drop have nothing to retain.
unsafe impl OperationGuard for DeadlineGuard {
    fn deadline(&self) -> u64 {
        self.deadline
    }
    fn verify_deadline(&self, now: u64, deadline: u64) -> Result<(), Error> {
        let actual = crate::time::now_ns();
        if now > actual || deadline > self.deadline {
            return Err(Error::InvalidArgs);
        }
        if actual >= self.deadline {
            return Err(Error::TimedOut);
        }
        Ok(())
    }
    fn complete_after_healthy_publication(&mut self) -> Result<(), Error> {
        self.verify_deadline(crate::time::now_ns(), self.deadline)
    }
}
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
    PROBE.store(true, Ordering::Release);
    Ok(())
}
/// A probe image: the probe watchdog's provider is installed. Only a probe keeps the rule that one failed operation
/// refuses every lease until reset; in normal use a failure quarantines its own lease and profile alone.
static PROBE: AtomicBool = AtomicBool::new(false);
/// After a failure: the lease's readiness is withdrawn, and in a probe every lease is refused from then on.
fn quarantine(lease: Option<&Lease>) {
    if let Some(lease) = lease {
        lease.ready.quarantine();
    }
    if PROBE.load(Ordering::Acquire) {
        QUARANTINED.store(true, Ordering::Release);
    }
}
static ADMITTED: AtomicBool = AtomicBool::new(false);
static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);
struct Registration {
    snapshot: Arc<Memory>,
    bytes: u64,
    ufs: bool,
    gpu: bool,
    mss: bool,
    touch: bool,
    adsp: bool,
    usb: bool,
    bt: bool,
    gauge: bool,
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
        mss: false,
        touch: false,
        adsp: false,
        usb: false,
        bt: false,
        gauge: false,
    });
    ADMITTED.store(true, Ordering::Release);
    Ok(())
}

/// Optional metadata/policy admission only, before the singleton freezes. This
/// registration does not publish a power authority or start any MSS operation.
/// Missing or conflicting MSS metadata never disables the base GPU/UFS profiles.
pub(super) fn register_optional_mss(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let mut registry = REGISTRY.lock();
    if registry.owner.is_some() {
        return Err(Error::Busy);
    }
    let registration = registry.registration.as_mut().ok_or(Error::NotSupported)?;
    if registration.mss {
        return Err(Error::Busy);
    }
    let mut database = vec![0; registration.bytes as usize];
    registration.snapshot.read(0, &mut database)?;
    let db = Database::parse(&database).map_err(common_error)?;
    let (_, _, _, mss, _, _, _) = prepare_policy(&db, registration.ufs, registration.gpu, true, registration.touch, registration.adsp)?;
    if !mss {
        return Err(Error::NotSupported);
    }
    super::qcom_mss_power::register(tree)?;
    registration.mss = true;
    Ok(())
}

/// Optional touch power admission: the handed tree's stock touch wiring and a policy that merges with the
/// profiles already admitted. Transactional ledger failure never disables UFS/GPU/MSS; reads no MMIO.
pub(super) fn register_optional_touch(tree:&fdt::Fdt<'_>)->Result<(),Error> {
    let mut registry=REGISTRY.lock();if registry.owner.is_some(){return Err(Error::Busy)}
    let r=registry.registration.as_mut().ok_or(Error::NotSupported)?;if r.touch{return Err(Error::Busy)}
    let mut bytes=vec![0;r.bytes as usize];r.snapshot.read(0,&mut bytes)?;let db=Database::parse(&bytes).map_err(common_error)?;
    super::qcom_touch_power::report_command_db(&db);
    common::geni::TouchPower::prepare(&db).map_err(|e|{crate::println!("qcom-touch: plan refused {e:?}");common_error(e)})?;
    let (_,_,_,_,touch,_,_)=prepare_policy(&db,r.ufs,r.gpu,r.mss,true,r.adsp)?;if !touch{return Err(Error::NotSupported)}
    super::qcom_touch_power::register(tree)?;r.touch=true;Ok(())
}

/// Optional fixed ADSP policy/admission, with no mailbox/RSC effect. The
/// complete policy merge is atomic and cannot disable existing profiles.
pub(super) fn register_optional_adsp(tree:&fdt::Fdt<'_>)->Result<(),Error> {
    let mut registry=REGISTRY.lock();
    if registry.owner.is_some(){return Err(Error::Busy);}
    let registration=registry.registration.as_mut().ok_or(Error::NotSupported)?;
    if registration.adsp{return Err(Error::Busy);}
    let mut bytes=vec![0;registration.bytes as usize];registration.snapshot.read(0,&mut bytes)?;
    let db=Database::parse(&bytes).map_err(common_error)?;
    let (_,_,_,_,_,adsp,_)=prepare_policy(&db,registration.ufs,registration.gpu,registration.mss,registration.touch,true)?;
    if !adsp{return Err(Error::NotSupported);}
    super::qcom_adsp_power::register(tree)?;
    registration.adsp=true;Ok(())
}

/// Optional fixed USB device-mode admission: exact stock nodes and a policy that
/// merges with every profile already admitted. Reads no MMIO; a refusal leaves
/// the others unchanged.
pub(super) fn register_optional_usb(tree:&fdt::Fdt<'_>)->Result<super::qcom_usb_power::Tuning,Error> {
    let mut registry=REGISTRY.lock();
    if registry.owner.is_some(){return Err(Error::Busy);}
    let registration=registry.registration.as_mut().ok_or(Error::NotSupported)?;
    if registration.usb{return Err(Error::Busy);}
    let mut bytes=vec![0;registration.bytes as usize];registration.snapshot.read(0,&mut bytes)?;
    let db=Database::parse(&bytes).map_err(common_error)?;
    let (mut ledger,_,_,_,_,_,_)=prepare_policy(&db,registration.ufs,registration.gpu,registration.mss,registration.touch,registration.adsp)?;
    let plan=common::usb::UsbPower::prepare(&db).map_err(common_error)?;
    ledger.register_profile(|candidate|plan.register_boot_policy(&db,candidate)).map_err(common_error)?;
    let tuning=super::qcom_usb_power::register(tree)?;
    registration.usb=true;Ok(tuning)
}

/// Optional fixed Bluetooth power (controller votes, the three shared
/// WCN3990 rails and rfclka2), merged last as its own transactional profile: a refusal
/// drops only it. Reads no MMIO.
pub(super) fn register_optional_bt(tree:&fdt::Fdt<'_>)->Result<(),Error> {
    let mut registry=REGISTRY.lock();
    if registry.owner.is_some(){return Err(Error::Busy);}
    let r=registry.registration.as_mut().ok_or(Error::NotSupported)?;
    if r.bt{return Err(Error::Busy);}
    let mut bytes=vec![0;r.bytes as usize];r.snapshot.read(0,&mut bytes)?;
    let db=Database::parse(&bytes).map_err(common_error)?;
    let (mut ledger,..)=prepare_policy(&db,r.ufs,r.gpu,r.mss,r.touch,r.adsp)?;
    bt_policy(&db,&mut ledger).map_err(|e|{crate::println!("qcom-bt-uart: policy refused {e:?}");common_error(e)})?;
    super::qcom_bt_uart::register(tree)?;
    r.bt=true;Ok(())
}
/// Optional pack-gauge power (the SE10 controller votes, the same words as touch's controller votes), merged after
/// Bluetooth as its own transactional profile: a refusal drops only it. Reads no MMIO.
pub(super) fn register_optional_gauge(tree:&fdt::Fdt<'_>)->Result<(),Error> {
    let mut registry=REGISTRY.lock();
    if registry.owner.is_some(){return Err(Error::Busy);}
    let r=registry.registration.as_mut().ok_or(Error::NotSupported)?;
    if r.gauge{return Err(Error::Busy);}
    let mut bytes=vec![0;r.bytes as usize];r.snapshot.read(0,&mut bytes)?;
    let db=Database::parse(&bytes).map_err(common_error)?;
    let (mut ledger,..)=prepare_policy(&db,r.ufs,r.gpu,r.mss,r.touch,r.adsp)?;
    if r.usb{common::usb::UsbPower::prepare(&db).and_then(|plan|ledger.register_profile(|c|plan.register_boot_policy(&db,c))).map_err(common_error)?;}
    if r.bt{bt_policy(&db,&mut ledger).map_err(common_error)?;}
    gauge_policy(&db,&mut ledger).map_err(|e|{crate::println!("qcom-gauge: policy refused {e:?}");common_error(e)})?;
    super::qcom_gauge_power::register(tree)?;
    r.gauge=true;Ok(())
}
fn gauge_policy(db:&Database<'_>,ledger:&mut Ledger)->common::Result<()> {
    let plan=common::geni::ControllerPower::prepare(db,common::geni::Engine::Gauge10)?;
    ledger.register_profile(|candidate|plan.register_boot_policy(db,candidate))
}
fn bt_policy(db:&Database<'_>,ledger:&mut Ledger)->common::Result<()> {
    let plan=common::bt::BtPower::prepare(db)?;
    ledger.register_profile(|candidate|plan.register_boot_policy(db,candidate))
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
                // 0x17000: GENI SE4 (speaker amplifier) branches and RCG, read only.
                // 0x5000, 0xf000, 0x12000, 0x6a000, 0x7d000: USB (qcom_platform::usb).
                if ![
                    0, 0x5000, 0xf000, 0x12000, 0x17000, 0x18000, 0x34000, 0x38000, 0x44000, 0x52000, 0x6a000,
                    0x71000, 0x77000, 0x7d000, 0x82000, 0x8a000, 0x8c000,
                ]
                .contains(&page)
                    || write && (page == 0 || page == 0x17000 || page == 0x18000)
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
    mss: bool,
    /// The WCN3990 rail/clock votes are in the frozen ledger.
    wlan: bool,
    touch: bool,
    adsp: bool,
    /// The speaker amplifier's GENI SE4 votes are in the frozen ledger (ADSP only).
    speaker: bool,
    /// They were sent once, under the ADSP lease.
    speaker_held: bool,
    usb: bool,
    /// The Bluetooth UART controller votes are in the frozen ledger.
    bt: bool,
    /// The pack gauge's SE10 controller votes are in the frozen ledger.
    gauge: bool,
    host: UfsController,
    stopper: Stopper,
    leases: [Option<LeaseArc>; 8],
}
enum Receipt {
    Ufs(Held<Stopped>),
    Gpu(Held<super::qcom_gpu_power::GpuHeld>),
    Mss(Held<Mutex<super::qcom_mss_power::MssHeld>>),
    Touch(Held<super::qcom_touch_power::TouchHeld>),
    Adsp(Held<super::qcom_adsp_power::AdspHeld>),
    Usb(Held<super::qcom_usb_power::UsbHeld>),
    Bt(Held<super::qcom_bt_uart::BtHeld>),
    Gauge(Held<super::qcom_gauge_power::GaugeHeld>),
}
/// Profiles whose lease passes to the next holder of the grant once it is released: their drivers restart as init
/// services. The modem, the ADSP and the GPU keep sessions TrustZone started once (MSS and WLFW, PAS1, the PAS13
/// ZAP): the grant never passes them on, only a handle to the lease, which their driver puts in its service handoff.
const FOLLOWS_GRANT: [u64; 5] = [UFS, TOUCH, USB, BT, GAUGE];

/// A process holding kernel authority, weakly: it is gone once its last thread is leaving.
impl Holder for Weak<Process> {
    fn same(&self, other: &Self) -> bool {
        Weak::ptr_eq(self, other)
    }
    fn gone(&self) -> bool {
        self.upgrade().is_none_or(|process| process.is_dying())
    }
}

pub struct Lease {
    ready: common::publication::Publication,
    /// The process holding it now; none (a dangling Weak) once released.
    holder: Mutex<Weak<Process>>,
    /// The object every handle to this lease shares, while one is open (`LeaseHandle`).
    handle: Mutex<Weak<LeaseHandle>>,
    epoch: u64,
    profile: u64,
    receipt: Receipt,
}
/// What a `PowerLease` handle holds. Every handle to one lease, in any process or in a message (a service handoff),
/// shares one of these, so its drop is the last handle closing: the lease is then released.
pub struct LeaseHandle(LeaseArc);
impl LeaseHandle {
    /// The caller presented this handle: it holds the lease from now on if it did not already, once the previous
    /// holder has released it or gone. Any profile: a handle is how a TrustZone session's lease reaches a driver's
    /// next run. Busy while another live process holds it.
    pub fn present(&self, process: &Arc<Process>) -> Result<LeaseArc, Error> {
        let lease = &self.0;
        let mut holder = lease.holder.lock();
        match claim(Some(&*holder), &Arc::downgrade(process)) {
            Claim::Own => {}
            Claim::Free | Claim::TakeOver => {
                *holder = Arc::downgrade(process);
                crate::println!("qcom-power: profile{} lease passes with its handle; power stays as it was", lease.profile);
            }
            Claim::Held => return Err(Error::Busy),
        }
        Ok(lease.clone())
    }
}
impl Drop for LeaseHandle {
    fn drop(&mut self) {
        // A handle made since (a new holder's) means this was not the last.
        if self.0.handle.lock().upgrade().is_none() {
            self.0.release(None, "its last handle closed");
        }
    }
}
impl Lease {
    /// Actual caller/epoch/coordinator custody and the private acknowledged
    /// ADSP receipt. A Resource profile number or register read cannot supply it.
    pub(super) fn verify_adsp_owner(&self,process:&Arc<Process>)->Result<(),Error>{
        self.bound(process)?;
        if self.profile!=ADSP{return Err(Error::WrongType);}
        with_existing_owner(|owner|owner.verify(self))
    }
    /// The process holding it now, if one does and has threads left.
    pub fn holder(&self) -> Option<Arc<Process>> {
        self.holder.lock().upgrade().filter(|process| !process.is_dying())
    }
    /// The handle every holder of this lease shares, made anew if none is open.
    pub fn handle(self: &Arc<Self>) -> Arc<LeaseHandle> {
        let mut slot = self.handle.lock();
        if let Some(handle) = slot.upgrade() {
            return handle;
        }
        let handle = Arc::new(LeaseHandle(self.clone()));
        *slot = Arc::downgrade(&handle);
        handle
    }
    /// No process holds it from now on (if `only` is given, only if that process did). Power and receipts stay as
    /// they are.
    fn release(&self, only: Option<&Process>, why: &str) {
        let mut holder = self.holder.lock();
        if Weak::ptr_eq(&holder, &Weak::new()) || only.is_some_and(|p| !core::ptr::eq(holder.as_ptr(), p)) {
            return;
        }
        *holder = Weak::new();
        crate::println!("qcom-power: profile{} lease released: {why}; power stays as it was", self.profile);
    }
    fn bound(&self, process: &Arc<Process>) -> Result<(), Error> {
        if self
            .holder
            .lock()
            .upgrade()
            .is_none_or(|owner| !Arc::ptr_eq(&owner, process))
        {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
    /// The caller presented this lease's authority: it holds the lease already, or takes it over from a holder that
    /// has stopped if the profile follows its grant. Busy otherwise.
    fn take_over(&self, process: &Arc<Process>) -> Result<(), Error> {
        let mut holder = self.holder.lock();
        match claim(Some(&*holder), &Arc::downgrade(process)) {
            Claim::Own => Ok(()),
            Claim::Free | Claim::TakeOver if FOLLOWS_GRANT.contains(&self.profile) => {
                *holder = Arc::downgrade(process);
                crate::println!("qcom-power: profile{} lease passes to a new holder; power stays as it was", self.profile);
                Ok(())
            }
            _ => Err(Error::Busy),
        }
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
fn prepare_policy(
    db: &Database<'_>,
    ufs_requested: bool,
    gpu_requested: bool,
    mss_requested: bool,
    touch_requested: bool,
    adsp_requested: bool,
) -> Result<(Ledger, Option<UfsPower>, bool, bool, bool, bool, bool), Error> {
    let ufs = if ufs_requested {
        Some(UfsPower::prepare(db).map_err(common_error)?)
    } else {
        None
    };
    let mut ledger = Ledger::new();
    if let Some(plan) = &ufs {
        plan.register_boot_policy(db, &mut ledger)
            .map_err(common_error)?;
    }
    let gpu = if gpu_requested {
        match common::adreno::Plan::prepare(db) {
            Ok(plan) => {
                plan.register_boot_policy(db, &mut ledger)
                    .map_err(common_error)?;
                true
            }
            Err(_) => false,
        }
    } else {
        false
    };
    let mss = mss_requested
        && common::mss::MssPower::prepare(db)
            .and_then(|plan| {
                ledger.register_profile(|candidate| plan.register_boot_policy(db, candidate))
            })
            .is_ok();
    let touch=touch_requested && common::geni::TouchPower::prepare(db)
        .and_then(|plan|ledger.register_profile(|candidate|plan.register_boot_policy(db,candidate))).is_ok();
    #[cfg(feature="enchilada-codec-census")]
    let adsp_requested=adsp_requested && super::qcom_adsp_power::codec_supply(db).and_then(|cs|ledger.register_profile(|l|{for c in cs{l.register_fixed(c)?}Ok(())})).is_ok();
    #[cfg(feature="enchilada-codec-clockcheck")]
    let adsp_requested=adsp_requested && super::qcom_adsp_power::codec_clock(db).and_then(|c|ledger.register_fixed(c)).is_ok();
    let adsp=adsp_requested && qcom_audio::power::Plan::prepare(db)
        .and_then(|plan|plan.register_boot_policy(db,&mut ledger)).is_ok();
    // WCN3990 rails/clock join last, with MSS, as a separate transactional
    // profile: a missing resource, conflicting floor or full ledger refuses only
    // these votes and keeps every other profile, MSS and WLFW start-up.
    let wlan = mss
        && common::wlan::WlanPower::prepare(db)
            .and_then(|plan| ledger.register_profile(|candidate| plan.register_boot_policy(candidate)))
            .is_ok();
    Ok((ledger, ufs, gpu, mss, touch, adsp, wlan))
}

impl Owner {
    fn new(r: &Registration) -> Result<Self, Error> {
        let mut database = vec![0; r.bytes as usize];
        r.snapshot.read(0, &mut database)?;
        let db = Database::parse(&database).map_err(common_error)?;
        let (ufs, gpu, mss, touch, adsp, wlan, speaker, usb, bt, gauge, ledger) = {
            let (mut ledger, ufs, gpu, mss, touch, adsp, wlan) = prepare_policy(&db, r.ufs, r.gpu, r.mss, r.touch, r.adsp)?;
            // The speaker amplifier's controller votes join last, as their own
            // transactional profile: a refusal drops only them, never the ADSP.
            let speaker = adsp
                && qcom_audio::speaker_power::SpeakerPower::prepare(&db)
                    .and_then(|plan| ledger.register_profile(|candidate| plan.register_boot_policy(&db, candidate)))
                    .is_ok();
            // USB device mode, its own transactional profile, after everything else.
            let usb = r.usb
                && common::usb::UsbPower::prepare(&db)
                    .and_then(|plan| ledger.register_profile(|candidate| plan.register_boot_policy(&db, candidate)))
                    .is_ok();
            // The Bluetooth profile joins last, as its own transactional profile;
            // its words equal touch's/speaker's (clocks) and Wi-Fi's (rails, rfclka2).
            let bt = r.bt && bt_policy(&db, &mut ledger).is_ok();
            // The pack gauge's controller votes last, as their own transactional profile.
            let gauge = r.gauge && gauge_policy(&db, &mut ledger).is_ok();
            (ufs, gpu, mss, touch, adsp, wlan, speaker, usb, bt, gauge, ledger)
        };
        let epoch = NEXT_EPOCH
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| v.checked_add(1))
            .map_err(|_| Error::NoResources)?;
        let mut coordinator = Coordinator::new(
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
        if !PROBE.load(Ordering::Acquire) {
            coordinator.isolate_failures();
        }
        Ok(Self {
            database,
            coordinator,
            ufs,
            gpu,
            mss,
            wlan,
            touch,
            adsp,
            speaker,
            speaker_held: false,
            usb,
            bt,
            gauge,
            host: UfsController,
            stopper: Stopper::new(),
            leases: [None, None, None, None, None, None, None, None],
        })
    }
    fn index(profile: u64) -> Result<usize, Error> {
        match profile {
            UFS => Ok(0),
            GPU => Ok(1),
            MSS => Ok(2),
            TOUCH => Ok(3),
            ADSP => Ok(4),
            USB => Ok(5),
            BT => Ok(6),
            GAUGE => Ok(7),
            _ => Err(Error::NotSupported),
        }
    }
    fn state_profile(profile: u64) -> Result<Profile, Error> {
        match profile {
            UFS => Ok(Profile::Ufs),
            GPU => Ok(Profile::Adreno),
            MSS => Ok(Profile::Wcn3990),
            TOUCH => Ok(Profile::Touch),
            ADSP => Ok(Profile::Adsp),
            USB => Ok(Profile::Usb),
            BT => Ok(Profile::Bluetooth),
            GAUGE => Ok(Profile::Gauge),
            _ => Err(Error::NotSupported),
        }
    }
    fn verify_metadata(&self, lease: &Lease) -> Result<(), Error> {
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
    fn verify(&self, lease: &Lease) -> Result<(), Error> {
        self.verify_metadata(lease)?;
        match (&lease.receipt,lease.profile) {
            (Receipt::Mss(held),MSS)=>if let Err(e)=held.receipt().lock().verify_held(){quarantine(Some(lease));return Err(e)},
            (Receipt::Adsp(held),ADSP)=>if let Err(e)=held.receipt().verify_held(){quarantine(Some(lease));return Err(e)},
            (Receipt::Touch(held),TOUCH)=>held.receipt().verify_held()?,
            (Receipt::Bt(held),BT)=>held.receipt().verify_held()?,
            (Receipt::Usb(held),USB)=>held.receipt().verify_held()?,
            (Receipt::Gauge(held),GAUGE)=>held.receipt().verify_held()?,
            (Receipt::Touch(_)|Receipt::Mss(_)|Receipt::Adsp(_)|Receipt::Usb(_)|Receipt::Bt(_)|Receipt::Gauge(_),_)=>return Err(Error::WrongType),
            _=>{},
        }
        Ok(())
    }
    fn acquire(&mut self, profile: u64, process: &Arc<Process>, guard:&dyn OperationGuard) -> Result<LeaseArc, Error> {
        let index = Self::index(profile)?;
        if let Some(lease) = &self.leases[index] {
            if lease.profile!=profile{return Err(Error::WrongType)}
            lease.take_over(process)?;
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
            MSS => {
                if !self.mss {
                    return Err(Error::NotSupported);
                }
                let db = Database::parse(&self.database).map_err(common_error)?;
                let mut exact_error = None;
                // SAFETY: actual fixed MSS/QMP/ARC adapter under the same exclusive RSC.
                let held = unsafe {
                    self.coordinator.acquire(Profile::Wcn3990, |io, rsc| {
                        super::qcom_mss_power::acquire(io, rsc, &db, guard)
                            .map(Mutex::new)
                            .map_err(|e| {
                                exact_error = Some(e);
                                common::Error::Mapping
                            })
                    })
                };
                Receipt::Mss(held.map_err(|e| exact_error.unwrap_or_else(|| common_error(e)))?)
            }
            TOUCH => {
                if !self.touch {return Err(Error::NotSupported)}
                let db=Database::parse(&self.database).map_err(common_error)?;let mut exact_error=None;
                // SAFETY: fixed source-qualified adapter (clocks, then BOB and LDO28) under the sole
                // RSC/ledger writer and the caller's finite guard; no pin or serial-engine register is written.
                let held=unsafe{self.coordinator.acquire(Profile::Touch,|io,rsc|{
                    super::qcom_touch_power::acquire(io,rsc,&db,guard).map_err(|e|{exact_error=Some(e);common::Error::Mapping})
                })};
                Receipt::Touch(held.map_err(|e|exact_error.unwrap_or_else(||common_error(e)))?)
            }
            ADSP => {
                if !self.adsp{return Err(Error::NotSupported);}
                let db=Database::parse(&self.database).map_err(common_error)?;let mut exact_error=None;
                // SAFETY: fixed power-only adapter under the sole RSC/ledger,
                // actual operation guard and independent ADSP AOP ACK custody.
                let held=unsafe{self.coordinator.acquire(Profile::Adsp,|io,rsc|{
                    super::qcom_adsp_power::acquire(io,rsc,&db,guard)
                        .map_err(|e|{exact_error=Some(e);common::Error::Mapping})
                })};
                Receipt::Adsp(held.map_err(|e|exact_error.unwrap_or_else(||common_error(e)))?)
            }
            USB => {
                if !self.usb {return Err(Error::NotSupported);}
                let db=Database::parse(&self.database).map_err(common_error)?;let mut exact_error=None;
                // SAFETY: fixed source-qualified adapter under the sole RSC/ledger
                // writer and the actual finite guard; no controller register is read.
                let held=unsafe{self.coordinator.acquire(Profile::Usb,|io,rsc|{
                    super::qcom_usb_power::acquire(io,rsc,&db,guard).map_err(|e|{exact_error=Some(e);common::Error::Mapping})
                })};
                Receipt::Usb(held.map_err(|e|exact_error.unwrap_or_else(||common_error(e)))?)
            }
            BT => {
                if !self.bt{return Err(Error::NotSupported);}
                let db=Database::parse(&self.database).map_err(common_error)?;let mut exact_error=None;
                // SAFETY: fixed adapter (the touch/speaker clock words, Wi-Fi's
                // rail and rfclka2 words) under the sole RSC/ledger and the caller's finite guard.
                let held=unsafe{self.coordinator.acquire(Profile::Bluetooth,|io,rsc|{
                    super::qcom_bt_uart::acquire(io,rsc,&db).map_err(|e|{exact_error=Some(e);common::Error::Mapping})
                })};
                Receipt::Bt(held.map_err(|e|exact_error.unwrap_or_else(||common_error(e)))?)
            }
            GAUGE => {
                if !self.gauge{return Err(Error::NotSupported);}
                let db=Database::parse(&self.database).map_err(common_error)?;let mut exact_error=None;
                // SAFETY: fixed source-qualified adapter (the SE10 controller votes, no rail) under the sole RSC/ledger
                // writer and the caller's finite guard; no pin or serial-engine register is written.
                let held=unsafe{self.coordinator.acquire(Profile::Gauge,|io,rsc|{
                    super::qcom_gauge_power::acquire(io,rsc,&db,guard).map_err(|e|{exact_error=Some(e);common::Error::Mapping})
                })};
                Receipt::Gauge(held.map_err(|e|exact_error.unwrap_or_else(||common_error(e)))?)
            }
            _ => return Err(Error::NotSupported),
        };
        let lease = Arc::new(Lease {
            ready: common::publication::Publication::new(),
            holder: Mutex::new(Arc::downgrade(process)),
            handle: Mutex::new(Weak::new()),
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
    /// The object for the caller's new handle: the one its other handles to this lease share, if any are open.
    pub fn handle(&self) -> Arc<LeaseHandle> {
        self.attempt.owner().0.handle()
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
            // No recursive REGISTRY acquisition from failure destructors. Every access checks the lease's readiness,
            // and in a probe this sticky flag.
            quarantine(Some(&self.attempt.owner().0));
            // Normal use: the failure is this profile's alone, so the next acquisition need not wait for a reset.
            if let (Some(ticket), false) = (self.ticket.take(), PROBE.load(Ordering::Acquire)) {
                unsafe { ticket.release_after_failure() };
            }
        }
        // ManuallyDrop deliberately retains an armed/uncertain guard. No Drop disarm.
    }
}
/// PLATFORM_POWER_ACQUIRE with a handle to the lease instead of the grant (a driver's handoff): the caller holds the
/// lease from now on, if it is still a live one.
pub fn adopt(process: &Arc<Process>, handle: &LeaseHandle) -> Result<(), Error> {
    let lease = handle.present(process)?;
    with_existing_owner(|owner| owner.verify(&lease))
}
/// A process with no threads left: the leases it held are released (DRIVER-RESTART.md section 3). Its handles close a
/// moment later, which changes nothing more. Never under REGISTRY: called from process.rs outside every lock here.
pub fn process_gone(process: &Process) {
    super::qcom_bt_user_uart::process_gone(process);
    let leases: Vec<LeaseArc> = {
        let registry = REGISTRY.lock();
        let Some(owner) = &registry.owner else { return };
        owner.leases.iter().flatten().cloned().collect()
    };
    for lease in leases {
        lease.release(Some(process), "its holder has gone");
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
    if lease.profile!=profile{return Err(Error::WrongType)}
    lease.take_over(process)?;
    owner.verify(lease)?;
    Ok(Some(lease.clone()))
}
pub fn acquire(process: &Arc<Process>, authority: &Resource) -> Result<Acquisition, Error> {
    if authority.kind != Kind::PlatformPower || authority.size != 1 {
        return Err(Error::WrongType);
    }
    Owner::index(authority.base)?;
    // Optional unsupported metadata is refused before a guard/gate is consumed.
    // No source admission or numeric profile can publish an MSS authority.
    if authority.base == MSS || authority.base == TOUCH || authority.base == ADSP || authority.base == USB || authority.base == BT || authority.base == GAUGE {
        let registry = REGISTRY.lock();
        let available = registry
            .owner
            .as_ref()
            .map(|owner|match authority.base{MSS=>owner.mss,TOUCH=>owner.touch,ADSP=>owner.adsp,USB=>owner.usb,GAUGE=>owner.gauge,_=>owner.bt})
            .unwrap_or_else(|| registry.registration.as_ref().is_some_and(|r|match authority.base{MSS=>r.mss,TOUCH=>r.touch,ADSP=>r.adsp,USB=>r.usb,GAUGE=>r.gauge,_=>r.bt}));
        if !available {
            return Err(Error::NotSupported);
        }
    }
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
    // An acquisition is bounded by its own deadline unless a probe image's watchdog guard is installed (normal images
    // have none: design/unified-architecture.md section 2.1). Touch never borrows the probe guard.
    let provider = *GUARD_PROVIDER.lock();
    let guard = match provider {
        Some(provider) if !UNGUARDED.contains(&authority.base) => provider(authority.base),
        _ => DeadlineGuard::new().map(|guard| Box::new(guard) as Box<dyn OperationGuard>),
    };
    let guard = match guard {
        Ok(guard) => guard,
        // Another guarded operation is in flight (a USB session step, another acquisition). The borrow took
        // nothing and no hardware was touched, so ask again, as USB session steps do.
        Err(Error::Busy) => {
            unsafe {
                ticket.cancel_before_guard_arm();
            }
            return Err(Error::ShouldWait);
        }
        Err(e) => {
            quarantine(None);
            return Err(e);
        }
    };
    let retained = core::mem::ManuallyDrop::new(guard);
    let lease = match with_owner(|owner| owner.acquire(authority.base, process, &**retained)) {
        Ok(lease) => lease,
        Err(e) => {
            // The coordinator keeps the profile Uncertain, so it is never acquired again; in a probe everything stops.
            quarantine(None);
            if !PROBE.load(Ordering::Acquire) {
                // A plain deadline holds nothing: let it go, and the gate with it, so other profiles go on.
                let mut guard = retained;
                unsafe { core::mem::ManuallyDrop::drop(&mut guard) };
                unsafe { ticket.release_after_failure() };
            }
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
        if lease.profile!=profile{return Err(Error::WrongType)}
        lease.bound(process)?;
        owner.verify(lease)?;
        Ok(lease.clone())
    })
}
impl Lease {
}
fn stopped_ufs_lease(process: &Arc<Process>) -> Result<LeaseArc, Error> {
    let lease = require(process, UFS)?;
    match &lease.receipt {
        Receipt::Ufs(held)
            if held.receipt().after().transfer_run == 0 && held.receipt().after().task_run == 0 =>
        {
            Ok(lease)
        }
        _ => Err(Error::AccessDenied),
    }
}
pub fn require_ufs_owner(process: &Arc<Process>) -> Result<(), Error> {
    stopped_ufs_lease(process).map(|_| ())
}

/// A writable HCI Memory may outlive its holder or move through a channel.
/// Once the kernel permits its derivation, this boot can no longer prove the
/// controller remains parked between two reads of its command-list registers.
static UFS_HCI_EXPOSED: Mutex<bool> = Mutex::new(false);

pub(crate) struct ParkedUfs {
    _hci: spin::MutexGuard<'static, bool>,
    handle: Arc<LeaseHandle>,
    process: Arc<Process>,
}
pub(crate) fn borrow_parked_ufs(process: Arc<Process>) -> Result<ParkedUfs, Error> {
    let hci = UFS_HCI_EXPOSED.try_lock().ok_or(Error::Busy)?;
    if *hci || process.is_dying() {
        return Err(Error::Busy);
    }
    let lease = stopped_ufs_lease(&process)?;
    // Retain an existing handle through publication so last-close cannot
    // release its process association. Never manufacture a handle for a peer.
    let handle = lease.handle.lock().upgrade().ok_or(Error::AccessDenied)?;
    Ok(ParkedUfs { _hci: hci, handle, process })
}
impl ParkedUfs {
    pub(crate) fn verify(&self) -> Result<(), Error> {
        if self.process.is_dying() {
            return Err(Error::AccessDenied);
        }
        let current = stopped_ufs_lease(&self.process)?;
        if !Arc::ptr_eq(&self.handle.0, &current) {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
}
/// The caller holds the live USB lease, so the controller's power domain, clocks
/// and rails are on and its pages may be mapped and its SMMU bank installed.
pub fn require_usb_owner(process: &Arc<Process>) -> Result<(), Error> {
    require(process, USB).map(|_| ())
}
/// One USB session step for the USB lease holder: a finite borrow of the probe
/// watchdog that pets, under the shared rule, only if the kernel itself sees the
/// host's frames moving (`qcom_usb_power::link_live`).
pub fn usb_session_step(process: &Arc<Process>) -> Result<u64, Error> {
    require_usb_owner(process)?;
    let mut guard = super::qcom_watchdog_runtime::borrow_usb_session()
        .map_err(|e| if e == Error::Busy { Error::ShouldWait } else { e })?;
    let (live, dsts) = super::qcom_usb_power::link_live();
    if live { guard.complete_after_healthy_operation()? } else { guard.complete_without_progress()? }
    Ok(live as u64 | (dsts as u64) << 32)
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
    if super::qcom_aop::kernel_mmio_owned(physical,bytes) || super::qcom_mss_power::kernel_mmio_owned(physical, bytes) || super::qcom_touch_power::kernel_mmio_owned(physical,bytes) || super::qcom_speaker_amp::kernel_mmio_owned(physical,bytes) || super::qcom_bt_uart::kernel_mmio_owned(physical,bytes) || super::qcom_gauge_power::kernel_mmio_owned(physical,bytes) {
        return true;
    }
    if !ADMITTED.load(Ordering::Acquire) {
        return false;
    }
    let end = physical.checked_add(bytes).unwrap_or(u64::MAX);
    [
        (0x100000u64, 4096u64),
        (0x134000, 4096),
        (0x138000, 4096),
        (0x144000, 4096),
        (0x152000, 4096),
        (0x171000, 4096),
        (0x177000, 4096),
        (0x182000, 4096),
        // USB: power domain, resets, rates and branches; cfg_noc and ahb2phy branches; PHY reset.
        (0x105000, 4096),
        (0x10f000, 4096),
        (0x112000, 4096),
        (0x16a000, 4096),
        (0x17d000, 4096),
        (0x18a000, 4096),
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
    for profile in [UFS,ADSP] {
        let authority=Resource{kind:Kind::PlatformPower,base:profile,size:1};
        for _ in 0..2 {
            assert!(matches!(acquire(&process,&authority),Err(Error::NotSupported)));
            assert!(!QUARANTINED.load(Ordering::Acquire));
            let ticket=ACQUISITION_GATE.claim().unwrap();
            unsafe{ticket.cancel_before_guard_arm();}
        }
    }
    assert_eq!(require_ufs_owner(&process), Err(Error::AccessDenied));
    assert!(matches!(gpu_lease_for(&process), Err(Error::AccessDenied)));
    super::qcom_bt_user_uart::audit_unadmitted(&process);
    assert!(
        REGISTRY.lock().owner.is_none(),
        "unguarded query initialized hardware owner"
    );
    crate::println!("qcom-power: uninstalled guard refuses without hardware or poisoned admission");
}

/// A cold UFS resource can be observed through READ-only inventory, but cannot derive writable data-path
/// mappings before the real current-process power/stop lease is functional. Broader physical caps obey it too.
pub fn authorize_mmio(
    process: &Arc<Process>,
    physical: u64,
    bytes: u64,
    writable: bool,
) -> Result<(), Error> {
    // The WLAN block hangs the bus until its rails are on: no mapping at all before.
    if super::qcom_wlan::wlan_window(physical, bytes) {
        super::qcom_wlan::wlan_ready()?;
    }
    if !ADMITTED.load(Ordering::Acquire) {
        return Ok(());
    }
    // An unclocked USB or touch register read can hang the bus: no mapping at all without the lease.
    if super::qcom_usb_power::window(physical, bytes) {
        require_usb_owner(process)?;
    }
    if super::qcom_touch_power::window(physical, bytes) {
        require(process, TOUCH)?;
    }
    if super::qcom_gauge_power::window(physical, bytes) {
        require(process, GAUGE)?;
    }
    if !writable {
        return Ok(());
    }
    let end = physical.checked_add(bytes).ok_or(Error::OutOfRange)?;
    if physical < 0x1d87000 && end > 0x1d84000 {
        require_ufs_owner(process)?;
        *UFS_HCI_EXPOSED.try_lock().ok_or(Error::Busy)? = true;
    }
    Ok(())
}

impl Lease {
    pub(super) fn verify_mss_owner(&self, process: &Arc<Process>) -> Result<(), Error> {
        self.bound(process)?;
        if self.profile != MSS {
            return Err(Error::WrongType);
        }
        with_existing_owner(|owner| {
            owner.verify(self)?;
            match &self.receipt {
                Receipt::Mss(held) => held.receipt().lock().verify_held(),
                _ => Err(Error::WrongType),
            }
        })
    }
    fn with_mss<T>(
        &self,
        process: &Arc<Process>,
        operation: impl FnOnce(
            &mut super::qcom_mss_power::MssHeld,
            &mut KernelRegisters,
        ) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.bound(process)?;
        if self.profile != MSS {
            return Err(Error::WrongType);
        }
        with_existing_owner(|owner| {
            owner.verify(self)?;
            let Receipt::Mss(held) = &self.receipt else {
                return Err(Error::WrongType);
            };
            let mut receipt = held.receipt().lock();
            let mut exact_error = None;
            // SAFETY: fixed trusted session operation, actual retained receipt,
            // current process/epoch/readiness and the singleton writer lock.
            let result = unsafe {
                owner
                    .coordinator
                    .retained_operation(Profile::Wcn3990, |io, _| {
                        receipt
                            .verify_held()
                            .and_then(|_| operation(&mut receipt, io))
                            .map_err(|e| {
                                exact_error = Some(e);
                                common::Error::Mapping
                            })
                    })
            };
            if result.is_err() {
                quarantine(Some(self));
            }
            result.map_err(|e| exact_error.unwrap_or_else(|| common_error(e)))
        })
    }
}
/// WCN3990 rails and reference clock (ath10k_hw_power_on) under the retained
/// MSS lease, after FW_READY. Votes only the plan frozen into the ledger at
/// admission; a second call or a missing plan refuses without RPMh traffic.
pub(super) fn mss_wlan_rails(process: &Arc<Process>, lease: &LeaseArc) -> Result<(), Error> {
    lease.bound(process)?;
    if lease.profile != MSS {
        return Err(Error::WrongType);
    }
    with_existing_owner(|owner| {
        owner.verify(lease)?;
        if !owner.wlan {
            crate::println!("wlan-power: rail plan not in the frozen RPMh policy");
            return Err(Error::NotSupported);
        }
        let Receipt::Mss(held) = &lease.receipt else {
            return Err(Error::WrongType);
        };
        let db = Database::parse(&owner.database).map_err(common_error)?;
        let mut plan = common::wlan::WlanPower::prepare(&db).map_err(common_error)?;
        let mut receipt = held.receipt().lock();
        receipt.verify_held()?;
        receipt.claim_wlan_rails()?;
        let before = owner.coordinator.completed();
        let mut exact_error = None;
        // SAFETY: fixed source-qualified plan already in the frozen ledger, the
        // actual retained MSS receipt and the singleton writer lock.
        let result = unsafe {
            owner.coordinator.retained_operation(Profile::Wcn3990, |io, rsc| {
                plan.hold(io, rsc).map_err(|e| {
                    exact_error = Some(e);
                    e
                })
            })
        };
        crate::println!(
            "wlan-power: {} of {} RPMh votes acknowledged",
            owner.coordinator.completed() - before,
            common::wlan::COMMANDS
        );
        if let Err(e) = result {
            crate::println!("wlan-power: refused {:?}", exact_error.unwrap_or(e));
            quarantine(Some(lease));
            return Err(common_error(e));
        }
        Ok(())
    })
}
/// The speaker amplifier's GENI SE4 controller votes (qcom_audio::speaker_power,
/// frozen into the ledger at admission: MX/CX/XO, the QUP buses and the SE4
/// clock enables) under this process's retained ADSP lease, once per boot. A
/// second hold or a missing plan refuses without RPMh traffic; a failed hold
/// quarantines like the WLAN rails.
pub(super) fn adsp_speaker_hold(process: &Arc<Process>) -> Result<(), Error> {
    let lease = require(process, ADSP)?;
    with_existing_owner(|owner| {
        owner.verify(&lease)?;
        if !owner.speaker {
            crate::println!("speaker-power: GENI4 votes not in the frozen RPMh policy");
            return Err(Error::NotSupported);
        }
        if owner.speaker_held {
            return Err(Error::Busy);
        }
        owner.speaker_held = true;
        let db = Database::parse(&owner.database).map_err(common_error)?;
        let mut plan = qcom_audio::speaker_power::SpeakerPower::prepare(&db).map_err(common_error)?;
        let before = owner.coordinator.completed();
        // SAFETY: fixed source-qualified plan already in the frozen ledger, the
        // actual retained ADSP receipt of this process and the singleton writer lock.
        let result = unsafe { owner.coordinator.retained_operation(Profile::Adsp, |io, rsc| plan.hold(io, rsc)) };
        crate::println!("speaker-power: {} RPMh votes acknowledged", owner.coordinator.completed() - before);
        if let Err(e) = result {
            crate::println!("speaker-power: refused {e:?}");
            quarantine(Some(&lease));
            return Err(common_error(e));
        }
        Ok(())
    })
}
#[cfg(feature="enchilada-wcn-census")]
pub(super) fn wcn_owner(process:&Arc<Process>)->Result<LeaseArc,Error>{require(process,BT)}
/// Serialize the fixed Bluetooth operation with power transactions and verify
/// the caller's held profile 8 lease. These operations submit no RPMh votes.
pub(super) fn bt_operation<T>(
    process: &Arc<Process>,
    lease: &LeaseArc,
    operation: impl FnOnce(&KernelRegisters) -> Result<T, Error>,
) -> Result<T, Error> {
    lease.bound(process)?;
    if lease.profile != BT {
        return Err(Error::WrongType);
    }
    with_existing_owner(|owner| {
        owner.verify(lease)?;
        operation(&KernelRegisters)
    })
}
/// This process still holds the ADSP lease and the speaker votes were held.
/// Registry lock only; no RPMh traffic.
pub(super) fn verify_adsp_speaker(process: &Arc<Process>) -> Result<(), Error> {
    let lease = require(process, ADSP)?;
    with_existing_owner(|owner| {
        owner.verify(&lease)?;
        if owner.speaker_held { Ok(()) } else { Err(Error::Busy) }
    })
}
pub(super) fn mss_lease_for(process: &Arc<Process>) -> Result<LeaseArc, Error> {
    let lease = require(process, MSS)?;
    lease.verify_mss_owner(process)?;
    Ok(lease)
}
pub(super) fn mss_resources(
    process: &Arc<Process>,
    lease: &LeaseArc,
) -> Result<super::qcom_mss_io::Resources, Error> {
    lease.with_mss(process, |held, _| Ok(held.resources()))
}
pub(super) fn mss_proxy_clocks(process: &Arc<Process>, lease: &LeaseArc) -> Result<(), Error> {
    lease.with_mss(process, |held, io| held.proxy_clocks(io))
}
pub(super) fn mss_reset_clocks(process: &Arc<Process>, lease: &LeaseArc) -> Result<(), Error> {
    lease.with_mss(process, |held, io| held.reset_clocks(io))
}
/// # Safety
/// Exact reset FSM completed under this session's actual finite guard and epoch.
/// No caller boolean, user operand or observed register alone establishes this.
pub(super) unsafe fn mss_reset_completed(
    process: &Arc<Process>,
    lease: &LeaseArc,
) -> Result<(), Error> {
    lease.with_mss(process, |held, _| unsafe { held.reset_completed() })
}
pub(super) fn mss_active_clocks(process: &Arc<Process>, lease: &LeaseArc) -> Result<(), Error> {
    lease.with_mss(process, |held, io| held.active_clocks(io))
}
/// # Safety
/// Actual authenticated modem ready+fresh handover occurred in this same guarded
/// session. No off-vote is sent; retained shared floor ownership stays in kernel.
pub(super) unsafe fn mss_transfer_proxy(
    process: &Arc<Process>,
    lease: &LeaseArc,
) -> Result<(), Error> {
    lease.with_mss(process, |held, _| unsafe {
        held.transfer_proxy_after_handover()
    })
}

