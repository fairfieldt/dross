// SPDX-License-Identifier: GPL-2.0-or-later
//! One bounded cold link sequence for the J413 Wi-Fi/Bluetooth group.
//! Source: fc0a0695 pcie-apple.c setup_refclk/setup_link/setup_port;
//! identities and source-vector checks: results/apple-m2/20261110-preflight/wifi-link/.
//! A fixed measured BAR plan permits a read-only ChipCommon ID gate and a
//! bounded kernel-owned mapping-only gate through a separate exact SocDma scope.
//! Requester route, interrupt, firmware, data and RF activation remain unavailable.
use super::{PortState, RID2SID_ENTRIES};

pub const PHY_BASE: u64 = 0x680084000;
pub const PORT_BASE: u64 = super::PORT_BASE;
pub const PAGE_BYTES: u64 = 4096;
pub const PROFILE: &str = "j413-pcie-cold-link-v6";
pub const VERSION: u64 = 6;
/// Standard type-1 bridge fields, matching the validated port bus-range [1, 1].
pub const ROOT_BUS_NUMBERS: u32 = 0x00010100;
mod bus;
pub mod retained_map;
pub mod cold_deny;
pub mod cold_progress;
/// The Wi-Fi owner's restart handoff (DRIVER-RESTART.md).
pub mod wifi_handoff;
pub use bus::BusProof;
mod bars;
pub use bars::{
    BarHardware, BarSize, BarSnapshot, BarWord, SizingIo, SizingProof, WordSize, execute_size_word,
};
mod registers;
pub use registers::{
    AccessWidth, ChipIdentity, ConfigAction, ConfigIo, ConfigReadback, Placement, RegisterHardware,
    RegisterProof, execute_config_action, measured_placement,
};
mod erom;
pub use erom::{
    Component as EromComponent, Error as EromError, Kind as EromErrorKind,
    MAX_COMPONENTS as EROM_MAX_COMPONENTS, MAX_WORDS as EROM_MAX_WORDS, OTP_WORDS,
    OtpRegion as EromOtpRegion, Region as EromRegion, RegionKind as EromRegionKind,
    SizeKind as EromSizeKind, Topology as EromTopology, parse as parse_erom, scan as scan_erom,
};
mod snapshot;
pub use snapshot::{
    Capture as DiscoveryCapture, MAX_SNAPSHOT_BYTES, SNAPSHOT_FILE, SNAPSHOT_READY, SnapshotError,
    snapshot_crc32, snapshot_saved_ack,
};
mod dart_observe;
pub use dart_observe::{
    DartArea, DartGeometry, DartHardware, DartPower, DartRegister, DartWord, MAX_DART_READS,
};
mod dart_snapshot;
pub use dart_snapshot::{
    DART_FILE, DART_READY, DartCapture, DartDataError, MAX_DART_FRAME, dart_saved_ack,
};
mod discovery;
pub use discovery::{
    DiscoveryHardware, DiscoveryProof, Sample, WindowIo, WindowSelect, execute_window,
};
mod retained_topology;
pub use retained_topology::{
    CoreInventory, RetainedCores, RetainedTopologyCapture, RetainedTopologyHardware, TopologyRead,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub name: &'static str,
    pub base: u64,
    pub writable: bool,
}
pub const WINDOWS: [Window; 6] = [
    Window {
        name: "port",
        base: PORT_BASE,
        writable: true,
    },
    Window {
        name: "phy",
        base: PHY_BASE,
        writable: true,
    },
    Window {
        name: "root",
        base: super::ECAM_BASE,
        writable: true,
    },
    Window {
        name: "wifi",
        base: super::ECAM_BASE + 0x100000,
        writable: true,
    },
    Window {
        name: "bluetooth",
        base: super::ECAM_BASE + 0x101000,
        writable: false,
    },
    Window {
        name: "bar0",
        base: 0x6c1000000,
        writable: false,
    },
];
pub fn resource(info: &[u64; 6], window: Window) -> bool {
    info[0] == 8
        && info[1] == if window.writable { 0x33 } else { 0x31 }
        && info[2] == PAGE_BYTES
        && info[3] == 2
        && info[5] == window.base
}
pub fn memory(info: &[u64; 6], window: Window) -> bool {
    info[0] == 1 && info[1] == if window.writable { 0x3b } else { 0x39 } && info[2] == PAGE_BYTES
}
pub const MAX_RUN_NS: u64 = 2_000_000_000;
pub const ACK_NS: u64 = 50_000_000;
pub const READY_NS: u64 = 250_000_000;
pub const LINK_NS: u64 = 500_000_000;
pub const POLL_NS: u64 = 100_000;
pub const RESET_HOLD_NS: u64 = 100_000_000;
pub const CONFIG_WAIT_NS: u64 = 100_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Port,
    Phy,
    Root,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Register {
    LinkStatus,
    AppClock,
    Status,
    Reset,
    RefClock,
    Ltssm,
    PhyConfig,
    PhyControl,
    MsiConfig,
    RootBusNumbers,
    /// PORT_INTSTAT: link up/down events (write one to clear).
    Interrupts,
}
/// PORT_INT_LINK_UP and PORT_INT_LINK_DOWN in PORT_INTSTAT.
pub const LINK_UP_EVENT: u32 = 1 << 12;
pub const LINK_EVENTS: u32 = (1 << 12) | (1 << 14);
impl Register {
    pub const fn location(self) -> (Page, u16) {
        match self {
            Self::LinkStatus => (Page::Port, 0x208),
            Self::AppClock => (Page::Port, 0x800),
            Self::Status => (Page::Port, 0x804),
            Self::Reset => (Page::Port, 0x814),
            Self::RefClock => (Page::Port, 0x810),
            Self::Ltssm => (Page::Port, 0x80),
            Self::PhyConfig => (Page::Phy, 0),
            Self::PhyControl => (Page::Phy, 4),
            Self::MsiConfig => (Page::Port, 0x124),
            Self::RootBusNumbers => (Page::Root, 0x18),
            Self::Interrupts => (Page::Port, 0x100),
        }
    }
}

/// Typed source operations are the entire MMIO write surface. Ordinary
/// read/modify/write preserves all other controls; LTSSM START is source writel(1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    EnableAppClock,
    AccessPhy,
    RequestRef0,
    RequestRef1,
    FinishPhyAccess,
    EnablePhyRef,
    EnablePortRef,
    ReleasePortReset,
    AllowRefClockGating,
    AllowAppClockGating,
    StartLtssm,
    NumberRootBus { before: u32 },
    /// Power cycle only: stop the LTSSM; clear the link events.
    StopLtssm,
    ClearLinkEvents,
}
impl Action {
    pub const fn register(self) -> Register {
        match self {
            Self::EnableAppClock | Self::AllowAppClockGating => Register::AppClock,
            Self::AccessPhy | Self::FinishPhyAccess => Register::PhyControl,
            Self::RequestRef0 | Self::RequestRef1 | Self::EnablePhyRef => Register::PhyConfig,
            Self::EnablePortRef | Self::AllowRefClockGating => Register::RefClock,
            Self::ReleasePortReset => Register::Reset,
            Self::StartLtssm | Self::StopLtssm => Register::Ltssm,
            Self::ClearLinkEvents => Register::Interrupts,
            Self::NumberRootBus { .. } => Register::RootBusNumbers,
        }
    }
    pub const fn apply(self, previous: u32) -> u32 {
        match self {
            Self::EnableAppClock
            | Self::RequestRef0
            | Self::EnablePortRef
            | Self::ReleasePortReset => previous | 1,
            Self::AccessPhy => previous | (1 << 15),
            Self::RequestRef1 => previous | (1 << 1),
            Self::FinishPhyAccess => previous & !(1 << 15),
            Self::EnablePhyRef => previous | (1 << 9) | (1 << 10),
            Self::AllowRefClockGating | Self::AllowAppClockGating => previous & !(1 << 8),
            Self::StartLtssm => 1,
            Self::StopLtssm => 0,
            Self::ClearLinkEvents => LINK_EVENTS,
            Self::NumberRootBus { .. } => (previous & 0xff000000) | ROOT_BUS_NUMBERS,
        }
    }
    /// Only controls actually used by the selected t8103-compatible sequence.
    /// ACK/status/unknown bits may change. START has no assumed readback lifetime.
    pub const fn stable_mask(self) -> u32 {
        match self.register() {
            Register::AppClock | Register::RefClock => 1 | (1 << 8),
            Register::PhyControl => 1 << 15,
            Register::PhyConfig => 3 | (1 << 9) | (1 << 10),
            Register::Reset => 1,
            Register::RootBusNumbers => u32::MAX,
            _ => 0,
        }
    }
    /// A bus assignment may only replace the exact unnumbered snapshot. This
    /// check runs on the actual RMW read immediately before its store fence.
    pub const fn before_allowed(self, actual: u32) -> bool {
        match self {
            Self::NumberRootBus { before } => actual == before && actual & 0x00ffffff == 0,
            _ => true,
        }
    }
    pub const fn readback(self, before: u32, actual: u32) -> bool {
        actual != u32::MAX && actual & self.stable_mask() == self.apply(before) & self.stable_mask()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpioState {
    /// Actual sole pinctrl-owner prerequisite, not inferred from PORT_PERST.
    pub bank_active_stable: bool,
    pub asserted: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RadioState {
    /// Actual SMC pin mode and output latch; neither proves rail voltage.
    pub output: bool,
    pub high: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Deadline,
    Clock,
    Readback,
    Transport,
    Hardware,
    Unsupported,
    LiveLink,
    LiveRoute,
    GpioBank,
    Reset,
    Radio,
    Bridge,
    Bar,
    Config,
    Chip,
    Topology,
    Otp,
    Snapshot,
    Reused,
}

/// One sticky time history shared by the caller and the actual RMW boundary.
/// It cannot be rebased by a read, wait, owner request or a failed store.
#[derive(Default)]
pub struct ClockGuard {
    last: Option<u64>,
    failed: Option<Fault>,
}
impl ClockGuard {
    pub const fn new() -> Self {
        Self {
            last: None,
            failed: None,
        }
    }
    pub fn observe(&mut self, now: u64, deadline: u64) -> Result<u64, Fault> {
        if let Some(fault) = self.failed {
            return Err(fault);
        }
        let fault = if self.last.is_some_and(|last| now < last) {
            Some(Fault::Clock)
        } else if now >= deadline {
            Some(Fault::Deadline)
        } else {
            None
        };
        if let Some(fault) = fault {
            self.failed = Some(fault);
            return Err(fault);
        }
        self.last = Some(now);
        Ok(now)
    }
}

pub trait ActionIo {
    fn now(&mut self) -> u64;
    fn read(&mut self) -> Result<u32, Fault>;
    fn prepare_store(&mut self) -> Result<(), Fault>;
    fn write(&mut self, value: u32) -> Result<(), Fault>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Readback {
    pub before: u32,
    pub written: u32,
    pub actual: u32,
    pub measured_ns: u64,
}
/// The native implementation supplies actual fenced volatile access. Tests
/// inject late/regressed reads and failed latches into this exact boundary.
pub fn execute_action(
    io: &mut impl ActionIo,
    action: Action,
    deadline: u64,
    clock: &mut ClockGuard,
) -> Result<Readback, Fault> {
    clock.observe(io.now(), deadline)?;
    let before = io.read();
    clock.observe(io.now(), deadline)?;
    let before = before?;
    if before == u32::MAX {
        return Err(Fault::Readback);
    }
    if !action.before_allowed(before) {
        return Err(Fault::Bridge);
    }
    let written = action.apply(before);
    let preparation = io.prepare_store();
    clock.observe(io.now(), deadline)?;
    preparation?;
    // No source read, logging or request may intervene between this check and
    // the fenced native store. The caller marked retention before entering.
    clock.observe(io.now(), deadline)?;
    let store = io.write(written);
    clock.observe(io.now(), deadline)?;
    store?;
    let actual = io.read();
    let measured_ns = clock.observe(io.now(), deadline)?;
    let actual = actual?;
    if !action.readback(before, actual) {
        return Err(Fault::Readback);
    }
    Ok(Readback {
        before,
        written,
        actual,
        measured_ns,
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Preflight,
    Power,
    AssertReset,
    AppClock,
    Radio,
    Ref0,
    Ref1,
    RefEnable,
    ResetHold,
    DeassertReset,
    ConfigWait,
    Ready,
    Gating,
    Training,
    Complete,
    Numbering,
    Numbered,
    Sizing,
    Sized,
    Configuring,
    ChipIdentified,
    Discovering,
    OtpCapture,
    RestoreWindow,
    DiscoveryAudit,
    Discovered,
    DartObserving,
    DartObserved,
    DmaPreparing,
    DmaCreating,
    DmaMapping,
    DmaMapped,
    RetainedTopologyReading,
    RetainedTopologyAudit,
    RetainedTopologyComplete,
    ColdBeginning,
    ColdDenyRetained,
    ColdTopologyObserving,
    ColdTopologyQualified,
    ColdPassive1Observing,
    ColdPassive1,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub phase: Phase,
    pub fault: Fault,
    /// Set before a possibly effective owner request or MMIO store. It never
    /// clears on an error, timeout, later readback or successful link training.
    pub retained: bool,
    pub last_port: Option<PortState>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub before: PortState,
    pub after: PortState,
    pub gpio: GpioState,
    pub radio: RadioState,
    pub started_ns: u64,
    pub finished_ns: u64,
}

/// Native methods contact exactly the three existing mechanism owners.
/// Host tests inject I/O loss and delayed clocks; they are not hardware probes.
pub trait Hardware {
    fn now(&mut self) -> u64;
    fn wait_until(&mut self, deadline: u64) -> Result<(), Fault>;
    fn read(&mut self, register: Register) -> Result<u32, Fault>;
    fn route(&mut self, index: usize) -> Result<u32, Fault>;
    fn write(&mut self, action: Action, deadline: u64, clock: &mut ClockGuard)
    -> Result<(), Fault>;
    fn gpio_state(&mut self, deadline: u64) -> Result<GpioState, Fault>;
    fn radio_state(&mut self, deadline: u64) -> Result<RadioState, Fault>;
    fn ensure_pcie_on(&mut self, deadline: u64) -> Result<(), Fault>;
    fn assert_reset(&mut self, deadline: u64) -> Result<GpioState, Fault>;
    fn ensure_radio_on(&mut self, deadline: u64) -> Result<RadioState, Fault>;
    fn deassert_reset(&mut self, deadline: u64) -> Result<GpioState, Fault>;
    /// Power cycle only; PERST is asserted and the link stopped first.
    fn ensure_radio_off(&mut self, _deadline: u64) -> Result<RadioState, Fault> {
        Err(Fault::Unsupported)
    }
}
/// A power cycle borrows the owner's hardware for one fresh Engine per step.
impl<H: Hardware + ?Sized> Hardware for &mut H {
    fn now(&mut self) -> u64 { (**self).now() }
    fn wait_until(&mut self, deadline: u64) -> Result<(), Fault> { (**self).wait_until(deadline) }
    fn read(&mut self, register: Register) -> Result<u32, Fault> { (**self).read(register) }
    fn route(&mut self, index: usize) -> Result<u32, Fault> { (**self).route(index) }
    fn write(&mut self, action: Action, deadline: u64, clock: &mut ClockGuard) -> Result<(), Fault> {
        (**self).write(action, deadline, clock)
    }
    fn gpio_state(&mut self, deadline: u64) -> Result<GpioState, Fault> { (**self).gpio_state(deadline) }
    fn radio_state(&mut self, deadline: u64) -> Result<RadioState, Fault> { (**self).radio_state(deadline) }
    fn ensure_pcie_on(&mut self, deadline: u64) -> Result<(), Fault> { (**self).ensure_pcie_on(deadline) }
    fn assert_reset(&mut self, deadline: u64) -> Result<GpioState, Fault> { (**self).assert_reset(deadline) }
    fn ensure_radio_on(&mut self, deadline: u64) -> Result<RadioState, Fault> { (**self).ensure_radio_on(deadline) }
    fn deassert_reset(&mut self, deadline: u64) -> Result<GpioState, Fault> { (**self).deassert_reset(deadline) }
    fn ensure_radio_off(&mut self, deadline: u64) -> Result<RadioState, Fault> { (**self).ensure_radio_off(deadline) }
}

pub struct Engine<H> {
    hardware: H,
    phase: Phase,
    retained: bool,
    used: bool,
    last_port: Option<PortState>,
    clock: ClockGuard,
    deadline: Option<u64>,
    sized: Option<bars::SizeReceipt>,
    identified: Option<registers::RegisterReceipt>,
    discovery: Option<DiscoveryCapture>,
    dart: Option<DartCapture>,
    // Software object identity only, never a kernel epoch/fault capability.
    mapping_session: Option<alloc::sync::Arc<()>>,
    mapped: Option<retained_map::Receipt>,
    retained_topology: Option<RetainedTopologyCapture>,
}
impl<H> Engine<H> {
    pub const fn new(hardware: H) -> Self {
        Self {
            hardware,
            phase: Phase::Preflight,
            retained: false,
            used: false,
            last_port: None,
            clock: ClockGuard::new(),
            deadline: None,
            sized: None,
            identified: None,
            discovery: None,
            dart: None,
            mapping_session: None,
            mapped: None,
            retained_topology: None,
        }
    }
    pub fn retained(&self) -> bool {
        self.retained
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    /// Immutable access permits diagnostics without releasing any owner/page.
    pub fn custody(&self) -> &H {
        &self.hardware
    }
}
impl<H: Hardware> Engine<H> {
    pub fn bring_up(&mut self, deadline: u64) -> Result<Observation, Failure> {
        if self.used {
            return Err(self.failure(Fault::Reused));
        }
        self.used = true;
        self.deadline = Some(deadline);
        self.run(deadline).map_err(|fault| self.failure(fault))
    }
    /// After a completed bring-up, power the group off: endpoint reset (AP166
    /// PERST), LTSSM stopped, rail low. The SoC side stays: PMGR domain, app
    /// clock and refclk, PORT_PERST_OFF (clearing it resets the root complex,
    /// as run 22 showed, and Linux never clears it), RID2SID, MSI and DART.
    /// The caller has stopped every function's DMA first.
    pub fn power_off(&mut self, deadline: u64) -> Result<(), Failure> {
        if self.used {
            return Err(self.failure(Fault::Reused));
        }
        self.used = true;
        self.deadline = Some(deadline);
        self.off(deadline).map_err(|fault| self.failure(fault))
    }
    fn off(&mut self, deadline: u64) -> Result<(), Fault> {
        let start = self.time(deadline)?;
        if deadline == u64::MAX || deadline - start > MAX_RUN_NS {
            return Err(Fault::Deadline);
        }
        self.retained = true;
        self.phase = Phase::AssertReset;
        let gpio = self.checked(deadline, |h| h.assert_reset(deadline))?;
        if !gpio.bank_active_stable || !gpio.asserted {
            return Err(Fault::Reset);
        }
        self.apply(Action::StopLtssm, deadline)?;
        self.phase = Phase::Radio;
        let radio = self.checked(deadline, |h| h.ensure_radio_off(deadline))?;
        if !radio.output || radio.high {
            return Err(Fault::Radio);
        }
        self.phase = Phase::Complete;
        Ok(())
    }
    /// Power the group on again after `power_off` and retrain the link, with
    /// the cold path's reset hold, configuration wait and link proof. Returns
    /// the link-up time. Endpoint state (BARs, COMMAND, MSI) is the caller's.
    pub fn relink(&mut self, deadline: u64) -> Result<u64, Failure> {
        if self.used {
            return Err(self.failure(Fault::Reused));
        }
        self.used = true;
        self.deadline = Some(deadline);
        self.on(deadline).map_err(|fault| self.failure(fault))
    }
    fn on(&mut self, deadline: u64) -> Result<u64, Fault> {
        let start = self.time(deadline)?;
        if deadline == u64::MAX || deadline - start > MAX_RUN_NS {
            return Err(Fault::Deadline);
        }
        self.retained = true;
        self.phase = Phase::Radio;
        // EnsureOn's precondition: the endpoint is held in reset.
        let gpio = self.checked(deadline, |h| h.gpio_state(deadline))?;
        if !gpio.bank_active_stable || !gpio.asserted {
            return Err(Fault::Reset);
        }
        let radio = self.checked(deadline, |h| h.ensure_radio_on(deadline))?;
        if !radio.output || !radio.high {
            return Err(Fault::Radio);
        }
        self.phase = Phase::ResetHold;
        self.pause(RESET_HOLD_NS, deadline)?;
        self.phase = Phase::DeassertReset;
        let gpio = self.checked(deadline, |h| h.gpio_state(deadline))?;
        if !gpio.bank_active_stable || !gpio.asserted {
            return Err(Fault::Reset);
        }
        if self.checked(deadline, |h| h.read(Register::Reset))? & 1 == 0 {
            self.apply(Action::ReleasePortReset, deadline)?;
        }
        let gpio = self.checked(deadline, |h| h.deassert_reset(deadline))?;
        if !gpio.bank_active_stable || gpio.asserted {
            return Err(Fault::Reset);
        }
        self.phase = Phase::ConfigWait;
        self.pause(CONFIG_WAIT_NS, deadline)?;
        self.phase = Phase::Ready;
        self.poll(Register::Status, 1, 0, READY_NS, deadline)?;
        self.phase = Phase::Training;
        // The port's link bit can still show the old link (runs 23-24). As
        // Linux's resume does, require a fresh link-up event, retrying the
        // LTSSM on a link-down or no event, then give the functions 100 ms.
        let mut up = false;
        for _ in 0..3 {
            self.apply(Action::StopLtssm, deadline)?;
            self.apply(Action::ClearLinkEvents, deadline)?;
            self.apply(Action::StartLtssm, deadline)?;
            let events = self.wait_events(LINK_NS, deadline)?;
            if events & LINK_EVENTS == LINK_UP_EVENT
                && self.checked(deadline, |h| h.read(Register::LinkStatus))? & 5 == 1
            {
                up = true;
                break;
            }
        }
        if !up {
            return Err(Fault::LiveLink);
        }
        self.apply(Action::ClearLinkEvents, deadline)?;
        self.pause(CONFIG_WAIT_NS, deadline)?;
        let after = self.port(deadline)?;
        if after.block().is_some() {
            return Err(Fault::Hardware);
        }
        let finished = self.time(deadline)?;
        self.phase = Phase::Complete;
        Ok(finished - start)
    }
    fn failure(&self, fault: Fault) -> Failure {
        Failure {
            phase: self.phase,
            fault,
            retained: self.retained,
            last_port: self.last_port,
        }
    }
    fn time(&mut self, deadline: u64) -> Result<u64, Fault> {
        self.clock.observe(self.hardware.now(), deadline)
    }
    fn checked<T>(
        &mut self,
        deadline: u64,
        operation: impl FnOnce(&mut H) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        self.time(deadline)?;
        let result = operation(&mut self.hardware);
        self.time(deadline)?;
        result
    }
    fn port(&mut self, deadline: u64) -> Result<PortState, Fault> {
        let state = PortState {
            clock: self.checked(deadline, |h| h.read(Register::AppClock))?,
            status: self.checked(deadline, |h| h.read(Register::Status))?,
            reset: self.checked(deadline, |h| h.read(Register::Reset))?,
            link: self.checked(deadline, |h| h.read(Register::LinkStatus))?,
        };
        self.last_port = Some(state);
        Ok(state)
    }
    fn apply(&mut self, action: Action, deadline: u64) -> Result<(), Fault> {
        self.time(deadline)?;
        self.retained = true;
        let result = self.hardware.write(action, deadline, &mut self.clock);
        self.time(deadline)?;
        result
    }
    fn pause(&mut self, interval: u64, deadline: u64) -> Result<(), Fault> {
        let start = self.time(deadline)?;
        let until = start.checked_add(interval).ok_or(Fault::Deadline)?;
        if until >= deadline {
            return Err(Fault::Deadline);
        }
        self.checked(deadline, |h| h.wait_until(until))?;
        if self.time(deadline)? < until {
            return Err(Fault::Hardware);
        }
        Ok(())
    }
    /// Link events seen within `span`, or 0 when none came.
    fn wait_events(&mut self, span: u64, deadline: u64) -> Result<u32, Fault> {
        let until = self.time(deadline)?.saturating_add(span).min(deadline);
        loop {
            let events = self.checked(deadline, |h| h.read(Register::Interrupts))? & LINK_EVENTS;
            let now = self.time(deadline)?;
            if events != 0 || now >= until {
                return Ok(events);
            }
            let next = now.saturating_add(POLL_NS).min(until);
            self.checked(deadline, |h| h.wait_until(next))?;
        }
    }
    fn poll(
        &mut self,
        register: Register,
        set: u32,
        clear: u32,
        span: u64,
        deadline: u64,
    ) -> Result<(), Fault> {
        let until = self
            .time(deadline)?
            .checked_add(span)
            .ok_or(Fault::Deadline)?
            .min(deadline);
        loop {
            self.time(until)?;
            let value = self.checked(until, |h| h.read(register))?;
            self.time(until)?;
            if value & set == set && value & clear == 0 {
                return Ok(());
            }
            let next = self.time(until)?.saturating_add(POLL_NS).min(until);
            self.checked(until, |h| h.wait_until(next))?;
            if self.time(until)? < next {
                return Err(Fault::Hardware);
            }
        }
    }
    fn run(&mut self, deadline: u64) -> Result<Observation, Fault> {
        let start = self.time(deadline)?;
        if deadline == u64::MAX || deadline - start > MAX_RUN_NS {
            return Err(Fault::Deadline);
        }
        let before = self.port(deadline)?;
        if [before.clock, before.status, before.reset, before.link].contains(&u32::MAX) {
            return Err(Fault::Unsupported);
        }
        if before.clock & 1 == 0 || before.status & 1 == 0 {
            return Err(Fault::Unsupported);
        }
        for i in 0..RID2SID_ENTRIES {
            if self.checked(deadline, |h| h.route(i))? & (1 << 31) != 0 {
                return Err(Fault::LiveRoute);
            }
        }
        let gpio = self.checked(deadline, |h| h.gpio_state(deadline))?;
        if !gpio.bank_active_stable {
            return Err(Fault::GpioBank);
        }
        let radio = self.checked(deadline, |h| h.radio_state(deadline))?;
        if !radio.output {
            return Err(Fault::Radio);
        }
        // This increment never resets or adopts a live link, enables a cold
        // controller, or clears an inherited requester route. After this
        // owner's own power-off the link bit keeps reading up (run 280), so a
        // set bit is stale, not live, exactly when no link can exist: training
        // stopped, the endpoint held in reset and its rail low. Training then
        // needs a fresh link-up event, not that bit.
        let held_down = gpio.asserted
            && !radio.high
            && self.checked(deadline, |h| h.read(Register::Ltssm))? & 1 == 0;
        let stale = before.link & 5 != 0;
        if stale && !held_down {
            return Err(Fault::LiveLink);
        }
        self.time(deadline)?;
        // A link or route appearing during preflight invalidates cold admission.
        if self.checked(deadline, |h| h.read(Register::LinkStatus))? & 5 != 0 && !held_down {
            return Err(Fault::LiveLink);
        }
        for i in 0..RID2SID_ENTRIES {
            if self.checked(deadline, |h| h.route(i))? & (1 << 31) != 0 {
                return Err(Fault::LiveRoute);
            }
        }
        self.phase = Phase::Power;
        self.retained = true;
        self.checked(deadline, |h| h.ensure_pcie_on(deadline))?;
        self.time(deadline)?;
        // A raised parent/clock may change the inherited link. Recheck the
        // complete cold condition before asserting the shared physical reset.
        let powered = self.port(deadline)?;
        if powered.link & 5 != 0 && !(held_down && self.checked(deadline, |h| h.read(Register::Ltssm))? & 1 == 0) {
            return Err(Fault::LiveLink);
        }
        if powered.clock & 1 == 0
            || powered.status & 1 == 0
            || [powered.clock, powered.status, powered.reset, powered.link].contains(&u32::MAX)
        {
            return Err(Fault::Unsupported);
        }
        for i in 0..RID2SID_ENTRIES {
            if self.checked(deadline, |h| h.route(i))? & (1 << 31) != 0 {
                return Err(Fault::LiveRoute);
            }
        }
        self.time(deadline)?;
        self.phase = Phase::AssertReset;
        let gpio = self.checked(deadline, |h| h.assert_reset(deadline))?;
        if !gpio.bank_active_stable || !gpio.asserted {
            return Err(Fault::Reset);
        }
        self.phase = Phase::AppClock;
        self.apply(Action::EnableAppClock, deadline)?;
        self.phase = Phase::Radio;
        let radio = self.checked(deadline, |h| h.ensure_radio_on(deadline))?;
        if !radio.output || !radio.high {
            return Err(Fault::Radio);
        }
        self.phase = Phase::Ref0;
        self.apply(Action::AccessPhy, deadline)?;
        self.apply(Action::RequestRef0, deadline)?;
        self.poll(Register::PhyConfig, 1 << 2, 0, ACK_NS, deadline)?;
        self.phase = Phase::Ref1;
        self.apply(Action::RequestRef1, deadline)?;
        self.poll(Register::PhyConfig, 1 << 3, 0, ACK_NS, deadline)?;
        self.phase = Phase::RefEnable;
        self.apply(Action::FinishPhyAccess, deadline)?;
        self.apply(Action::EnablePhyRef, deadline)?;
        self.apply(Action::EnablePortRef, deadline)?;
        self.phase = Phase::ResetHold;
        self.pause(RESET_HOLD_NS, deadline)?;
        self.phase = Phase::DeassertReset;
        // Revalidate the sole pinctrl owner before removing either reset gate.
        let gpio = self.checked(deadline, |h| h.gpio_state(deadline))?;
        if !gpio.bank_active_stable || !gpio.asserted {
            return Err(Fault::Reset);
        }
        self.apply(Action::ReleasePortReset, deadline)?;
        let gpio = self.checked(deadline, |h| h.deassert_reset(deadline))?;
        if !gpio.bank_active_stable || gpio.asserted {
            return Err(Fault::Reset);
        }
        self.phase = Phase::ConfigWait;
        self.pause(CONFIG_WAIT_NS, deadline)?;
        self.phase = Phase::Ready;
        self.poll(Register::Status, 1, 0, READY_NS, deadline)?;
        self.phase = Phase::Gating;
        self.apply(Action::AllowRefClockGating, deadline)?;
        self.apply(Action::AllowAppClockGating, deadline)?;
        self.phase = Phase::Training;
        if stale {
            // The bit already reads up: only a link-up event raised after a start proves training. As in
            // `relink`, a start after power-on can be missed (runs 23-24, and run 280's sixth): up to three.
            let mut up = false;
            for _ in 0..3 {
                self.apply(Action::StopLtssm, deadline)?;
                self.apply(Action::ClearLinkEvents, deadline)?;
                self.apply(Action::StartLtssm, deadline)?;
                if self.wait_events(LINK_NS, deadline)? & LINK_EVENTS == LINK_UP_EVENT {
                    up = true;
                    break;
                }
            }
            if !up {
                return Err(Fault::LiveLink);
            }
        } else {
            self.apply(Action::StartLtssm, deadline)?;
        }
        self.poll(Register::LinkStatus, 1, 4, LINK_NS, deadline)?;
        let after = self.port(deadline)?;
        if after.block().is_some() {
            return Err(Fault::Hardware);
        }
        let finished_ns = self.time(deadline)?;
        self.phase = Phase::Complete;
        Ok(Observation {
            before,
            after,
            gpio,
            radio,
            started_ns: start,
            finished_ns,
        })
    }
}

impl<H: Hardware + super::ReadHost> Engine<H> {
    /// Only a verified fixed bridge tuple may reach the read-only endpoint path.
    /// Its native config reads independently recheck link state per word.
    pub fn inventory(&mut self) -> Result<super::Inventory, super::Error> {
        if self.phase != Phase::Numbered {
            return Err(super::Error::Scope);
        }
        bus::inventory(&mut self.hardware)
    }
}

#[cfg(test)]
mod tests;
