//! Saves the kernel's read-only Transmeta recovery observations. It has only a files capability: no MSR, PCI,
//! physical-memory, flash, or mode-EEPROM access.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{format, string::String, vec};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    println,
    protocol::filesystem::{
        Directory, File,
        open_flags::{CREATE, EXCLUSIVE, READ, WRITE},
    },
    sys,
};

dross_rt::main!(main);

const REPORT: &str = "transmeta-recovery-info-20261214.txt";

fn deadline() -> Deadline {
    Deadline::from_now(Duration::from_secs(120))
}

fn observation(boot: &Bootstrap, name: &str) -> Result<(String, String), String> {
    let first = boot
        .value(&format!("{name}-first"))
        .ok_or_else(|| format!("no {name} first observation"))?;
    let second = boot
        .value(&format!("{name}-second"))
        .ok_or_else(|| format!("no {name} second observation"))?;
    Ok((String::from(first), String::from(second)))
}

fn run(boot: &Bootstrap) -> Result<(), String> {
    let cpuid = boot
        .value("cpuid-recovery")
        .ok_or("no CPUID recovery observation")?;
    if !matches!(cpuid, "0" | "1") {
        return Err(String::from("invalid CPUID recovery observation"));
    }
    let (boot_first, boot_second) = observation(boot, "boot-revision")?;
    let (recovery_first, recovery_second) = observation(boot, "recovery-info")?;
    let supported = |first: &str, second: &str| u8::from(first != "fault" && first == second);
    let report = format!(
        "transmeta_recovery_observe=1\ncpuid_recovery_active={cpuid}\nboot_revision_first={boot_first}\nboot_revision_second={boot_second}\nboot_revision_supported_stable={}\nrecovery_info_first={recovery_first}\nrecovery_info_second={recovery_second}\nrecovery_info_supported_stable={}\nmsr_writes=0\npci_config_data_writes=0\nflash_commands=0\nrom_window_writes=0\nmode_eeprom_writes=0\n",
        supported(&boot_first, &boot_second),
        supported(&recovery_first, &recovery_second),
    );

    let mut files = Directory::from_bootstrap(boot, "files").ok_or("no files directory")?;
    let mut file: File = files
        .open(REPORT, WRITE | CREATE | EXCLUSIVE, deadline())
        .map_err(|error| format!("creating {REPORT} without replacement: {error:?}"))?;
    file.write_all(0, report.as_bytes(), deadline())
        .map_err(|error| format!("writing {REPORT}: {error:?}"))?;
    file.sync(deadline())
        .map_err(|error| format!("syncing {REPORT}: {error:?}"))?;
    drop(file);
    let mut file = files
        .open(REPORT, READ, deadline())
        .map_err(|error| format!("opening {REPORT} to check: {error:?}"))?;
    let mut back = vec![0; report.len()];
    file.read_exact_at(0, &mut back, deadline())
        .map_err(|error| format!("reading {REPORT} back: {error:?}"))?;
    if back != report.as_bytes() {
        return Err(format!("{REPORT} read back differently"));
    }
    files
        .sync(deadline())
        .map_err(|error| format!("syncing files after {REPORT}: {error:?}"))?;
    println!("transmeta-recovery-save: saved and checked read-only observations");
    Ok(())
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("transmeta-recovery-save bootstrap");
    let _ = sys::close(handle);
    match run(&boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("transmeta-recovery-save: failed: {error}");
            1
        }
    }
}
