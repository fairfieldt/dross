//! Bounded private hardware acceptance, not a public suspend service.
//! Failed transitions retain their capabilities and backing until reset.
#![no_std]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    WindowPause, TouchPause, GpuSuspend, Usb0Suspend, Usb1Suspend,
    PciFreeze, AcpiPrepare, AcpiArm, KernelPreflight, KernelEnter,
    PciRestore, PciThaw, GpuResume, Usb0Resume, Usb1Resume,
    AcpiAbort, AcpiWake, TouchResume, WindowResume,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { AcpiAbort, Preflight, Sleep }
pub trait Backend {
    type Error;
    fn perform(&mut self, stage: Stage) -> Result<(), Self::Error>;
}
/// A missing reply is an uncertain hardware state. Do not speculate about
/// rollback after an error: stop with every service capability still alive.
pub fn run<B: Backend>(backend: &mut B, mode: Mode, window: bool, touch: bool) -> Result<(), (Stage, B::Error)> {
    use Stage::*;
    let mut step = |stage| backend.perform(stage).map_err(|error| (stage, error));
    if window { step(WindowPause)?; }
    if touch { step(TouchPause)?; }
    // Keep the dock's log transport until the internal controller is stopped.
    for stage in [GpuSuspend, Usb1Suspend, Usb0Suspend] { step(stage)?; }
    if mode != Mode::AcpiAbort { step(PciFreeze)?; }
    for stage in [AcpiPrepare, AcpiArm] { step(stage)?; }
    if mode != Mode::AcpiAbort { step(KernelPreflight)?; }
    if mode == Mode::Sleep { step(KernelEnter)?; }
    // Until Restore succeeds, every function must remain unable to DMA.
    if mode != Mode::AcpiAbort { step(PciRestore)?; }
    // Firmware _WAK/runtime power methods run with PCI decoding restored but
    // driver DMA still stopped, before any driver restarts its engine.
    step(if mode == Mode::Sleep { AcpiWake } else { AcpiAbort })?;
    if mode != Mode::AcpiAbort { step(PciThaw)?; }
    for stage in [GpuResume, Usb0Resume, Usb1Resume] { step(stage)?; }
    if touch { step(TouchResume)?; }
    if window { step(WindowResume)?; }
    Ok(())
}

/// Only preparation-only acceptance may take this path: no CPU/IOMMU or PCI
/// transition happened, and both USB controllers are known stopped. Abort's
/// Running acknowledgement is the proof required before restarting drivers.
pub fn recover_preparation<B: Backend>(backend: &mut B, failed: Stage, window: bool, touch: bool) -> Result<(), (Stage, B::Error)> {
    use Stage::*;
    assert!(matches!(failed, AcpiPrepare | AcpiArm | AcpiAbort));
    for stage in [AcpiAbort, GpuResume, Usb0Resume, Usb1Resume] {
        backend.perform(stage).map_err(|error| (stage, error))?;
    }
    if touch { backend.perform(TouchResume).map_err(|error| (TouchResume, error))?; }
    if window { backend.perform(WindowResume).map_err(|error| (WindowResume, error))?; }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;
    struct Fake { seen: Vec<Stage>, fail: Option<Stage> }
    impl Backend for Fake {
        type Error = ();
        fn perform(&mut self, stage: Stage) -> Result<(), ()> {
            self.seen.push(stage);
            if self.fail == Some(stage) { Err(()) } else { Ok(()) }
        }
    }
    #[test]
    fn sleep_restores_isolation_before_dma_or_clients() {
        use Stage::*;
        let mut fake = Fake { seen: Vec::new(), fail: None };
        run(&mut fake, Mode::Sleep, true, true).unwrap();
        let at = |stage| fake.seen.iter().position(|s| *s == stage).unwrap();
        assert!(at(WindowPause) < at(TouchPause));
        assert!(at(TouchPause) < at(GpuSuspend));
        assert!(at(Usb1Suspend) < at(Usb0Suspend));
        assert!(at(Usb0Suspend) < at(PciFreeze));
        assert!(at(PciFreeze) < at(AcpiArm));
        assert!(at(AcpiArm) < at(KernelEnter));
        assert!(at(KernelEnter) < at(PciRestore));
        assert!(at(PciRestore) < at(AcpiWake));
        assert!(at(AcpiWake) < at(PciThaw));
        assert!(at(PciThaw) < at(GpuResume));
        assert!(at(Usb1Resume) < at(TouchResume));
        assert!(at(TouchResume) < at(WindowResume));
        assert!(!fake.seen.contains(&AcpiAbort));
    }
    #[test]
    fn every_failed_stage_stops_before_later_hardware_mutation() {
        let mut successful = Fake { seen: Vec::new(), fail: None };
        run(&mut successful, Mode::Sleep, true, true).unwrap();
        for (index, stage) in successful.seen.iter().copied().enumerate() {
            let mut fake = Fake { seen: Vec::new(), fail: Some(stage) };
            assert_eq!(run(&mut fake, Mode::Sleep, true, true), Err((stage, ())));
            assert_eq!(fake.seen, successful.seen[..=index]);
        }
    }
    #[test]
    fn preparation_test_never_enters_kernel_or_touches_pci_freeze() {
        let mut fake = Fake { seen: Vec::new(), fail: None };
        run(&mut fake, Mode::AcpiAbort, false, false).unwrap();
        assert!(!fake.seen.contains(&Stage::TouchPause));
        assert!(!fake.seen.contains(&Stage::TouchResume));
        assert!(!fake.seen.iter().any(|s| matches!(s, Stage::PciFreeze | Stage::PciRestore | Stage::PciThaw | Stage::KernelEnter | Stage::KernelPreflight)));
        assert!(fake.seen.iter().position(|s| *s == Stage::AcpiAbort).unwrap() < fake.seen.iter().position(|s| *s == Stage::GpuResume).unwrap());
    }
    #[test]
    fn preflight_cancels_alarm_without_entering_sleep() {
        let mut fake = Fake { seen: Vec::new(), fail: None };
        run(&mut fake, Mode::Preflight, false, false).unwrap();
        assert!(fake.seen.contains(&Stage::KernelPreflight));
        assert!(!fake.seen.contains(&Stage::KernelEnter));
        assert!(fake.seen.iter().position(|s| *s == Stage::AcpiAbort).unwrap() < fake.seen.iter().position(|s| *s == Stage::PciThaw).unwrap());
    }
    #[test]
    fn recovery_requires_checked_firmware_abort_before_any_engine_restart() {
        let mut fake = Fake { seen: Vec::new(), fail: Some(Stage::AcpiAbort) };
        assert_eq!(recover_preparation(&mut fake, Stage::AcpiArm, true, true), Err((Stage::AcpiAbort, ())));
        assert_eq!(fake.seen, [Stage::AcpiAbort]);
        fake.seen.clear(); fake.fail = None;
        recover_preparation(&mut fake, Stage::AcpiPrepare, true, true).unwrap();
        assert_eq!(fake.seen, [Stage::AcpiAbort, Stage::GpuResume, Stage::Usb0Resume, Stage::Usb1Resume, Stage::TouchResume, Stage::WindowResume]);
    }
}
