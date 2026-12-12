// SPDX-License-Identifier: GPL-2.0-or-later
//! The CPU's performance window by power source, where the kernel governs the CPU's speed through one
//! (`dross_abi::cpu_performance`: the VAIO's Crusoe with LongRun) and powerd holds `cpu-performance`. The hardware
//! chooses the speed from the load within the whole range either way, as Windows XP leaves it on the machine; on the
//! charger it leans to performance, on battery to economy. Until the adapter's state is known the kernel's boot window
//! (the firmware's leaning) stays. A kernel that doesn't govern the speed (NotSupported) isn't asked again.
use crate::battery::{ADAPTER_ONLINE, Snapshot};
use dross_abi::{
    Error,
    cpu_performance::{ECONOMY, PERFORMANCE},
};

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
    pub fn on(power: Power) -> Self {
        let preference = match power {
            Power::Charger => PERFORMANCE,
            Power::Battery => ECONOMY,
        };
        Window { low: 0, high: 100, preference }
    }
}

#[derive(Debug, Default)]
pub struct Policy {
    /// The power source whose window was last asked for, set or refused: a refusal isn't repeated until it changes.
    asked: Option<Power>,
    unsupported: bool,
}

impl Policy {
    pub const fn new() -> Self {
        Policy { asked: None, unsupported: false }
    }
    /// The window to set now for the power source (`Power::of`): none while it is unknown or unchanged since the
    /// last ask, or where the kernel doesn't govern the speed.
    pub fn due(&self, power: Option<Power>) -> Option<(Power, Window)> {
        let power = power.filter(|&power| !self.unsupported && self.asked != Some(power))?;
        Some((power, Window::on(power)))
    }
    /// What SET (or the first READ, with no power source) answered.
    pub fn done(&mut self, power: Option<Power>, result: Result<(), Error>) {
        if power.is_some() {
            self.asked = power;
        }
        self.unsupported |= result == Err(Error::NotSupported);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(valid: u32, flags: u32) -> Snapshot {
        Snapshot { valid, flags, ..Snapshot::default() }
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
    fn the_whole_range_leaning_by_power_source() {
        assert_eq!(Window::on(Power::Charger), Window { low: 0, high: 100, preference: PERFORMANCE });
        assert_eq!(Window::on(Power::Battery), Window { low: 0, high: 100, preference: ECONOMY });
        for power in [Power::Charger, Power::Battery] {
            let w = Window::on(power);
            assert_eq!(dross_abi::cpu_performance::window(w.low as u64, w.high as u64, w.preference), Some((0, 100, power == Power::Charger)));
        }
    }

    #[test]
    fn asks_once_per_change_of_source_and_keeps_the_boot_window_until_one_is_known() {
        let mut policy = Policy::new();
        assert_eq!(policy.due(None), None);
        assert_eq!(policy.due(Some(Power::Battery)), Some((Power::Battery, Window::on(Power::Battery))));
        policy.done(Some(Power::Battery), Ok(()));
        assert_eq!(policy.due(Some(Power::Battery)), None);
        // A reading that loses the adapter's bit changes nothing.
        assert_eq!(policy.due(None), None);
        assert_eq!(policy.due(Some(Power::Charger)), Some((Power::Charger, Window::on(Power::Charger))));
        // A refusal (the CPU holding something else) isn't repeated every turn, only on the next change.
        policy.done(Some(Power::Charger), Err(Error::Io));
        assert_eq!(policy.due(Some(Power::Charger)), None);
        assert_eq!(policy.due(Some(Power::Battery)), Some((Power::Battery, Window::on(Power::Battery))));
    }

    #[test]
    fn a_kernel_that_does_not_govern_the_speed_is_not_asked_again() {
        let mut policy = Policy::new();
        policy.done(None, Err(Error::NotSupported));
        assert_eq!(policy.due(Some(Power::Charger)), None);
        let mut policy = Policy::new();
        policy.done(Some(Power::Charger), Err(Error::NotSupported));
        assert_eq!(policy.due(Some(Power::Battery)), None);
    }
}
