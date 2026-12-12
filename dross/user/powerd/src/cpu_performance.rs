// SPDX-License-Identifier: GPL-2.0-or-later
//! The CPU's performance window, where the kernel governs the CPU's speed through one (`dross_abi::cpu_performance`:
//! the VAIO's Crusoe with LongRun) and powerd holds `cpu-performance`.
//!
//! While someone is using the machine the CPU is held at its fastest speed: from each input, and each report of
//! sustained drawing, for `HOLD_NS`. The window server reports both on `activity` ("used" at most once a second,
//! "drew" while frames come closer together than an animation's; desktop/native/src/windowd.rs). Otherwise the
//! hardware chooses the speed from the load within the whole range, as Windows XP leaves it on the machine: on the
//! charger leaning to performance, on battery to economy, and until the adapter's state is known with the leaning the
//! kernel held when powerd started (its boot window: the firmware's). At an idle desktop the C1MSX's vitals lines
//! found LongRun at 367-667 MHz of its 367-867 (vaio/HARDWARE.md); how long it takes to climb when input comes, with
//! and without the hold, is what `cpu-speed-check` measures (vaio/longrun.conf). A kernel that doesn't govern the
//! speed (NotSupported) isn't asked again.
use crate::battery::{ADAPTER_ONLINE, Snapshot};
use dross_abi::{
    Error,
    cpu_performance::{ECONOMY, PERFORMANCE, State},
};

/// How long the CPU stays at its fastest after the last input or sustained drawing. At least the window server's
/// second between "used" reports, so that typing keeps it there and the first key after it ends is reported at once.
pub const HOLD_NS: u64 = 1_500_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Charger,
    Battery,
}

impl Power {
    /// From the battery owner's reading, if it says whether the adapter is online.
    pub fn of(snapshot: &Snapshot) -> Option<Self> {
        (snapshot.valid & ADAPTER_ONLINE != 0)
            .then_some(if snapshot.flags & ADAPTER_ONLINE != 0 { Power::Charger } else { Power::Battery })
    }
}

/// CPU_PERFORMANCE's SET operands: the window in percent of the range, and the leaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub low: u8,
    pub high: u8,
    pub preference: u64,
}

impl Window {
    /// The fastest speed, held: while the machine is in use.
    pub const INTERACTIVE: Window = Window { low: 100, high: 100, preference: PERFORMANCE };

    /// The whole range, leaning by power source.
    pub fn on(power: Power) -> Self {
        Self::whole(power == Power::Charger)
    }

    pub const fn whole(performance: bool) -> Self {
        Window { low: 0, high: 100, preference: if performance { PERFORMANCE } else { ECONOMY } }
    }

    pub fn of(state: &State) -> Self {
        Window { low: state.low, high: state.high, preference: if state.performance { PERFORMANCE } else { ECONOMY } }
    }

    pub fn describe(&self) -> (u8, u8, &'static str) {
        (self.low, self.high, if self.preference == PERFORMANCE { "performance" } else { "economy" })
    }
}

#[derive(Debug, Default)]
pub struct Policy {
    /// The window last asked for, set or refused: a refusal isn't repeated until the window wanted changes.
    asked: Option<Window>,
    /// The whole range with the leaning the kernel held at powerd's start: the window while the power source is
    /// unknown. A powerd started during another's hold reads its performance leaning; the firmware's is the same on
    /// the C1MSX.
    unknown: Option<Window>,
    unsupported: bool,
    /// In use until then (`sys::clock`, ns).
    until: u64,
}

impl Policy {
    pub const fn new() -> Self {
        Policy { asked: None, unknown: None, unsupported: false, until: 0 }
    }

    /// CPU_PERFORMANCE's READ at powerd's start.
    pub fn started(&mut self, state: Result<State, Error>) {
        match state {
            Ok(state) => {
                self.asked = Some(Window::of(&state));
                self.unknown = Some(Window::whole(state.performance));
            }
            Err(error) => self.unsupported |= error == Error::NotSupported,
        }
    }

    /// Input, or sustained drawing, at `now`.
    pub fn used(&mut self, now: u64) {
        self.until = self.until.max(now.saturating_add(HOLD_NS));
    }

    pub fn interactive(&self, now: u64) -> bool {
        now < self.until
    }

    /// The window wanted at `now` for the power source (`Power::of`), if any is known.
    pub fn wanted(&self, power: Option<Power>, now: u64) -> Option<Window> {
        if self.interactive(now) { Some(Window::INTERACTIVE) } else { power.map(Window::on).or(self.unknown) }
    }

    /// The window to set now: none while it is what was last asked for, or where the kernel doesn't govern the speed.
    pub fn due(&self, power: Option<Power>, now: u64) -> Option<Window> {
        let window = self.wanted(power, now).filter(|_| !self.unsupported)?;
        (self.asked != Some(window)).then_some(window)
    }

    /// What SET answered for `window`.
    pub fn done(&mut self, window: Window, result: Result<(), Error>) {
        self.asked = Some(window);
        self.unsupported |= result == Err(Error::NotSupported);
    }

    /// When the hold ends, while it lasts: the coordinator's loop wakes then to let the window go.
    pub fn deadline(&self, now: u64) -> Option<u64> {
        (self.interactive(now) && !self.unsupported).then_some(self.until)
    }
}

/// Which of SET's answers go to the log: a hold and its end come with every input, so only a window outside a hold
/// that differs from the last one logged, and the first few refusals.
#[derive(Debug, Default)]
pub struct Logged {
    window: Option<Window>,
    refusals: u32,
}

impl Logged {
    pub const REFUSALS: u32 = 4;

    pub fn wanted(&mut self, window: Window, result: Result<(), Error>) -> bool {
        match result {
            Ok(()) => window != Window::INTERACTIVE && self.window.replace(window) != Some(window),
            Err(_) => {
                self.refusals += 1;
                self.refusals <= Self::REFUSALS
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1_000_000_000;

    fn reading(valid: u32, flags: u32) -> Snapshot {
        Snapshot { valid, flags, ..Snapshot::default() }
    }

    fn boot(performance: bool) -> State {
        State { mhz: 867, millivolts: 1300, percent: 100, low: 0, high: 100, performance, lowest_mhz: 367, highest_mhz: 867, levels: 5 }
    }

    #[test]
    fn the_adapter_decides_only_when_the_reading_has_it() {
        assert_eq!(Power::of(&reading(ADAPTER_ONLINE, ADAPTER_ONLINE)), Some(Power::Charger));
        assert_eq!(Power::of(&reading(ADAPTER_ONLINE | crate::battery::CAPACITY, 0)), Some(Power::Battery));
        // A reading without the adapter's bit says nothing, whatever its flags.
        assert_eq!(Power::of(&reading(crate::battery::CAPACITY, ADAPTER_ONLINE)), None);
        assert_eq!(Power::of(&reading(0, 0)), None);
    }

    #[test]
    fn the_whole_range_leaning_by_power_source_and_the_top_held_in_use() {
        assert_eq!(Window::on(Power::Charger), Window { low: 0, high: 100, preference: PERFORMANCE });
        assert_eq!(Window::on(Power::Battery), Window { low: 0, high: 100, preference: ECONOMY });
        for w in [Window::on(Power::Charger), Window::on(Power::Battery), Window::INTERACTIVE] {
            let performance = w.preference == PERFORMANCE;
            assert_eq!(dross_abi::cpu_performance::window(w.low as u64, w.high as u64, w.preference), Some((w.low, w.high, performance)));
        }
        assert_eq!(Window::of(&boot(false)), Window::whole(false));
    }

    #[test]
    fn keeps_the_kernels_window_until_a_source_is_known_and_asks_once_per_change() {
        let mut policy = Policy::new();
        policy.started(Ok(boot(true)));
        // The kernel's own window is already set: nothing to ask.
        assert_eq!(policy.due(None, 0), None);
        assert_eq!(policy.due(Some(Power::Battery), 0), Some(Window::on(Power::Battery)));
        policy.done(Window::on(Power::Battery), Ok(()));
        assert_eq!(policy.due(Some(Power::Battery), 0), None);
        assert_eq!(policy.due(Some(Power::Charger), 0), Some(Window::on(Power::Charger)));
        // A refusal (the CPU holding something else) isn't repeated every turn, only on the next change.
        policy.done(Window::on(Power::Charger), Err(Error::Io));
        assert_eq!(policy.due(Some(Power::Charger), 0), None);
        assert_eq!(policy.due(Some(Power::Battery), 0), Some(Window::on(Power::Battery)));
    }

    #[test]
    fn input_holds_the_top_for_the_hold_then_lets_it_go() {
        let mut policy = Policy::new();
        policy.started(Ok(boot(true)));
        policy.done(Window::on(Power::Battery), Ok(()));
        assert_eq!(policy.deadline(10 * S), None);
        policy.used(10 * S);
        assert_eq!(policy.due(Some(Power::Battery), 10 * S), Some(Window::INTERACTIVE));
        policy.done(Window::INTERACTIVE, Ok(()));
        assert_eq!(policy.deadline(10 * S), Some(10 * S + HOLD_NS));
        // More input during the hold extends it and asks nothing new.
        policy.used(11 * S);
        assert_eq!(policy.due(Some(Power::Battery), 11 * S), None);
        assert_eq!(policy.deadline(11 * S), Some(11 * S + HOLD_NS));
        assert_eq!(policy.due(Some(Power::Battery), 11 * S + HOLD_NS - 1), None);
        // At its end the power source's window comes back, and nothing is due until the next input.
        assert_eq!(policy.due(Some(Power::Battery), 11 * S + HOLD_NS), Some(Window::on(Power::Battery)));
        policy.done(Window::on(Power::Battery), Ok(()));
        assert_eq!(policy.deadline(11 * S + HOLD_NS), None);
        // The source changing during a hold waits for its end.
        policy.used(20 * S);
        policy.done(Window::INTERACTIVE, Ok(()));
        assert_eq!(policy.due(Some(Power::Charger), 20 * S + 1), None);
        assert_eq!(policy.due(Some(Power::Charger), 20 * S + HOLD_NS), Some(Window::on(Power::Charger)));
        // An input report older than the hold in force doesn't shorten it.
        policy.used(30 * S);
        policy.used(29 * S);
        assert_eq!(policy.deadline(30 * S), Some(30 * S + HOLD_NS));
    }

    #[test]
    fn a_hold_ending_with_the_source_unknown_goes_back_to_the_kernels_leaning() {
        let mut policy = Policy::new();
        policy.started(Ok(boot(false)));
        policy.used(0);
        assert_eq!(policy.due(None, 0), Some(Window::INTERACTIVE));
        policy.done(Window::INTERACTIVE, Ok(()));
        assert_eq!(policy.due(None, HOLD_NS), Some(Window::whole(false)));
    }

    #[test]
    fn a_powerd_started_during_a_hold_lets_it_go() {
        let mut policy = Policy::new();
        policy.started(Ok(State { low: 100, high: 100, performance: true, ..boot(true) }));
        assert_eq!(policy.due(None, 0), Some(Window::whole(true)));
        assert_eq!(policy.due(Some(Power::Battery), 0), Some(Window::on(Power::Battery)));
    }

    #[test]
    fn a_kernel_that_does_not_govern_the_speed_is_not_asked_again() {
        let mut policy = Policy::new();
        policy.started(Err(Error::NotSupported));
        policy.used(0);
        assert_eq!(policy.due(Some(Power::Charger), 0), None);
        assert_eq!(policy.deadline(0), None);
        let mut policy = Policy::new();
        policy.started(Ok(boot(true)));
        policy.done(Window::on(Power::Charger), Err(Error::NotSupported));
        policy.used(0);
        assert_eq!(policy.due(Some(Power::Battery), 0), None);
        assert_eq!(policy.deadline(0), None);
    }

    #[test]
    fn logs_a_window_outside_a_hold_once_and_the_first_refusals() {
        let mut logged = Logged::default();
        let charger = Window::on(Power::Charger);
        assert!(logged.wanted(charger, Ok(())));
        assert!(!logged.wanted(Window::INTERACTIVE, Ok(())));
        assert!(!logged.wanted(charger, Ok(())));
        assert!(logged.wanted(Window::on(Power::Battery), Ok(())));
        for _ in 0..Logged::REFUSALS {
            assert!(logged.wanted(Window::INTERACTIVE, Err(Error::Io)));
        }
        assert!(!logged.wanted(Window::INTERACTIVE, Err(Error::Io)));
    }

    #[test]
    fn a_failed_read_at_start_leaves_the_window_to_the_power_source() {
        let mut policy = Policy::new();
        policy.started(Err(Error::Io));
        assert_eq!(policy.due(None, 0), None);
        assert_eq!(policy.due(Some(Power::Charger), 0), Some(Window::on(Power::Charger)));
    }
}
