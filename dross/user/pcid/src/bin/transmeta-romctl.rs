//! Guarded observation of the C1MSX's undocumented TM5800 ROM-bank register.
//!
//! The TM5800 BIOS guide reserves host-bridge A1. The later TM5900 guide calls it ROMCTL: `c0` enters its virtual
//! view while preserving the selected bank, and `06` explicitly returns to direct parallel bank 3. This program
//! uses those values only after checking the exact Sony CPU and initial state. It never writes the ROM window or
//! sends a flash command. The data disk is started by init only after this program has restored A1 to `06` and
//! verified the original BIOS window byte-for-byte.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use core::{
    fmt::Write,
    sync::atomic::{Ordering, fence},
};
use dross_rt::{
    FOREVER, Handle,
    abi::vm,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    port::Ports,
    println,
    protocol::filesystem::{
        Directory, File,
        open_flags::{CREATE, EXCLUSIVE, READ, WRITE},
    },
    sys,
};

dross_rt::main!(main);

const CONFIG_ADDRESS: u16 = 0;
const CONFIG_DATA: u16 = 4;
const CONFIG_BYTES: usize = 256;
const HOST_BDF: u8 = 0;
const ISA_BDF: u8 = 7 << 3;
const PMU_BDF: u8 = 17 << 3;
const TRANSMETA_VENDOR: u16 = 0x1279;
const TM5800_DEVICE: u16 = 0x0395;
const ROMCTL: usize = 0xa1;
const INITIAL_ROMCTL: u8 = 0x06;
const VIRTUAL_PRESERVE: u8 = 0xc0;
const TOW: u8 = 1 << 3;
const SYSTEM_ROM: u64 = 0xfff8_0000;
const SYSTEM_ROM_BYTES: usize = 512 << 10;
const CALIBRATION_REPORT: &str = "transmeta-romctl-calibration-20261214.txt";
const PROBE_REPORT: &str = "transmeta-romctl-probe-20261213.txt";
const DUMP_REPORT: &str = "transmeta-romctl-dump-20261213.txt";
const READBACKS: usize = 4;

fn deadline() -> Deadline {
    Deadline::from_now(Duration::from_secs(180))
}

struct Config {
    ports: Ports,
    saved_address: u32,
    data_writes: usize,
}

impl Config {
    fn claim(boot: &Bootstrap) -> Result<Self, String> {
        let grant = boot
            .handle("pci-config")
            .ok_or("no `pci-config` I/O-port grant")?;
        let ports = Ports::claim(grant, 0xcf8, 8)
            .map_err(|error| format!("claiming PCI configuration ports: {error:?}"))?;
        let saved_address = ports.read32(CONFIG_ADDRESS);
        Ok(Self {
            ports,
            saved_address,
            data_writes: 0,
        })
    }

    fn select(&self, bdf: u8, offset: usize) {
        let address = 0x8000_0000 | u32::from(bdf) << 8 | offset as u32 & !3;
        self.ports.write32(CONFIG_ADDRESS, address);
    }

    fn read8(&self, bdf: u8, offset: usize) -> u8 {
        self.select(bdf, offset);
        self.ports.read8(CONFIG_DATA + (offset & 3) as u16)
    }

    fn read32(&self, bdf: u8, offset: usize) -> u32 {
        self.select(bdf, offset);
        self.ports.read32(CONFIG_DATA)
    }

    fn write8(&mut self, bdf: u8, offset: usize, value: u8) {
        self.select(bdf, offset);
        self.ports.write8(CONFIG_DATA + (offset & 3) as u16, value);
        self.data_writes += 1;
        fence(Ordering::SeqCst);
    }

    fn read_function(&self, bdf: u8) -> [u8; CONFIG_BYTES] {
        let mut bytes = [0u8; CONFIG_BYTES];
        for offset in (0..CONFIG_BYTES).step_by(4) {
            bytes[offset..offset + 4].copy_from_slice(&self.read32(bdf, offset).to_le_bytes());
        }
        bytes
    }

    fn a1_readbacks(&self, label: &str, report: &mut String) -> [u8; READBACKS] {
        let values = core::array::from_fn(|_| self.read8(HOST_BDF, ROMCTL));
        let _ = writeln!(
            report,
            "a1_{label}={:02x},{:02x},{:02x},{:02x}",
            values[0], values[1], values[2], values[3]
        );
        println!(
            "transmeta-romctl: A1 {label} = {:02x} {:02x} {:02x} {:02x}",
            values[0], values[1], values[2], values[3]
        );
        values
    }
}

impl Drop for Config {
    fn drop(&mut self) {
        self.ports.write32(CONFIG_ADDRESS, self.saved_address);
    }
}

struct Rom {
    memory: Handle,
    mapped: u64,
}

impl Rom {
    fn map(boot: &Bootstrap) -> Result<Self, String> {
        let grant = boot
            .handle("system-rom")
            .ok_or("no `system-rom` physical grant")?;
        let memory = sys::mem_physical(grant, SYSTEM_ROM, SYSTEM_ROM_BYTES as u64)
            .map_err(|error| format!("making the system ROM memory: {error:?}"))?;
        match sys::vm_map(memory, 0, SYSTEM_ROM_BYTES as u64, 0, vm::READ) {
            Ok(mapped) => Ok(Self { memory, mapped }),
            Err(error) => {
                let _ = sys::close(memory);
                Err(format!("mapping the system ROM read-only: {error:?}"))
            }
        }
    }

    fn snapshot(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(SYSTEM_ROM_BYTES);
        for offset in 0..SYSTEM_ROM_BYTES {
            // SAFETY: `mapped` is an exactly sized read-only, uncached device mapping which stays live for `self`.
            bytes.push(unsafe { core::ptr::read_volatile((self.mapped as *const u8).add(offset)) });
        }
        bytes
    }

    fn equals(&self, expected: &[u8]) -> bool {
        expected.len() == SYSTEM_ROM_BYTES
            && expected.iter().enumerate().all(|(offset, expected)| {
                // SAFETY: as in `snapshot`; this read is deliberately volatile so a bank change cannot reuse a value.
                unsafe {
                    core::ptr::read_volatile((self.mapped as *const u8).add(offset)) == *expected
                }
            })
    }
}

impl Drop for Rom {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.mapped, SYSTEM_ROM_BYTES as u64);
        let _ = sys::close(self.memory);
    }
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn hex_line(out: &mut String, name: &str, bytes: &[u8]) {
    let _ = write!(out, "{name}=");
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out.push('\n');
}

fn config_report(out: &mut String, name: &str, bytes: &[u8; CONFIG_BYTES]) {
    let _ = writeln!(out, "{name}_vendor={:#06x}", le16(bytes, 0));
    let _ = writeln!(out, "{name}_device={:#06x}", le16(bytes, 2));
    for (line, piece) in bytes.chunks(16).enumerate() {
        hex_line(out, &format!("{name}_{:02x}", line * 16), piece);
    }
}

fn fnv1a(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    })
}

fn rom_report(out: &mut String, name: &str, bytes: &[u8]) {
    let zero = bytes.iter().filter(|byte| **byte == 0).count();
    let ff = bytes.iter().filter(|byte| **byte == 0xff).count();
    let _ = writeln!(out, "{name}_bytes={}", bytes.len());
    let _ = writeln!(out, "{name}_zero={zero}");
    let _ = writeln!(out, "{name}_ff={ff}");
    let _ = writeln!(out, "{name}_fnv1a={:08x}", fnv1a(bytes));
    hex_line(out, &format!("{name}_first16"), &bytes[..16]);
    hex_line(out, &format!("{name}_last16"), &bytes[bytes.len() - 16..]);
}

fn all(values: &[u8; READBACKS], expected: u8) -> bool {
    values.iter().all(|value| *value == expected)
}

fn has_tow(values: &[u8; READBACKS]) -> bool {
    values.iter().any(|value| value & TOW != 0)
}

fn restore(
    config: &mut Config,
    rom: &Rom,
    baseline: &[u8],
    label: &str,
    report: &mut String,
) -> bool {
    config.write8(HOST_BDF, ROMCTL, INITIAL_ROMCTL);
    let values = config.a1_readbacks(label, report);
    let register = all(&values, INITIAL_ROMCTL);
    let window = register && rom.equals(baseline);
    let _ = writeln!(report, "{label}_register_exact={}", u8::from(register));
    let _ = writeln!(report, "{label}_bios_exact={}", u8::from(window));
    println!(
        "transmeta-romctl: explicit 06 restore register={} BIOS={}",
        u8::from(register),
        u8::from(window)
    );
    register && window
}

enum Outcome {
    Safe {
        confirmed: bool,
        captures: Vec<Capture>,
    },
    Unsafe,
}

struct Capture {
    run: u8,
    bank: u8,
    bytes: Vec<u8>,
}

fn probe(config: &mut Config, rom: &Rom, baseline: &[u8], report: &mut String) -> Outcome {
    config.write8(HOST_BDF, ROMCTL, VIRTUAL_PRESERVE);
    let virtual_values = config.a1_readbacks("after_c0", report);
    let virtual_rom = rom.snapshot();
    rom_report(report, "virtual_bank3", &virtual_rom);
    if has_tow(&virtual_values) {
        let _ = writeln!(report, "restore_withheld_tow=1");
        println!("transmeta-romctl: A1 TOW appeared; withholding every further A1 write");
        return Outcome::Unsafe;
    }
    let restored = restore(config, rom, baseline, "after_explicit_06", report);
    if !restored {
        return Outcome::Unsafe;
    }
    let confirmed = all(&virtual_values, 0x86) && virtual_rom == baseline;
    let _ = writeln!(report, "probe_confirmed={}", u8::from(confirmed));
    Outcome::Safe {
        confirmed,
        captures: Vec::new(),
    }
}

enum CaptureError {
    SafeRefusal,
    Unsafe,
}

fn capture_bank(
    config: &mut Config,
    rom: &Rom,
    baseline: &[u8],
    run: u8,
    bank: u8,
    report: &mut String,
) -> Result<Capture, CaptureError> {
    config.write8(HOST_BDF, ROMCTL, VIRTUAL_PRESERVE);
    let entered = config.a1_readbacks(&format!("run{run}_bank{bank}_after_c0"), report);
    if has_tow(&entered) {
        let _ = writeln!(report, "run{run}_bank{bank}_restore_withheld_tow=1");
        return Err(CaptureError::Unsafe);
    }
    if !all(&entered, 0x86) {
        return if restore(
            config,
            rom,
            baseline,
            &format!("run{run}_bank{bank}_refusal_restore"),
            report,
        ) {
            Err(CaptureError::SafeRefusal)
        } else {
            Err(CaptureError::Unsafe)
        };
    }

    let selected = 0x80 | bank << 1;
    config.write8(HOST_BDF, ROMCTL, selected);
    let selected_values = config.a1_readbacks(&format!("run{run}_bank{bank}_selected"), report);
    if has_tow(&selected_values) {
        let _ = writeln!(report, "run{run}_bank{bank}_restore_withheld_tow=1");
        return Err(CaptureError::Unsafe);
    }
    if !all(&selected_values, selected) {
        return if restore(
            config,
            rom,
            baseline,
            &format!("run{run}_bank{bank}_refusal_restore"),
            report,
        ) {
            Err(CaptureError::SafeRefusal)
        } else {
            Err(CaptureError::Unsafe)
        };
    }

    let bytes = rom.snapshot();
    rom_report(report, &format!("run{run}_bank{bank}"), &bytes);
    if !restore(
        config,
        rom,
        baseline,
        &format!("run{run}_bank{bank}_after_explicit_06"),
        report,
    ) {
        return Err(CaptureError::Unsafe);
    }
    Ok(Capture { run, bank, bytes })
}

fn dump(config: &mut Config, rom: &Rom, baseline: &[u8], report: &mut String) -> Outcome {
    let mut captures = Vec::with_capacity(6);
    for run in 1..=2 {
        for bank in 0..=2 {
            match capture_bank(config, rom, baseline, run, bank, report) {
                Ok(capture) => captures.push(capture),
                Err(CaptureError::SafeRefusal) => {
                    let _ = writeln!(report, "dump_supported=0");
                    return Outcome::Safe {
                        confirmed: false,
                        captures: Vec::new(),
                    };
                }
                Err(CaptureError::Unsafe) => return Outcome::Unsafe,
            }
        }
    }
    let mut repeats_equal = true;
    for bank in 0..=2 {
        let first = captures
            .iter()
            .find(|capture| capture.run == 1 && capture.bank == bank)
            .unwrap();
        let second = captures
            .iter()
            .find(|capture| capture.run == 2 && capture.bank == bank)
            .unwrap();
        let equal = first.bytes == second.bytes;
        repeats_equal &= equal;
        let _ = writeln!(report, "bank{bank}_repeat_equal={}", u8::from(equal));
    }
    let _ = writeln!(report, "dump_supported=1");
    let _ = writeln!(report, "all_repeats_equal={}", u8::from(repeats_equal));
    Outcome::Safe {
        confirmed: true,
        captures,
    }
}

fn write_and_check(files: &mut Directory, name: &str, source: &[u8]) -> Result<(), String> {
    let mut file: File = files
        .open(name, WRITE | CREATE | EXCLUSIVE, deadline())
        .map_err(|error| format!("creating {name} without replacing anything: {error:?}"))?;
    let result = (|| {
        file.write_all(0, source, deadline())
            .map_err(|error| format!("writing {name}: {error:?}"))?;
        file.sync(deadline())
            .map_err(|error| format!("syncing {name}: {error:?}"))?;
        drop(file);
        let mut file = files
            .open(name, READ, deadline())
            .map_err(|error| format!("opening {name} to check: {error:?}"))?;
        let mut back = alloc::vec![0u8; source.len()];
        file.read_exact_at(0, &mut back, deadline())
            .map_err(|error| format!("reading {name} back: {error:?}"))?;
        if back != source {
            return Err(format!("{name} read back differently"));
        }
        files
            .sync(deadline())
            .map_err(|error| format!("syncing the file system after {name}: {error:?}"))
    })();
    if result.is_err() {
        let _ = files.remove(name, deadline());
        let _ = files.sync(deadline());
    }
    result
}

fn signal(boot: &Bootstrap, name: &str, word: &[u8]) -> Result<(), String> {
    let channel = boot
        .handle(name)
        .ok_or_else(|| format!("no `{name}` channel"))?;
    sys::channel_write(channel, word, &[]).map_err(|error| format!("signalling {name}: {error:?}"))
}

fn wait_for(boot: &Bootstrap, name: &str, word: &[u8]) -> Result<(), String> {
    let channel = boot
        .handle(name)
        .ok_or_else(|| format!("no `{name}` channel"))?;
    let mut bytes = [0u8; 16];
    let (count, handles) = sys::channel_read(channel, &mut bytes, &mut [], FOREVER)
        .map_err(|error| format!("waiting for {name}: {error:?}"))?;
    if handles != 0 || bytes.get(..count) != Some(word) {
        return Err(format!("unexpected {name} signal"));
    }
    Ok(())
}

fn save(
    boot: &Bootstrap,
    operation: &str,
    report: &[u8],
    captures: &[Capture],
) -> Result<(), String> {
    let mut files = Directory::from_bootstrap(boot, "files").ok_or("no `files` directory")?;
    let report_name = match operation {
        "calibrate" => CALIBRATION_REPORT,
        "dump" => DUMP_REPORT,
        _ => PROBE_REPORT,
    };
    write_and_check(&mut files, report_name, report)?;
    for capture in captures {
        write_and_check(
            &mut files,
            &format!(
                "transmeta-flash-bank{}-run{}-20261213.bin",
                capture.bank, capture.run
            ),
            &capture.bytes,
        )?;
    }
    Ok(())
}

fn run(boot: &Bootstrap) -> Result<(), String> {
    let operation = boot.value("operation").unwrap_or("probe");
    if !matches!(operation, "calibrate" | "probe" | "dump") {
        return Err(format!("unknown operation {operation:?}"));
    }
    let mut report = format!(
        "transmeta_romctl=1\noperation={operation}\nflash_commands=0\nrom_window_writes=0\nrestore_value=0x06\n"
    );
    let rom = Rom::map(boot)?;
    let baseline = rom.snapshot();
    rom_report(&mut report, "baseline_bank3", &baseline);

    let mut config = Config::claim(boot)?;
    let host = config.read_function(HOST_BDF);
    let isa = config.read_function(ISA_BDF);
    let pmu = config.read_function(PMU_BDF);
    config_report(&mut report, "host", &host);
    config_report(&mut report, "isa", &isa);
    config_report(&mut report, "pmu", &pmu);
    let identity = le16(&host, 0) == TRANSMETA_VENDOR && le16(&host, 2) == TM5800_DEVICE;
    let initial = config.a1_readbacks("initial", &mut report);
    let initial_exact = all(&initial, INITIAL_ROMCTL);
    let _ = writeln!(report, "identity_expected={}", u8::from(identity));
    let _ = writeln!(report, "initial_exact={}", u8::from(initial_exact));

    let outcome = if operation == "calibrate" {
        // Exercise the complete delayed disk/report path without changing PCI configuration data. This distinguishes
        // a storage handoff failure from a guarded ROMCTL refusal before another live register experiment.
        let _ = writeln!(report, "calibration_read_only=1");
        Outcome::Safe {
            confirmed: identity && initial_exact && !has_tow(&initial),
            captures: Vec::new(),
        }
    } else if !identity || !initial_exact || has_tow(&initial) {
        let _ = writeln!(report, "probe_refused_before_write=1");
        Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        }
    } else if operation == "dump" {
        dump(&mut config, &rom, &baseline, &mut report)
    } else {
        probe(&mut config, &rom, &baseline, &mut report)
    };
    let writes = config.data_writes;
    let final_values = config.a1_readbacks("final", &mut report);
    let final_exact = all(&final_values, INITIAL_ROMCTL) && rom.equals(&baseline);
    let _ = writeln!(report, "pci_config_data_writes={writes}");
    let _ = writeln!(report, "final_safe={}", u8::from(final_exact));
    drop(config); // Put CF8 back before storage is allowed to start.

    match outcome {
        Outcome::Unsafe => {
            println!(
                "transmeta-romctl: unsafe final state; disk remains stopped for watchdog rollback"
            );
            Ok(())
        }
        Outcome::Safe {
            confirmed,
            captures,
        } if final_exact || operation == "calibrate" => {
            let _ = writeln!(report, "confirmed={}", u8::from(confirmed));
            if operation == "calibrate" {
                println!("transmeta-romctl: read-only calibration complete; saving evidence");
            } else {
                println!("transmeta-romctl: A1 and BIOS restored; allowing disk startup");
            }
            signal(boot, "safe", b"safe")?;
            wait_for(boot, "storage-ready", b"ready")?;
            let saved = save(boot, operation, report.as_bytes(), &captures);
            match &saved {
                Ok(()) => println!("transmeta-romctl: evidence saved"),
                Err(error) => println!("transmeta-romctl: evidence save failed: {error}"),
            }
            let done = signal(
                boot,
                "done",
                if saved.is_ok() { b"saved" } else { b"failed" },
            );
            saved.and(done)
        }
        Outcome::Safe { .. } => {
            println!(
                "transmeta-romctl: final verification failed; disk remains stopped for watchdog rollback"
            );
            Ok(())
        }
    }
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("transmeta-romctl bootstrap");
    let _ = sys::close(handle);
    match run(&boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("transmeta-romctl: failed: {error}");
            if boot.value("operation") == Some("calibrate") {
                let report = format!(
                    "transmeta_romctl=1\noperation=calibrate\nflash_commands=0\nrom_window_writes=0\ncalibration_error={error}\n"
                );
                if let Err(save_error) = save(&boot, "calibrate", report.as_bytes(), &[]) {
                    println!("transmeta-romctl: saving calibration error failed: {save_error}");
                }
            }
            let _ = signal(&boot, "done", b"failed");
            1
        }
    }
}
