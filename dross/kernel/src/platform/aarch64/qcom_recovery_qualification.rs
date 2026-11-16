//! Finite pre-init watchdog qualification, requested only by a test boot image.
//! No firmware start or device DMA is permitted in either qualification phase.
use super::qcom_watchdog::{self as wdt, Mmio, Owner, Profile, RecoveryPermit};

fn counter_test(owner: &mut Owner<Mmio>, permit: &RecoveryPermit) -> Result<(), wdt::Error> {
    let profile = Profile::source_millis(15_000, 18_000)?;
    let before = owner.arm(profile, permit)?;
    let start = crate::time::now_ns();
    crate::println!("qcom-wdt-test: armed bark={} bite={} start_ns={}",
        profile.bark_ticks(), profile.bite_ticks(), start);
    crate::println!("qcom-wdt-test: initial enable={:08x} status={:08x} counter={}",
        before.enable, before.status, before.counter());
    let mut elapsed_observed = false;
    let mut polls = 0;
    // A broken architected timer must still reach the tested PSCI fallback.
    // This ceiling bounds reads even if both timer and watchdog stop counting.
    for n in 1..=100_000_000 {
        polls = n;
        if crate::time::now_ns().saturating_sub(start) >= 1_000_000_000 {
            elapsed_observed = true;
            break;
        }
        core::hint::spin_loop();
    }
    if !elapsed_observed { return Err(wdt::Error::CounterStopped); }
    let after = owner.snapshot()?;
    let elapsed = crate::time::now_ns().saturating_sub(start);
    crate::println!("qcom-wdt-test: sample enable={:08x} status={:08x} counter={} elapsed_ns={} polls={}",
        after.enable, after.status, after.counter(), elapsed, polls);
    let observed = wdt::observe_rate(before, after, elapsed)?;
    crate::println!("qcom-wdt-test: ticks={} elapsed_ns={} estimated_hz={} polls={}",
        observed.ticks, observed.elapsed_ns, observed.estimated_hz, polls);
    if !(31_000..=34_500).contains(&observed.estimated_hz) {
        return Err(wdt::Error::Readback);
    }
    let pet = owner.pet()?;
    // The source drivers do not promise an immediate decrease after RESET.
    // Allow bounded observation before requiring positive proof for this test.
    let mut counter = pet.after.counter();
    let deadline = crate::time::now_ns().saturating_add(2_000_000);
    let mut reset_observed = pet.reset_observed();
    for _ in 0..256 {
        if reset_observed || crate::time::now_ns() >= deadline { break; }
        counter = owner.snapshot()?.counter();
        reset_observed = counter < pet.before.counter();
    }
    crate::println!("qcom-wdt-test: pet counter_before={} immediate={} observed={} reset_seen={}",
        pet.before.counter(), pet.after.counter(), counter, reset_observed);
    if !reset_observed { return Err(wdt::Error::Readback); }
    Ok(())
}

fn reset_after_diagnostic() -> ! {
    // Let the panel scan the failure line before the otherwise immediate reset.
    // Bound reads as well as elapsed time so a stopped timer cannot trap recovery.
    let start = crate::time::now_ns();
    for _ in 0..20_000_000 {
        if crate::time::now_ns().saturating_sub(start) >= 250_000_000 { break; }
        core::hint::spin_loop();
    }
    super::power::psci_reset()
}

pub(super) fn run_if_requested(fdt: &fdt::Fdt<'_>) {
    let Some(chosen) = fdt.find_node("/chosen") else { return; };
    let Some(phase) = chosen.property("dross,watchdog-qualification").and_then(|p|p.as_usize()) else { return; };
    if ![1,2].contains(&phase)
        || chosen.property("dross,recovery-inventory").is_some()
        || chosen.property("dross,native-probe-watchdog").is_some()
        || chosen.property("dross,deadline-guard").is_some()
        || !wdt::admitted(fdt) {
        crate::println!("qcom-wdt-test: unsupported qualification request");
        return;
    }
    let claim=match wdt::ProgrammingClaim::acquire(){Ok(claim)=>claim,Err(_)=>{crate::println!("qcom-wdt-test: watchdog programming already owned");return;}};
    let mapped = crate::mem::map_mmio(wdt::BASE, wdt::BYTES);
    // SAFETY: exact always-on watchdog resource admitted above. This pre-init
    // phase owns all programming; no feeder, userspace driver or WDT IRQ exists.
    let Ok(io) = (unsafe { Mmio::new(mapped, wdt::BASE, wdt::BYTES) }) else { return; };
    let mut owner = Owner::new(io);
    match owner.snapshot() {
        Ok(s) if s.enable == 0 => {},
        _ => { crate::println!("qcom-wdt-test: inherited watchdog not safely available"); return; }
    }
    let _reset = match super::qcom_recovery::prepare_reset(fdt) {
        Ok(reset) => reset,
        Err(e) => { crate::println!("qcom-wdt-test: reset preparation failed {}; no watchdog writes",e); return; }
    };
    // SAFETY: matching stock setter frames, source-defined TCSR zero readback,
    // and accepted SDI transport are required above. This permit authorizes the
    // first controlled qualification only; it claims no accepted bite route.
    let permit = unsafe { RecoveryPermit::for_reviewed_qualification() };
    if let Err(e) = counter_test(&mut owner, &permit) {
        crate::println!("qcom-wdt-test: counter/readback failure {:?}; requesting PSCI reset",e);
        // Keep uncertain WDT ownership; use the already tested software reset.
        reset_after_diagnostic();
    }
    if phase == 1 {
        match owner.disarm_after_completed_operation() {
            Ok(s) => {
                if claim.release_after_disarmed(&owner).is_err(){reset_after_diagnostic();}
                crate::println!("qcom-wdt-test: healthy timer test complete; enable={:08x}; no bite",s.enable)
            },
            Err(e) => {
                crate::println!("qcom-wdt-test: disarm readback failure {:?}; requesting PSCI reset",e);
                reset_after_diagnostic();
            }
        }
    } else {
        crate::println!("qcom-wdt-test: deliberate stall; no further pets; nominal bite 18s; start_ns={}",crate::time::now_ns());
        // Stay active with IRQ/FIQ masked to exclude low-power entry and a bark
        // handler's software reboot. The independent watchdog must end this run.
        unsafe { core::arch::asm!("msr daifset, #15",options(nomem,nostack,preserves_flags)); }
        loop { core::hint::spin_loop(); }
    }
}
