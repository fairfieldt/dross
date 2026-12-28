//! Host checks for the q800 VIA2 clean power-off protocol and the shared end-of-run cleanliness rule.
//! `platform/q800/power.rs` is included by path with mock log/CPU/registers; no MMIO is touched on the host.
#![allow(dead_code)]
use std::{cell::RefCell, fmt::Write as _};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    LogFinish,
    Print(String),
    Read(u64),
    Write(u64, u8),
    Halt,
}

thread_local! {
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
}

pub fn record(event: Event) {
    EVENTS.with(|events| events.borrow_mut().push(event));
}

pub fn take() -> Vec<Event> {
    EVENTS.with(|events| core::mem::take(&mut *events.borrow_mut()))
}

pub fn format_message(args: core::fmt::Arguments<'_>) -> String {
    let mut text = String::new();
    let _ = text.write_fmt(args);
    text
}

#[macro_export]
macro_rules! println {
    ($($a:tt)*) => {{
        $crate::record($crate::Event::Print($crate::format_message(format_args!($($a)*))));
    }};
}

pub mod log_ring {
    pub fn finish() {
        crate::record(crate::Event::LogFinish);
    }
}

#[derive(Debug)]
pub struct Halt;

pub mod cpu {
    pub fn halt_forever() -> ! {
        crate::record(crate::Event::Halt);
        std::panic::panic_any(crate::Halt);
    }
}

#[path = "../../../src/platform/q800/power.rs"]
pub mod power;

#[path = "../../../src/platform/power_exit.rs"]
pub mod power_exit;

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    struct Mock {
        ddrb: u8,
        prb: u8,
    }

    impl Mock {
        fn new(ddrb: u8, prb: u8) -> Self {
            Self { ddrb, prb }
        }
    }

    impl power::Registers for Mock {
        fn read(&mut self, address: u64) -> u8 {
            record(Event::Read(address));
            match address {
                power::DDRB => self.ddrb,
                power::PRB => self.prb,
                other => panic!("unexpected VIA2 read at {other:#x}"),
            }
        }

        fn write(&mut self, address: u64, value: u8) {
            record(Event::Write(address, value));
            match address {
                power::DDRB => self.ddrb = value,
                power::PRB => self.prb = value,
                other => panic!("unexpected VIA2 write at {other:#x}"),
            }
        }
    }

    fn halt_events(f: impl FnOnce()) -> Vec<Event> {
        let _ = take();
        let result = catch_unwind(AssertUnwindSafe(f));
        assert!(
            matches!(result, Err(payload) if payload.downcast_ref::<Halt>().is_some()),
            "expected a clean halt"
        );
        take()
    }

    #[test]
    fn via2_window_covers_prb_and_ddrb() {
        assert_eq!(power::VIA2_BASE, 0x5000_2000);
        assert_eq!(power::VIA2_BYTES, 0x2000);
        assert_eq!(power::PRB, 0x5000_2000);
        assert_eq!(power::DDRB, 0x5000_2400);
        assert_eq!(power::POWER_BIT, 0x04);
        assert_eq!(power::VIA2_BYTES % 4096, 0);
        assert!(power::VIA2_BASE <= power::PRB && power::PRB < power::VIA2_BASE + power::VIA2_BYTES);
        assert!(power::VIA2_BASE <= power::DDRB && power::DDRB < power::VIA2_BASE + power::VIA2_BYTES);
    }

    #[test]
    fn clean_signal_sets_direction_then_clears_port_preserving_other_bits() {
        for (ddrb, prb, want_ddrb, want_prb) in [
            (0x00, 0xff, 0x04, 0xfb),
            (0xa1, 0x7f, 0xa5, 0x7b),
            (0xff, 0xff, 0xff, 0xfb),
            (0x5a, 0xa5, 0x5e, 0xa1),
        ] {
            let _ = take();
            let mut mock = Mock::new(ddrb, prb);
            power::signal_clean_shutdown(&mut mock);
            assert_eq!(mock.ddrb, want_ddrb);
            assert_eq!(mock.prb, want_prb);
            assert_eq!(
                take(),
                vec![
                    Event::Read(power::DDRB),
                    Event::Write(power::DDRB, want_ddrb),
                    Event::Read(power::PRB),
                    Event::Write(power::PRB, want_prb),
                ]
            );
        }
    }

    #[test]
    fn off_true_finishes_log_then_signals_clean_shutdown_then_halts() {
        let mut mock = Mock::new(0x00, 0xff);
        let events = halt_events(|| power::off_with(true, &mut mock));
        assert_eq!(
            events,
            vec![
                Event::LogFinish,
                Event::Read(power::DDRB),
                Event::Write(power::DDRB, 0x04),
                Event::Read(power::PRB),
                Event::Write(power::PRB, 0xfb),
                Event::Halt,
            ]
        );
        assert_eq!((mock.ddrb, mock.prb), (0x04, 0xfb));
    }

    #[test]
    fn off_false_never_touches_via2() {
        let mut mock = Mock::new(0xa1, 0x7f);
        let events = halt_events(|| power::off_with(false, &mut mock));
        assert_eq!(events, vec![Event::LogFinish, Event::Halt]);
        assert_eq!((mock.ddrb, mock.prb), (0xa1, 0x7f));
    }

    #[test]
    fn soft_off_only_signals_clean_shutdown() {
        let mut mock = Mock::new(0x00, 0xff);
        let events = halt_events(|| power::soft_off_with(&mut mock));
        assert_eq!(
            events,
            vec![
                Event::LogFinish,
                Event::Read(power::DDRB),
                Event::Write(power::DDRB, 0x04),
                Event::Read(power::PRB),
                Event::Write(power::PRB, 0xfb),
                Event::Halt,
            ]
        );
    }

    #[test]
    fn reset_is_an_explicit_halt_without_clean_signal() {
        let events = halt_events(|| power::reset());
        assert_eq!(
            events,
            vec![
                Event::LogFinish,
                Event::Print("q800: restart unavailable; halted without a clean power-off signal".to_string()),
                Event::Halt,
            ]
        );
    }

    #[test]
    fn init_drain_failure_with_skipped_adapter_is_not_clean() {
        // SYSTEM_EXIT a[3] == 1 skips the kernel adapter; the caller still reports its failed drain through code 1.
        assert!(!power_exit::clean(1, true));
        assert!(power_exit::clean(0, true));
    }

    #[test]
    fn kernel_adapter_drain_failure_is_not_clean() {
        // SYSTEM_EXIT a[3] == 0 runs the kernel adapter; its Err must fail the run even with exit code 0.
        assert!(!power_exit::clean(0, false));
        assert!(!power_exit::clean(1, false));
    }
}
