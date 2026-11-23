//! LCD Deck S3 backend. Only the explicitly parked-storage qualification image
//! gives this coordinator the private owner channels and system capability.

mod owners;
pub use owners::*;

use crate::coordinator::{
    Admission, Backend, Blocker, Coordinator, EnterOutcome, Intent, Outcome, ParticipantState,
    Proof, State, StepError,
};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};

use crate::deck_plan::{DEVICES, GPU, TOUCH, USB0, USB1, WIFI, WINDOW, plan};

const BUDGET_MS: u64 = 100_000;
const RECOVERY_NS: u64 = 120_000_000_000;

fn begin(stage: &str) {
    println!("powerd: s3 begin {stage}");
}

fn complete(stage: &str, deadline: u64) {
    println!("powerd: s3 completed {stage}");
    // Keep the qualification phases distinguishable to the external camera.
    if sys::after_ms(300) < deadline {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(250));
    }
}

struct Deck<'a> {
    bootstrap: &'a Bootstrap,
    owners: Owners<'a>,
    epoch: u64,
    frozen: bool,
}

impl Admission for Deck<'_> {
    fn admit(&self) -> Result<(), Blocker> {
        if ["system", "acpi", "pci-power"]
            .iter()
            .any(|name| self.bootstrap.handle(name).is_none())
        {
            return Err(Blocker::PlatformEntryWake);
        }
        if DEVICES
            .iter()
            .any(|&(id, name, _)| id != WIFI && self.bootstrap.handle(name).is_none())
        {
            return Err(Blocker::OwnerQuiescence);
        }
        Ok(())
    }
}

impl Deck<'_> {
    fn checkpoint(&mut self, intent: Intent) -> Result<(), StepError<Error>> {
        if self.cancel_requested(intent.epoch) {
            return Err(StepError::Cancelled);
        }
        Ok(())
    }

    fn device(&mut self, id: u8, intent: Intent, pause: bool) -> Result<Proof, StepError<Error>> {
        let (_, _, phases) = DEVICES[usize::from(id)];
        let phase = phases[usize::from(!pause)];
        begin(phase);
        let deadline = intent.deadline;
        match id {
            WINDOW => self.owners.window(pause, deadline),
            TOUCH => self.owners.touch(pause, deadline),
            WIFI => self.owners.wifi(pause, deadline),
            GPU => self.owners.gpu(if pause { 3 } else { 4 }, deadline),
            USB1 | USB0 => self.owners.usb(usize::from(id == USB1), pause, deadline),
            _ => unreachable!("Deck owner"),
        }?;
        complete(phase, deadline);
        Ok(Proof {
            id,
            epoch: intent.epoch,
            state: if pause {
                ParticipantState::Quiescent
            } else {
                ParticipantState::Running
            },
        })
    }

    fn ready_to_resume(
        &mut self,
        intent: Intent,
        outcome: Option<EnterOutcome>,
    ) -> Result<(), Error> {
        let deadline = intent.deadline;
        if self.frozen {
            let op = if outcome.is_some() {
                PCI_RESTORE
            } else {
                PCI_CANCEL_RESTORE
            };
            let phase = if outcome.is_some() {
                "PciRestore"
            } else {
                "PciCancelRestore"
            };
            begin(phase);
            self.owners.pci(op, deadline).map_err(phase_error)?;
            complete(phase, deadline);
        }
        if self.owners.acpi_needs_abort() {
            let op = if outcome == Some(EnterOutcome::Resumed) {
                ACPI_WAKE
            } else {
                ACPI_ABORT
            };
            let phase = if op == ACPI_WAKE {
                "AcpiWake"
            } else {
                "AcpiAbort"
            };
            begin(phase);
            self.owners.acpi(op, deadline).map_err(phase_error)?;
            complete(phase, deadline);
        }
        if self.frozen {
            begin("PciThaw");
            self.owners.pci(PCI_THAW, deadline).map_err(phase_error)?;
            complete("PciThaw", deadline);
            self.frozen = false;
        }
        Ok(())
    }
}

impl Backend for Deck<'_> {
    type Error = Error;

    fn now(&self) -> u64 {
        sys::clock()
    }

    fn cancel_requested(&mut self, epoch: u64) -> bool {
        let Some(channel) = self.bootstrap.handle("suspend-cancel") else {
            return false;
        };
        // Limit the work per checkpoint. A delayed cancellation cannot
        // cancel the next attempt; the receipt binds to its exact epoch.
        for _ in 0..16 {
            match receive::<8>(channel, 0) {
                Ok(bytes) if u64::from_le_bytes(bytes) == epoch => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        false
    }

    fn quiesce(&mut self, id: u8, intent: Intent) -> Result<Proof, StepError<Error>> {
        if self.epoch != intent.epoch {
            self.owners.start_cycle(intent.epoch);
            self.epoch = intent.epoch;
        }
        self.device(id, intent, true)
    }

    fn prepare(&mut self, intent: Intent) -> Result<(), StepError<Error>> {
        let deadline = intent.deadline;
        begin("PciFreeze");
        self.owners.pci(PCI_FREEZE, deadline)?;
        self.frozen = true;
        complete("PciFreeze", deadline);
        self.checkpoint(intent)?;
        begin("AcpiPrepare");
        self.owners.acpi(ACPI_PREPARE, deadline)?;
        complete("AcpiPrepare", deadline);
        self.checkpoint(intent)?;
        begin("AcpiArm");
        self.owners.acpi(ACPI_ARM, deadline)?;
        complete("AcpiArm", deadline);
        self.checkpoint(intent)?;
        begin("KernelPreflight");
        self.owners.preflight(deadline)?;
        complete("KernelPreflight", deadline);
        Ok(())
    }

    fn enter(&mut self, intent: Intent) -> Result<EnterOutcome, StepError<Error>> {
        begin("KernelEnter");
        let outcome = self.owners.enter(intent.deadline)?;
        complete("KernelEnter", intent.deadline);
        Ok(outcome)
    }

    fn cancel_prepare(&mut self, intent: Intent) -> Result<(), Error> {
        self.ready_to_resume(intent, None)
    }

    fn restore(&mut self, intent: Intent, outcome: EnterOutcome) -> Result<(), Error> {
        println!("powerd: kernel entry returned {outcome:?}");
        self.ready_to_resume(intent, Some(outcome))
    }

    fn resume(&mut self, id: u8, intent: Intent) -> Result<Proof, Error> {
        self.device(id, intent, false).map_err(phase_error)
    }
}

/// Attended entry via the existing Deck qualification image. Only every
/// completed cycle through the firmware wake vector permits the final receipt.
pub fn qualify(bootstrap: &Bootstrap) -> i32 {
    let Some(cycles) = bootstrap
        .value_u64("deck-s3-cycles")
        .filter(|n| (1..=10).contains(n))
    else {
        println!("powerd: invalid Deck S3 cycle count");
        return 1;
    };
    let Some(ready) = bootstrap.handle("ready") else {
        println!("powerd: missing Deck qualification completion channel");
        return 1;
    };
    let deck = Deck {
        bootstrap,
        owners: Owners::new(bootstrap, 0, true),
        epoch: 0,
        frozen: false,
    };
    if let Err(error) = deck.admit() {
        println!("powerd: Deck S3 admission refused: {error:?}");
        return 1;
    }
    if let Err(error) = deck.owners.gpu_ready() {
        println!("powerd: GPU readiness failed: {error:?}");
        return 1;
    }
    let plan = plan(bootstrap.handle("wifi").is_some());
    let mut coordinator = Coordinator::new(deck);
    for cycle in 1..=cycles {
        let intent = Intent {
            epoch: sys::clock().max(1),
            deadline: sys::after_ms(BUDGET_MS),
        };
        println!(
            "powerd: start Deck S3 cycle {cycle} of {cycles}, epoch {}",
            intent.epoch
        );
        match coordinator.suspend(&plan, intent, RECOVERY_NS) {
            Ok(Outcome::Resumed) => println!("powerd: Deck S3 cycle {cycle} of {cycles} resumed"),
            Ok(Outcome::NoSleepRestored) => {
                println!("powerd: Deck S3 did not occur; checked recovery completed");
                return 1;
            }
            Err(error) => {
                println!("powerd: Deck S3 {error:?}, state {:?}", coordinator.state());
                if coordinator.state() != State::Running {
                    println!("powerd: retaining owner capabilities until reset");
                    retain();
                }
                return 1;
            }
        }
        if cycle < cycles {
            // Leave time for the dock, display and network witnesses.
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(45));
        }
    }
    if let Err(error) = sys::channel_write(ready, b"powerd s3 ready\n", &[]) {
        println!("powerd: Deck S3 completion delivery failed {error:?}");
        retain();
    }
    0
}

fn retain() -> ! {
    let timer: Option<Handle> = sys::notify_create().ok();
    loop {
        if let Some(timer) = timer {
            let _ = sys::notify_wait(timer, dross_rt::FOREVER);
        } else {
            sys::yield_now();
        }
    }
}
