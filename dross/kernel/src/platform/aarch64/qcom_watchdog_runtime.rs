// SPDX-License-Identifier: GPL-2.0-only
//! Fixed whole-boot guard for finite native device probes. The accepted OnePlus
//! recovery evidence is results/oneplus-6/port-20261111/wifi/watchdog-bite-video-review.json.
//! This is not a long-lived runtime watchdog: there are no pets or user controls.
use super::{
    qcom_recovery::{ResetPlatform, ResetPrepared},
    qcom_watchdog::{
        self as wdt, Mmio, Owner, Profile, ProgrammingClaim, RecoveryPermit, Registers, Snapshot,
    },
};
use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::Error;
use spin::Mutex;
const BARK_MS: u32 = 15_000;
const BITE_MS: u32 = 18_000;
// Conservative upper bound of the accepted timer qualification interval; it
// shortens admission rather than promising an internal reset/display instant.
const MAX_HZ: u64 = 34_500;
const MIN_HZ: u64 = 31_000;
const MARGIN_NS: u64 = 1_000_000_000;
const POWER_BUDGET_NS: u64 = 5_000_000_000;
const PAS_BUDGET_NS: u64 = 4_000_000_000;
const MSS_BUDGET_NS: u64 = 12_000_000_000;
const MSS_MIN_BUDGET_NS: u64 = 2_000_000_000;
const ADSP_LIFECYCLE_BUDGET_NS:u64=12_000_000_000;
const ADSP_LIFECYCLE_MIN_NS:u64=2_000_000_000;
const UFS_HANDOFF_BUDGET_NS: u64 = 2_000_000_000;
// WLFW discovery and start-up to FW_READY take whatever the boot guard has left
// up to the maximum; admission still needs the original fixed 6 s window.
const WLFW_DISCOVERY_BUDGET_NS: u64 = 10_000_000_000;
const WLFW_DISCOVERY_MIN_NS: u64 = 6_000_000_000;
const TOUCH_CONFIGURE_BUDGET_NS:u64=2_000_000_000;
const TOUCH_POLL_BUDGET_NS:u64=1_000_000_000;
/// One step of a bounded wait for a key press; same shape and pet window as a touch poll.
const KEY_WAIT_BUDGET_NS: u64 = 1_000_000_000;
const TOUCH_DISCOVER_BUDGET_NS: u64 = 4_000_000_000;
// A person needs far more than the 18 s bite to answer an on-screen prompt, and
// a modem location session runs for minutes. WATCHDOG.md allows only the owner
// of a guarded operation to pet, after known progress, so a pet belongs to the
// kind in flight and is never a general keep-alive. One rule covers every kind
// that may pet, in three parts:
//
// - not before the part of its own window the kind was reserved with - two
//   seconds for a touch poll, so anything that pets has spent most of its budget
//   on the real work first, and no wait for a WLFW start-up, whose progress is
//   an event rather than a duration;
// - only inside the pet window the operation was reserved with, which is its own
//   span from its own origin: a touch poll may pet for 60 s from arming, a
//   WLFW start-up once for the same 60 s before the WLAN window opens, a modem
//   session for its configured length from the first serve step, and every other
//   kind for none at all. When the span ends the pets stop and the boot ends
//   under the watchdog as it does today;
// - and only once a low counter proves the previous pet reset the timer, which
//   is what `rearm` holds.
const PET_AFTER_NS: u64 = 2_000_000_000;
const TOUCH_PET_SPAN_NS: u64 = 60_000_000_000;
/// One bounded step of the modem serve loop: refresh, host services, routing,
/// liveness. It is a few milliseconds at most, and the caller sleeps between
/// steps, so this is the same shape as a touch poll.
const MODEM_SERVE_BUDGET_NS: u64 = 1_000_000_000;
/// A modem session may be asked for at most this long. The device tree value is
/// refused above it, so a mistaken build cannot run the phone's modem for an
/// hour with the watchdog fed.
pub(super) const MODEM_SESSION_MAX_NS: u64 = 1_800_000_000_000;
/// One step of a USB session: the kernel reads the controller's DSTS and pets
/// only if the core runs, the link is on and the host's start-of-frame number
/// moves (`qcom_usb_power::link_live`). The step takes well under a millisecond;
/// the budget is the modem step's.
const USB_SESSION_BUDGET_NS: u64 = 1_000_000_000;
/// A USB session may be asked for at most this long (10 min, the coordinator's
/// cap until the user raises it). The image's `/chosen` value is refused above it.
pub(super) const USB_SESSION_MAX_NS: u64 = 600_000_000_000;
// Counter ticks a fresh reset may show beyond the time since the pet.
const PET_SLACK_TICKS: u64 = 64;
// WLAN start-up after FW_READY (copy engines, HTC, WMI) needs more than what is
// left of the boot guard. A healthily completed WLFW start-up is proven
// progress; it pets once, within the same 60 s span, and one nonrenewable WLAN
// start window of up to 10 s (at least 3 s) follows. Nothing else changes.
const WLAN_START_BUDGET_NS: u64 = 10_000_000_000;
const WLAN_START_MIN_NS: u64 = 3_000_000_000;
const RMTFS_SNAPSHOT_BUDGET_NS:u64=4_000_000_000;
const RMTFS_SNAPSHOT_MIN_NS:u64=2_000_000_000;
const ADSP_INVENTORY_BUDGET_NS: u64 = 1_000_000_000;
// Normal use (`dross,deadline-guard` in /chosen, instead of the probe request): the phone is a computer someone is
// using, not a finite probe. The hardware watchdog is not armed and never written. The guard is the same state
// machine over a counter kept here (`Count`), so every guarded operation keeps its budget and its deadline checks,
// and none of them has to pet or be given a session. The guard's own once-per-boot rules (`Core::once_per_boot`)
// are the probe's: in normal use the modem start, ADSP start, storage snapshot and firmware discovery are refused a
// second time only by their own owners (qcom_mss_session, qcom_adsp_prepare, qcom_rmtfs, qcom_wlfw), because the
// hardware behind them is started once (TZ authenticates it) and a restart of their driver is a handoff of the
// running session. The WLAN start window keeps its rule in both modes: it is the one refusal that comes before
// that start touches anything, and a second start would fail after taking a ticket, which faults the guard. The
// kernel renews that counter from its timer interrupt, which is what stands in for the pets: an operation's budget
// is always measured against a countdown with at least 12 s left. Nothing here can reset the phone. The way out of
// a hang is the PMIC's own power-key reset (hold power about 12 s:
// results/oneplus-6/port-20261111/buttons/resin-sources-1.md), which Dross never touches.
static KERNEL_FEEDS: AtomicBool = AtomicBool::new(false);
/// What the guard counts on: the hardware watchdog for a probe, or a counter of its own in normal use.
pub(super) enum Count {
    Hardware(Mmio),
    /// The registers as the hardware would show them, from the boot clock: `since` is the last RESET write. The
    /// count is taken at each barrier, so the two STATUS reads of one sample agree as the hardware's do.
    Deadline { words: [u32; 6], since: u64, count: u32 },
}
impl Registers for Count {
    fn read32(&mut self, offset: usize) -> u32 {
        match self {
            Self::Hardware(io) => io.read32(offset),
            Self::Deadline { count, .. } if offset == wdt::STATUS => *count << 1,
            Self::Deadline { words, .. } => words.get(offset / 4).copied().unwrap_or(0),
        }
    }
    fn write32(&mut self, offset: usize, value: u32) {
        match self {
            Self::Hardware(io) => io.write32(offset, value),
            Self::Deadline { since, .. } if offset == wdt::RESET => *since = crate::time::now_ns(),
            Self::Deadline { words, .. } => {
                if let Some(word) = words.get_mut(offset / 4) {
                    *word = value;
                }
            }
        }
    }
    fn barrier(&mut self) {
        match self {
            Self::Hardware(io) => io.barrier(),
            Self::Deadline { words, since, count } => {
                let running = words[wdt::ENABLE / 4] & 1 != 0;
                let ticks = crate::time::now_ns().saturating_sub(*since) / 1000 * u64::from(wdt::SOURCE_HZ) / 1_000_000;
                *count = if running { ticks.min(u64::from(wdt::COUNTER_MASK)) as u32 } else { 0 };
            }
        }
    }
}
/// The boot-clock time of the next look at the watchdog.
static NEXT_FEED_NS: AtomicU64 = AtomicU64::new(0);
/// How often the timer interrupt looks; a pet follows only 2 s after the last (`PET_AFTER_NS`).
const FEED_LOOK_NS: u64 = 1_000_000_000;
/// How soon it looks again when the guard was in use at that instant.
const FEED_RETRY_NS: u64 = 10_000_000;
static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);
static CLAIMED: AtomicBool = AtomicBool::new(false);
static BOOT: Mutex<Slot> = Mutex::new(Slot::Empty);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Power(u64),
    Pas,
    Mss,
    AdspLifecycle,
    UfsHandoff,
    WlfwDiscovery,
    AdspInventory,
    RmtfsSnapshot,
    TouchDiscover,
    TouchConfigure,
    TouchPoll,
    KeyWait,
    WlanStart,
    ModemServe,
    UsbSession,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Ticket {
    epoch: u64,
    id: u64,
    kind: Kind,
    expires: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Armed,
    Faulted,
}
struct Core<R> {
    owner: Owner<R>,
    profile: Profile,
    /// When the current countdown began: arming, or a pet proven by a reset counter.
    armed_at: u64,
    origin: u64,
    /// A pet whose counter reset is not yet visible. The deadline moves only
    /// once a sample proves it; until then the old countdown stands.
    rearm: Option<u64>,
    /// The pet window of the operation in flight, as the rule above describes.
    /// A zero span means the kind in flight may not pet, which is every kind
    /// except a touch poll, a WLFW start-up and a modem serve step.
    pet_after: u64,
    pet_origin: u64,
    pet_span: u64,
    /// The session length the modem service was allowed for, and when its first
    /// serve step ran. Zero and `None` mean no session was ever allowed.
    modem_span: u64,
    modem_origin: Option<u64>,
    /// The same for a USB session.
    usb_span: u64,
    usb_origin: Option<u64>,
    last_now: u64,
    last_counter: u32,
    epoch: u64,
    next_id: u64,
    active: Option<Ticket>,
    mss_used: bool,
    adsp_used:bool,
    wlfw_used: bool,
    wlan_start_used: bool,
    rmtfs_used:bool,
    ready: bool,
    state: State,
    /// Normal use: the timer interrupt feeds too, on any CPU, between a caller reading the clock and taking the
    /// guard. A time before the last one seen is then that race, not a clock running backwards.
    kernel_feeds: bool,
}
impl<R> Core<R> {
    /// Whether the guard's once-per-boot rules apply: in a probe, not in normal use (see the note above `Count`).
    fn once_per_boot(&self) -> bool {
        !self.kernel_feeds
    }
}
impl<R: Registers> Core<R> {
    fn new(
        owner: Owner<R>,
        profile: Profile,
        armed_at: u64,
        now: u64,
        snapshot: Snapshot,
        epoch: u64,
    ) -> Result<Self, (Error, Owner<R>)> {
        if owner.state() != wdt::State::Armed
            || epoch == 0
            || now < armed_at
            || snapshot.enable != 1
            || snapshot.bark != profile.bark_ticks()
            || snapshot.bite != profile.bite_ticks()
        {
            return Err((Error::AccessDenied, owner));
        }
        Ok(Self {
            owner,
            profile,
            armed_at,
            origin: armed_at,
            rearm: None,
            pet_after: 0,
            pet_origin: armed_at,
            pet_span: 0,
            modem_span: 0,
            modem_origin: None,
            usb_span: 0,
            usb_origin: None,
            last_now: now,
            last_counter: snapshot.counter(),
            epoch,
            next_id: 1,
            active: None,
            mss_used: false,
            adsp_used:false,
            wlfw_used: false,
            wlan_start_used: false,
            rmtfs_used:false,
            ready: false,
            state: State::Armed,
            kernel_feeds: false,
        })
    }
    fn fail<T>(&mut self, error: Error) -> Result<T, Error> {
        self.state = State::Faulted;
        Err(error)
    }
    fn health(&mut self, now: u64) -> Result<u64, Error> {
        let now = if self.kernel_feeds { now.max(self.last_now) } else { now };
        if self.state != State::Armed || self.owner.state() != wdt::State::Armed {
            return self.fail(Error::AccessDenied);
        }
        let sample = match self.owner.snapshot() {
            Ok(s) => s,
            Err(_) => return self.fail(Error::AccessDenied),
        };
        if sample.enable != 1
            || sample.bark != self.profile.bark_ticks()
            || sample.bite != self.profile.bite_ticks()
            || now < self.last_now
        {
            return self.fail(Error::AccessDenied);
        }
        let reset_seen = self.rearm.is_some_and(|t| {
            now >= t
                && u64::from(sample.counter())
                    <= (now - t) * MAX_HZ / 1_000_000_000 + PET_SLACK_TICKS
        });
        if reset_seen {
            self.armed_at = self.rearm.take().unwrap();
            self.last_now = now;
            self.last_counter = sample.counter();
        }
        if sample.counter() < self.last_counter {
            return self.fail(Error::AccessDenied);
        }
        let elapsed = now - self.last_now;
        let delta = u64::from(sample.counter() - self.last_counter);
        // The rate is the hardware oscillator's to get wrong; the deadline guard's counter is the boot clock itself.
        if elapsed >= 5_000_000 && !self.kernel_feeds {
            let rate = delta * 1_000_000_000 / elapsed;
            if !(MIN_HZ..=MAX_HZ).contains(&rate) {
                return self.fail(Error::AccessDenied);
            }
        }
        let absolute = self
            .armed_at
            .checked_add(u64::from(self.profile.bark_ticks()) * 1_000_000_000 / MAX_HZ)
            .ok_or(Error::OutOfRange)?;
        if now >= absolute || sample.counter() >= self.profile.bark_ticks() {
            return self.fail(Error::TimedOut);
        }
        let remaining = (absolute - now)
            .min(u64::from(self.profile.bark_ticks() - sample.counter()) * 1_000_000_000 / MAX_HZ);
        self.last_now = now;
        self.last_counter = sample.counter();
        Ok(remaining)
    }
    fn reserve(
        &mut self,
        kind: Kind,
        now: u64,
        budget: u64,
        remaining: u64,
    ) -> Result<Ticket, Error> {
        if remaining < budget.checked_add(MARGIN_NS).ok_or(Error::OutOfRange)? {
            return Err(Error::TimedOut);
        }
        let ticket = Ticket {
            epoch: self.epoch,
            id: self.next_id,
            kind,
            expires: now.checked_add(budget).ok_or(Error::OutOfRange)?,
        };
        self.next_id = self.next_id.checked_add(1).ok_or(Error::OutOfRange)?;
        self.active = Some(ticket);
        // The pet window travels with the kind, so the rule in `pet_now` stays
        // one rule and the difference between kinds is data: a touch poll for
        // 60 s from arming after two seconds of its own window, a WLFW start-up
        // for the same 60 s with no wait because FW_READY and mission mode are
        // themselves the progress - and only while the WLAN start window, which
        // must never pet, has not begun - a modem serve step for the session
        // length from its own first step, and nothing else at all.
        let (after, span) = match kind {
            Kind::TouchPoll | Kind::KeyWait => (PET_AFTER_NS, TOUCH_PET_SPAN_NS),
            Kind::WlfwDiscovery => {
                (0, if self.wlan_start_used { 0 } else { TOUCH_PET_SPAN_NS })
            }
            Kind::ModemServe => (PET_AFTER_NS, self.modem_span),
            Kind::UsbSession => (PET_AFTER_NS, self.usb_span),
            _ => (0, 0),
        };
        self.pet_after = after;
        self.pet_span = span;
        self.pet_origin = match kind {
            Kind::ModemServe => *self.modem_origin.get_or_insert(now),
            Kind::UsbSession => *self.usb_origin.get_or_insert(now),
            _ => self.origin,
        };
        Ok(ticket)
    }
    /// The one pet rule, shared by every kind that may feed the watchdog. The
    /// caller has already checked that this ticket is the operation in flight,
    /// which is what makes a pet the owner's word and nobody else's.
    fn pet_now(&mut self, now: u64) -> Result<(), Error> {
        if self.pet_span == 0 || self.rearm.is_some() {
            return Ok(());
        }
        // In normal use the timer interrupt's feed may have moved `armed_at` past a caller's reading of the clock.
        if now.saturating_sub(self.armed_at) < self.pet_after || now.saturating_sub(self.pet_origin) >= self.pet_span {
            return Ok(());
        }
        match self.owner.pet() {
            Ok(readback) if readback.reset_observed() => {
                self.armed_at = now;
                self.last_now = now;
                self.last_counter = readback.after.counter();
            }
            Ok(_) => self.rearm = Some(now),
            Err(_) => return self.fail(Error::AccessDenied),
        }
        Ok(())
    }
    /// The session length the modem service may pet for, asked for once at
    /// admission. Nothing may ask twice or change it while a session runs.
    fn allow_modem_service(&mut self, span_ns: u64) -> Result<(), Error> {
        if span_ns == 0
            || span_ns > MODEM_SESSION_MAX_NS
            || self.modem_span != 0
            || self.modem_origin.is_some()
        {
            return Err(Error::InvalidArgs);
        }
        self.modem_span = span_ns;
        Ok(())
    }
    fn borrow_modem_service(&mut self, now: u64) -> Result<Ticket, Error> {
        if self.modem_span == 0 || !self.ready {
            return Err(Error::NotSupported);
        }
        if self.active.is_some() {
            return Err(Error::Busy);
        }
        let remaining = self.health(now)?;
        self.reserve(Kind::ModemServe, now, MODEM_SERVE_BUDGET_NS, remaining)
    }
    /// A USB session's length, asked for once when the USB lease is taken, from
    /// the value the image carries. As for the modem: never twice, never above the cap.
    fn allow_usb_session(&mut self, span_ns: u64) -> Result<(), Error> {
        if span_ns == 0 || span_ns > USB_SESSION_MAX_NS || self.usb_span != 0 || self.usb_origin.is_some() {
            return Err(Error::InvalidArgs);
        }
        self.usb_span = span_ns;
        Ok(())
    }
    fn borrow_usb_session(&mut self, now: u64) -> Result<Ticket, Error> {
        if self.usb_span == 0 || !self.ready {
            return Err(Error::NotSupported);
        }
        if self.active.is_some() {
            return Err(Error::Busy);
        }
        let remaining = self.health(now)?;
        self.reserve(Kind::UsbSession, now, USB_SESSION_BUDGET_NS, remaining)
    }
    fn borrow(&mut self, kind: Kind, now: u64, budget: u64) -> Result<Ticket, Error> {
        if !self.ready {
            return Err(Error::NotSupported);
        }
        if self.active.is_some() {
            return Err(Error::Busy);
        }
        let remaining = self.health(now)?;
        self.reserve(kind, now, budget, remaining)
    }
    fn borrow_mss(&mut self, now: u64) -> Result<Ticket, Error> {
        if !self.ready {
            return Err(Error::NotSupported);
        }
        if self.mss_used && self.once_per_boot() {
            return Err(Error::AccessDenied);
        }
        if self.active.is_some() {
            return Err(Error::Busy);
        }
        let remaining = self.health(now)?;
        let budget = remaining
            .checked_sub(MARGIN_NS)
            .ok_or(Error::TimedOut)?
            .min(MSS_BUDGET_NS);
        if budget < MSS_MIN_BUDGET_NS {
            return Err(Error::TimedOut);
        }
        let ticket = self.reserve(Kind::Mss, now, budget, remaining)?;
        self.mss_used = true;
        Ok(ticket)
    }
    fn borrow_rmtfs_snapshot(&mut self,now:u64)->Result<Ticket,Error>{
        if !self.ready{return Err(Error::NotSupported)}
        if self.rmtfs_used&&self.once_per_boot(){return Err(Error::AccessDenied)}
        if self.active.is_some(){return Err(Error::Busy)}
        let remaining=self.health(now)?;
        let budget=remaining.checked_sub(MARGIN_NS).ok_or(Error::TimedOut)?.min(RMTFS_SNAPSHOT_BUDGET_NS);
        if budget<RMTFS_SNAPSHOT_MIN_NS{return Err(Error::TimedOut)}
        let ticket=self.reserve(Kind::RmtfsSnapshot,now,budget,remaining)?;self.rmtfs_used=true;Ok(ticket)
    }
    fn borrow_adsp_lifecycle(&mut self,now:u64)->Result<Ticket,Error>{
        if !self.ready{return Err(Error::NotSupported)}
        if self.adsp_used&&self.once_per_boot(){return Err(Error::AccessDenied)}
        if self.active.is_some(){return Err(Error::Busy)}
        let remaining=self.health(now)?;
        let budget=remaining.checked_sub(MARGIN_NS).ok_or(Error::TimedOut)?.min(ADSP_LIFECYCLE_BUDGET_NS);
        if budget<ADSP_LIFECYCLE_MIN_NS{return Err(Error::TimedOut)}
        let ticket=self.reserve(Kind::AdspLifecycle,now,budget,remaining)?;
        self.adsp_used=true;Ok(ticket)
    }
    fn borrow_wlfw_discovery(&mut self, now: u64) -> Result<Ticket, Error> {
        if !self.ready {
            return Err(Error::NotSupported);
        }
        if self.wlfw_used && self.once_per_boot() {
            return Err(Error::AccessDenied);
        }
        if self.active.is_some() {
            return Err(Error::Busy);
        }
        let remaining = self.health(now)?;
        let budget = remaining
            .checked_sub(MARGIN_NS)
            .ok_or(Error::TimedOut)?
            .min(WLFW_DISCOVERY_BUDGET_NS);
        if budget < WLFW_DISCOVERY_MIN_NS {
            return Err(Error::TimedOut);
        }
        let ticket = self.reserve(Kind::WlfwDiscovery, now, budget, remaining)?;
        self.wlfw_used = true;
        Ok(ticket)
    }
    /// One WLAN start window after the WLFW pet; ShouldWait while its reset is unseen.
    fn borrow_wlan_start(&mut self, now: u64) -> Result<Ticket, Error> {
        if !self.ready {
            return Err(Error::NotSupported);
        }
        if self.wlan_start_used || !self.wlfw_used {
            return Err(Error::AccessDenied);
        }
        if self.active.is_some() {
            return Err(Error::Busy);
        }
        let remaining = self.health(now)?;
        if self.rearm.is_some() {
            return Err(Error::ShouldWait);
        }
        let budget = remaining.checked_sub(MARGIN_NS).ok_or(Error::TimedOut)?.min(WLAN_START_BUDGET_NS);
        if budget < WLAN_START_MIN_NS {
            return Err(Error::TimedOut);
        }
        let ticket = self.reserve(Kind::WlanStart, now, budget, remaining)?;
        self.wlan_start_used = true;
        Ok(ticket)
    }
    fn verify(&mut self, ticket: Ticket, now: u64, deadline: u64) -> Result<(), Error> {
        if self.active != Some(ticket) || ticket.epoch != self.epoch {
            return self.fail(Error::AccessDenied);
        }
        let remaining = self.health(now)?;
        if deadline <= now
            || deadline > ticket.expires
            || now >= ticket.expires
            || remaining < deadline - now + MARGIN_NS
        {
            return self.fail(Error::TimedOut);
        }
        Ok(())
    }
    fn complete(&mut self, ticket: Ticket, now: u64) -> Result<(), Error> {
        self.finish(ticket, now, true)
    }
    /// `complete` for a step whose progress test failed: custody returns, nothing pets.
    fn complete_without_progress(&mut self, ticket: Ticket, now: u64) -> Result<(), Error> {
        self.finish(ticket, now, false)
    }
    fn finish(&mut self, ticket: Ticket, now: u64, progressed: bool) -> Result<(), Error> {
        if self.active != Some(ticket) || ticket.epoch != self.epoch {
            return self.fail(Error::AccessDenied);
        }
        self.health(now)?;
        if now >= ticket.expires {
            return self.fail(Error::TimedOut);
        }
        // Return custody to the global guard. The actual WDT stays armed;
        // no ENABLE write or disarm. Only the kind in flight may pet, and only
        // under the one rule in `pet_now`; a kind with no pet window returns
        // without touching the hardware.
        if progressed {
            self.pet_now(now)?;
        }
        self.active = None;
        Ok(())
    }
    fn abandon(&mut self, ticket: Ticket) {
        if self.active == Some(ticket) {
            self.state = State::Faulted;
        }
    }
    /// The kernel's own renewal in normal use, under the same rules as an operation's pet. A guard that is
    /// faulted or fails its checks is not renewed: its operations are refused from then on.
    fn feed(&mut self, now: u64) -> Result<(), Error> {
        if self.state != State::Armed {
            return Err(Error::AccessDenied);
        }
        self.health(now)?;
        if self.rearm.is_some() || now.saturating_sub(self.armed_at) < PET_AFTER_NS {
            return Ok(());
        }
        match self.owner.pet() {
            Ok(readback) if readback.reset_observed() => {
                self.armed_at = now;
                self.last_now = now;
                self.last_counter = readback.after.counter();
            }
            Ok(_) => self.rearm = Some(now),
            Err(_) => return self.fail(Error::AccessDenied),
        }
        Ok(())
    }
}
struct Pins {
    reset: Option<ResetPlatform>,
    prepared: Option<ResetPrepared>,
    claim: Option<ProgrammingClaim>,
    owner: Option<Owner<Count>>,
}
impl Pins {
    fn new(reset: ResetPlatform) -> Self {
        Self {
            reset: Some(reset),
            prepared: None,
            claim: None,
            owner: None,
        }
    }
}
struct Armed {
    core: Core<Count>,
    _pins: Pins,
}
enum Slot {
    Empty,
    Preparing,
    Armed(Armed),
    Failed(Pins),
}
struct Admission {
    reset: ResetPlatform,
    /// Normal use (`dross,deadline-guard`) rather than a probe (`dross,native-probe-watchdog`).
    normal_use: bool,
}
fn admit(fdt: &fdt::Fdt<'_>) -> Result<Option<Admission>, &'static str> {
    let Some(chosen) = fdt.find_node("/chosen") else {
        return Ok(None);
    };
    // A probe or normal use, never both: a normal image carries none of the probe's rules.
    let (flag, normal_use) = match (chosen.property("dross,native-probe-watchdog"), chosen.property("dross,deadline-guard")) {
        (None, None) => return Ok(None),
        (Some(flag), None) => (flag, false),
        (None, Some(flag)) => (flag, true),
        (Some(_), Some(_)) => return Err("both a finite probe and normal use requested"),
    };
    if !flag.value.is_empty()
        || chosen.property("dross,watchdog-qualification").is_some()
        || chosen.property("dross,recovery-inventory").is_some()
    {
        return Err("conflicting or malformed finite watchdog request");
    }
    if !wdt::admitted(fdt) {
        return Err("watchdog descriptor unavailable");
    }
    // This accepted image cohort is deliberately restricted to the observed
    // SDM845/Adreno630v1 handset platform, not inferred from the request flag.
    if !fdt.all_nodes().any(|n| {
        n.compatible()
            .is_some_and(|c| c.all().any(|s| s == "qcom,kgsl-3d0"))
            && n.property("qcom,chipid").and_then(|p| p.as_usize()) == Some(0x06030001)
    }) {
        return Err("finite recovery board cohort unavailable");
    }
    let reset = ResetPlatform::admit(fdt).ok_or("stock reset descriptor unavailable")?;
    Ok(Some(Admission { reset, normal_use }))
}
fn fresh_counter(
    owner: &mut Owner<Count>,
    initial: Snapshot,
    start: u64,
) -> Result<(u64, Snapshot), &'static str> {
    // The handset measured15,783,112 spin polls/sec:10ms needs about158k.
    // Use10M as the stopped-time fallback, plus the independent100ms deadline.
    // Evidence: results/oneplus-6/port-20261111/watchdog-timer-3/counter-crop.png.
    for _ in 0..10_000_000 {
        let now = crate::time::now_ns();
        if now < start || now - start > 100_000_000 {
            return Err("fresh watchdog sample deadline");
        }
        if now - start >= 10_000_000 {
            let snapshot = owner.snapshot().map_err(|_| "fresh watchdog snapshot")?;
            let rate = wdt::observe_rate(initial, snapshot, now - start)
                .map_err(|_| "watchdog counter not progressing")?;
            if !(MIN_HZ..=MAX_HZ).contains(&rate.estimated_hz) {
                return Err("watchdog rate outside accepted bound");
            }
            return Ok((now, snapshot));
        }
        core::hint::spin_loop();
    }
    Err("fresh watchdog sample poll limit")
}
/// Fixed trusted-image opt-in only. False means no mutation and no providers.
/// Requested admission/initialization failure must abort the finite probe boot.
pub(super) fn arm_if_requested(fdt: &fdt::Fdt<'_>) -> Result<bool, &'static str> {
    let Some(admission) = admit(fdt)? else {
        return Ok(false);
    };
    let modem_session = modem_session_ms(fdt)?;
    let deadline_only = admission.normal_use;
    {
        let mut slot = BOOT.lock();
        if !matches!(*slot, Slot::Empty) {
            return Err("finite watchdog already initialized");
        }
        *slot = Slot::Preparing;
    }
    let mut pins = Pins::new(admission.reset);
    let result = (|| {
        pins.claim =
            Some(ProgrammingClaim::acquire().map_err(|_| "watchdog programming already owned")?);
        CLAIMED.store(true, Ordering::Release);
        let mapped = crate::mem::map_mmio(wdt::BASE, wdt::BYTES);
        // SAFETY: descriptor admission and unique programming claim above.
        let io =
            unsafe { Mmio::new(mapped, wdt::BASE, wdt::BYTES) }.map_err(|_| "watchdog mapping")?;
        pins.owner = Some(Owner::new(Count::Hardware(io)));
        if pins
            .owner
            .as_mut()
            .unwrap()
            .snapshot()
            .map_err(|_| "inherited watchdog snapshot")?
            .enable
            != 0
        {
            return Err("inherited watchdog is active");
        }
        if deadline_only {
            // The hardware has been read, found off, and is left alone from here: the claim keeps everyone else
            // off its page too.
            pins.owner = Some(Owner::new(Count::Deadline { words: [0; 6], since: crate::time::now_ns(), count: 0 }));
        }
        pins.prepared = Some(super::qcom_recovery::prepare_reset_admitted(
            pins.reset.as_ref().unwrap(),
        )?);
        let profile =
            Profile::source_millis(BARK_MS, BITE_MS).map_err(|_| "fixed watchdog profile")?;
        // SAFETY: compiled accepted cohort, exact descriptor, actual exclusive
        // owner and acknowledged fixed reset preparation are all retained.
        let permit = unsafe { RecoveryPermit::for_accepted_finite_boot() };
        let started = crate::time::now_ns();
        let initial = pins
            .owner
            .as_mut()
            .unwrap()
            .arm(profile, &permit)
            .map_err(|_| "watchdog arm/readback")?;
        let sample_start = crate::time::now_ns();
        let (sampled, snapshot) = if deadline_only {
            // Nothing to qualify: one later sample, for the same records as a probe's.
            let owner = pins.owner.as_mut().unwrap();
            (crate::time::now_ns(), owner.snapshot().map_err(|_| "deadline guard sample")?)
        } else {
            fresh_counter(pins.owner.as_mut().unwrap(), initial, sample_start)?
        };
        crate::println!(
            "qcom-probe-guard: enable={:08x} bark={} bite={} initial={} sampled={} elapsed_ns={}",
            snapshot.enable,
            snapshot.bark,
            snapshot.bite,
            initial.counter(),
            snapshot.counter(),
            sampled - sample_start
        );
        let epoch = NEXT_EPOCH
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .map_err(|_| "watchdog epoch exhausted")?;
        let core = Core::new(
            pins.owner.take().unwrap(),
            profile,
            started,
            sampled,
            snapshot,
            epoch,
        )
        .map_err(|(_, owner)| {
            pins.owner = Some(owner);
            "watchdog held-owner state"
        })?;
        Ok(core)
    })();
    let core = match result {
        Ok(core) => core,
        Err(error) => {
            *BOOT.lock() = Slot::Failed(pins);
            return Err(error);
        }
    };
    *BOOT.lock() = Slot::Armed(Armed { core, _pins: pins });
    // SAFETY: both providers borrow only the actual admitted/armed/progressing
    // owner above. They neither create another WDT nor infer proof from flags.
    let installation =
        unsafe { super::qcom_power::install_operation_guard_provider(power_provider) }
            .and_then(|_| unsafe { super::qcom_pas::install_qualified_provider(pas_provider) });
    if installation.is_err() {
        with_core(|core| core.fail::<()>(Error::AccessDenied)).ok();
        return Err("finite guard provider registration");
    }
    with_core(|core| {
        core.ready = true;
        Ok(())
    })
    .map_err(|_| "finite guard activation")?;
    if deadline_only {
        with_core(|core| {
            core.kernel_feeds = true;
            // Nothing has to be given a session: the modem's and USB's steps are admitted for as long as the phone is up.
            core.modem_span = u64::MAX;
            core.usb_span = u64::MAX;
            Ok(())
        })
        .map_err(|_| "normal-use activation")?;
        KERNEL_FEEDS.store(true, Ordering::Release);
        crate::println!("qcom-probe-guard: normal use: hardware watchdog not armed; operations keep their deadlines; hold power 12 s to reset");
        return Ok(true);
    }
    crate::println!("qcom-probe-guard: armed fixed15/18; only completed touch polls pet, for 60 s");
    if let Some(ms) = modem_session {
        with_core(|core| core.allow_modem_service(ms * 1_000_000)).map_err(|_| "modem session admission")?;
        crate::println!("qcom-probe-guard: modem serve steps may pet for {} s", ms / 1000);
    }
    Ok(true)
}
/// `dross,modem-session-ms` in /chosen (one u32): how long completed modem serve
/// steps may pet, from the first step. Absent means MODEM_SERVE is refused.
fn modem_session_ms(fdt: &fdt::Fdt<'_>) -> Result<Option<u64>, &'static str> {
    let Some(property) = fdt.find_node("/chosen").and_then(|c| c.property("dross,modem-session-ms")) else {
        return Ok(None);
    };
    let value: [u8; 4] = property.value.try_into().map_err(|_| "malformed modem session length")?;
    let ms = u64::from(u32::from_be_bytes(value));
    if ms == 0 || ms * 1_000_000 > MODEM_SESSION_MAX_NS {
        return Err("modem session length out of range");
    }
    Ok(Some(ms))
}
fn with_core<T>(f: impl FnOnce(&mut Core<Count>) -> Result<T, Error>) -> Result<T, Error> {
    let mut slot = BOOT.lock();
    match &mut *slot {
        Slot::Armed(armed) => f(&mut armed.core),
        _ => Err(Error::NotSupported),
    }
}
/// From the timer interrupt, on any CPU: renews the deadline guard's counter. Does nothing unless the image asked
/// for normal use.
pub(super) fn kernel_feed(now: u64) {
    if !KERNEL_FEEDS.load(Ordering::Acquire) || now < NEXT_FEED_NS.load(Ordering::Acquire) {
        return;
    }
    // The interrupt may have landed on a CPU that is inside the guard: look again shortly rather than wait for it.
    let Some(mut slot) = BOOT.try_lock() else {
        NEXT_FEED_NS.store(now + FEED_RETRY_NS, Ordering::Release);
        return;
    };
    if let Slot::Armed(armed) = &mut *slot {
        // The clock may have moved since the caller read it, and `health` refuses a time before its last.
        let now = crate::time::now_ns();
        if armed.core.feed(now).is_err() {
            KERNEL_FEEDS.store(false, Ordering::Release);
            drop(slot);
            crate::println!("qcom-probe-guard: the guard faulted; guarded operations are refused until a reset");
            return;
        }
    }
    NEXT_FEED_NS.store(now + FEED_LOOK_NS, Ordering::Release);
}
/// When the timer must fire next for the feed, on the boot clock; `u64::MAX` outside normal use. An idle CPU
/// with no other deadline would otherwise never take another timer interrupt.
pub(super) fn kernel_feed_due() -> u64 {
    if KERNEL_FEEDS.load(Ordering::Acquire) { NEXT_FEED_NS.load(Ordering::Acquire) } else { u64::MAX }
}
pub(super) fn kernel_mmio_owned(base: u64, bytes: u64) -> bool {
    CLAIMED.load(Ordering::Acquire)
        && bytes != 0
        && base < wdt::BASE + wdt::BYTES
        && base.checked_add(bytes).is_some_and(|end| end > wdt::BASE)
}
/// A kernel-only borrow of the real boot guard. No caller-selected timer,
/// physical address, pet or disarm operation exists. Uncertainty stays pinned.
pub(super) struct FiniteGuard {
    ticket: Ticket,
    completed: bool,
}
fn borrow(kind: Kind, budget: u64) -> Result<FiniteGuard, Error> {
    with_core(|core| core.borrow(kind, crate::time::now_ns(), budget)).map(|ticket| FiniteGuard {
        ticket,
        completed: false,
    })
}
impl FiniteGuard {
    /// Fixed admission deadline, especially for the one nonrenewable MSS session.
    pub(super) fn deadline(&self) -> u64 {
        self.ticket.expires
    }
    pub(super) fn verify_deadline(&self, now: u64, deadline: u64) -> Result<(), Error> {
        // The caller timestamp cannot extend the live watchdog window.
        let actual_now = crate::time::now_ns();
        if now > actual_now {
            return Err(Error::InvalidArgs);
        }
        with_core(|core| core.verify(self.ticket, actual_now, deadline))
    }
    pub(super) fn complete_after_healthy_operation(&mut self) -> Result<(), Error> {
        with_core(|core| core.complete(self.ticket, crate::time::now_ns()))?;
        self.completed = true;
        Ok(())
    }
    /// Healthy completion of a step that proved no progress: no pet.
    pub(super) fn complete_without_progress(&mut self) -> Result<(), Error> {
        with_core(|core| core.complete_without_progress(self.ticket, crate::time::now_ns()))?;
        self.completed = true;
        Ok(())
    }
}
impl Drop for FiniteGuard {
    fn drop(&mut self) {
        if !self.completed {
            with_core(|core| {
                core.abandon(self.ticket);
                Ok(())
            })
            .ok();
        }
    }
}
fn power_provider(profile: u64) -> Result<Box<dyn super::qcom_power::OperationGuard>, Error> {
    if ![
        super::qcom_power::UFS,
        super::qcom_power::GPU,
        super::qcom_power::MSS,
        super::qcom_power::TOUCH,
        super::qcom_power::TOUCH_COLD,
        super::qcom_power::ADSP,
        super::qcom_power::USB,
        super::qcom_power::BT,
    ].contains(&profile) {
        return Err(Error::InvalidArgs);
    }
    Ok(Box::new(borrow(Kind::Power(profile), POWER_BUDGET_NS)?))
}
// SAFETY: this exact epoch/token owns a live fixed-profile Core borrow. Healthy
// completion checks readbacks and returns custody without reentering power state.
unsafe impl super::qcom_power::OperationGuard for FiniteGuard {
    fn deadline(&self) -> u64 {
        FiniteGuard::deadline(self)
    }
    fn verify_deadline(&self, now: u64, deadline: u64) -> Result<(), Error> {
        FiniteGuard::verify_deadline(self, now, deadline)
    }
    fn complete_after_healthy_publication(&mut self) -> Result<(), Error> {
        self.complete_after_healthy_operation()
    }
}
fn pas_provider() -> Result<super::qcom_pas::Qualification, Error> {
    // Resolve real power ownership first so an absent/wrong owner never consumes
    // the global recovery borrow or starts metadata/secure-world work.
    let power = super::qcom_gpu_power::pas_power_proof()?;
    let watchdog = Box::new(borrow(Kind::Pas, PAS_BUDGET_NS)?);
    Ok(super::qcom_pas::Qualification::from_owners(power, watchdog))
}
// SAFETY: actual armed owner, monotonic counter/deadline checks and retained
// epoch/token above cover every PAS continuation and explicit healthy transfer.
unsafe impl super::qcom_pas::QualifiedWatchdogRecovery for FiniteGuard {
    fn verify_deadline(&self, now: u64, deadline: u64) -> Result<(), Error> {
        FiniteGuard::verify_deadline(self, now, deadline)
    }
    fn complete_after_definitive_auth(&mut self) -> Result<(), Error> {
        self.complete_after_healthy_operation()
    }
}
pub(super) fn borrow_mss() -> Result<FiniteGuard, Error> {
    with_core(|core| core.borrow_mss(crate::time::now_ns())).map(|ticket| FiniteGuard {
        ticket,
        completed: false,
    })
}
/// One actual lifecycle ticket, retained across stopped-handle publication and
/// any future approved stages. No fresh START borrow or user renewal exists.
pub(super) fn borrow_adsp_lifecycle()->Result<FiniteGuard,Error>{
    with_core(|core|core.borrow_adsp_lifecycle(crate::time::now_ns())).map(|ticket|FiniteGuard{ticket,completed:false})
}

/// Fixed kernel-only window for the one-shot Apps/UFS namespace handoff.
/// The caller retains master/power custody and its separate permanent namespace
/// ledger. Healthy completion returns the borrow; the boot watchdog stays armed.
pub(super) fn borrow_ufs_handoff() -> Result<FiniteGuard, Error> {
    borrow(Kind::UfsHandoff, UFS_HANDOFF_BUDGET_NS)
}

/// One fixed discovery attempt per boot in a probe, only when the complete six-second
/// window plus bark margin remains. No clipping, extension or renewal exists.
pub(super) fn borrow_wlfw_discovery() -> Result<FiniteGuard, Error> {
    with_core(|core| core.borrow_wlfw_discovery(crate::time::now_ns())).map(|ticket| FiniteGuard {
        ticket,
        completed: false,
    })
}
/// The one WLAN start window, after the healthy WLFW completion's pet is seen.
/// Waits at most 200 ms (CPU counter only) for that reset to become visible.
pub(super) fn borrow_wlan_start() -> Result<FiniteGuard, Error> {
    let start = crate::time::now_ns();
    for _ in 0..10_000_000u32 {
        match with_core(|core| core.borrow_wlan_start(crate::time::now_ns())) {
            Err(Error::ShouldWait) if crate::time::now_ns().saturating_sub(start) < 200_000_000 => core::hint::spin_loop(),
            result => return result.map(|ticket| FiniteGuard { ticket, completed: false }),
        }
    }
    Err(Error::TimedOut)
}
/// Fixed metadata-only operation; not ADSP power/PAS authority. The consumer
/// retains this actual ticket through shared-lock release and page publication.
pub(super) fn borrow_rmtfs_snapshot()->Result<FiniteGuard,Error>{
    with_core(|c|c.borrow_rmtfs_snapshot(crate::time::now_ns())).map(|ticket|FiniteGuard{ticket,completed:false})
}
/// One step of waiting for a key. Pets like a touch poll: not in the first two seconds, only inside the 60 s
/// from arming, only after the previous pet's reset is proven. No other kind of wait may pet.
pub(super) fn borrow_key_wait() -> Result<FiniteGuard, Error> {
    borrow(Kind::KeyWait, KEY_WAIT_BUDGET_NS)
}
pub(super) fn borrow_adsp_inventory() -> Result<FiniteGuard, Error> {
    borrow(Kind::AdspInventory, ADSP_INVENTORY_BUDGET_NS)
}

/// Allow a modem location session of `span_ns` for this boot, asked for once at
/// admission from the value the image carries. The cap in
/// [`MODEM_SESSION_MAX_NS`] is checked again here so a wrong device tree cannot
/// feed the watchdog for longer than the phone has been agreed to run.
pub(super) fn allow_modem_service(span_ns: u64) -> Result<(), Error> {
    with_core(|core| core.allow_modem_service(span_ns))
}

/// One bounded step of the modem serve loop. Each step is its own borrow: the
/// session is not one long ticket, because the hardware countdown is seconds and
/// the session is minutes. What makes it a session is the pet rule - the steps
/// feed the watchdog for `span_ns` from the first of them, and stop after it.
/// If the loop stalls, the modem crashes or the holder dies, the steps stop and
/// the phone resets within about 24 s, which is the measured stall-to-blank time.
pub(super) fn borrow_modem_service() -> Result<FiniteGuard, Error> {
    with_core(|core| core.borrow_modem_service(crate::time::now_ns()))
        .map(|ticket| FiniteGuard { ticket, completed: false })
}

/// Allow a USB session of `span_ns` for this boot, asked for once when the USB
/// lease is taken, from the image's `/chosen` value; refused above
/// [`USB_SESSION_MAX_NS`].
pub(super) fn allow_usb_session(span_ns: u64) -> Result<(), Error> {
    with_core(|core| core.allow_usb_session(span_ns))
}

/// One bounded USB session step. The caller reads the controller and completes
/// with `complete_after_healthy_operation` only when the host's frames are
/// proven to be moving, otherwise `complete_without_progress`. The steps pet for
/// `span_ns` from the first of them and stop after it; if the host goes away,
/// the cable is pulled or the holder dies, they stop and the phone resets.
pub(super) fn borrow_usb_session() -> Result<FiniteGuard, Error> {
    with_core(|core| core.borrow_usb_session(crate::time::now_ns()))
        .map(|ticket| FiniteGuard { ticket, completed: false })
}

#[cfg(test)]
#[path = "qcom_watchdog_runtime_tests.rs"]
mod tests;

/// Fixed readonly F12 descriptor window; no caller-selected budget or renewal.
pub(super) fn borrow_touch_discover() -> Result<FiniteGuard, Error> {
    borrow(Kind::TouchDiscover, TOUCH_DISCOVER_BUDGET_NS)
}

pub(super) fn borrow_touch_session(operation:u64)->Result<FiniteGuard,Error>{
    use dross_abi::touch;
    match operation {
        touch::DISCOVER=>borrow_touch_discover(),
        touch::CONFIGURE=>borrow(Kind::TouchConfigure,TOUCH_CONFIGURE_BUDGET_NS),
        touch::POLL=>borrow(Kind::TouchPoll,TOUCH_POLL_BUDGET_NS),
        _=>Err(Error::InvalidArgs),
    }
}
