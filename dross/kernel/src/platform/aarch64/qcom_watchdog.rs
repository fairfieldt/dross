// SPDX-License-Identifier: GPL-2.0-only
//! SDM845 KPSS watchdog. Bootstrap only observes the exact admitted register page;
//! programming remains unavailable until a trusted owner supplies a recovery permit.
//! Sources/qualification: results/oneplus-6/port-20261111/wifi/watchdog-source.json.
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool,Ordering};
static PROGRAMMING_OWNED:AtomicBool=AtomicBool::new(false);
/// Shared by real qualification/runtime programmers. Uncertainty never releases
/// ownership; readonly inventory does not claim programming authority.
pub(super) struct ProgrammingClaim(());
impl ProgrammingClaim{
    pub(super) fn acquire()->Result<Self>{
        PROGRAMMING_OWNED.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).map_err(|_|Error::State)?;
        Ok(Self(()))
    }
    pub(super) fn release_after_disarmed<R:Registers>(self,owner:&Owner<R>)->Result<()>{
        if owner.state()!=State::Disarmed{return Err(Error::State);}
        PROGRAMMING_OWNED.store(false,Ordering::Release);Ok(())
    }
}
// No Drop release; a failed programmer owns the lane until reset.


pub(super) const BASE: u64 = 0x1798_0000;
pub(super) const BYTES: u64 = 0x1000;
pub(super) const RESET: usize = 0x04;
pub(super) const ENABLE: usize = 0x08;
pub(super) const STATUS: usize = 0x0c;
pub(super) const BARK: usize = 0x10;
pub(super) const BITE: usize = 0x14;
pub(super) const COUNTER_MASK: u32 = 0x000f_ffff;
/// OnePlus R11's default conversion constant, not a measured oscillator rate.
pub(super) const SOURCE_HZ: u32 = 32765;
const READ_ATTEMPTS: usize = 8;

pub(super) fn admitted(fdt: &fdt::Fdt<'_>) -> bool {
    fdt.all_nodes().any(|n| {
        n.compatible().is_some_and(|c| c.all().any(|s| s == "qcom,msm-watchdog"))
            && n.reg().and_then(|mut r| r.next()).is_some_and(|r|
                r.starting_address as u64 == BASE && r.size == Some(BYTES as usize))
            && n.property("interrupts").is_some_and(|p|
                p.value == [0,0,0,0, 0,0,0,0, 0,0,0,0,
                            0,0,0,0, 0,0,0,1, 0,0,0,0])
    })
}

/// Observe inherited state without programming, petting, or changing IRQ delivery.
pub(super) fn inventory(fdt: &fdt::Fdt<'_>) {
    if !admitted(fdt) { return; }
    let mapped = crate::mem::map_mmio(BASE, BYTES);
    // SAFETY: exact always-on watchdog page admitted above. This observation
    // uses no writes and does not acquire programming authority over the device.
    let Ok(io) = (unsafe { Mmio::new(mapped, BASE, BYTES) }) else { return; };
    let mut owner = Owner::new(io);
    match owner.snapshot() {
        Ok(s) => crate::println!("qcom-wdt: read-only enable={:08x} status={:08x} bark={:08x} bite={:08x}",
            s.enable, s.status, s.bark, s.bite),
        Err(e) => crate::println!("qcom-wdt: read-only snapshot failed {:?}", e),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Error {
    Range,
    State,
    Readback,
    Unstable,
    CounterStopped,
}
type Result<T> = core::result::Result<T, Error>;

pub(super) trait Registers {
    fn read32(&mut self, offset: usize) -> u32;
    fn write32(&mut self, offset: usize, value: u32);
    fn barrier(&mut self);
}
/// The mapping belongs to the kernel's device owner, outside allocatable RAM.
pub(super) struct Mmio(NonNull<u8>);
impl Mmio {
    /// # Safety
    /// `mapped` covers exactly the admitted Device Memory page at BASE, remains
    /// live for this owner, and no other host owner programs or pets this WDT.
    /// The always-on watchdog clock/reset domain remains live independently of
    /// the workload being guarded. This constructor does not map or enable it.
    pub(super) unsafe fn new(mapped: u64, physical: u64, bytes: u64) -> Result<Self> {
        if physical != BASE || bytes != BYTES || mapped == 0 || mapped & 4095 != 0 {
            return Err(Error::Range);
        }
        Ok(Self(NonNull::new(mapped as *mut u8).ok_or(Error::Range)?))
    }
}
// SAFETY: fixed APSS watchdog registers are not CPU-local. Every mutating
// owner holds ProgrammingClaim; runtime access is serialized by its mutex.
unsafe impl Send for Mmio {}
impl Registers for Mmio {
    fn read32(&mut self, offset: usize) -> u32 {
        debug_assert!(matches!(offset, RESET | ENABLE | STATUS | BARK | BITE));
        // SAFETY: only the fixed aligned watchdog registers are used.
        unsafe { self.0.as_ptr().add(offset).cast::<u32>().read_volatile() }
    }
    fn write32(&mut self, offset: usize, value: u32) {
        debug_assert!(matches!(offset, RESET | ENABLE | BARK | BITE));
        // SAFETY: exclusive, admitted fixed register page from new().
        unsafe {
            self.0.as_ptr().add(offset).cast::<u32>().write_volatile(value);
        }
    }
    fn barrier(&mut self) {
        #[cfg(target_arch = "aarch64")]
        unsafe {
            core::arch::asm!("dsb sy", options(nostack, preserves_flags));
        }
        #[cfg(not(target_arch = "aarch64"))]
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
}

/// Internal assertion by the platform coordinator, not a firmware-state query.
/// It can authorize a deliberate first qualification bite; only the resulting
/// physical boot/USB evidence can later establish a working recovery route.
pub(super) struct RecoveryPermit(());
impl RecoveryPermit {
    /// # Safety
    /// Root has reviewed the exact OnePlus firmware/reset/download/SDI state and
    /// the finite qualification procedure. A bite must not silently be assumed
    /// to restart Android: secure DLOAD can instead select crashdump/EDL. This
    /// helper neither clears those flags nor issues a secure call to do so.
    pub(super) unsafe fn for_reviewed_qualification() -> Self {
        Self(())
    }
    /// # Safety
    /// Caller owns ProgrammingClaim and retained ResetPrepared from the exact
    /// admitted OnePlus cohort with accepted independent bite recovery. The
    /// finite runtime cannot pet or disarm this owner after it is armed.
    pub(super) unsafe fn for_accepted_finite_boot()->Self{Self(())}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Profile {
    bark_ticks: u32,
    bite_ticks: u32,
}
impl Profile {
    /// Matches OnePlus's integer milliseconds -> WDT_HZ conversion. Tick counts
    /// are exact; elapsed seconds remain unverified until physical qualification.
    pub(super) fn source_millis(bark_ms: u32, bite_ms: u32) -> Result<Self> {
        let ticks = |ms: u32| (u64::from(ms) * u64::from(SOURCE_HZ)) / 1000;
        Self::ticks(ticks(bark_ms), ticks(bite_ms))
    }
    fn ticks(bark: u64, bite: u64) -> Result<Self> {
        if bark == 0 || bite <= bark || bite > u64::from(COUNTER_MASK) {
            return Err(Error::Range);
        }
        Ok(Self { bark_ticks: bark as u32, bite_ticks: bite as u32 })
    }
    pub(super) fn bark_ticks(self) -> u32 {
        self.bark_ticks
    }
    pub(super) fn bite_ticks(self) -> u32 {
        self.bite_ticks
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Snapshot {
    pub enable: u32,
    pub status: u32,
    pub bark: u32,
    pub bite: u32,
}
impl Snapshot {
    pub(super) fn counter(self) -> u32 {
        (self.status >> 1) & COUNTER_MASK
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum State {
    Observed,
    Armed,
    Disarmed,
    Uncertain,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PetReadback {
    pub before: Snapshot,
    pub after: Snapshot,
}
impl PetReadback {
    /// Positive evidence only. A small/asynchronously sampled counter may not
    /// decrease visibly; false does not establish that the reset write failed.
    pub(super) fn reset_observed(self) -> bool {
        self.after.counter() < self.before.counter()
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct RateObservation {
    pub ticks: u32,
    pub elapsed_ns: u64,
    pub estimated_hz: u64,
}
/// Arithmetic from two trusted counter/time samples, assuming less than one
/// 20-bit counter wrap and no intervening pet. It does not certify a clock rate.
pub(super) fn observe_rate(before: Snapshot, after: Snapshot, elapsed_ns: u64) -> Result<RateObservation> {
    if before.enable & 1 == 0 || after.enable & 1 == 0 || elapsed_ns == 0 || elapsed_ns > 8_000_000_000 {
        return Err(Error::Range);
    }
    let ticks = after.counter().wrapping_sub(before.counter()) & COUNTER_MASK;
    if ticks == 0 {
        return Err(Error::CounterStopped);
    }
    Ok(RateObservation { ticks, elapsed_ns, estimated_hz: u64::from(ticks) * 1_000_000_000 / elapsed_ns })
}

pub(super) struct Owner<R> {
    io: R,
    state: State,
    profile: Option<Profile>,
}
impl<R: Registers> Owner<R> {
    pub(super) fn new(io: R) -> Self {
        Self { io, state: State::Observed, profile: None }
    }
    pub(super) fn state(&self) -> State {
        self.state
    }
    /// At most eight read pairs; unlike downstream pet_watchdog's stabilization
    /// loop, this cannot spin indefinitely if the counter keeps changing.
    pub(super) fn snapshot(&mut self) -> Result<Snapshot> {
        self.io.barrier();
        let enable = self.io.read32(ENABLE);
        let bark = self.io.read32(BARK);
        let bite = self.io.read32(BITE);
        for _ in 0..READ_ATTEMPTS {
            let first = self.io.read32(STATUS);
            let second = self.io.read32(STATUS);
            if first == second {
                return Ok(Snapshot { enable, status: second, bark, bite });
            }
        }
        Err(Error::Unstable)
    }
    pub(super) fn arm(&mut self, profile: Profile, _permit: &RecoveryPermit) -> Result<Snapshot> {
        if !matches!(self.state, State::Observed | State::Disarmed) {
            return Err(Error::State);
        }
        let before = self.snapshot()?;
        if before.enable & !3 != 0 {
            return Err(Error::Readback);
        }
        // Exact mainline KPSS sequence; OnePlus confirms these register offsets.
        // State becomes uncertain before the first write, and errors never
        // silently disable a watchdog that might already be guarding the CPU.
        self.state = State::Uncertain;
        self.io.write32(ENABLE, 0);
        self.io.barrier();
        self.io.write32(RESET, 1);
        self.io.barrier();
        self.io.write32(BARK, profile.bark_ticks);
        self.io.write32(BITE, profile.bite_ticks);
        self.io.write32(ENABLE, 1);
        self.io.barrier();
        let observed = self.snapshot()?;
        if !Self::matches(observed, profile) {
            return Err(Error::Readback);
        }
        self.profile = Some(profile);
        self.state = State::Armed;
        Ok(observed)
    }
    fn matches(snapshot: Snapshot, profile: Profile) -> bool {
        snapshot.enable == 1 && snapshot.bark == profile.bark_ticks && snapshot.bite == profile.bite_ticks
    }
    /// Only the guarded operation's owner may pet after known progress. Never
    /// attach an independent CPU/IRQ timer that continues feeding a stuck SMC.
    pub(super) fn pet(&mut self) -> Result<PetReadback> {
        if self.state != State::Armed {
            return Err(Error::State);
        }
        let profile = self.profile.ok_or(Error::State)?;
        let before = self.snapshot()?;
        if !Self::matches(before, profile) {
            self.state = State::Uncertain;
            return Err(Error::Readback);
        }
        self.state = State::Uncertain;
        self.io.write32(RESET, 1);
        self.io.barrier();
        let after = self.snapshot()?;
        if !Self::matches(after, profile) {
            self.state = State::Uncertain;
            return Err(Error::Readback);
        }
        self.state = State::Armed;
        Ok(PetReadback { before, after })
    }
    /// Explicit healthy-owner cleanup only. Never call to "recover" an unknown
    /// secure-world operation; keeping the bite armed is the recovery mechanism.
    pub(super) fn disarm_after_completed_operation(&mut self) -> Result<Snapshot> {
        if self.state != State::Armed {
            return Err(Error::State);
        }
        self.state = State::Uncertain;
        self.io.write32(ENABLE, 0);
        self.io.barrier();
        let observed = self.snapshot()?;
        if observed.enable != 0 {
            return Err(Error::Readback);
        }
        self.state = State::Disarmed;
        self.profile = None;
        Ok(observed)
    }
}
// Deliberately no Drop action, automatic pet, GIC setup, DLOAD write or SCM call.
