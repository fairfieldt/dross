//! Guarded observation of the C1MSX's undocumented TM5800 ROM-bank register.
//!
//! The TM5800 BIOS guide reserves host-bridge A1. On the Sony hardware, writing the later TM5900's `c0` virtual-mode
//! command instead reads back `00` and exposes a stable CMS bank 0; `06` explicitly restores parallel bank 3 and the
//! original BIOS window. The dump therefore uses that observed `c0` value for bank 0 and the direct-mode bank fields
//! `02` and `04` for banks 1 and 2. In ordinary builds the `protect-status` and `preflight` operations permit only
//! the Fujitsu autoselect/read/F0 reset sequence; their writable mapping cannot express erase or program commands.
//! The fixed normal-header first write and stock rollback guardian are separate compile-time features and must be put
//! in different boot images. First write additionally needs an exact runtime authorization value absent from every
//! checked-in graph. The data disk starts only after A1 is `06` and the BIOS window verifies byte-for-byte.
#![no_std]
#![no_main]
extern crate alloc;

#[cfg(any(
    all(feature = "vaio-cms-flash-write", feature = "vaio-cms-flash-rollback"),
    all(feature = "vaio-cms-flash-write", feature = "vaio-cms-flash-qualify"),
    all(
        feature = "vaio-cms-flash-rollback",
        feature = "vaio-cms-flash-qualify"
    )
))]
compile_error!(
    "first-write, rollback and stock-only qualification must be built into separate images"
);

#[cfg(feature = "vaio-cms-flash-write-authorized")]
compile_error!(
    "the one-use VAIO CMS banner-write authority was consumed and retired; a new candidate needs a new reviewed patch"
);

dross_rt::main!(main);

#[cfg(not(target_arch = "x86"))]
fn main(_: dross_rt::Handle) -> i32 {
    dross_rt::println!("transmeta-romctl: for the 32-bit PC only");
    1
}

#[cfg(target_arch = "x86")]
use tool::main;
#[cfg(target_arch = "x86")]
mod tool {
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
#[cfg(feature = "vaio-cms-flash-write")]
use pcid::transmeta_flash::FirstWriteError;
#[cfg(any(feature = "vaio-cms-flash-write", feature = "vaio-cms-flash-rollback"))]
use pcid::transmeta_flash::{ByteFlash, Engine as FlashEngine, PollOperation};
use sha2::{Digest, Sha256};

const CONFIG_ADDRESS: u16 = 0;
const CONFIG_DATA: u16 = 4;
const CONFIG_BYTES: usize = 256;
const HOST_BDF: u8 = 0;
const ISA_BDF: u8 = 7 << 3;
const PMU_BDF: u8 = 17 << 3;
#[cfg(any(
    feature = "vaio-cms-flash-write",
    feature = "vaio-cms-flash-rollback",
    feature = "vaio-cms-flash-qualify"
))]
const PMU_WATCHDOG: usize = 0xcc;
#[cfg(any(
    feature = "vaio-cms-flash-write",
    feature = "vaio-cms-flash-rollback",
    feature = "vaio-cms-flash-qualify"
))]
const PMU_WATCHDOG_EXPECTED: u32 = 0x0200_0085;
const TRANSMETA_VENDOR: u16 = 0x1279;
const TM5800_DEVICE: u16 = 0x0395;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const ALI_VENDOR: u16 = 0x10b9;
#[cfg(feature = "vaio-cms-flash-write-authorized")]
const M7101_DEVICE: u16 = 0x7101;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const M1533_DEVICE: u16 = 0x1533;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const FLASH_CONTROL: usize = 0x47;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const EXPECTED_FLASH_CONTROL: u8 = 0x47;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const FLASH_WRITE_DECODE: u8 = 1 << 6;
const ROMCTL: usize = 0xa1;
const INITIAL_ROMCTL: u8 = 0x06;
const VIRTUAL_PRESERVE: u8 = 0xc0;
const TOW: u8 = 1 << 3;
const SYSTEM_ROM: u64 = 0xfff8_0000;
const SYSTEM_ROM_BYTES: usize = 512 << 10;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const FLASH_UNLOCK_1: usize = 0x555;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const FLASH_UNLOCK_2: usize = 0x2aa;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const FLASH_GROUP_0_STATUS: usize = 0x00002;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const FLASH_GROUP_1_STATUS: usize = 0x40002;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const FUJITSU_MANUFACTURER: u8 = 0x04;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const MBM29F016A_DEVICE: u8 = 0xad;
const CALIBRATION_REPORT: &str = "transmeta-romctl-calibration-20261214.txt";
const HANDOFF_CALIBRATION_REPORT: &str = "transmeta-romctl-handoff-calibration-20261214.txt";
const PROBE_REPORT: &str = "transmeta-romctl-probe-20261213.txt";
const C0_CAPTURE_REPORT: &str = "transmeta-romctl-c0-capture-20261214.txt";
const DUMP_REPORT: &str = "transmeta-romctl-dump-20261213.txt";
const PROTECTION_REPORT: &str = "transmeta-flash-protection-20261214.txt";
const PREFLIGHT_REPORT: &str = "transmeta-flash-preflight-20261214.txt";
#[cfg(feature = "vaio-cms-flash-write")]
const FIRST_WRITE_REPORT: &str = "transmeta-flash-first-write-20261214.txt";
const EXPECTED_BANK_SHA256: [&str; 3] = [
    "e4c31dba69a994446e15495e503b8632f9101c77fa0d4fd23aed2adb317db74a",
    "a1e1dffe3c63f2a83584c9def1a2b246e98e419540378de2007724844135b276",
    "d5ec9268677132dc677f9fa77d9123adb0becb6b2bb5d150e2278b3acbfb239d",
];
const EXPECTED_BIOS_SHA256: &str =
    "c41bece0836ac298156e0a4451c681d8715af49c8ea1b2df027e83127c5078ce";
use pcid::guardian_report::{
    CANDIDATE_SHA256 as EXPECTED_CANDIDATE_SHA256, CANDIDATE_VERSION as EXPECTED_CANDIDATE_VERSION,
    STOCK_SHA256 as EXPECTED_NORMAL_SHA256,
};
#[cfg(feature = "vaio-cms-flash-write")]
const EXPECTED_STOCK_SECTOR_SHA256: &str =
    "a7a207d648747199ee19ab5af8ece88f49f37e0e2642e96ded42ec34a144286e";
#[cfg(feature = "vaio-cms-flash-write")]
const EXPECTED_CANDIDATE_SECTOR_SHA256: &str =
    "f47e009b606251ea3a61b5f4570b0307afcdee2827bab6803252d3d1bacc1270";
#[cfg(feature = "vaio-cms-flash-write")]
const EXPECTED_CANDIDATE_BANK1_SHA256: &str =
    "aa415eab12f51dc86a8fc6fdfe33a1cb53fdf8be1b5e7bfcbbfd55fbbd06f2f4";
#[cfg(any(
    feature = "vaio-cms-flash-rollback",
    feature = "vaio-cms-flash-qualify"
))]
const EXPECTED_BANK1_OUTSIDE_SECTOR_SHA256: &str =
    "51dd6081d45501580ea3644489af323e44557df2cbb72c36eb9f2fed219cbac6";
#[cfg(any(feature = "vaio-cms-flash-write", feature = "vaio-cms-flash-rollback"))]
const FLASH_POLL_READ_LIMIT: usize = 50_000_000;
#[cfg(any(feature = "vaio-cms-flash-write", feature = "vaio-cms-flash-rollback"))]
const ERASE_POLL_NS: u64 = 10_000_000_000;
#[cfg(any(feature = "vaio-cms-flash-write", feature = "vaio-cms-flash-rollback"))]
const PROGRAM_POLL_NS: u64 = 1_000_000_000;
const ENVELOPE_MAGIC: u32 = 0x795b_6151;
const ENVELOPE_HEADER_BYTES: usize = 0x70;
const NORMAL_CONTAINER_BYTES: usize = 460_773;
const NORMAL_PAYLOAD_BYTES: u32 = 1_165_345;
const FLASH_SECTOR_BYTES: usize = 64 << 10;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const NORMAL_FLASH_START: usize = 0xc0000;
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
const NORMAL_HEADER_SECTOR: usize = NORMAL_FLASH_START / FLASH_SECTOR_BYTES;
const NORMAL_BANK1_OFFSET: usize = 0x40000;
const RECOVERY_BANK0_OFFSET: usize = 0x10000;
const RECOVERY_PREFIX_BYTES: usize = 0x60000;
const RECOVERY_CONTINUATION_BYTES: usize = NORMAL_CONTAINER_BYTES - RECOVERY_PREFIX_BYTES;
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

/// A deliberately narrow writable view of the ROM window. Ordinary builds
/// expose only MBM29F016A autoselect and reset. The separately gated writer
/// feature implements `ByteFlash`, but its erase/program sequence remains in
/// the fixed-sector engine rather than this mapping type.
#[cfg(not(feature = "vaio-cms-flash-qualify"))]
struct FlashWindow {
    memory: Handle,
    mapped: u64,
    autoselect_active: bool,
    command_writes: usize,
    #[cfg(any(feature = "vaio-cms-flash-write", feature = "vaio-cms-flash-rollback"))]
    poll_deadline_ns: u64,
}

#[cfg(not(feature = "vaio-cms-flash-qualify"))]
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
                #[cfg(any(feature = "vaio-cms-flash-write", feature = "vaio-cms-flash-rollback"))]
                poll_deadline_ns: 0,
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

#[cfg(any(feature = "vaio-cms-flash-write", feature = "vaio-cms-flash-rollback"))]
impl ByteFlash for FlashWindow {
    fn read(&mut self, offset: usize) -> u8 {
        assert!(offset < SYSTEM_ROM_BYTES);
        self.read8(offset)
    }

    fn write(&mut self, offset: usize, value: u8) {
        assert!(offset < SYSTEM_ROM_BYTES);
        self.command_write(offset, value);
    }

    fn start_poll(&mut self, operation: PollOperation) {
        let duration = match operation {
            PollOperation::Erase => ERASE_POLL_NS,
            PollOperation::Program => PROGRAM_POLL_NS,
        };
        self.poll_deadline_ns = sys::clock().saturating_add(duration);
    }

    fn poll_expired(&self) -> bool {
        sys::clock() >= self.poll_deadline_ns
    }
}

#[cfg(not(feature = "vaio-cms-flash-qualify"))]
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

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[cfg(any(
    feature = "vaio-cms-flash-write-authorized",
    feature = "vaio-cms-flash-rollback",
    feature = "vaio-cms-flash-qualify"
))]
fn cms_cpuid_banner() -> [u8; 48] {
    let mut banner = [0u8; 48];
    for leaf in 0..3u32 {
        // CPUID is an unprivileged architectural query. The TM5800 advertises
        // leaves through 0x80860007; these return the CMS version string and
        // cannot change machine state.
        let value = core::arch::x86::__cpuid_count(0x8086_0003 + leaf, 0);
        let at = leaf as usize * 16;
        banner[at..at + 4].copy_from_slice(&value.eax.to_le_bytes());
        banner[at + 4..at + 8].copy_from_slice(&value.ebx.to_le_bytes());
        banner[at + 8..at + 12].copy_from_slice(&value.ecx.to_le_bytes());
        banner[at + 12..at + 16].copy_from_slice(&value.edx.to_le_bytes());
    }
    banner
}

#[cfg(any(
    feature = "vaio-cms-flash-write-authorized",
    feature = "vaio-cms-flash-rollback",
    feature = "vaio-cms-flash-qualify"
))]
fn report_cms_state(report: &mut String) -> (bool, bool) {
    const STOCK: &[u8] = b"20020207 23:55 official release 4.3.0#7";
    let banner = cms_cpuid_banner();
    let end = banner
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(banner.len());
    let banner_exact = banner.get(..end) == Some(STOCK);
    // The banner-only flash candidate changes the outer compressed-envelope
    // header, while these CPUID bytes come from the unchanged CMS payload.
    // Recovery selection is the architectural discriminator for this trial.
    let recovery = core::arch::x86::__cpuid_count(0x8086_0001, 0).edx & 1 != 0;
    hex_line(report, "running_cms_banner", &banner);
    let _ = writeln!(
        report,
        "running_cms_banner_exact={}",
        u8::from(banner_exact)
    );
    let _ = writeln!(report, "running_cms_recovery={}", u8::from(recovery));
    (banner_exact, recovery)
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

#[cfg(not(feature = "vaio-cms-flash-write"))]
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

/// Construct the one admitted candidate from independently recovered stock
/// bytes. There is no candidate module or other mutable build input: both the
/// complete image and its first sector must match the pinned hashes after the
/// fixed 24-byte banner substitution.
fn derive_candidate(stock: &[u8], report: &mut String) -> Option<Vec<u8>> {
    if stock.len() != NORMAL_CONTAINER_BYTES || sha256_hex(stock) != EXPECTED_NORMAL_SHA256 {
        let _ = writeln!(report, "candidate_stock_exact=0");
        return None;
    }
    let stock_version_end = stock
        .get(0x30..ENVELOPE_HEADER_BYTES)
        .and_then(|field| field.iter().position(|byte| *byte == 0))
        .map(|length| 0x30 + length);
    let stock_exact = stock.len() >= ENVELOPE_HEADER_BYTES
        && le32(stock, 0) == ENVELOPE_MAGIC
        && le32(stock, 0x08) as usize == ENVELOPE_HEADER_BYTES
        && le32(stock, 0x0c) as usize == stock.len()
        && le32(stock, 0x28) == NORMAL_PAYLOAD_BYTES
        && stock_version_end.is_some_and(|end| {
            stock.get(0x30..end) == Some(b"20020207 23:55 official release 4.3.0#7")
                && stock[end..ENVELOPE_HEADER_BYTES]
                    .iter()
                    .all(|byte| *byte == 0)
        });
    let _ = writeln!(report, "candidate_stock_exact={}", u8::from(stock_exact));
    if !stock_exact {
        return None;
    }

    // This also checks both pinned sectors and constrains every differing offset.
    let candidate = pcid::transmeta_flash::guardian_candidate(stock)?;
    let candidate_hash = sha256_hex(&candidate);
    let version_end = candidate
        .get(0x30..ENVELOPE_HEADER_BYTES)
        .and_then(|field| field.iter().position(|byte| *byte == 0))
        .map(|length| 0x30 + length);
    let structure_exact = candidate.len() == NORMAL_CONTAINER_BYTES
        && candidate.len() >= ENVELOPE_HEADER_BYTES
        && le32(&candidate, 0) == ENVELOPE_MAGIC
        && le32(&candidate, 0x08) as usize == ENVELOPE_HEADER_BYTES
        && le32(&candidate, 0x0c) as usize == candidate.len()
        && le32(&candidate, 0x28) == NORMAL_PAYLOAD_BYTES;
    let version_exact = version_end.is_some_and(|end| {
        candidate.get(0x30..end) == Some(EXPECTED_CANDIDATE_VERSION)
            && candidate[end..ENVELOPE_HEADER_BYTES]
                .iter()
                .all(|byte| *byte == 0)
    });
    let changed_bytes = stock
        .iter()
        .zip(&candidate)
        .filter(|(stock, candidate)| stock != candidate)
        .count();
    let hash_exact = candidate_hash == EXPECTED_CANDIDATE_SHA256;
    let _ = writeln!(report, "candidate_bytes={}", candidate.len());
    let _ = writeln!(report, "candidate_sha256={candidate_hash}");
    let _ = writeln!(report, "candidate_derived_from_recovery=1");
    let _ = writeln!(report, "candidate_derived_changed_bytes={changed_bytes}");
    let _ = writeln!(
        report,
        "candidate_structure_exact={}",
        u8::from(structure_exact)
    );
    let _ = writeln!(
        report,
        "candidate_version_exact={}",
        u8::from(version_exact)
    );
    let _ = writeln!(report, "candidate_hash_exact={}", u8::from(hash_exact));
    if !(structure_exact && version_exact && hash_exact && changed_bytes == 24) {
        return None;
    }
    Some(candidate)
}

#[cfg(feature = "vaio-cms-flash-write")]
fn derive_candidate_sector(stock: &[u8], report: &mut String) -> Option<Vec<u8>> {
    let stock_hash = sha256_hex(stock);
    if stock.len() != FLASH_SECTOR_BYTES || stock_hash != EXPECTED_STOCK_SECTOR_SHA256 {
        let _ = writeln!(report, "candidate_sector_stock_sha256={stock_hash}");
        let _ = writeln!(report, "candidate_sector_stock_exact=0");
        return None;
    }
    let mut candidate = stock.to_vec();
    candidate[0x30..ENVELOPE_HEADER_BYTES].fill(0);
    candidate[0x30..0x30 + EXPECTED_CANDIDATE_VERSION.len()]
        .copy_from_slice(EXPECTED_CANDIDATE_VERSION);
    let candidate_hash = sha256_hex(&candidate);
    let changed = stock
        .iter()
        .zip(&candidate)
        .filter(|(stock, candidate)| stock != candidate)
        .count();
    let exact = candidate_hash == EXPECTED_CANDIDATE_SECTOR_SHA256 && changed == 24;
    let _ = writeln!(report, "candidate_sector_stock_sha256={stock_hash}");
    let _ = writeln!(report, "candidate_sector_sha256={candidate_hash}");
    let _ = writeln!(report, "candidate_sector_changed_bytes={changed}");
    let _ = writeln!(report, "candidate_sector_exact={}", u8::from(exact));
    exact.then_some(candidate)
}

#[cfg(not(feature = "vaio-cms-flash-qualify"))]
fn preflight(
    boot: &Bootstrap,
    config: &mut Config,
    rom: &Rom,
    baseline: &[u8],
    report: &mut String,
    writer_present: bool,
    hardware_write_authorized: bool,
    probe_protection: bool,
) -> Outcome {
    let _ = writeln!(report, "writer_present={}", u8::from(writer_present));
    let _ = writeln!(
        report,
        "hardware_write_authorized={}",
        u8::from(hardware_write_authorized)
    );
    let bios_hash = sha256_hex(baseline);
    let bios_exact = bios_hash == EXPECTED_BIOS_SHA256;
    let _ = writeln!(report, "live_bios_sha256={bios_hash}");
    let _ = writeln!(report, "live_bios_exact={}", u8::from(bios_exact));
    if !bios_exact {
        let _ = writeln!(report, "preflight_refused_before_bank_select=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }

    let mut captures = Vec::with_capacity(6);
    for run in 1..=2 {
        for bank in 0..=2 {
            match capture_bank(config, rom, baseline, run, bank, report) {
                Ok(capture) => captures.push(capture),
                Err(CaptureError::SafeRefusal) => {
                    let _ = writeln!(report, "preflight_bank_select_supported=0");
                    return Outcome::Safe {
                        confirmed: false,
                        captures: Vec::new(),
                    };
                }
                Err(CaptureError::Unsafe) => return Outcome::Unsafe,
            }
        }
    }

    let mut banks_exact = true;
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
        let first_hash = sha256_hex(&first.bytes);
        let second_hash = sha256_hex(&second.bytes);
        let expected = EXPECTED_BANK_SHA256[bank as usize];
        let exact = first_hash == expected && second_hash == expected;
        let equal = first.bytes == second.bytes;
        banks_exact &= exact;
        repeats_equal &= equal;
        let _ = writeln!(report, "preflight_bank{bank}_run1_sha256={first_hash}");
        let _ = writeln!(report, "preflight_bank{bank}_run2_sha256={second_hash}");
        let _ = writeln!(
            report,
            "preflight_bank{bank}_hash_exact={}",
            u8::from(exact)
        );
        let _ = writeln!(
            report,
            "preflight_bank{bank}_repeat_equal={}",
            u8::from(equal)
        );
    }
    let _ = writeln!(
        report,
        "preflight_all_bank_hashes_exact={}",
        u8::from(banks_exact)
    );
    let _ = writeln!(
        report,
        "preflight_all_bank_repeats_equal={}",
        u8::from(repeats_equal)
    );
    if !(banks_exact && repeats_equal) {
        let _ = writeln!(report, "preflight_refused_before_flash_command=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }

    let bank0 = &captures
        .iter()
        .find(|capture| capture.run == 1 && capture.bank == 0)
        .unwrap()
        .bytes;
    let bank1 = &captures
        .iter()
        .find(|capture| capture.run == 1 && capture.bank == 1)
        .unwrap()
        .bytes;
    let bank2 = &captures
        .iter()
        .find(|capture| capture.run == 1 && capture.bank == 2)
        .unwrap()
        .bytes;

    let mut normal = Vec::with_capacity(NORMAL_CONTAINER_BYTES);
    normal.extend_from_slice(&bank1[NORMAL_BANK1_OFFSET..]);
    normal.extend_from_slice(
        &bank2[..NORMAL_CONTAINER_BYTES - (SYSTEM_ROM_BYTES - NORMAL_BANK1_OFFSET)],
    );
    let mut recovery = Vec::with_capacity(NORMAL_CONTAINER_BYTES);
    recovery.extend_from_slice(
        &bank0[RECOVERY_BANK0_OFFSET..RECOVERY_BANK0_OFFSET + RECOVERY_PREFIX_BYTES],
    );
    recovery.extend_from_slice(&bank1[..RECOVERY_CONTINUATION_BYTES]);

    let normal_hash = sha256_hex(&normal);
    let recovery_hash = sha256_hex(&recovery);
    let normal_exact = normal_hash == EXPECTED_NORMAL_SHA256
        && recovery_hash == EXPECTED_NORMAL_SHA256
        && normal == recovery;
    let candidate = match derive_candidate(&recovery, report) {
        Some(candidate) if normal_exact => candidate,
        _ => {
            let _ = writeln!(report, "preflight_refused_candidate_derivation=1");
            return Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            };
        }
    };
    let normal_in_bank2 = NORMAL_CONTAINER_BYTES - (SYSTEM_ROM_BYTES - NORMAL_BANK1_OFFSET);
    let normal_aligned = (normal_in_bank2 + 3) & !3;
    let slot_tail_exact = bank2[normal_in_bank2..normal_aligned]
        .iter()
        .all(|byte| *byte == 0)
        && bank2[normal_aligned..NORMAL_BANK1_OFFSET]
            .iter()
            .all(|byte| *byte == 0xff);
    let banner_only = candidate[..0x30] == normal[..0x30]
        && candidate[ENVELOPE_HEADER_BYTES..] == normal[ENVELOPE_HEADER_BYTES..]
        && candidate[0x30..ENVELOPE_HEADER_BYTES] != normal[0x30..ENVELOPE_HEADER_BYTES];
    let changed_bytes = candidate
        .iter()
        .zip(&normal)
        .filter(|(candidate, normal)| candidate != normal)
        .count();
    let changed_sector_mask = candidate.iter().zip(&normal).enumerate().fold(
        0u32,
        |mask, (offset, (candidate, normal))| {
            if candidate == normal {
                mask
            } else {
                mask | 1 << ((NORMAL_FLASH_START + offset) / FLASH_SECTOR_BYTES)
            }
        },
    );
    let changed_sector_count = changed_sector_mask.count_ones();
    let header_sector_only = changed_sector_mask == 1 << NORMAL_HEADER_SECTOR;
    let plan_exact =
        normal_exact && slot_tail_exact && banner_only && changed_bytes == 24 && header_sector_only;
    let _ = writeln!(report, "live_normal_sha256={normal_hash}");
    let _ = writeln!(report, "live_recovery_sha256={recovery_hash}");
    let _ = writeln!(
        report,
        "live_normal_recovery_equal={}",
        u8::from(normal == recovery)
    );
    let _ = writeln!(
        report,
        "live_normal_recovery_exact={}",
        u8::from(normal_exact)
    );
    let _ = writeln!(
        report,
        "live_normal_slot_tail_exact={}",
        u8::from(slot_tail_exact)
    );
    let _ = writeln!(report, "candidate_banner_only={}", u8::from(banner_only));
    let _ = writeln!(report, "candidate_changed_bytes={changed_bytes}");
    let _ = writeln!(
        report,
        "planned_changed_sector_mask={changed_sector_mask:#010x}"
    );
    let _ = writeln!(
        report,
        "planned_changed_sector_count={changed_sector_count}"
    );
    let _ = writeln!(
        report,
        "planned_header_sector_only={}",
        u8::from(header_sector_only)
    );
    let _ = writeln!(report, "recovery_write_allowlisted=0");
    let _ = writeln!(report, "boot_oem_bios_write_allowlisted=0");
    let _ = writeln!(report, "preflight_plan_exact={}", u8::from(plan_exact));
    if !plan_exact {
        let _ = writeln!(report, "preflight_refused_before_flash_command=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }

    if !probe_protection {
        let _ = writeln!(report, "preflight_supported=1");
        return Outcome::Safe {
            confirmed: true,
            captures: Vec::new(),
        };
    }
    match protection_status(boot, config, rom, baseline, report) {
        Outcome::Unsafe => Outcome::Unsafe,
        Outcome::Safe { confirmed, .. } => {
            let _ = writeln!(report, "preflight_supported=1");
            Outcome::Safe {
                confirmed,
                captures: Vec::new(),
            }
        }
    }
}

#[cfg(feature = "vaio-cms-flash-write")]
fn first_write(
    boot: &Bootstrap,
    config: &mut Config,
    rom: &Rom,
    baseline: &[u8],
    report: &mut String,
) -> Outcome {
    let watchdog = config.read32(PMU_BDF, PMU_WATCHDOG);
    let watchdog_exact = watchdog == PMU_WATCHDOG_EXPECTED;
    let _ = writeln!(report, "trial_watchdog={watchdog:08x}");
    let _ = writeln!(
        report,
        "trial_watchdog_300s_exact={}",
        u8::from(watchdog_exact)
    );
    let _ = writeln!(report, "trial_watchdog_safe={}", u8::from(watchdog_exact));
    #[cfg(feature = "vaio-cms-flash-write-authorized")]
    let pmu_identity = config.read8(PMU_BDF, 0) == ALI_VENDOR as u8
        && config.read8(PMU_BDF, 1) == (ALI_VENDOR >> 8) as u8
        && config.read8(PMU_BDF, 2) == M7101_DEVICE as u8
        && config.read8(PMU_BDF, 3) == (M7101_DEVICE >> 8) as u8;
    #[cfg(feature = "vaio-cms-flash-write-authorized")]
    let _ = writeln!(report, "first_write_pmu_identity_exact={}", u8::from(pmu_identity));
    #[cfg(feature = "vaio-cms-flash-write-authorized")]
    let preconditions_exact = watchdog_exact && pmu_identity;
    #[cfg(not(feature = "vaio-cms-flash-write-authorized"))]
    let preconditions_exact = watchdog_exact;
    if !preconditions_exact {
        let _ = writeln!(report, "first_write_refused_watchdog_not_armed=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }
    #[cfg(feature = "vaio-cms-flash-write-authorized")]
    let authorization_exact = boot.value("guardian-mode") == Some("writer-authorized")
        && boot.value("write-authorization")
            == Some(pcid::guardian_report::AUTHORIZED_WRITE_TOKEN);
    #[cfg(not(feature = "vaio-cms-flash-write-authorized"))]
    let authorization_exact = boot.value("guardian-mode") == Some("writer-withheld")
        && boot.value("write-authorization") == Some("WITHHELD");
    if !authorization_exact {
        let _ = writeln!(report, "first_write_refused_mode_authority_mismatch=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }
    let baseline_hash = sha256_hex(baseline);
    let _ = writeln!(report, "baseline_bank3_sha256={baseline_hash}");
    let _ = writeln!(
        report,
        "baseline_bank3_exact={}",
        u8::from(baseline_hash == EXPECTED_BIOS_SHA256)
    );
    if baseline_hash != EXPECTED_BIOS_SHA256 {
        let _ = writeln!(report, "first_write_refused_baseline_mismatch=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }
    #[cfg(not(feature = "vaio-cms-flash-write-authorized"))]
    {
        let _ = writeln!(report, "write_authorization_exact=0");
        let _ = writeln!(report, "first_write_refused_before_bank_select=1");
        let _ = writeln!(report, "rom_window_writes=0");
        let _ = writeln!(report, "erase_commands=0");
        let _ = writeln!(report, "program_commands=0");
        Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        }
    }
    #[cfg(feature = "vaio-cms-flash-write-authorized")]
    {
        let _ = writeln!(report, "write_authorization_exact=1");
        let (running_banner_exact, running_recovery) = report_cms_state(report);
        if !running_banner_exact || running_recovery {
            let _ = writeln!(report, "first_write_refused_running_cms=1");
            return Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            };
        }
        authorized_first_write(
            ExplicitWriteAuthorization(()),
            boot,
            config,
            rom,
            baseline,
            report,
        )
    }
}

// The authorized feature is a separate build authority. The already-qualified
// WITHHELD writer cannot construct this value or call the transaction.
#[cfg(feature = "vaio-cms-flash-write-authorized")]
struct ExplicitWriteAuthorization(());

#[cfg(feature = "vaio-cms-flash-write-authorized")]
fn authorized_first_write(
    _authorization: ExplicitWriteAuthorization,
    boot: &Bootstrap,
    config: &mut Config,
    rom: &Rom,
    baseline: &[u8],
    report: &mut String,
) -> Outcome {
    match preflight(boot, config, rom, baseline, report, true, true, false) {
        Outcome::Unsafe => return Outcome::Unsafe,
        Outcome::Safe {
            confirmed: false, ..
        } => {
            let _ = writeln!(report, "first_write_preflight_exact=0");
            return Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            };
        }
        Outcome::Safe {
            confirmed: true, ..
        } => {
            let _ = writeln!(report, "first_write_preflight_exact=1");
        }
    }

    let stock_bank1 = match capture_bank(config, rom, baseline, 3, 1, report) {
        Ok(capture) => capture.bytes,
        Err(CaptureError::SafeRefusal) => {
            let _ = writeln!(report, "first_write_bank1_reread_exact=0");
            return Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            };
        }
        Err(CaptureError::Unsafe) => return Outcome::Unsafe,
    };
    let stock_bank1_hash = sha256_hex(&stock_bank1);
    let stock_bank1_exact = stock_bank1_hash == EXPECTED_BANK_SHA256[1];
    let stock_sector = &stock_bank1[NORMAL_BANK1_OFFSET..NORMAL_BANK1_OFFSET + FLASH_SECTOR_BYTES];
    let candidate_sector = match derive_candidate_sector(stock_sector, report) {
        Some(candidate) => candidate,
        None => {
            let _ = writeln!(report, "first_write_candidate_reread_exact=0");
            return Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            };
        }
    };
    let mut expected_candidate_bank1 = stock_bank1.clone();
    expected_candidate_bank1[NORMAL_BANK1_OFFSET..NORMAL_BANK1_OFFSET + FLASH_SECTOR_BYTES]
        .copy_from_slice(&candidate_sector);
    let expected_candidate_bank1_hash = sha256_hex(&expected_candidate_bank1);
    let candidate_bank1_plan_exact =
        expected_candidate_bank1_hash == EXPECTED_CANDIDATE_BANK1_SHA256;
    let _ = writeln!(report, "first_write_stock_bank1_sha256={stock_bank1_hash}");
    let _ = writeln!(
        report,
        "first_write_expected_bank1_sha256={expected_candidate_bank1_hash}"
    );
    let _ = writeln!(
        report,
        "first_write_stock_bank1_exact={}",
        u8::from(stock_bank1_exact)
    );
    let _ = writeln!(
        report,
        "first_write_candidate_bank1_plan_exact={}",
        u8::from(candidate_bank1_plan_exact)
    );
    if !stock_bank1_exact || !candidate_bank1_plan_exact {
        let _ = writeln!(report, "first_write_refused_before_flash_command=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }

    match protection_status(boot, config, rom, baseline, report) {
        Outcome::Unsafe => return Outcome::Unsafe,
        Outcome::Safe {
            confirmed: false, ..
        } => {
            let _ = writeln!(report, "first_write_immediate_protection_exact=0");
            return Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            };
        }
        Outcome::Safe {
            confirmed: true, ..
        } => {
            let _ = writeln!(report, "first_write_immediate_protection_exact=1");
        }
    }

    config.write8(HOST_BDF, ROMCTL, 0x02);
    let selected = config.a1_readbacks("first_write_bank1_selected", report);
    if has_tow(&selected) {
        let _ = writeln!(report, "first_write_restore_withheld_tow=1");
        return Outcome::Unsafe;
    }
    if !all(&selected, 0x02) || !rom.equals(&stock_bank1) {
        let _ = writeln!(report, "first_write_selected_stock_exact=0");
        return if restore(config, rom, baseline, "first_write_refusal_restore", report) {
            Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            }
        } else {
            Outcome::Unsafe
        };
    }
    let _ = writeln!(report, "first_write_selected_stock_exact=1");

    let mut flash = match FlashWindow::map(boot) {
        Ok(flash) => flash,
        Err(error) => {
            let _ = writeln!(report, "first_write_map_error={error}");
            return if restore(
                config,
                rom,
                baseline,
                "first_write_map_refusal_restore",
                report,
            ) {
                Outcome::Safe {
                    confirmed: false,
                    captures: Vec::new(),
                }
            } else {
                Outcome::Unsafe
            };
        }
    };
    let transaction = FlashEngine::new(&mut flash, FLASH_POLL_READ_LIMIT)
        .rewrite_normal_header_with_rescue(stock_sector, &candidate_sector);
    let flash_command_writes = flash.command_writes;
    let _ = writeln!(
        report,
        "first_write_flash_command_writes={flash_command_writes}"
    );

    match transaction {
        Ok(transaction_report) => {
            let observed = rom.snapshot();
            let observed_hash = sha256_hex(&observed);
            let exact = observed == expected_candidate_bank1
                && observed_hash == EXPECTED_CANDIDATE_BANK1_SHA256;
            let _ = writeln!(report, "first_write_result=candidate");
            let _ = writeln!(report, "first_write_bank1_sha256={observed_hash}");
            let _ = writeln!(
                report,
                "first_write_programmed_bytes={}",
                transaction_report.programmed_bytes
            );
            let _ = writeln!(
                report,
                "first_write_verified_bytes={}",
                transaction_report.verified_bytes
            );
            let _ = writeln!(report, "first_write_candidate_exact={}", u8::from(exact));
            if !exact {
                return Outcome::Unsafe;
            }
            if !restore(
                config,
                rom,
                baseline,
                "first_write_after_explicit_06",
                report,
            ) {
                return Outcome::Unsafe;
            }
            Outcome::Safe {
                confirmed: true,
                captures: Vec::new(),
            }
        }
        Err(FirstWriteError::Refused {
            error,
            report: engine,
        }) => {
            let selected_stock_exact = rom.equals(&stock_bank1);
            let _ = writeln!(report, "first_write_result=refused");
            let _ = writeln!(report, "first_write_error={error:?}");
            let _ = writeln!(
                report,
                "first_write_engine_commands={}",
                engine.command_writes
            );
            let _ = writeln!(
                report,
                "first_write_refusal_stock_exact={}",
                u8::from(selected_stock_exact)
            );
            if !selected_stock_exact
                || !restore(
                    config,
                    rom,
                    baseline,
                    "first_write_refused_after_explicit_06",
                    report,
                )
            {
                return Outcome::Unsafe;
            }
            Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            }
        }
        Err(FirstWriteError::Restored {
            write_error,
            write_report,
            restore_report,
        }) => {
            let observed = rom.snapshot();
            let observed_hash = sha256_hex(&observed);
            let exact = observed == stock_bank1 && observed_hash == EXPECTED_BANK_SHA256[1];
            let _ = writeln!(report, "first_write_result=stock-restored");
            let _ = writeln!(report, "first_write_error={write_error:?}");
            let _ = writeln!(
                report,
                "first_write_failed_commands={}",
                write_report.command_writes
            );
            let _ = writeln!(
                report,
                "first_write_restore_commands={}",
                restore_report.command_writes
            );
            let _ = writeln!(report, "first_write_restored_bank1_sha256={observed_hash}");
            let _ = writeln!(
                report,
                "first_write_stock_restored_exact={}",
                u8::from(exact)
            );
            if !exact
                || !restore(
                    config,
                    rom,
                    baseline,
                    "first_write_rescue_after_explicit_06",
                    report,
                )
            {
                return Outcome::Unsafe;
            }
            Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            }
        }
        Err(FirstWriteError::BusyIndeterminate {
            error,
            report: engine,
        }) => {
            let _ = writeln!(report, "first_write_result=busy-indeterminate");
            let _ = writeln!(report, "first_write_error={error:?}");
            let _ = writeln!(
                report,
                "first_write_engine_commands={}",
                engine.command_writes
            );
            let _ = writeln!(report, "first_write_requires_hardware_reset=1");
            Outcome::Unsafe
        }
        Err(FirstWriteError::RestoreFailed {
            write_error,
            write_report,
            restore_error,
            restore_report,
        }) => {
            let _ = writeln!(report, "first_write_result=restore-failed");
            let _ = writeln!(report, "first_write_error={write_error:?}");
            let _ = writeln!(report, "first_write_restore_error={restore_error:?}");
            let _ = writeln!(
                report,
                "first_write_failed_commands={}",
                write_report.command_writes
            );
            let _ = writeln!(
                report,
                "first_write_restore_commands={}",
                restore_report.command_writes
            );
            Outcome::Unsafe
        }
    }
}

#[cfg(any(
    feature = "vaio-cms-flash-rollback",
    feature = "vaio-cms-flash-qualify"
))]
fn rollback_guard(
    #[allow(unused_variables)] boot: &Bootstrap,
    config: &mut Config,
    rom: &Rom,
    baseline: &[u8],
    report: &mut String,
) -> Outcome {
    #[cfg(feature = "vaio-cms-flash-rollback")]
    let guardian_slot = boot.value("guardian-slot").unwrap_or("");
    let watchdog = config.read32(PMU_BDF, PMU_WATCHDOG);
    let watchdog_exact = watchdog == PMU_WATCHDOG_EXPECTED;
    let _ = writeln!(report, "trial_watchdog={watchdog:08x}");
    let _ = writeln!(
        report,
        "trial_watchdog_300s_exact={}",
        u8::from(watchdog_exact)
    );
    let watchdog_running = watchdog & 0x0200_003f != 0;
    let watchdog_safe = watchdog_exact || !watchdog_running;
    let _ = writeln!(report, "trial_watchdog_safe={}", u8::from(watchdog_safe));
    #[cfg(feature = "vaio-cms-flash-qualify")]
    if !watchdog_exact {
        let _ = writeln!(report, "rollback_guard_refused_watchdog_not_armed=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }
    #[cfg(feature = "vaio-cms-flash-rollback")]
    if !watchdog_safe || (guardian_slot == "trial" && !watchdog_exact) {
        let _ = writeln!(report, "rollback_guard_refused_unexpected_watchdog=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }
    let (running_cms_banner_exact, running_recovery_cms) = report_cms_state(report);
    let baseline_hash = sha256_hex(baseline);
    let baseline_exact = baseline_hash == EXPECTED_BIOS_SHA256;
    let _ = writeln!(report, "rollback_bios_sha256={baseline_hash}");
    let _ = writeln!(report, "rollback_bios_exact={}", u8::from(baseline_exact));
    if !running_cms_banner_exact {
        let _ = writeln!(report, "rollback_guard_refused_running_cms_unknown=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }
    if !baseline_exact {
        let _ = writeln!(report, "rollback_guard_refused_bios_mismatch=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }
    // Bank 0 contains the complete recovery prefix. Bank 1's first 0x10000
    // bytes contain its continuation; neither overlaps the target at 0x40000.
    let bank0 = match capture_bank(config, rom, baseline, 1, 0, report) {
        Ok(capture) => capture.bytes,
        Err(CaptureError::SafeRefusal) => {
            return Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            };
        }
        Err(CaptureError::Unsafe) => return Outcome::Unsafe,
    };
    let bank1 = match capture_bank(config, rom, baseline, 1, 1, report) {
        Ok(capture) => capture.bytes,
        Err(CaptureError::SafeRefusal) => {
            return Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            };
        }
        Err(CaptureError::Unsafe) => return Outcome::Unsafe,
    };
    let bank2 = match capture_bank(config, rom, baseline, 1, 2, report) {
        Ok(capture) => capture.bytes,
        Err(CaptureError::SafeRefusal) => {
            return Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            };
        }
        Err(CaptureError::Unsafe) => return Outcome::Unsafe,
    };
    for bank in 0..=2u8 {
        let repeat = match capture_bank(config, rom, baseline, 2, bank, report) {
            Ok(capture) => capture.bytes,
            Err(CaptureError::SafeRefusal) => {
                return Outcome::Safe {
                    confirmed: false,
                    captures: Vec::new(),
                };
            }
            Err(CaptureError::Unsafe) => return Outcome::Unsafe,
        };
        let first = match bank {
            0 => &bank0,
            1 => &bank1,
            _ => &bank2,
        };
        let equal = repeat == *first;
        let _ = writeln!(
            report,
            "rollback_bank{bank}_repeat_equal={}",
            u8::from(equal)
        );
        if !equal {
            return Outcome::Safe {
                confirmed: false,
                captures: Vec::new(),
            };
        }
    }
    let bank0_hash = sha256_hex(&bank0);
    let bank2_hash = sha256_hex(&bank2);
    let bank1_outside_hash = {
        let mut outside = Vec::with_capacity(SYSTEM_ROM_BYTES - FLASH_SECTOR_BYTES);
        outside.extend_from_slice(&bank1[..NORMAL_BANK1_OFFSET]);
        outside.extend_from_slice(&bank1[NORMAL_BANK1_OFFSET + FLASH_SECTOR_BYTES..]);
        sha256_hex(&outside)
    };
    let protected_ranges_exact = bank0_hash == EXPECTED_BANK_SHA256[0]
        && bank2_hash == EXPECTED_BANK_SHA256[2]
        && bank1_outside_hash == EXPECTED_BANK1_OUTSIDE_SECTOR_SHA256;

    let mut recovery = Vec::with_capacity(NORMAL_CONTAINER_BYTES);
    recovery.extend_from_slice(
        &bank0[RECOVERY_BANK0_OFFSET..RECOVERY_BANK0_OFFSET + RECOVERY_PREFIX_BYTES],
    );
    recovery.extend_from_slice(&bank1[..RECOVERY_CONTINUATION_BYTES]);
    let recovery_hash = sha256_hex(&recovery);
    let recovery_exact = recovery_hash == EXPECTED_NORMAL_SHA256;
    if !protected_ranges_exact || !recovery_exact {
        let _ = writeln!(report, "rollback_guard_refused_protected_range_mismatch=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }
    let Some(candidate) = derive_candidate(&recovery, report) else {
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    };
    let stock_sector = &recovery[..FLASH_SECTOR_BYTES];
    let candidate_sector = &candidate[..FLASH_SECTOR_BYTES];
    let live_sector = &bank1[NORMAL_BANK1_OFFSET..NORMAL_BANK1_OFFSET + FLASH_SECTOR_BYTES];
    let live_sector_hash = sha256_hex(live_sector);
    let stock_sector_exact = live_sector == stock_sector;
    let candidate_sector_exact = live_sector == candidate_sector;
    let _ = writeln!(report, "rollback_bank0_sha256={bank0_hash}");
    let _ = writeln!(report, "rollback_bank2_sha256={bank2_hash}");
    let _ = writeln!(report, "rollback_bank1_outside_sha256={bank1_outside_hash}");
    let _ = writeln!(
        report,
        "rollback_protected_ranges_exact={}",
        u8::from(protected_ranges_exact)
    );
    let _ = writeln!(report, "rollback_recovery_sha256={recovery_hash}");
    let _ = writeln!(
        report,
        "rollback_recovery_exact={}",
        u8::from(recovery_exact)
    );
    let _ = writeln!(report, "rollback_live_sector_sha256={live_sector_hash}");
    let _ = writeln!(
        report,
        "rollback_live_sector_stock={}",
        u8::from(stock_sector_exact)
    );
    let _ = writeln!(
        report,
        "rollback_live_sector_candidate={}",
        u8::from(candidate_sector_exact)
    );
    if stock_sector_exact && running_recovery_cms {
        let _ = writeln!(report, "rollback_guard_refused_stock_booted_recovery=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }
    if !stock_sector_exact && !candidate_sector_exact && !running_recovery_cms {
        // An arbitrary/partial baseline is accepted only after a reset has
        // independently selected the pristine recovery CMS. Without that
        // architectural fact, do not erase evidence or guess at machine state.
        let _ = writeln!(report, "rollback_guard_refused_partial_without_recovery=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }

    if stock_sector_exact {
        let _ = writeln!(report, "rollback_action=none-stock");
        let _ = writeln!(report, "rollback_erase_commands=0");
        let _ = writeln!(report, "rollback_program_commands=0");
        return Outcome::Safe {
            confirmed: true,
            captures: Vec::new(),
        };
    }
    #[cfg(feature = "vaio-cms-flash-qualify")]
    {
        // The qualification binary has no ByteFlash implementation and may
        // certify only an exact stock start. It cannot enter autoselect,
        // erase, program, or restore a non-stock sector.
        let _ = writeln!(report, "rollback_guard_refused_nonstock_qualification=1");
        return Outcome::Safe {
            confirmed: false,
            captures: Vec::new(),
        };
    }
    #[cfg(feature = "vaio-cms-flash-rollback")]
    {
        match protection_status(boot, config, rom, baseline, report) {
            Outcome::Unsafe => return Outcome::Unsafe,
            Outcome::Safe {
                confirmed: false, ..
            } => {
                return Outcome::Safe {
                    confirmed: false,
                    captures: Vec::new(),
                };
            }
            Outcome::Safe {
                confirmed: true, ..
            } => {}
        }
        config.write8(HOST_BDF, ROMCTL, 0x02);
        let selected = config.a1_readbacks("rollback_bank1_selected", report);
        if has_tow(&selected) {
            let _ = writeln!(report, "rollback_restore_withheld_tow=1");
            return Outcome::Unsafe;
        }
        if !all(&selected, 0x02) || !rom.equals(&bank1) {
            return if restore(config, rom, baseline, "rollback_refusal_restore", report) {
                Outcome::Safe {
                    confirmed: false,
                    captures: Vec::new(),
                }
            } else {
                Outcome::Unsafe
            };
        }
        let mut flash = match FlashWindow::map(boot) {
            Ok(flash) => flash,
            Err(_) => return Outcome::Unsafe,
        };
        let transaction = if candidate_sector_exact {
            FlashEngine::new(&mut flash, FLASH_POLL_READ_LIMIT)
                .restore_stock_header(candidate_sector, stock_sector)
        } else {
            FlashEngine::new(&mut flash, FLASH_POLL_READ_LIMIT)
                .recover_stock_header_after_reset(candidate_sector, stock_sector)
        };
        match transaction {
            Ok(engine) => {
                let observed = rom.snapshot();
                let exact = observed[..NORMAL_BANK1_OFFSET] == bank1[..NORMAL_BANK1_OFFSET]
                    && observed[NORMAL_BANK1_OFFSET..NORMAL_BANK1_OFFSET + FLASH_SECTOR_BYTES]
                        == *stock_sector
                    && observed[NORMAL_BANK1_OFFSET + FLASH_SECTOR_BYTES..]
                        == bank1[NORMAL_BANK1_OFFSET + FLASH_SECTOR_BYTES..]
                    && sha256_hex(&observed) == EXPECTED_BANK_SHA256[1];
                let _ = writeln!(report, "rollback_action=stock-restored");
                let _ = writeln!(report, "rollback_commands={}", engine.command_writes);
                let _ = writeln!(report, "rollback_stock_exact={}", u8::from(exact));
                if !exact {
                    return Outcome::Unsafe;
                }
                // Re-select the now-stock bank and require a second independent
                // full-window read before returning to BIOS decode.
                drop(flash);
                let stock_values = config.a1_readbacks("rollback_stock_bank1_selected", report);
                let stock_selected_exact = all(&stock_values, 0x02)
                    && rom.equals(&{
                        let mut stock_bank = bank1.clone();
                        stock_bank[NORMAL_BANK1_OFFSET..NORMAL_BANK1_OFFSET + FLASH_SECTOR_BYTES]
                            .copy_from_slice(stock_sector);
                        stock_bank
                    });
                let _ = writeln!(
                    report,
                    "rollback_stock_second_read_exact={}",
                    u8::from(stock_selected_exact)
                );
                if !stock_selected_exact
                    || !restore(config, rom, baseline, "rollback_after_explicit_06", report)
                {
                    return Outcome::Unsafe;
                }
                Outcome::Safe {
                    confirmed: true,
                    captures: Vec::new(),
                }
            }
            Err(error) => {
                let _ = writeln!(report, "rollback_action=failed");
                let _ = writeln!(report, "rollback_error={error:?}");
                Outcome::Unsafe
            }
        }
    }
}

#[cfg(not(feature = "vaio-cms-flash-qualify"))]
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
    let all_groups_unprotected = observed[0].iter().all(|status| *status == 0);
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
        "all_groups_unprotected={}",
        u8::from(all_groups_unprotected)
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
        confirmed: repeats_equal && all_groups_unprotected && normal_groups_unprotected,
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
        "preflight" => Some(PREFLIGHT_REPORT),
        #[cfg(feature = "vaio-cms-flash-write")]
        "first-write" => Some(FIRST_WRITE_REPORT),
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
        "preflight" => Some(7),
        #[cfg(feature = "vaio-cms-flash-write")]
        "first-write" => Some(8),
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
        7 => Some("preflight"),
        #[cfg(feature = "vaio-cms-flash-write")]
        8 => Some("first-write"),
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
            "calibrate" | "calibrate-handoff" | "probe" | "protect-status" | "preflight"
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
    let report_file_name = report_name(operation).ok_or("no report name for ROMCTL evidence")?;
    write_and_check(&mut files, report_file_name, report)?;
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
    if boot.handle("evidence").is_none() {
        return false;
    }
    if matches!(
        boot.value("operation"),
        Some(
            "calibrate-handoff" | "probe" | "capture-c0" | "dump" | "protect-status" | "preflight"
        )
    ) {
        return true;
    }
    false
}

fn withhold_forever() -> ! {
    let notification = sys::notify_create().expect("ROMCTL refusal wait");
    loop {
        let _ = sys::notify_wait(notification, FOREVER);
    }
}

fn save_to_directory(
    files: &mut Directory,
    report_file_name: &str,
    operation: &str,
    report: &[u8],
    captures: &[Capture],
) -> Result<(), String> {
    write_and_check(files, report_file_name, report)?;
    for capture in captures {
        write_and_check(
            files,
            &capture_name(operation, capture.run, capture.bank),
            &capture.bytes,
        )?;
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
    let report_file_name = report_name(operation).ok_or("no report name for ROMCTL operation")?;
    save_to_directory(&mut files, report_file_name, operation, report, captures)
}

fn report_header(operation: &str, command_operation: bool) -> String {
    #[cfg(feature = "vaio-cms-flash-write")]
    if operation == "first-write" {
        return format!(
            "transmeta_romctl=1\noperation={operation}\nflash_commands=fixed-normal-sector-write-with-stock-rescue\nflash_sector=0x0c\nrestore_value=0x06\n"
        );
    }
    #[cfg(any(
        feature = "vaio-cms-flash-rollback",
        feature = "vaio-cms-flash-qualify"
    ))]
    if operation == "rollback-guard" {
        return if cfg!(feature = "vaio-cms-flash-qualify") {
            format!(
                "transmeta_romctl=1\noperation={operation}\nflash_commands=0\nrom_window_writes=0\nerase_commands=0\nprogram_commands=0\nrestore_value=0x06\n"
            )
        } else {
            format!(
                "transmeta_romctl=1\noperation={operation}\nflash_commands=fixed-normal-sector-stock-restore-if-needed\nflash_sector=0x0c\nrestore_value=0x06\n"
            )
        };
    }
    if command_operation {
        format!(
            "transmeta_romctl=1\noperation={operation}\nflash_commands=autoselect-read-reset-only\nrom_window_writes_nominal=24\nerase_commands=0\nprogram_commands=0\nrestore_value=0x06\n"
        )
    } else {
        format!(
            "transmeta_romctl=1\noperation={operation}\nflash_commands=0\nrom_window_writes=0\nrestore_value=0x06\n"
        )
    }
}

fn run(boot: &Bootstrap) -> Result<(), String> {
    let operation = boot.value("operation").unwrap_or("probe");
    #[cfg(feature = "vaio-cms-flash-write")]
    if operation != "first-write" {
        return Err("writer binary requires the first-write operation".into());
    }
    #[cfg(any(
        feature = "vaio-cms-flash-rollback",
        feature = "vaio-cms-flash-qualify"
    ))]
    if operation != "rollback-guard" {
        return Err("guardian binary requires the rollback-guard operation".into());
    }
    #[cfg(any(
        feature = "vaio-cms-flash-write",
        feature = "vaio-cms-flash-rollback",
        feature = "vaio-cms-flash-qualify"
    ))]
    let guardian = if operation == "rollback-guard" {
        // Reject a legacy standalone bootstrap before touching either device.
        if boot.handles.len() != 3
            || boot.values.len() != 4
            || boot.handle("pci-config").is_none()
            || boot.handle("system-rom").is_none()
        {
            return Err("unexpected rollback grants".into());
        }
        let mode = pcid::guardian_report::Mode::parse(
            boot.value("guardian-mode").ok_or("no guardian mode")?,
        )
        .ok_or("invalid guardian mode")?;
        let expected_mode = if cfg!(feature = "vaio-cms-flash-qualify") {
            pcid::guardian_report::Mode::Qualify
        } else {
            pcid::guardian_report::Mode::Resident
        };
        if mode != expected_mode {
            return Err("guardian mode does not match binary authority".into());
        }
        let slot = boot.value("guardian-slot").ok_or("no guardian slot")?;
        if (mode == pcid::guardian_report::Mode::Qualify && slot != "trial")
            || (mode == pcid::guardian_report::Mode::Resident
                && !matches!(slot, "boot" | "previous" | "trial"))
        {
            return Err("guardian slot does not match mode".into());
        }
        Some((
            boot.handle("evidence").ok_or("no rollback channel")?,
            mode,
            slot,
            pcid::guardian_report::parse_nonce(
                boot.value("guardian-nonce").ok_or("no guardian nonce")?,
            )
            .ok_or("invalid guardian nonce")?,
        ))
    } else if operation == "first-write" && cfg!(feature = "vaio-cms-flash-write") {
        if boot.handles.len() != 3
            || boot.values.len() != 5
            || boot.handle("pci-config").is_none()
            || boot.handle("system-rom").is_none()
        {
            return Err("unexpected writer grants".into());
        }
        let mode = pcid::guardian_report::Mode::parse(
            boot.value("guardian-mode").ok_or("no writer mode")?,
        )
        .filter(|mode| mode.is_writer())
        .ok_or("invalid writer mode")?;
        let slot = boot.value("guardian-slot").ok_or("no writer slot")?;
        if slot != "trial" {
            return Err("writer slot does not match mode".into());
        }
        Some((
            boot.handle("evidence")
                .ok_or("no writer evidence channel")?,
            mode,
            slot,
            pcid::guardian_report::parse_nonce(
                boot.value("guardian-nonce").ok_or("no writer nonce")?,
            )
            .ok_or("invalid writer nonce")?,
        ))
    } else {
        return Err("this image only runs the rollback guard".into());
    };
    if operation == "save" {
        return receive_and_save(boot);
    }
    let ordinary_operation = matches!(
        operation,
        "calibrate"
            | "calibrate-handoff"
            | "probe"
            | "capture-c0"
            | "dump"
            | "protect-status"
            | "preflight"
    );
    let operation_allowed = ordinary_operation || writer_operation(operation);
    if !operation_allowed {
        return Err(format!("unknown operation {operation:?}"));
    }
    let command_operation = matches!(operation, "protect-status" | "preflight");
    let command_operation = command_operation || writer_operation(operation);
    let mut report = report_header(operation, command_operation);
    #[cfg(any(
        feature = "vaio-cms-flash-write",
        feature = "vaio-cms-flash-rollback",
        feature = "vaio-cms-flash-qualify"
    ))]
    if let Some((_, mode, slot, nonce)) = guardian.as_ref() {
        let _ = writeln!(
            report,
            "{}_mode={}",
            if mode.is_writer() {
                "writer"
            } else {
                "guardian"
            },
            mode.as_str()
        );
        let _ = writeln!(
            report,
            "{}_nonce={}",
            if mode.is_writer() {
                "writer"
            } else {
                "guardian"
            },
            pcid::guardian_report::nonce_hex(nonce)
        );
        let _ = writeln!(
            report,
            "{}_slot={slot}",
            if mode.is_writer() {
                "writer"
            } else {
                "guardian"
            }
        );
    }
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
        #[cfg(not(feature = "vaio-cms-flash-qualify"))]
        {
            protection_status(boot, &mut config, &rom, &baseline, &mut report)
        }
        #[cfg(feature = "vaio-cms-flash-qualify")]
        unreachable!()
    } else if operation == "preflight" {
        #[cfg(not(feature = "vaio-cms-flash-qualify"))]
        {
            preflight(
                boot,
                &mut config,
                &rom,
                &baseline,
                &mut report,
                false,
                false,
                true,
            )
        }
        #[cfg(feature = "vaio-cms-flash-qualify")]
        unreachable!()
    } else if writer_operation(operation) {
        match operation {
            #[cfg(feature = "vaio-cms-flash-write")]
            "first-write" => first_write(boot, &mut config, &rom, &baseline, &mut report),
            #[cfg(any(
                feature = "vaio-cms-flash-rollback",
                feature = "vaio-cms-flash-qualify"
            ))]
            "rollback-guard" => rollback_guard(boot, &mut config, &rom, &baseline, &mut report),
            _ => unreachable!(),
        }
    } else {
        #[cfg(feature = "vaio-cms-flash-write")]
        return Err("writer binary has no fallback operation".into());
        #[cfg(not(feature = "vaio-cms-flash-write"))]
        probe(&mut config, &rom, &baseline, &mut report)
    };
    let final_values = config.a1_readbacks("final", &mut report);
    let final_exact = all(&final_values, INITIAL_ROMCTL) && rom.equals(&baseline);
    let writes = config.data_writes;
    let _ = writeln!(report, "pci_config_data_writes={writes}");
    let _ = writeln!(report, "final_safe={}", u8::from(final_exact));
    drop(config); // Put CF8 back before storage is allowed to start.

    #[cfg(any(
        feature = "vaio-cms-flash-write",
        feature = "vaio-cms-flash-rollback",
        feature = "vaio-cms-flash-qualify"
    ))]
    if let Some((channel, mode, _, nonce)) = guardian {
        let expected_confirmation = mode != pcid::guardian_report::Mode::WriterWithheld;
        if !final_exact
            || !matches!(&outcome, Outcome::Safe { confirmed, captures }
                if captures.is_empty() && *confirmed == expected_confirmation)
        {
            return Err("guardian or writer gate refused".into());
        }
        drop(rom);
        let _ = writeln!(report, "confirmed={}", u8::from(expected_confirmation));
        let frame = pcid::guardian_report::encode(mode, &nonce, report.as_bytes())
            .ok_or("invalid rollback report")?;
        sys::channel_write(channel, &frame, &[]).map_err(|_| "rollback report transfer")?;
        sys::close(channel).map_err(|_| "closing rollback report channel")?;
        return Ok(());
    }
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

fn writer_operation(operation: &str) -> bool {
    (cfg!(feature = "vaio-cms-flash-write") && operation == "first-write")
        || ((cfg!(feature = "vaio-cms-flash-rollback") || cfg!(feature = "vaio-cms-flash-qualify"))
            && operation == "rollback-guard")
}

pub fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("transmeta-romctl bootstrap");
    let _ = sys::close(handle);
    match run(&boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("transmeta-romctl: failed: {error}");
            if cfg!(feature = "vaio-cms-flash-write")
                || cfg!(feature = "vaio-cms-flash-rollback")
                || cfg!(feature = "vaio-cms-flash-qualify")
            {
                return 1;
            }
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
}
