//! Taking an OHCI controller from the BIOS. Every decision is made here, over register values, so that the host tests
//! can play a BIOS that gives the controller up, one that already has, one that never does, and one that leaves its
//! keyboard emulation on. QEMU has no BIOS owner, so nothing else exercises this before real hardware.
//!
//! The sequence is Linux 5619b098e2fb `drivers/usb/host/pci-quirks.c` `quirk_usb_handoff_ohci`, with the takeover
//! wait of `ohci-hcd.c` `ohci_run` (5 s, ten-millisecond polls):
//! - InterruptRouting (HcControl.IR) set means the BIOS's SMI handler owns the controller. Enable the OwnershipChange
//!   interrupt, set OwnershipChangeRequest, and wait for IR to clear. A BIOS that never clears it is overridden: Linux
//!   warns and writes HcControl without IR all the same.
//! - All interrupts off, then the USBRESET state with only RemoteWakeupConnected kept, then a software reset, which
//!   leaves the controller in USBSUSPEND with nothing that can wake it.
//! - HcFmInterval is kept across the reset, except on ALi/ULi M5237 (10b9:5237), which locks the machine when that
//!   register is touched there (Linux commit 56abcab833fa, "OHCI: add a quirk for ULi M5237 blocking on reset"). Our
//!   VAIO's two controllers are M5237s.
//!
//! One step beyond Linux: when HcRevision says the legacy support interface is there (appendix B of the OHCI 1.0a
//! specification), the BIOS's keyboard emulation must end with its ownership, because on the VAIO it corrupts the
//! embedded controller's traffic on ports 62/66 (vaio/HARDWARE.md, quirk 2). The handler should clear
//! HceControl.EmulationEnable itself when it lets go. If the emulation is still on after the handshake (or the
//! handler never answered), it is switched off here by writing HceControl, and the log says so.
use crate::ohci_hw::{REVISION_LEGACY, command, control, interrupt, reg};

/// Register access and time, for the hardware or a test's model of it.
pub trait Registers {
    fn read(&mut self, offset: usize) -> u32;
    fn write(&mut self, offset: usize, value: u32);
    /// Sleeps, or in a test advances the model's clock.
    fn sleep_ms(&mut self, ms: u64);
    /// Microsecond-scale wait for the software reset.
    fn pause(&mut self) {
        self.sleep_ms(1);
    }
}

/// How long the BIOS gets to let go (Linux `ohci_run`'s takeover loop: 500 polls of 10 ms).
pub const RELEASE_MS: u64 = 5_000;
pub const POLL_MS: u64 = 10;
/// Polls of HcCommandStatus.HCR after a software reset, which takes at most 10 us (Linux allows 30 polls of 1 us; a
/// poll here is a register read, so many more fit in the same time).
pub const RESET_POLLS: u32 = 1_000;

/// HceControl bits (OHCI 1.0a appendix B).
pub mod hce {
    pub const EMULATION_ENABLE: u32 = 1 << 0;
    pub const IRQ_ENABLE: u32 = 1 << 3;
}

/// Who held the controller when the driver came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// HcControl.IR set: the BIOS's SMI handler.
    Bios,
    /// IR clear but the controller running or suspended: a BIOS driver without SMI, or an earlier run of this driver
    /// that ended without stopping it.
    Running,
    /// IR clear and in USBRESET: nobody (cold, or an earlier run that stopped it).
    Nobody,
}

/// What `take` found and did, for the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub revision: u32,
    pub control_before: u32,
    pub owner: Owner,
    /// Milliseconds until the BIOS cleared IR, when it owned the controller and did.
    pub released_after_ms: Option<u64>,
    /// The BIOS owned it and never let go: taken anyway.
    pub forced: bool,
    /// HceControl before and after, when the legacy support interface is there.
    pub emulation_before: Option<u32>,
    pub emulation_after: Option<u32>,
    /// The emulation was still on after the handshake, and was switched off here.
    pub emulation_forced_off: bool,
    /// HcFmInterval was not touched (M5237).
    pub fm_interval_untouched: bool,
    /// HcCommandStatus.HCR cleared after the software reset.
    pub reset_done: bool,
    pub control_after: u32,
}

impl Report {
    /// No BIOS interrupt routing or keyboard emulation can reach the EC/i8042.
    /// A completed HCR is necessary too: the old DMA schedule must be gone.
    pub fn taken(&self) -> bool {
        self.revision & 0xff == 0x10 && self.reset_done
            && self.control_after & (control::IR | control::HCFS) == control::SUSPEND
            && self.emulation_after.is_none_or(|v| v & (hce::EMULATION_ENABLE | hce::IRQ_ENABLE) == 0)
    }
}

/// Whether the controller is one Linux keeps away from HcFmInterval during the handoff.
pub fn avoids_fm_interval(vendor: u16, device: u16) -> bool {
    (vendor, device) == (0x10b9, 0x5237)
}

/// Who holds the controller, from HcControl.
pub fn owner(control_value: u32) -> Owner {
    if control_value & control::IR != 0 {
        Owner::Bios
    } else if control_value & control::HCFS == control::RESET {
        Owner::Nobody
    } else {
        Owner::Running
    }
}

/// Takes the controller, whoever has it, and leaves it reset (USBSUSPEND after HCR) with every interrupt off.
pub fn take<R: Registers>(r: &mut R, vendor: u16, device: u16) -> Report {
    let revision = r.read(reg::REVISION);
    let legacy = revision & REVISION_LEGACY != 0;
    let control_before = r.read(reg::CONTROL);
    let owner = owner(control_before);
    let emulation_before = legacy.then(|| r.read(reg::HCE_CONTROL));
    let mut released_after_ms = None;
    let mut forced = false;
    if owner == Owner::Bios {
        r.write(reg::INTERRUPT_ENABLE, interrupt::OC);
        r.write(reg::COMMAND_STATUS, command::OCR);
        let mut waited = 0;
        while r.read(reg::CONTROL) & control::IR != 0 {
            if waited >= RELEASE_MS {
                forced = true;
                break;
            }
            r.sleep_ms(POLL_MS);
            waited += POLL_MS;
        }
        if !forced {
            released_after_ms = Some(waited);
        }
    }
    // Nothing the controller raises from here reaches the SMI handler or the line.
    r.write(reg::INTERRUPT_DISABLE, interrupt::ALL);
    let mut emulation_forced_off = false;
    let emulation_after = if legacy {
        let now = r.read(reg::HCE_CONTROL);
        if now & (hce::EMULATION_ENABLE | hce::IRQ_ENABLE) != 0 {
            r.write(reg::HCE_CONTROL, 0);
            emulation_forced_off = true;
        }
        Some(r.read(reg::HCE_CONTROL))
    } else {
        None
    };
    // USBRESET, IR cleared (Linux's mask keeps only RWC off PA-RISC).
    r.write(reg::CONTROL, control_before & control::RWC);
    let _ = r.read(reg::CONTROL);
    let fm_interval_untouched = avoids_fm_interval(vendor, device);
    let fm = (!fm_interval_untouched).then(|| r.read(reg::FM_INTERVAL));
    r.write(reg::COMMAND_STATUS, command::HCR);
    let mut reset_done = false;
    for _ in 0..RESET_POLLS {
        if r.read(reg::COMMAND_STATUS) & command::HCR == 0 {
            reset_done = true;
            break;
        }
        r.pause();
    }
    if let Some(fm) = fm {
        r.write(reg::FM_INTERVAL, fm);
    }
    let control_after = r.read(reg::CONTROL);
    Report {
        revision,
        control_before,
        owner,
        released_after_ms,
        forced,
        emulation_before,
        emulation_after,
        emulation_forced_off,
        fm_interval_untouched,
        reset_done,
        control_after,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// A controller and the BIOS behind it, with a clock.
    struct Model {
        revision: u32,
        control: u32,
        enable: u32,
        hce: u32,
        fm: u32,
        /// The BIOS lets go this long after the request (None: never).
        releases_after: Option<u64>,
        /// The BIOS clears its emulation when it lets go.
        clears_emulation: bool,
        requested_at: Option<u64>,
        now: u64,
        log: Vec<(char, usize, u32)>,
    }

    impl Model {
        fn new(control: u32) -> Self {
            Model { revision: 0x110, control, enable: 0, hce: 0, fm: 0x2edf | 0x2778 << 16, releases_after: Some(30),
                clears_emulation: true, requested_at: None, now: 0, log: Vec::new() }
        }
        fn wrote(&self, offset: usize) -> Vec<u32> {
            self.log.iter().filter(|(k, o, _)| *k == 'w' && *o == offset).map(|e| e.2).collect()
        }
        fn touched(&self, offset: usize) -> bool {
            self.log.iter().any(|e| e.1 == offset)
        }
        fn settle(&mut self) {
            if let (Some(at), Some(after)) = (self.requested_at, self.releases_after) {
                if self.now >= at + after && self.control & control::IR != 0 {
                    self.control &= !control::IR;
                    if self.clears_emulation { self.hce &= !hce::EMULATION_ENABLE; }
                }
            }
        }
    }

    impl Registers for Model {
        fn read(&mut self, offset: usize) -> u32 {
            self.settle();
            self.log.push(('r', offset, 0));
            match offset {
                reg::REVISION => self.revision,
                reg::CONTROL => self.control,
                reg::COMMAND_STATUS => 0,
                reg::INTERRUPT_ENABLE => self.enable,
                reg::HCE_CONTROL => {
                    assert!(self.revision & REVISION_LEGACY != 0, "HceControl read without the legacy interface");
                    self.hce
                }
                reg::FM_INTERVAL => self.fm,
                _ => 0,
            }
        }
        fn write(&mut self, offset: usize, value: u32) {
            self.log.push(('w', offset, value));
            match offset {
                reg::CONTROL => {
                    // The handler's tag survives the driver's write only while the handler still runs (it re-sets it).
                    let held = self.control & control::IR != 0 && self.releases_after.is_none();
                    self.control = value | if held && value & control::IR != 0 { control::IR } else { 0 };
                }
                reg::INTERRUPT_ENABLE => self.enable |= value,
                reg::INTERRUPT_DISABLE => self.enable &= !value,
                reg::COMMAND_STATUS => {
                    if value & command::OCR != 0 { self.requested_at = Some(self.now); }
                    if value & command::HCR != 0 {
                        // A software reset: USBSUSPEND, frame interval back to its default, IR kept.
                        self.control = self.control & control::IR | control::SUSPEND;
                        self.fm = 0x2edf;
                    }
                }
                reg::HCE_CONTROL => self.hce = value,
                reg::FM_INTERVAL => self.fm = value,
                _ => {}
            }
        }
        fn sleep_ms(&mut self, ms: u64) {
            self.now += ms;
        }
    }

    const BIOS: u32 = control::IR | control::OPERATIONAL | control::CLE | control::PLE;

    #[test]
    fn stuck_ownership_reset_or_emulation_is_not_taken() {
        let good = take(&mut Model::new(control::RESET), 0x10b9, 0x5237);
        assert!(good.taken());
        for bad in [
            Report { control_after: control::IR | control::SUSPEND, ..good },
            Report { emulation_after: Some(hce::IRQ_ENABLE), ..good },
            Report { emulation_after: Some(hce::EMULATION_ENABLE), ..good },
            Report { reset_done: false, ..good },
            Report { control_after: control::OPERATIONAL, ..good },
            Report { revision: u32::MAX, ..good },
        ] { assert!(!bad.taken()); }
    }

    #[test]
    fn bios_owned_controller_is_asked_for_and_released() {
        let mut m = Model::new(BIOS);
        m.hce = hce::EMULATION_ENABLE | hce::IRQ_ENABLE;
        m.clears_emulation = true;
        // The model's handler clears EmulationEnable only; IRQEn left on is still emulation and goes too.
        let r = take(&mut m, 0x10b9, 0x5237);
        assert_eq!(r.owner, Owner::Bios);
        assert_eq!(r.released_after_ms, Some(30));
        assert!(!r.forced);
        assert_eq!(m.wrote(reg::INTERRUPT_ENABLE), [interrupt::OC]);
        assert_eq!(m.wrote(reg::COMMAND_STATUS), [command::OCR, command::HCR]);
        assert_eq!(m.wrote(reg::INTERRUPT_DISABLE), [interrupt::ALL]);
        assert_eq!(r.emulation_after, Some(0));
        assert_eq!(m.control & (control::IR | control::HCFS), control::SUSPEND);
        assert!(r.reset_done);
        // The M5237 rule: HcFmInterval neither read nor written.
        assert!(r.fm_interval_untouched && !m.touched(reg::FM_INTERVAL));
    }

    #[test]
    fn already_ours_is_reset_without_a_request() {
        let mut m = Model::new(control::RESET);
        let r = take(&mut m, 0x10b9, 0x5237);
        assert_eq!(r.owner, Owner::Nobody);
        assert_eq!(r.released_after_ms, None);
        assert!(!r.forced && !r.emulation_forced_off);
        assert_eq!(m.wrote(reg::COMMAND_STATUS), [command::HCR]);
        assert!(m.wrote(reg::INTERRUPT_ENABLE).is_empty());
        // The emulation was off and stays untouched.
        assert!(m.wrote(reg::HCE_CONTROL).is_empty());
        assert_eq!(m.control & control::HCFS, control::SUSPEND);
    }

    #[test]
    fn a_running_controller_without_smi_is_reset() {
        let mut m = Model::new(control::OPERATIONAL | control::RWC | control::BLE);
        let r = take(&mut m, 0x1033, 0x0035);
        assert_eq!(r.owner, Owner::Running);
        assert_eq!(m.wrote(reg::CONTROL), [control::RWC]);
        // Elsewhere HcFmInterval survives the reset.
        assert!(!r.fm_interval_untouched);
        assert_eq!(m.fm, 0x2edf | 0x2778 << 16);
    }

    #[test]
    fn a_bios_that_never_releases_is_overridden_after_five_seconds() {
        let mut m = Model::new(BIOS);
        m.releases_after = None;
        m.clears_emulation = false;
        m.hce = hce::EMULATION_ENABLE;
        let r = take(&mut m, 0x10b9, 0x5237);
        assert!(r.forced);
        assert_eq!(r.released_after_ms, None);
        assert!(m.now >= RELEASE_MS && m.now < RELEASE_MS + 2 * POLL_MS);
        // Every interrupt off before anything else, so the SMI handler is not called again by the controller.
        let disable = m.log.iter().position(|e| *e == ('w', reg::INTERRUPT_DISABLE, interrupt::ALL)).unwrap();
        let emulation = m.log.iter().position(|e| *e == ('w', reg::HCE_CONTROL, 0)).unwrap();
        let reset = m.log.iter().position(|e| *e == ('w', reg::COMMAND_STATUS, command::HCR)).unwrap();
        assert!(disable < emulation && emulation < reset);
        assert!(r.emulation_forced_off);
        assert_eq!(r.emulation_after, Some(0));
        // IR is not written back: the control write is USBRESET alone.
        assert_eq!(m.wrote(reg::CONTROL), [0]);
        assert_eq!(m.control & control::IR, 0);
    }

    #[test]
    fn emulation_left_on_after_release_is_switched_off() {
        let mut m = Model::new(BIOS);
        m.clears_emulation = false;
        m.hce = hce::EMULATION_ENABLE;
        let r = take(&mut m, 0x10b9, 0x5237);
        assert!(!r.forced);
        assert_eq!(r.emulation_before, Some(hce::EMULATION_ENABLE));
        assert!(r.emulation_forced_off);
        assert_eq!(m.hce, 0);
    }

    #[test]
    fn no_legacy_interface_means_no_access_past_the_registers() {
        let mut m = Model::new(control::RESET);
        m.revision = 0x10;
        let r = take(&mut m, 0x106b, 0x003f);
        assert_eq!((r.emulation_before, r.emulation_after), (None, None));
        assert!(!m.touched(reg::HCE_CONTROL));
    }
}
