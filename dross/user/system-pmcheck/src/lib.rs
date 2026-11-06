//! Bounded private hardware acceptance, not a public suspend service.
//! Failed transitions retain their capabilities and backing until reset.
#![no_std]
pub mod wifi;
pub mod hda;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    HdaSeal, HdaQuery, HdaRestore,
    WindowPause, TouchPause, WifiPause, GpuSuspend, Usb0Suspend, Usb1Suspend,
    PciFreeze, AcpiPrepare, AcpiArm, KernelPreflight, KernelEnter,
    PciRestore, PciThaw, GpuResume, Usb0Resume, Usb1Resume,
    AcpiAbort, AcpiWake, WifiResume, TouchResume, WindowResume,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { AcpiAbort, Preflight, Sleep }
/// Both outcomes require a successful ENTER return with KERNEL_READY. A
/// PREFLIGHT result can never produce this authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnterOutcome { Resumed, NoSleep }
/// A completed recovery does not by itself establish that S3 was entered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome { PreparationAborted, PreflightValidated, Resumed, NoSleepRestored }
pub trait Backend {
    type Error;
    fn perform(&mut self, stage: Stage) -> Result<(), Self::Error>;
    /// Parse exact ENTER flags: READY|RESUMED -> Resumed, READY -> NoSleep.
    /// Missing READY, unknown flags and syscall errors must return Err.
    fn enter(&mut self) -> Result<EnterOutcome, Self::Error>;
}
fn step<B: Backend>(backend: &mut B, stage: Stage) -> Result<(), (Stage,B::Error)> {
    backend.perform(stage).map_err(|error|(stage,error))
}
/// A missing reply is an uncertain hardware state. Do not speculate about
/// rollback after an error: stop with every service capability still alive.
pub fn run<B: Backend>(backend: &mut B, mode: Mode, window: bool, touch: bool, wifi: bool) -> Result<RunOutcome, (Stage, B::Error)> {
    use Stage::*;
    if window { step(backend,WindowPause)?; }
    if touch { step(backend,TouchPause)?; }
    if wifi { step(backend,WifiPause)?; }
    // Keep the dock's log transport until the internal controller is stopped.
    for stage in [GpuSuspend, Usb1Suspend, Usb0Suspend] { step(backend,stage)?; }
    if mode != Mode::AcpiAbort { step(backend,PciFreeze)?; }
    for stage in [AcpiPrepare, AcpiArm] { step(backend,stage)?; }
    if mode != Mode::AcpiAbort { step(backend,KernelPreflight)?; }
    // Validation does not attest that an entry boundary restored the kernel.
    // The preflight image retains every gate until its planned reset.
    if mode == Mode::Preflight { return Ok(RunOutcome::PreflightValidated); }
    let entered=if mode==Mode::Sleep {
        Some(backend.enter().map_err(|error|(KernelEnter,error))?)
    }else{None};
    // Until Restore succeeds, every function must remain unable to DMA.
    if entered.is_some() { step(backend,PciRestore)?; }
    // Firmware _WAK/runtime power methods run with PCI decoding restored but
    // driver DMA still stopped, before any driver restarts its engine.
    step(backend,if entered==Some(EnterOutcome::Resumed) { AcpiWake } else { AcpiAbort })?;
    if entered.is_some() { step(backend,PciThaw)?; }
    for stage in [GpuResume, Usb0Resume, Usb1Resume] { step(backend,stage)?; }
    if wifi { step(backend,WifiResume)?; }
    if touch { step(backend,TouchResume)?; }
    if window { step(backend,WindowResume)?; }
    Ok(match entered {
        Some(EnterOutcome::Resumed)=>RunOutcome::Resumed,
        Some(EnterOutcome::NoSleep)=>RunOutcome::NoSleepRestored,
        None=>RunOutcome::PreparationAborted,
    })
}

/// Sleeps and wakes `cycles` times, calling `between` after each wake but the
/// last. A failure stops as in `run`, with everything retained; a return that
/// did not sleep ends the repeats, since that outcome needs its own handling.
pub fn run_cycles<B: Backend>(backend: &mut B, cycles: u32, window: bool, touch: bool, wifi: bool, mut between: impl FnMut(&mut B, u32)) -> Result<RunOutcome, (Stage, B::Error)> {
    let mut done = 0;
    loop {
        let outcome = run(backend, Mode::Sleep, window, touch, wifi)?;
        done += 1;
        if outcome != RunOutcome::Resumed || done >= cycles { return Ok(outcome); }
        between(backend, done);
    }
}

/// Additive private path for the exact NoWrite kernel image only. A backend
/// must reject any RESUMED/unknown/missing-READY result. No PREFLIGHT authority
/// or hardware S3 support is inferred by attaching the HDA role endpoint.
pub trait D0NoWriteBackend: Backend {
    fn enter_d0_no_write(&mut self)->Result<(),Self::Error>;
}
pub fn run_d0_no_write_with_hda<B:D0NoWriteBackend>(backend:&mut B,window:bool,touch:bool,wifi:bool)->Result<RunOutcome,(Stage,B::Error)> {
    use Stage::*;
    step(backend,HdaSeal)?;
    let mut checked=|stage| {step(backend,HdaQuery)?;step(backend,stage)};
    if window {checked(WindowPause)?;}
    if touch {checked(TouchPause)?;}
    if wifi {checked(WifiPause)?;}
    for stage in [GpuSuspend,Usb1Suspend,Usb0Suspend,PciFreeze,AcpiPrepare,AcpiArm,KernelPreflight] {checked(stage)?;}
    step(backend,HdaQuery)?;
    backend.enter_d0_no_write().map_err(|error|(KernelEnter,error))?;
    for stage in [PciRestore,AcpiAbort,PciThaw,GpuResume,HdaRestore,Usb0Resume,Usb1Resume] {
        step(backend,HdaQuery)?;step(backend,stage)?;
    }
    if wifi {step(backend,HdaQuery)?;step(backend,WifiResume)?;}
    if touch {step(backend,HdaQuery)?;step(backend,TouchResume)?;}
    if window {step(backend,HdaQuery)?;step(backend,WindowResume)?;}
    step(backend,HdaQuery)?;
    Ok(RunOutcome::NoSleepRestored)
}

/// Only preparation-only acceptance may take this path: no CPU/IOMMU or PCI
/// transition happened, and both USB controllers are known stopped. Abort's
/// Running acknowledgement is the proof required before restarting drivers.
pub fn recover_preparation<B: Backend>(backend: &mut B, failed: Stage, window: bool, touch: bool, wifi: bool) -> Result<(), (Stage, B::Error)> {
    use Stage::*;
    assert!(matches!(failed, AcpiPrepare | AcpiArm | AcpiAbort));
    for stage in [AcpiAbort, GpuResume, Usb0Resume, Usb1Resume] {
        backend.perform(stage).map_err(|error| (stage, error))?;
    }
    if wifi { backend.perform(WifiResume).map_err(|error| (WifiResume, error))?; }
    if touch { backend.perform(TouchResume).map_err(|error| (TouchResume, error))?; }
    if window { backend.perform(WindowResume).map_err(|error| (WindowResume, error))?; }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;
    struct Fake { seen: Vec<Stage>, fail: Option<Stage>, entered: EnterOutcome }
    impl Fake {
        fn record(&mut self,stage:Stage)->Result<(),()> {
            self.seen.push(stage);
            if self.fail==Some(stage){Err(())}else{Ok(())}
        }
    }
    impl Backend for Fake {
        type Error = ();
        fn perform(&mut self, stage: Stage) -> Result<(), ()> {
            assert_ne!(stage,Stage::KernelEnter,"entry must use the typed authority path");
            self.record(stage)
        }
        fn enter(&mut self)->Result<EnterOutcome,()> {
            self.record(Stage::KernelEnter)?;
            Ok(self.entered)
        }
    }
    #[test]
    fn sleep_restores_isolation_before_dma_or_clients() {
        use Stage::*;
        let mut fake = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::Resumed };
        assert_eq!(run(&mut fake, Mode::Sleep, true, true, false), Ok(RunOutcome::Resumed));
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
    fn checked_no_sleep_return_restores_pci_then_aborts_before_restarting_drivers() {
        use Stage::*;
        let mut fake = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::NoSleep };
        assert_eq!(run(&mut fake, Mode::Sleep, true, true, false), Ok(RunOutcome::NoSleepRestored));
        assert_eq!(fake.seen, [WindowPause, TouchPause, GpuSuspend,
            Usb1Suspend, Usb0Suspend, PciFreeze, AcpiPrepare, AcpiArm,
            KernelPreflight, KernelEnter, PciRestore, AcpiAbort, PciThaw,
            GpuResume, Usb0Resume, Usb1Resume, TouchResume, WindowResume]);
        assert!(!fake.seen.contains(&AcpiWake));
    }
    #[test]
    fn every_failed_stage_stops_before_later_hardware_mutation() {
        let mut successful = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::Resumed };
        run(&mut successful, Mode::Sleep, true, true, false).unwrap();
        for (index, stage) in successful.seen.iter().copied().enumerate() {
            let mut fake = Fake { seen: Vec::new(), fail: Some(stage), entered: EnterOutcome::Resumed };
            assert_eq!(run(&mut fake, Mode::Sleep, true, true, false), Err((stage, ())));
            assert_eq!(fake.seen, successful.seen[..=index]);
        }
    }
    #[test]
    fn uncertain_no_sleep_recovery_keeps_all_later_participants_stopped() {
        use Stage::*;
        let mut successful = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::NoSleep };
        run(&mut successful, Mode::Sleep, true, true, false).unwrap();
        let restore = successful.seen.iter().position(|s| *s == PciRestore).unwrap();
        for (index, stage) in successful.seen.iter().copied().enumerate().skip(restore) {
            let mut fake = Fake { seen: Vec::new(), fail: Some(stage), entered: EnterOutcome::NoSleep };
            assert_eq!(run(&mut fake, Mode::Sleep, true, true, false), Err((stage, ())));
            assert_eq!(fake.seen, successful.seen[..=index]);
        }
    }
    #[test]
    fn failed_enter_grants_no_restore_or_abort_authority() {
        let mut fake = Fake { seen: Vec::new(), fail: Some(Stage::KernelEnter), entered: EnterOutcome::NoSleep };
        assert_eq!(run(&mut fake, Mode::Sleep, true, true, false), Err((Stage::KernelEnter, ())));
        assert_eq!(fake.seen.last(), Some(&Stage::KernelEnter));
        for forbidden in [Stage::PciRestore, Stage::AcpiAbort, Stage::PciThaw,
            Stage::GpuResume, Stage::Usb0Resume, Stage::Usb1Resume,
            Stage::TouchResume, Stage::WindowResume] {
            assert!(!fake.seen.contains(&forbidden));
        }
    }
    #[test]
    fn cycles_repeat_the_whole_sequence_with_the_pause_between() {
        let mut one = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::Resumed };
        run(&mut one, Mode::Sleep, true, true, false).unwrap();
        let mut fake = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::Resumed };
        let mut between = Vec::new();
        let outcome = run_cycles(&mut fake, 3, true, true, false, |fake, done| between.push((done, fake.seen.len())));
        assert_eq!(outcome, Ok(RunOutcome::Resumed));
        assert_eq!(between, [(1, one.seen.len()), (2, 2 * one.seen.len())]);
        assert_eq!(fake.seen, [&one.seen[..], &one.seen[..], &one.seen[..]].concat());
    }
    #[test]
    fn one_cycle_is_a_plain_run() {
        let mut fake = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::Resumed };
        let outcome = run_cycles(&mut fake, 1, true, true, false, |_, _| panic!("no pause after the last wake"));
        assert_eq!(outcome, Ok(RunOutcome::Resumed));
    }
    #[test]
    fn a_failure_in_any_cycle_stops_at_that_stage() {
        struct Late { inner: Fake, runs_left: u32 }
        impl Backend for Late {
            type Error = ();
            fn perform(&mut self, stage: Stage) -> Result<(), ()> {
                if self.runs_left == 0 { self.inner.perform(stage) } else { self.inner.seen.push(stage); Ok(()) }
            }
            fn enter(&mut self) -> Result<EnterOutcome, ()> {
                if self.runs_left == 0 { self.inner.enter() } else { self.inner.seen.push(Stage::KernelEnter); Ok(EnterOutcome::Resumed) }
            }
        }
        let mut one = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::Resumed };
        run(&mut one, Mode::Sleep, true, true, false).unwrap();
        for (index, stage) in one.seen.iter().copied().enumerate() {
            let inner = Fake { seen: Vec::new(), fail: Some(stage), entered: EnterOutcome::Resumed };
            let mut late = Late { inner, runs_left: 1 };
            let result = run_cycles(&mut late, 3, true, true, false, |late, _| late.runs_left -= 1);
            assert_eq!(result, Err((stage, ())));
            assert_eq!(late.inner.seen.len(), one.seen.len() + index + 1);
        }
    }
    #[test]
    fn a_return_without_sleep_ends_the_repeats() {
        let mut fake = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::NoSleep };
        let outcome = run_cycles(&mut fake, 3, true, true, false, |_, _| panic!("no later cycle"));
        assert_eq!(outcome, Ok(RunOutcome::NoSleepRestored));
    }
    #[test]
    fn preparation_test_never_enters_kernel_or_touches_pci_freeze() {
        let mut fake = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::Resumed };
        assert_eq!(run(&mut fake, Mode::AcpiAbort, false, false, false), Ok(RunOutcome::PreparationAborted));
        assert!(!fake.seen.contains(&Stage::TouchPause));
        assert!(!fake.seen.contains(&Stage::TouchResume));
        assert!(!fake.seen.iter().any(|s| matches!(s, Stage::PciFreeze | Stage::PciRestore | Stage::PciThaw | Stage::KernelEnter | Stage::KernelPreflight)));
        assert!(fake.seen.iter().position(|s| *s == Stage::AcpiAbort).unwrap() < fake.seen.iter().position(|s| *s == Stage::GpuResume).unwrap());
    }
    #[test]
    fn preflight_retains_every_gate_without_authorizing_restore() {
        let mut fake = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::NoSleep };
        assert_eq!(run(&mut fake, Mode::Preflight, true, true, false), Ok(RunOutcome::PreflightValidated));
        assert!(fake.seen.contains(&Stage::KernelPreflight));
        assert!(!fake.seen.contains(&Stage::KernelEnter));
        assert_eq!(fake.seen.last(), Some(&Stage::KernelPreflight));
        for forbidden in [Stage::PciRestore, Stage::PciThaw, Stage::AcpiAbort,
            Stage::GpuResume, Stage::Usb0Resume, Stage::Usb1Resume,
            Stage::TouchResume, Stage::WindowResume] {
            assert!(!fake.seen.contains(&forbidden));
        }
    }
    #[test]
    fn recovery_requires_checked_firmware_abort_before_any_engine_restart() {
        let mut fake = Fake { seen: Vec::new(), fail: Some(Stage::AcpiAbort), entered: EnterOutcome::Resumed };
        assert_eq!(recover_preparation(&mut fake, Stage::AcpiArm, true, true, false), Err((Stage::AcpiAbort, ())));
        assert_eq!(fake.seen, [Stage::AcpiAbort]);
        fake.seen.clear(); fake.fail = None;
        recover_preparation(&mut fake, Stage::AcpiPrepare, true, true, false).unwrap();
        assert_eq!(fake.seen, [Stage::AcpiAbort, Stage::GpuResume, Stage::Usb0Resume, Stage::Usb1Resume, Stage::TouchResume, Stage::WindowResume]);
    }
    #[test]
    fn wifi_quiesces_before_pci_and_rejoins_after_wired_restore() {
        use Stage::*;
        let mut fake = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::Resumed };
        assert_eq!(run(&mut fake, Mode::Sleep, true, true, true), Ok(RunOutcome::Resumed));
        let at = |stage| fake.seen.iter().position(|s| *s == stage).unwrap();
        assert!(at(TouchPause) < at(WifiPause));
        assert!(at(WifiPause) < at(GpuSuspend));
        assert!(at(WifiPause) < at(PciFreeze));
        assert!(at(PciThaw) < at(WifiResume));
        assert!(at(Usb0Resume) < at(WifiResume));
        assert!(at(Usb1Resume) < at(WifiResume));
        assert!(at(WifiResume) < at(TouchResume));
        assert!(at(WifiResume) < at(WindowResume));
    }
    #[test]
    fn wifi_abort_and_every_failure_preserve_the_closed_stage_boundary() {
        use Stage::*;
        let mut good = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::Resumed };
        assert_eq!(run(&mut good, Mode::AcpiAbort, true, true, true), Ok(RunOutcome::PreparationAborted));
        assert!(!good.seen.iter().any(|s| matches!(s, PciFreeze | PciRestore | PciThaw | KernelPreflight | KernelEnter | AcpiWake)));
        for (index, stage) in good.seen.iter().copied().enumerate() {
            let mut bad = Fake { seen: Vec::new(), fail: Some(stage), entered: EnterOutcome::Resumed };
            assert_eq!(run(&mut bad, Mode::AcpiAbort, true, true, true), Err((stage, ())));
            assert_eq!(bad.seen, good.seen[..=index]);
        }
    }
    #[test]
    fn wifi_preflight_remains_parked_without_restore_authority() {
        use Stage::*;
        let mut fake = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::NoSleep };
        assert_eq!(run(&mut fake, Mode::Preflight, false, false, true), Ok(RunOutcome::PreflightValidated));
        assert!(fake.seen.contains(&WifiPause));
        assert_eq!(fake.seen.last(), Some(&KernelPreflight));
        assert!(!fake.seen.contains(&WifiResume));
        assert!(!fake.seen.contains(&PciThaw));
    }
    #[test]
    fn checked_wifi_recovery_keeps_clients_stopped_until_rejoin() {
        use Stage::*;
        let mut good = Fake { seen: Vec::new(), fail: None, entered: EnterOutcome::Resumed };
        recover_preparation(&mut good, AcpiArm, true, true, true).unwrap();
        assert_eq!(good.seen, [AcpiAbort,GpuResume,Usb0Resume,Usb1Resume,WifiResume,TouchResume,WindowResume]);
        let mut failed = Fake { seen: Vec::new(), fail: Some(WifiResume), entered: EnterOutcome::Resumed };
        assert_eq!(recover_preparation(&mut failed, AcpiPrepare, true, true, true), Err((WifiResume,())));
        assert_eq!(failed.seen, [AcpiAbort,GpuResume,Usb0Resume,Usb1Resume,WifiResume]);
    }
}

#[cfg(test)]mod hda_order_tests{
 extern crate std;
 use super::*;use std::vec::Vec;
 struct Fake{seen:Vec<Stage>,fail:Option<usize>,outcome:EnterOutcome}
 impl Fake{fn record(&mut self,s:Stage)->Result<(),()>{let at=self.seen.len();self.seen.push(s);if self.fail==Some(at){Err(())}else{Ok(())}}}
 impl Backend for Fake{type Error=();fn perform(&mut self,s:Stage)->Result<(),()>{self.record(s)}fn enter(&mut self)->Result<EnterOutcome,()>{self.record(Stage::KernelEnter)?;Ok(self.outcome)}}
 impl D0NoWriteBackend for Fake{fn enter_d0_no_write(&mut self)->Result<(),()>{match self.enter()?{EnterOutcome::NoSleep=>Ok(()),EnterOutcome::Resumed=>Err(())}}}
 fn fake(outcome:EnterOutcome)->Fake{Fake{seen:Vec::new(),fail:None,outcome}}
 #[test]fn reset_owner_seals_before_gpu_and_rechecks_after_checked_pci_and_gpu_restore(){use Stage::*;let mut f=fake(EnterOutcome::NoSleep);
  assert_eq!(run_d0_no_write_with_hda(&mut f,true,true,true),Ok(RunOutcome::NoSleepRestored));assert_eq!(f.seen[0],HdaSeal);
  let at=|s|f.seen.iter().position(|v|*v==s).unwrap();
  assert!(at(HdaSeal)<at(WindowPause));assert!(at(HdaSeal)<at(GpuSuspend));assert!(at(KernelEnter)<at(PciRestore));assert!(at(PciRestore)<at(AcpiAbort));assert!(at(AcpiAbort)<at(PciThaw));
  assert!(at(PciThaw)<at(GpuResume));assert!(at(GpuResume)<at(HdaRestore));assert!(at(HdaRestore)<at(Usb0Resume));assert!(at(HdaRestore)<at(WindowResume));assert!(!f.seen.contains(&AcpiWake));
  for i in 1..f.seen.len(){if f.seen[i]!=HdaQuery{assert_eq!(f.seen[i-1],HdaQuery);}}}
 #[test]fn owner_eof_timeout_or_any_failed_phase_stops_every_later_action(){let mut good=fake(EnterOutcome::NoSleep);run_d0_no_write_with_hda(&mut good,true,true,true).unwrap();
  for index in 0..good.seen.len(){let mut bad=fake(EnterOutcome::NoSleep);bad.fail=Some(index);assert_eq!(run_d0_no_write_with_hda(&mut bad,true,true,true),Err((good.seen[index],())));assert_eq!(bad.seen,good.seen[..=index]);}}
 #[test]fn resumed_result_does_not_grant_private_d0_restore_or_hda_authority(){let mut f=fake(EnterOutcome::Resumed);assert_eq!(run_d0_no_write_with_hda(&mut f,false,false,false),Err((Stage::KernelEnter,())));
  assert_eq!(f.seen.last(),Some(&Stage::KernelEnter));for s in[Stage::PciRestore,Stage::AcpiWake,Stage::AcpiAbort,Stage::PciThaw,Stage::GpuResume,Stage::HdaRestore]{assert!(!f.seen.contains(&s));}}
 #[test]fn absent_hda_original_path_never_acquires_or_queries_hda_role(){let mut f=fake(EnterOutcome::NoSleep);run(&mut f,Mode::Sleep,true,true,true).unwrap();assert!(!f.seen.iter().any(|s|matches!(s,Stage::HdaSeal|Stage::HdaQuery|Stage::HdaRestore)));}
}
