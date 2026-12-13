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
