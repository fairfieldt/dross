//! Private staged hardware acceptance. On uncertainty keep all service
//! capabilities alive; init's timeout/watchdog resets the retained machine.
#![no_std]
#![no_main]
extern crate alloc;
use powerd::deck::{
    ACPI_ABORT, ACPI_ARM, ACPI_PREPARE, ACPI_WAKE, Owners, PCI_FREEZE, PCI_RESTORE, PCI_THAW,
    phase_error, receive,
};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
use system_pmcheck::{Backend, D0NoWriteBackend, EnterOutcome, Mode, RunOutcome, Stage};
use deck_hdacheck::retained::wire as hda_wire;
dross_rt::main!(main);

// The USB tokens are u8 and take two per cycle.
const MAX_CYCLES: u64 = 100;
// Long enough for the network to return (about 3 s after USB, results/deck-20261105-power/dc-l)
// and the logs to drain, and for the camera to see the desktop in each cycle.
const CYCLE_GAP_MS: u64 = 45_000;

struct Native<'a> {
    bootstrap: &'a Bootstrap,
    owners: Owners<'a>,
    epoch: u64,
    hda: Option<system_pmcheck::hda::Session>,
    no_write_enter: bool,
    pci_restored: bool,
    pci_thawed: bool,
    gpu_resumed: bool,
}
impl Native<'_> {
    fn hda(&mut self,operation:hda_wire::Operation)->Result<(),Error> {
        if operation==hda_wire::Operation::Restore && !(self.no_write_enter && self.pci_restored && self.pci_thawed && self.gpu_resumed) {return Err(Error::AccessDenied);}
        let channel=self.handle("hda")?;
        let session=self.hda.as_mut().ok_or(Error::BadHandle)?;
        let request=session.request(operation).map_err(|_|Error::InvalidArgs)?;
        let result=(|| {
            sys::channel_write(channel,&request.encode(),&[])?;
            let reply=receive::<64>(channel,sys::after_ms(if operation==hda_wire::Operation::Query{1000}else{7000}))?;
            session.accept(&reply).map_err(|_|Error::Busy)
        })();
        if result.is_err(){session.fail();}result
    }

    fn handle(&self, name: &str) -> Result<Handle, Error> { self.bootstrap.handle(name).ok_or(Error::BadHandle) }
    // Every participant is back in its running state. pcid needs a higher epoch for its next
    // freeze; the other sequences keep counting, and acpid arms a fresh alarm at AcpiArm.
    fn next_cycle(&mut self, done: u32, cycles: u32) {
        println!("system-pmcheck: cycle {done} of {cycles} resumed; next in {CYCLE_GAP_MS} ms");
        self.epoch = sys::clock().max(self.epoch + 1);
        self.owners.start_cycle(self.epoch);
        let notify = sys::notify_create().expect("cycle gap timer");
        assert_eq!(sys::notify_wait(notify, sys::after_ms(CYCLE_GAP_MS)), Err(Error::TimedOut));
        let _ = sys::close(notify);
    }

}
impl Backend for Native<'_> {
    type Error = Error;
    fn perform(&mut self, stage: Stage) -> Result<(), Error> {
        println!("system-pmcheck: begin {stage:?}");
        use Stage::*;
        // The private adapter clamps every exchange to its existing owner deadline.
        let deadline = sys::after_ms(120_000);
        match stage {
            HdaSeal => self.hda(hda_wire::Operation::Seal),
            HdaQuery => self.hda(hda_wire::Operation::Query),
            HdaRestore => self.hda(hda_wire::Operation::Restore),
            _ => {
                match stage {
                    WindowPause => self.owners.window(true, deadline),
                    WindowResume => self.owners.window(false, deadline),
                    TouchPause => self.owners.touch(true, deadline),
                    TouchResume => self.owners.touch(false, deadline),
                    WifiPause => self.owners.wifi(true, deadline),
                    WifiResume => self.owners.wifi(false, deadline),
                    GpuSuspend => self.owners.gpu(3, deadline),
                    GpuResume => self.owners.gpu(4, deadline),
                    Usb0Suspend => self.owners.usb(0, true, deadline),
                    Usb1Suspend => self.owners.usb(1, true, deadline),
                    Usb0Resume => self.owners.usb(0, false, deadline),
                    Usb1Resume => self.owners.usb(1, false, deadline),
                    PciFreeze => self.owners.pci(PCI_FREEZE, deadline),
                    PciRestore => self.owners.pci(PCI_RESTORE, deadline),
                    PciThaw => self.owners.pci(PCI_THAW, deadline),
                    AcpiPrepare => self.owners.acpi(ACPI_PREPARE, deadline),
                    AcpiArm => self.owners.acpi(ACPI_ARM, deadline),
                    AcpiAbort => self.owners.acpi(ACPI_ABORT, deadline),
                    AcpiWake => self.owners.acpi(ACPI_WAKE, deadline),
                    KernelPreflight => self.owners.preflight(deadline),
                    _ => return Err(Error::InvalidArgs),
                }.map_err(phase_error)
            }
        }?;
        match stage {PciFreeze=>{self.pci_restored=false;self.pci_thawed=false;},PciRestore=>self.pci_restored=true,PciThaw=>self.pci_thawed=true,GpuSuspend=>self.gpu_resumed=false,GpuResume=>self.gpu_resumed=true,_=>{}}
        println!("system-pmcheck: completed {stage:?}");
        // Separate private phase acknowledgements in the external 5fps camera
        // and let the SSH observer drain logs before its own dock is paused.
        let notify = sys::notify_create()?;
        let pause = sys::notify_wait(notify, sys::after_ms(250));
        let _ = sys::close(notify);
        if pause != Err(Error::TimedOut) { return Err(Error::Busy); }
        Ok(())
    }
    fn enter(&mut self) -> Result<EnterOutcome, Error> {
        println!("system-pmcheck: begin KernelEnter");
        let outcome = self.owners.enter(sys::after_ms(120_000)).map_err(phase_error)?;
        println!("system-pmcheck: completed KernelEnter: {outcome:?}");
        Ok(outcome)
    }
}
impl D0NoWriteBackend for Native<'_> {
    fn enter_d0_no_write(&mut self)->Result<(),Error> {
        self.no_write_enter=false;
        match self.enter()? {
            EnterOutcome::NoSleep=>{self.no_write_enter=true;Ok(())},
            EnterOutcome::Resumed=>Err(Error::AccessDenied),
        }
    }
}
fn retain_hda_controls(native:&Native<'_>)->! {
    let _live=native;
    match sys::notify_create() {
        Ok(notification)=>loop{let _=sys::notify_wait(notification,dross_rt::FOREVER);},
        Err(_)=>loop{sys::yield_now();},
    }
}
impl system_pmcheck::hda::Publication for Native<'_> {
    type Error=Error;
    type Held=core::convert::Infallible;
    fn observation(&mut self,milliseconds:u64)->Result<(),Error> {
        println!("system-pmcheck: observing checked HDA no-sleep recovery for {milliseconds} ms");
        let notify=sys::notify_create()?;
        let result=sys::notify_wait(notify,sys::after_ms(milliseconds));
        let _=sys::close(notify);
        if result==Err(Error::TimedOut){Ok(())}else{Err(Error::Busy)}
    }
    fn final_query(&mut self)->Result<(),Error>{self.hda(hda_wire::Operation::Query)}
    fn acknowledge(&mut self)->Result<(),Error>{
        // No delay or progress log between the fresh cached reply and publish.
        sys::channel_write(self.handle("ready")?,b"system-pmcheck no-sleep-restored\n",&[])
    }
    fn retain(&mut self,result:Result<(),(system_pmcheck::hda::PublicationStage,Error)>)->Self::Held {
        match result {
            Ok(())=>println!("system-pmcheck: HDA completion published; retaining coordinator/control until reset"),
            Err((stage,error))=>println!("system-pmcheck: HDA publication stopped at {stage:?}: {error:?}; retaining capabilities, no completion"),
        }
        retain_hda_controls(self)
    }
}
fn main(handle: Handle) -> i32 {
    let bootstrap = Bootstrap::read(handle).expect("system PM bootstrap"); let _ = sys::close(handle);
    let mode = match bootstrap.value("stage") {
        Some("acpi-abort") => Mode::AcpiAbort, Some("preflight") => Mode::Preflight,
        Some("sleep") => Mode::Sleep, _ => { println!("system-pmcheck: stage required"); return 1; }
    };
    let cycles = match bootstrap.value("cycles") {
        None => 1,
        Some(_) => match bootstrap.value_u64("cycles") {
            Some(n) if (1..=MAX_CYCLES).contains(&n) && mode == Mode::Sleep && bootstrap.handle("hda").is_none() => n as u32,
            _ => { println!("system-pmcheck: %cycles needs 1 to {MAX_CYCLES} with %stage=sleep and no HDA"); return 1; }
        },
    };
    let epoch = sys::clock().max(1);
    let mut native = Native {
        bootstrap: &bootstrap,
        owners: Owners::new(&bootstrap, epoch, false),
        epoch,
        hda: None,
        no_write_enter: false,
        pci_restored: false,
        pci_thawed: false,
        gpu_resumed: false,
    };
    if bootstrap.handle("hda").is_some() {
        if mode!=Mode::Sleep {
            println!("system-pmcheck: HDA role requires the reviewed D0 NoWrite image; retaining capabilities");
            let notify=sys::notify_create().expect("HDA invalid mode retention");loop{let _=sys::notify_wait(notify,dross_rt::FOREVER);}
        }
        native.hda=system_pmcheck::hda::Session::new(native.epoch);
    }
    if let Err(error) = native.owners.gpu_ready() {
        println!("system-pmcheck: GPU readiness failed {error:?}"); return 1;
    }
    let window = bootstrap.handle("window").is_some();
    let touch = bootstrap.handle("touch").is_some();
    let wifi = bootstrap.handle("wifi").is_some();
    let run=if native.hda.is_some() {system_pmcheck::run_d0_no_write_with_hda(&mut native,window,touch,wifi)}
        else if mode==Mode::Sleep {system_pmcheck::run_cycles(&mut native,cycles,window,touch,wifi,|native,done|native.next_cycle(done,cycles))}
        else {system_pmcheck::run(&mut native,mode,window,touch,wifi)};
    let outcome = match run {
        Ok(outcome) => outcome,
        Err((stage, error)) => {
            if mode == Mode::AcpiAbort && matches!(stage, Stage::AcpiPrepare | Stage::AcpiArm | Stage::AcpiAbort) {
                println!("system-pmcheck: preparation failed at {stage:?}: {error:?}; attempting checked firmware abort");
                match system_pmcheck::recover_preparation(&mut native, stage, window, touch, wifi) {
                    Ok(()) => {
                        println!("system-pmcheck: preparation failed; checked abort restored firmware and drivers");
                        // Give the external observer time to capture the failure.
                        let notify = sys::notify_create().expect("failure observation");
                        let _ = sys::notify_wait(notify, sys::after_ms(5000));
                        return 1;
                    }
                    Err((cleanup, error)) => println!("system-pmcheck: checked recovery stopped at {cleanup:?}: {error:?}"),
                }
            }
            println!("system-pmcheck: stopped at {stage:?}: {error:?}; retaining service capabilities until reset");
            let notify = sys::notify_create().expect("retention wait");
            loop { let _ = sys::notify_wait(notify, dross_rt::FOREVER); }
        }
    };
    if outcome == RunOutcome::PreflightValidated {
        println!("system-pmcheck: preflight validated; all participants retained until planned reset");
        if let Some(ready) = bootstrap.handle("ready") {
            if let Err(error) = sys::channel_write(ready, b"system-pmcheck validated\n", &[]) {
                println!("system-pmcheck: validation delivery failed {error:?}; retaining capabilities");
            }
        }
        let notify = sys::notify_create().expect("validated preflight retention");
        loop { let _ = sys::notify_wait(notify, dross_rt::FOREVER); }
    }
    if cycles > 1 && outcome == RunOutcome::Resumed { println!("system-pmcheck: cycle {cycles} of {cycles} resumed"); }
    println!("system-pmcheck: {outcome:?}; external desktop/input/network verification required");
    if native.hda.is_some() {
        if outcome!=RunOutcome::NoSleepRestored {
            println!("system-pmcheck: unsupported HDA publication outcome; retaining capabilities");
            retain_hda_controls(&native);
        }
        // Infallible cannot return to main's ordinary exit0/endpoint-close path.
        system_pmcheck::hda::finalize(&mut native);
    }
    if outcome == RunOutcome::NoSleepRestored {
        // The sleep image rejects this outcome's distinct acknowledgement.
        // Recovery is already complete; let the restored log transport drain
        // before init observes the mismatch and performs its bounded reset.
        println!("system-pmcheck: observing checked no-sleep recovery for 5000 ms");
        let notify = sys::notify_create().expect("no-sleep observation timer");
        assert_eq!(sys::notify_wait(notify, sys::after_ms(5000)), Err(Error::TimedOut));
        let _ = sys::close(notify);
    }
    let acknowledgement: &[u8] = if outcome == RunOutcome::NoSleepRestored {
        b"system-pmcheck no-sleep-restored\n"
    } else {
        b"system-pmcheck ready\n"
    };
    if let Some(ready) = bootstrap.handle("ready") {
        if let Err(error) = sys::channel_write(ready, acknowledgement, &[]) {
            println!("system-pmcheck: completion delivery failed {error:?}; retaining service capabilities until reset");
            let notify = sys::notify_create().expect("completion retention wait");
            loop { let _ = sys::notify_wait(notify, dross_rt::FOREVER); }
        }
    }
    0
}
