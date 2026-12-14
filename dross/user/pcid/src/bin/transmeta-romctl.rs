//! Guarded observation of the C1MSX's undocumented TM5800 ROM-bank register.
//!
//! The TM5800 BIOS guide reserves host-bridge A1. On the Sony hardware, writing the later TM5900's `c0` virtual-mode
//! command instead reads back `00` and exposes a stable CMS bank 0; `06` explicitly restores parallel bank 3 and the
//! original BIOS window. The dump therefore uses that observed `c0` value for bank 0 and the direct-mode bank fields
//! `02` and `04` for banks 1 and 2. The separate `protect-status` operation permits only the Fujitsu autoselect/read/F0
//! reset sequence; its writable mapping cannot express erase or program commands. The data disk is started by init
//! only after every transaction has restored A1 to `06` and verified the original BIOS window byte-for-byte.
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
    abi::{rights, vm},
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
const ALI_VENDOR: u16 = 0x10b9;
const M1533_DEVICE: u16 = 0x1533;
const FLASH_CONTROL: usize = 0x47;
const EXPECTED_FLASH_CONTROL: u8 = 0x47;
const FLASH_WRITE_DECODE: u8 = 1 << 6;
const ROMCTL: usize = 0xa1;
const INITIAL_ROMCTL: u8 = 0x06;
const VIRTUAL_PRESERVE: u8 = 0xc0;
const TOW: u8 = 1 << 3;
const SYSTEM_ROM: u64 = 0xfff8_0000;
const SYSTEM_ROM_BYTES: usize = 512 << 10;
const FLASH_UNLOCK_1: usize = 0x555;
const FLASH_UNLOCK_2: usize = 0x2aa;
const FLASH_GROUP_0_STATUS: usize = 0x00002;
const FLASH_GROUP_1_STATUS: usize = 0x40002;
const FUJITSU_MANUFACTURER: u8 = 0x04;
const MBM29F016A_DEVICE: u8 = 0xad;
const CALIBRATION_REPORT: &str = "transmeta-romctl-calibration-20261214.txt";
const HANDOFF_CALIBRATION_REPORT: &str = "transmeta-romctl-handoff-calibration-20261214.txt";
const PROBE_REPORT: &str = "transmeta-romctl-probe-20261213.txt";
const C0_CAPTURE_REPORT: &str = "transmeta-romctl-c0-capture-20261214.txt";
const DUMP_REPORT: &str = "transmeta-romctl-dump-20261213.txt";
const PROTECTION_REPORT: &str = "transmeta-flash-protection-20261214.txt";
const READBACKS: usize = 4;
const EVIDENCE_MAGIC: [u8; 4] = *b"RME1";
const EVIDENCE_VERSION: u32 = 2;
const EVIDENCE_HEADER_BYTES: usize = 32;
const EVIDENCE_ENTRY_BYTES: usize = 8;
const EVIDENCE_MAX_CAPTURES: usize = 6;
const EVIDENCE_MESSAGE: &[u8] = b"transmeta-romctl-evidence-v2";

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

/// A deliberately narrow writable view of the ROM window. The only operations
/// this type exposes are the MBM29F016A autoselect entry sequence and reset to
/// read-array mode; erase and program command sequences cannot be expressed.
struct FlashWindow {
    memory: Handle,
    mapped: u64,
    autoselect_active: bool,
    command_writes: usize,
}

impl FlashWindow {
    fn map(boot: &Bootstrap) -> Result<Self, String> {
        let grant = boot
            .handle("system-rom")
            .ok_or("no `system-rom` physical grant")?;
        let memory = sys::mem_physical(grant, SYSTEM_ROM, SYSTEM_ROM_BYTES as u64)
            .map_err(|error| format!("making writable system ROM memory: {error:?}"))?;
        match sys::vm_map(memory, 0, SYSTEM_ROM_BYTES as u64, 0, vm::READ | vm::WRITE) {
            Ok(mapped) => Ok(Self {
                memory,
                mapped,
                autoselect_active: false,
                command_writes: 0,
            }),
            Err(error) => {
                let _ = sys::close(memory);
                Err(format!("mapping the system ROM for commands: {error:?}"))
            }
        }
    }

    fn read8(&self, offset: usize) -> u8 {
        // SAFETY: `mapped` covers exactly the ROM window and every caller uses
        // a constant offset within it. Volatile access is required for flash.
        unsafe { core::ptr::read_volatile((self.mapped as *const u8).add(offset)) }
    }

    fn command_write(&mut self, offset: usize, value: u8) {
        // SAFETY: as in `read8`; the private method is reachable only through
        // the two fixed command sequences below.
        unsafe { core::ptr::write_volatile((self.mapped as *mut u8).add(offset), value) };
        self.command_writes += 1;
        fence(Ordering::SeqCst);
    }

    fn enter_autoselect(&mut self) {
        self.command_write(FLASH_UNLOCK_1, 0xaa);
        self.command_write(FLASH_UNLOCK_2, 0x55);
        self.command_write(FLASH_UNLOCK_1, 0x90);
        self.autoselect_active = true;
    }

    fn reset(&mut self) {
        self.command_write(0, 0xf0);
        self.autoselect_active = false;
    }
}

impl Drop for FlashWindow {
    fn drop(&mut self) {
        if self.autoselect_active {
            self.command_write(0, 0xf0);
            self.autoselect_active = false;
        }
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

fn capture_c0(config: &mut Config, rom: &Rom, baseline: &[u8], report: &mut String) -> Outcome {
    let mut captures = Vec::with_capacity(2);
    for run in 1..=2 {
        config.write8(HOST_BDF, ROMCTL, VIRTUAL_PRESERVE);
        let values = config.a1_readbacks(&format!("c0_run{run}"), report);
        if has_tow(&values) {
            let _ = writeln!(report, "c0_run{run}_restore_withheld_tow=1");
            return Outcome::Unsafe;
        }
        if !all(&values, 0x00) {
            let restored = restore(
                config,
                rom,
                baseline,
                &format!("c0_run{run}_refusal_restore"),
                report,
            );
            let _ = writeln!(report, "c0_capture_supported=0");
            return if restored {
                Outcome::Safe {
                    confirmed: false,
                    captures: Vec::new(),
                }
            } else {
                Outcome::Unsafe
            };
        }
        let bytes = rom.snapshot();
        rom_report(report, &format!("c0_run{run}"), &bytes);
        if !restore(
            config,
            rom,
            baseline,
            &format!("c0_run{run}_after_explicit_06"),
            report,
        ) {
            return Outcome::Unsafe;
        }
        captures.push(Capture {
            run,
            bank: 0,
            bytes,
        });
    }
    let repeats_equal = captures[0].bytes == captures[1].bytes;
    let differs_from_bios = captures.iter().all(|capture| capture.bytes != baseline);
    let _ = writeln!(report, "c0_readback_zero=1");
    let _ = writeln!(report, "c0_repeats_equal={}", u8::from(repeats_equal));
    let _ = writeln!(
        report,
        "c0_differs_from_bios={}",
        u8::from(differs_from_bios)
    );
    let _ = writeln!(report, "c0_capture_supported=1");
    Outcome::Safe {
        confirmed: repeats_equal && differs_from_bios,
        captures,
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
    let selected = bank << 1;
    let written = if bank == 0 {
        VIRTUAL_PRESERVE
    } else {
        selected
    };
    let _ = writeln!(report, "run{run}_bank{bank}_write={written:#04x}");
    config.write8(HOST_BDF, ROMCTL, written);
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
        confirmed: repeats_equal,
        captures,
    }
}

fn protection_status(
    boot: &Bootstrap,
    config: &mut Config,
    rom: &Rom,
    baseline: &[u8],
    report: &mut String,
) -> Outcome {
    let flash_control: [u8; READBACKS] =
        core::array::from_fn(|_| config.read8(ISA_BDF, FLASH_CONTROL));
    let _ = writeln!(
        report,
        "isa_47_readbacks={:02x},{:02x},{:02x},{:02x}",
        flash_control[0], flash_control[1], flash_control[2], flash_control[3]
    );
    let isa_identity = config.read8(ISA_BDF, 0) == ALI_VENDOR as u8
        && config.read8(ISA_BDF, 1) == (ALI_VENDOR >> 8) as u8
        && config.read8(ISA_BDF, 2) == M1533_DEVICE as u8
        && config.read8(ISA_BDF, 3) == (M1533_DEVICE >> 8) as u8;
    let write_decode_exact = flash_control
        .iter()
        .all(|value| *value == EXPECTED_FLASH_CONTROL && value & FLASH_WRITE_DECODE != 0);
    let _ = writeln!(report, "isa_identity_expected={}", u8::from(isa_identity));
    let _ = writeln!(
        report,
        "flash_write_decode_exact={}",
        u8::from(write_decode_exact)
    );
    if !isa_identity || !write_decode_exact {
        let _ = writeln!(report, "protection_probe_refused_before_rom_write=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }

    let mut flash = match FlashWindow::map(boot) {
        Ok(flash) => flash,
        Err(error) => {
            let _ = writeln!(report, "protection_probe_map_error={error}");
            return Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            };
        }
    };
    let mut observed = [[0xffu8; 6]; 2];

    for run in 1..=2 {
        for bank in 0..=2u8 {
            let selected = bank << 1;
            let written = if bank == 0 {
                VIRTUAL_PRESERVE
            } else {
                selected
            };
            let _ = writeln!(report, "protect_run{run}_bank{bank}_write={written:#04x}");
            config.write8(HOST_BDF, ROMCTL, written);
            let selected_values =
                config.a1_readbacks(&format!("protect_run{run}_bank{bank}_selected"), report);
            if has_tow(&selected_values) {
                let _ = writeln!(report, "protect_run{run}_bank{bank}_restore_withheld_tow=1");
                return Outcome::Unsafe;
            }
            if !all(&selected_values, selected) {
                let restored = restore(
                    config,
                    rom,
                    baseline,
                    &format!("protect_run{run}_bank{bank}_refusal_restore"),
                    report,
                );
                let _ = writeln!(report, "protection_probe_supported=0");
                return if restored {
                    Outcome::Safe {
                        confirmed: false,
                        captures: Vec::new(),
                    }
                } else {
                    Outcome::Unsafe
                };
            }

            let selected_before = rom.snapshot();
            flash.enter_autoselect();
            let manufacturer = flash.read8(0);
            let device = flash.read8(1);
            let status0 = flash.read8(FLASH_GROUP_0_STATUS);
            let status1 = flash.read8(FLASH_GROUP_1_STATUS);
            flash.reset();
            let selected_restored = rom.equals(&selected_before);
            let _ = writeln!(
                report,
                "protect_run{run}_bank{bank}_manufacturer={manufacturer:#04x}"
            );
            let _ = writeln!(report, "protect_run{run}_bank{bank}_device={device:#04x}");
            let _ = writeln!(
                report,
                "protect_run{run}_bank{bank}_group{}_status={status0:#04x}",
                bank * 2
            );
            let _ = writeln!(
                report,
                "protect_run{run}_bank{bank}_group{}_status={status1:#04x}",
                bank * 2 + 1
            );
            let _ = writeln!(
                report,
                "protect_run{run}_bank{bank}_array_restored={}",
                u8::from(selected_restored)
            );

            if !selected_restored {
                // F0 is always a reset command, including while already in
                // read-array mode. Try it once more before the watchdog path.
                flash.reset();
                let recovered = rom.equals(&selected_before);
                let _ = writeln!(
                    report,
                    "protect_run{run}_bank{bank}_second_reset_recovered={}",
                    u8::from(recovered)
                );
                if !recovered {
                    return Outcome::Unsafe;
                }
            }

            let restored = restore(
                config,
                rom,
                baseline,
                &format!("protect_run{run}_bank{bank}_after_explicit_06"),
                report,
            );
            if !restored {
                return Outcome::Unsafe;
            }

            let identified = manufacturer == FUJITSU_MANUFACTURER
                && device == MBM29F016A_DEVICE
                && matches!(status0, 0 | 1)
                && matches!(status1, 0 | 1);
            if !identified {
                let _ = writeln!(report, "protection_probe_identification_failed=1");
                let _ = writeln!(report, "flash_command_writes={}", flash.command_writes);
                return Outcome::Safe {
                    confirmed: false,
                    captures: Vec::new(),
                };
            }
            let at = bank as usize * 2;
            observed[run - 1][at] = status0;
            observed[run - 1][at + 1] = status1;
        }
    }

    let repeats_equal = observed[0] == observed[1];
    let normal_groups_unprotected = observed[0][3] == 0 && observed[0][4] == 0;
    for (group, status) in observed[0].iter().enumerate() {
        let _ = writeln!(report, "flash_group{group}_protected={status}");
    }
    let _ = writeln!(
        report,
        "protection_repeats_equal={}",
        u8::from(repeats_equal)
    );
    let _ = writeln!(
        report,
        "normal_groups_3_4_unprotected={}",
        u8::from(normal_groups_unprotected)
    );
    let _ = writeln!(report, "flash_command_writes={}", flash.command_writes);
    let _ = writeln!(report, "erase_commands=0");
    let _ = writeln!(report, "program_commands=0");
    let _ = writeln!(report, "protection_probe_supported=1");
    Outcome::Safe {
        confirmed: repeats_equal,
        captures: Vec::new(),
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

fn report_name(operation: &str) -> Option<&'static str> {
    match operation {
        "calibrate" => Some(CALIBRATION_REPORT),
        "calibrate-handoff" => Some(HANDOFF_CALIBRATION_REPORT),
        "probe" => Some(PROBE_REPORT),
        "capture-c0" => Some(C0_CAPTURE_REPORT),
        "dump" => Some(DUMP_REPORT),
        "protect-status" => Some(PROTECTION_REPORT),
        _ => None,
    }
}

fn operation_code(operation: &str) -> Option<u32> {
    match operation {
        "calibrate" => Some(1),
        "probe" => Some(2),
        "dump" => Some(3),
        "calibrate-handoff" => Some(4),
        "capture-c0" => Some(5),
        "protect-status" => Some(6),
        _ => None,
    }
}

fn operation_from_code(code: u32) -> Option<&'static str> {
    match code {
        1 => Some("calibrate"),
        2 => Some("probe"),
        3 => Some("dump"),
        4 => Some("calibrate-handoff"),
        5 => Some("capture-c0"),
        6 => Some("protect-status"),
        _ => None,
    }
}

fn capture_name(operation: &str, run: u8, bank: u8) -> String {
    if operation == "capture-c0" {
        format!("transmeta-romctl-c0-run{run}-20261214.bin")
    } else {
        format!("transmeta-flash-bank{bank}-run{run}-20261213.bin")
    }
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn handoff(
    boot: &Bootstrap,
    operation: &str,
    report: &[u8],
    captures: &[Capture],
) -> Result<(), String> {
    let channel = boot.handle("evidence").ok_or("no `evidence` channel")?;
    if captures.len() > EVIDENCE_MAX_CAPTURES {
        return Err(String::from(
            "too many ROM captures for the evidence handoff",
        ));
    }
    let report_bytes =
        u32::try_from(report.len()).map_err(|_| String::from("ROMCTL report is too large"))?;
    let mut bytes = Vec::with_capacity(
        EVIDENCE_HEADER_BYTES
            + captures.len() * EVIDENCE_ENTRY_BYTES
            + report.len()
            + captures
                .iter()
                .map(|capture| capture.bytes.len())
                .sum::<usize>(),
    );
    bytes.extend_from_slice(&EVIDENCE_MAGIC);
    bytes.extend_from_slice(&EVIDENCE_VERSION.to_le_bytes());
    bytes.extend_from_slice(
        &operation_code(operation)
            .ok_or_else(|| format!("no evidence operation for {operation:?}"))?
            .to_le_bytes(),
    );
    bytes.extend_from_slice(&report_bytes.to_le_bytes());
    bytes.extend_from_slice(&(captures.len() as u32).to_le_bytes());
    bytes.resize(EVIDENCE_HEADER_BYTES, 0);
    for capture in captures {
        bytes.extend_from_slice(&[capture.run, capture.bank, 0, 0]);
        bytes.extend_from_slice(
            &u32::try_from(capture.bytes.len())
                .map_err(|_| String::from("ROM capture is too large"))?
                .to_le_bytes(),
        );
    }
    bytes.extend_from_slice(report);
    for capture in captures {
        bytes.extend_from_slice(&capture.bytes);
    }

    let logical_bytes =
        u32::try_from(bytes.len()).map_err(|_| String::from("ROMCTL evidence is too large"))?;
    bytes[20..24].copy_from_slice(&logical_bytes.to_le_bytes());
    let allocation_bytes = bytes
        .len()
        .checked_next_multiple_of(4096)
        .ok_or("ROMCTL evidence allocation overflow")? as u64;
    let memory = sys::mem_create(allocation_bytes, 0)
        .map_err(|error| format!("making evidence memory: {error:?}"))?;
    let mapped = match sys::vm_map(memory, 0, allocation_bytes, 0, vm::READ | vm::WRITE) {
        Ok(mapped) => mapped,
        Err(error) => {
            let _ = sys::close(memory);
            return Err(format!("mapping evidence memory: {error:?}"));
        }
    };
    // SAFETY: this new mapping is writable for exactly `bytes.len()` bytes and does not overlap `bytes`.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped as *mut u8, bytes.len()) };
    let _ = sys::vm_unmap(mapped, allocation_bytes);
    let shared = match sys::dup(memory, rights::READ | rights::MAP | rights::TRANSFER) {
        Ok(shared) => shared,
        Err(error) => {
            let _ = sys::close(memory);
            return Err(format!("restricting evidence memory: {error:?}"));
        }
    };
    let _ = sys::close(memory);
    if let Err(error) = sys::channel_write(channel, EVIDENCE_MESSAGE, &[shared]) {
        let _ = sys::close(shared);
        return Err(format!("handing evidence to the saver: {error:?}"));
    }
    Ok(())
}

fn save_handoff(boot: &Bootstrap, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < EVIDENCE_HEADER_BYTES
        || bytes[..4] != EVIDENCE_MAGIC
        || u32_at(bytes, 4) != Some(EVIDENCE_VERSION)
        || u32::try_from(bytes.len()).ok() != u32_at(bytes, 20)
        || bytes[24..EVIDENCE_HEADER_BYTES]
            .iter()
            .any(|byte| *byte != 0)
    {
        return Err(String::from("malformed ROMCTL evidence header"));
    }
    let operation = operation_from_code(u32_at(bytes, 8).unwrap())
        .ok_or("unknown ROMCTL evidence operation")?;
    let report_bytes = u32_at(bytes, 12).unwrap() as usize;
    let count = u32_at(bytes, 16).unwrap() as usize;
    if count > EVIDENCE_MAX_CAPTURES {
        return Err(String::from("too many captures in ROMCTL evidence"));
    }
    let entries_end = EVIDENCE_HEADER_BYTES
        .checked_add(count * EVIDENCE_ENTRY_BYTES)
        .ok_or("ROMCTL evidence table overflow")?;
    let report_end = entries_end
        .checked_add(report_bytes)
        .filter(|end| *end <= bytes.len())
        .ok_or("ROMCTL evidence report is out of bounds")?;
    let report = &bytes[entries_end..report_end];
    let mut captures = Vec::with_capacity(count);
    let mut data_at = report_end;
    for index in 0..count {
        let entry = EVIDENCE_HEADER_BYTES + index * EVIDENCE_ENTRY_BYTES;
        let run = bytes[entry];
        let bank = bytes[entry + 1];
        if bytes[entry + 2..entry + 4] != [0, 0] || !(1..=2).contains(&run) || bank > 2 {
            return Err(String::from("invalid ROMCTL capture descriptor"));
        }
        let capture_bytes = u32_at(bytes, entry + 4).unwrap() as usize;
        if capture_bytes != SYSTEM_ROM_BYTES {
            return Err(String::from("ROMCTL capture has the wrong size"));
        }
        let end = data_at
            .checked_add(capture_bytes)
            .filter(|end| *end <= bytes.len())
            .ok_or("ROMCTL capture is out of bounds")?;
        if captures
            .iter()
            .any(|(seen_run, seen_bank, _)| *seen_run == run && *seen_bank == bank)
        {
            return Err(String::from("duplicate ROMCTL capture"));
        }
        captures.push((run, bank, &bytes[data_at..end]));
        data_at = end;
    }
    if data_at != bytes.len()
        || matches!(
            operation,
            "calibrate" | "calibrate-handoff" | "probe" | "protect-status"
        ) && count != 0
        || operation == "capture-c0" && !matches!(count, 0 | 2)
        || operation == "dump" && !matches!(count, 0 | 6)
        || operation == "capture-c0"
            && count == 2
            && (captures.iter().any(|(_, bank, _)| *bank != 0)
                || (1..=2).any(|run| {
                    !captures
                        .iter()
                        .any(|(seen_run, seen_bank, _)| *seen_run == run && *seen_bank == 0)
                }))
        || count == 6
            && (1..=2).any(|run| {
                (0..=2).any(|bank| {
                    !captures
                        .iter()
                        .any(|(seen_run, seen_bank, _)| *seen_run == run && *seen_bank == bank)
                })
            })
    {
        return Err(String::from("inconsistent ROMCTL evidence layout"));
    }

    let mut files = Directory::from_bootstrap(boot, "files").ok_or("no `files` directory")?;
    write_and_check(
        &mut files,
        report_name(operation).ok_or("no report name for ROMCTL evidence")?,
        report,
    )?;
    for (run, bank, capture) in captures {
        write_and_check(&mut files, &capture_name(operation, run, bank), capture)?;
    }
    Ok(())
}

fn receive_and_save(boot: &Bootstrap) -> Result<(), String> {
    let channel = boot.handle("evidence").ok_or("no `evidence` channel")?;
    let mut message = [0u8; 64];
    let mut handles = [Handle(0)];
    let (message_bytes, handle_count) =
        sys::channel_read(channel, &mut message, &mut handles, FOREVER)
            .map_err(|error| format!("receiving ROMCTL evidence: {error:?}"))?;
    if message.get(..message_bytes) != Some(EVIDENCE_MESSAGE) || handle_count != 1 {
        if handle_count == 1 {
            let _ = sys::close(handles[0]);
        }
        return Err(String::from("malformed ROMCTL evidence handoff"));
    }
    let memory = handles[0];
    let size = match sys::mem_size(memory) {
        Ok(size) if size >= EVIDENCE_HEADER_BYTES as u64 && size <= 4 << 20 => size,
        _ => {
            let _ = sys::close(memory);
            return Err(String::from("ROMCTL evidence memory has the wrong size"));
        }
    };
    let mapped = match sys::vm_map(memory, 0, size, 0, vm::READ) {
        Ok(mapped) => mapped,
        Err(error) => {
            let _ = sys::close(memory);
            return Err(format!("mapping ROMCTL evidence: {error:?}"));
        }
    };
    // SAFETY: the received memory was size-checked and remains mapped read-only through `save_handoff`.
    let bytes = unsafe { core::slice::from_raw_parts(mapped as *const u8, size as usize) };
    let logical_bytes = u32_at(bytes, 20).unwrap_or(0) as usize;
    let saved = if logical_bytes < EVIDENCE_HEADER_BYTES || logical_bytes > bytes.len() {
        Err(String::from(
            "ROMCTL evidence logical size is out of bounds",
        ))
    } else {
        save_handoff(boot, &bytes[..logical_bytes])
    };
    let _ = sys::vm_unmap(mapped, size);
    let _ = sys::close(memory);
    saved
}

fn producer_handoff(boot: &Bootstrap) -> bool {
    boot.handle("evidence").is_some()
        && matches!(
            boot.value("operation"),
            Some("calibrate-handoff" | "probe" | "capture-c0" | "dump" | "protect-status")
        )
}

fn withhold_forever() -> ! {
    let notification = sys::notify_create().expect("ROMCTL refusal wait");
    loop {
        let _ = sys::notify_wait(notification, FOREVER);
    }
}

fn save(
    boot: &Bootstrap,
    operation: &str,
    report: &[u8],
    captures: &[Capture],
) -> Result<(), String> {
    let mut files = Directory::from_bootstrap(boot, "files").ok_or("no `files` directory")?;
    write_and_check(
        &mut files,
        report_name(operation).ok_or("no report name for ROMCTL operation")?,
        report,
    )?;
    for capture in captures {
        write_and_check(
            &mut files,
            &capture_name(operation, capture.run, capture.bank),
            &capture.bytes,
        )?;
    }
    Ok(())
}

fn run(boot: &Bootstrap) -> Result<(), String> {
    let operation = boot.value("operation").unwrap_or("probe");
    if operation == "save" {
        return receive_and_save(boot);
    }
    if !matches!(
        operation,
        "calibrate" | "calibrate-handoff" | "probe" | "capture-c0" | "dump" | "protect-status"
    ) {
        return Err(format!("unknown operation {operation:?}"));
    }
    let mut report = if operation == "protect-status" {
        format!(
            "transmeta_romctl=1\noperation={operation}\nflash_commands=autoselect-read-reset-only\nrom_window_writes_nominal=24\nerase_commands=0\nprogram_commands=0\nrestore_value=0x06\n"
        )
    } else {
        format!(
            "transmeta_romctl=1\noperation={operation}\nflash_commands=0\nrom_window_writes=0\nrestore_value=0x06\n"
        )
    };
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

    let calibration = matches!(operation, "calibrate" | "calibrate-handoff");
    let outcome = if calibration {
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
    } else if operation == "capture-c0" {
        capture_c0(&mut config, &rom, &baseline, &mut report)
    } else if operation == "protect-status" {
        protection_status(boot, &mut config, &rom, &baseline, &mut report)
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
            if producer_handoff(boot) {
                withhold_forever();
            }
            Ok(())
        }
        Outcome::Safe {
            confirmed,
            captures,
        } if final_exact || calibration => {
            let _ = writeln!(report, "confirmed={}", u8::from(confirmed));
            if calibration {
                println!("transmeta-romctl: read-only calibration complete; saving evidence");
            } else {
                println!("transmeta-romctl: A1 and BIOS restored; allowing disk startup");
            }
            if producer_handoff(boot) {
                handoff(boot, operation, report.as_bytes(), &captures)?;
                println!("transmeta-romctl: evidence handed to the post-storage saver");
                return Ok(());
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
            if producer_handoff(boot) {
                withhold_forever();
            }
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
            if producer_handoff(&boot) {
                println!("transmeta-romctl: disk remains stopped for watchdog rollback");
                withhold_forever();
            }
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
