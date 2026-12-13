//! Fixed inventories of the shipping C1MSX and its **different** PIIX VM.
//! A missing capability is a blocker, not an absent device. Do not infer
//! coverage from which drivers happened to respond.
use dross_rt::protocol::vaio_sleep::{Op, Status};
pub const SONY: &[&str] = &[
    "window",
    "camera",
    "audio",
    "net",
    "btd",
    "radeon",
    "boot-update",
    "watchdog",
    "boot-image",
    "fsd",
    "filedisk",
    "atad",
    "i8042",
    "ec",
    "ohci-14",
    "ohci-0f",
    "pci",
];
pub const PC: &[&str] = &[
    "window",
    "audio",
    "net",
    "btd",
    "radeon",
    "boot-image",
    "fsd",
    "atad",
    "i8042",
    "ohci-14",
    "ohci-0f",
    "pci",
];
#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    Check,
    Rehearse,
    Sleep,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Rehearsed,
    Ready,
    Denied,
    Resumed,
    NoSleep,
    Retained,
}
pub trait Io {
    fn owner(&mut self, name: &str, op: Op) -> Status;
    fn firmware_check(&mut self) -> bool;
    /// On known failure firmware is still reachable and can abort.
    fn prepare(&mut self) -> Status;
    fn kernel(&mut self, rehearse: bool) -> Outcome;
    fn finish(&mut self, woke: bool) -> bool;
}
pub fn attempt(io: &mut impl Io, owners: &[&str], mode: Mode) -> Outcome {
    if !io.firmware_check() {
        return Outcome::Denied;
    }
    for name in owners {
        if io.owner(name, Op::Check) != Status::Done {
            return Outcome::Denied;
        }
    }
    if mode == Mode::Check {
        return Outcome::Ready;
    }
    let mut parked = 0;
    for name in owners {
        match io.owner(name, Op::Park) {
            Status::Done => parked += 1,
            Status::Refused => break,
            Status::Uncertain => return Outcome::Retained,
        }
    }
    let prepared = parked == owners.len();
    let outcome = if prepared {
        match io.prepare() {
            Status::Done => io.kernel(mode == Mode::Rehearse),
            Status::Refused => Outcome::Denied,
            Status::Uncertain => Outcome::Retained,
        }
    } else {
        Outcome::Denied
    };
    if outcome == Outcome::Retained {
        return outcome;
    }
    let woke = outcome == Outcome::Resumed;
    let mut firmware = prepared;
    for &name in owners[..parked].iter().rev() {
        // First restore PCI and re-take *both* OHCI controllers from the
        // BIOS. Neither _WAK nor normal EC/i8042 traffic may precede that.
        if firmware && !matches!(name, "pci" | "ohci-14" | "ohci-0f") {
            if !io.finish(woke) {
                return Outcome::Retained;
            }
            firmware = false;
        }
        if io.owner(name, if woke { Op::Wake } else { Op::Cancel }) != Status::Done {
            return Outcome::Retained;
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{
        format,
        string::{String, ToString},
        vec::Vec,
    };
    #[derive(Default)]
    struct Model {
        log: Vec<String>,
        fail: String,
        unknown: bool,
    }
    impl Model {
        fn record(&mut self, event: String) -> Status {
            let fail = self.fail == event;
            self.log.push(event);
            if !fail {
                Status::Done
            } else if self.unknown {
                Status::Uncertain
            } else {
                Status::Refused
            }
        }
    }
    impl Io for Model {
        fn owner(&mut self, name: &str, op: Op) -> Status {
            self.record(format!("{op:?}/{name}"))
        }
        fn firmware_check(&mut self) -> bool {
            self.record("probe".into()) == Status::Done
        }
        fn prepare(&mut self) -> Status {
            self.record("prepare".into())
        }
        fn kernel(&mut self, rehearse: bool) -> Outcome {
            self.log.push("preflight".into());
            if rehearse {
                return Outcome::Rehearsed;
            }
            match self.record("enter".into()) {
                Status::Uncertain => Outcome::Retained,
                Status::Refused => Outcome::Denied,
                Status::Done => Outcome::Resumed,
            }
        }
        fn finish(&mut self, woke: bool) -> bool {
            self.record(format!("firmware/{woke}")) == Status::Done
        }
    }
    #[test]
    fn any_missing_check_never_parks() {
        for name in SONY {
            let mut io = Model {
                fail: format!("Check/{name}"),
                ..Default::default()
            };
            assert_eq!(attempt(&mut io, SONY, Mode::Sleep), Outcome::Denied);
            assert!(!io.log.iter().any(|s| s.starts_with("Park")));
        }
        let mut io = Model::default();
        assert_eq!(attempt(&mut io, SONY, Mode::Check), Outcome::Ready);
        assert_eq!(io.log.len(), 1 + SONY.len());
    }
    #[test]
    fn rollback_only_completed_parks() {
        for (i, name) in SONY.iter().enumerate() {
            let mut io = Model {
                fail: format!("Park/{name}"),
                ..Default::default()
            };
            assert_eq!(attempt(&mut io, SONY, Mode::Sleep), Outcome::Denied);
            assert_eq!(
                io.log
                    .iter()
                    .filter_map(|s| s.strip_prefix("Cancel/"))
                    .collect::<Vec<_>>(),
                SONY[..i].iter().rev().copied().collect::<Vec<_>>()
            );
            assert!(!io.log.iter().any(|s| s == "prepare"));
        }
    }
    #[test]
    fn real_wake_and_rehearsal_restore_in_dependency_order() {
        for (mode, prefix, result, woke) in [
            (Mode::Sleep, "Wake", Outcome::Resumed, true),
            (Mode::Rehearse, "Cancel", Outcome::Rehearsed, false),
        ] {
            let mut io = Model::default();
            assert_eq!(attempt(&mut io, SONY, mode), result);
            let at = io
                .log
                .iter()
                .position(|s| s == &format!("{prefix}/pci"))
                .unwrap();
            let mut expected = SONY
                .iter()
                .rev()
                .map(|s| format!("{prefix}/{s}"))
                .collect::<Vec<_>>();
            expected.insert(3, format!("firmware/{woke}"));
            assert_eq!(&io.log[at..], expected);
            assert_eq!(io.log.contains(&"enter".to_string()), woke);
        }
    }
    #[test]
    fn unknown_never_reopens_dependents() {
        for fail in [
            "Park/radeon",
            "prepare",
            "enter",
            "Wake/ohci-0f",
            "firmware/true",
            "Wake/atad",
        ] {
            let mut io = Model {
                fail: fail.into(),
                unknown: true,
                ..Default::default()
            };
            assert_eq!(attempt(&mut io, SONY, Mode::Sleep), Outcome::Retained);
            assert_eq!(io.log.last().unwrap(), fail);
        }
    }
}
