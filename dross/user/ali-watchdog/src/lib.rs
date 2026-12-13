//! The ALi M7101's watchdog register, apart from the service that writes it (main.rs), so host tests reach it.
//!
//! The M7101 (PCI 10b9:7101, the power management unit of the ALi M1535 south bridge in the Sony VAIO PCG-C1MSX) keeps
//! its watchdog in configuration register 0xcc, as Linux's `alim1535_wdt` drives it: the count in bits 0-5, its unit in
//! bits 6-7 (seconds, minutes, five minutes), and bit 25 to reset the machine when the count runs out. vaio/xp.py's
//! `watchdog_value` makes the same values for GRUB's `setpci`.
#![cfg_attr(not(test), no_std)]

pub const VENDOR: u16 = 0x10b9;
pub const DEVICE: u16 = 0x7101;
pub const REGISTER: u16 = 0xcc;
/// The count: zero stops the timer.
pub const COUNT: u32 = 0x3f;
/// The count's unit.
pub const UNIT: u32 = 0xc0;
/// Reset the machine when the count runs out.
pub const RESET: u32 = 1 << 25;

/// Whether the register says the timer is running and will reset the machine.
pub fn armed(value: u32) -> bool {
    value & COUNT != 0 && value & RESET != 0
}

/// An S3 check never alters the timer. Refuse an unreadable register, an outstanding
/// trial, or any nonzero count/reset bit (even a surprising firmware combination).
pub fn sleep_safe(trial_confirmed_or_not_required: bool, value: Option<u32>) -> bool {
    trial_confirmed_or_not_required && value.is_some_and(|v| v & (COUNT | RESET) == 0)
}

/// The register with the timer stopped, as `alim1535_wdt`'s `ali_stop` leaves it: the count cleared and, for safety,
/// the reset; every other bit as it was.
pub fn stopped(value: u32) -> u32 {
    value & !(COUNT | RESET)
}

/// The timer's length in seconds, for the log: None if no count is set.
pub fn seconds(value: u32) -> Option<u32> {
    let count = value & COUNT;
    let unit = match (value & UNIT) >> 6 {
        1 => 1,
        2 => 60,
        3 => 300,
        _ => return None,
    };
    (count != 0).then_some(count * unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_needs_proof_of_both_confirmation_and_a_stopped_timer() {
        assert!(!sleep_safe(false, Some(0)));
        for v in [None, Some(0xffff_ffff), Some(RESET), Some(1), Some(0x0200_0085)] {
            assert!(!sleep_safe(true, v));
        }
        assert!(sleep_safe(true, Some(stopped(0x0200_0085))));
    }

    #[test]
    fn the_values_xp_py_arms_read_back_and_stop_as_linux_stops_them() {
        // vaio/xp.py's watchdog_value: 120 s, 5 minutes, 59 s, 2 hours.
        for (value, length) in [(0x0200_0082, 120), (0x0200_0085, 300), (0x0200_007b, 59), (0x0200_00d8, 7200)] {
            assert!(armed(value));
            assert_eq!(seconds(value), Some(length));
            let after = stopped(value);
            assert!(!armed(after));
            assert_eq!(after, value & UNIT, "only the count and the reset are cleared");
        }
        // The bits around them stay as the firmware left them.
        assert_eq!(stopped(0x8400_1285), 0x8400_1280);
        assert!(!armed(0) && seconds(0).is_none());
        assert!(!armed(0x85), "a count without the reset bit resets nothing");
    }
}
