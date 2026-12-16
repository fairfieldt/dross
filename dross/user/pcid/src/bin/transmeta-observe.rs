//! Read-only evidence for the C1MSX's Transmeta recovery, ROM-bank and SDRAM-aliasing avenues.
//!
//! This deliberately does not start pcid: opening the host bridge through pcid would make pcid quiesce its command
//! register when this process exits. The only output to PCI configuration mechanism 1 is the address selector at
//! 0xcf8; the selected configuration data port is never written. Physical ROM mappings are read-only.
#![no_std]
#![no_main]
extern crate alloc;

dross_rt::main!(main);

#[cfg(not(target_arch = "x86"))]
fn main(_: dross_rt::Handle) -> i32 {
    dross_rt::println!("transmeta-observe: for the 32-bit PC only");
    1
}

#[cfg(target_arch = "x86")]
use tool::main;
#[cfg(target_arch = "x86")]
mod tool {
use alloc::{format, string::String, vec::Vec};
use core::fmt::Write;
use dross_rt::{
    Handle,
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

const CONFIG_ADDRESS: u16 = 0;
const CONFIG_DATA: u16 = 4;
const CONFIG_BYTES: usize = 256;
const TRANSMETA_VENDOR: u16 = 0x1279;
const TRANSMETA_DEVICES: [u16; 3] = [0x0395, 0x0396, 0x0397];
const SYSTEM_ROM: u64 = 0xfff8_0000;
const SYSTEM_ROM_BYTES: usize = 512 << 10;
const LEGACY_ROM: u64 = 0x000f_0000;
const LEGACY_ROM_BYTES: usize = 64 << 10;
const REPORT_NAME: &str = "transmeta-observe-20261213.txt";
const SYSTEM_ROM_NAME: &str = "transmeta-system-rom-20261213.bin";
const LEGACY_ROM_NAME: &str = "transmeta-legacy-rom-20261213.bin";

fn deadline() -> Deadline {
    Deadline::from_now(Duration::from_secs(120))
}

struct Config {
    ports: Ports,
    saved_address: u32,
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
        })
    }

    fn read32(&self, function: u8, offset: usize) -> u32 {
        let address = 0x8000_0000 | u32::from(function) << 8 | offset as u32 & !3;
        self.ports.write32(CONFIG_ADDRESS, address);
        self.ports.read32(CONFIG_DATA)
    }

    fn read_function(&self, function: u8) -> [u8; CONFIG_BYTES] {
        let mut bytes = [0u8; CONFIG_BYTES];
        for offset in (0..CONFIG_BYTES).step_by(4) {
            bytes[offset..offset + 4].copy_from_slice(&self.read32(function, offset).to_le_bytes());
        }
        bytes
    }
}

impl Drop for Config {
    fn drop(&mut self) {
        self.ports.write32(CONFIG_ADDRESS, self.saved_address);
    }
}

#[derive(Clone, Copy)]
struct Cpuid {
    eax: u32,
    ebx: u32,
    ecx: u32,
    edx: u32,
}

fn cpuid(leaf: u32) -> Cpuid {
    // CPUID is an unprivileged architectural query. Unsupported leaves cannot modify machine state.
    let value = core::arch::x86::__cpuid_count(leaf, 0);
    Cpuid {
        eax: value.eax,
        ebx: value.ebx,
        ecx: value.ecx,
        edx: value.edx,
    }
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn hex_line(out: &mut String, name: &str, bytes: &[u8]) {
    let _ = write!(out, "{name}=");
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out.push('\n');
}

fn config_report(out: &mut String, function: usize, bytes: &[u8; CONFIG_BYTES]) {
    let _ = writeln!(out, "function{function}_vendor={:#06x}", le16(bytes, 0));
    let _ = writeln!(out, "function{function}_device={:#06x}", le16(bytes, 2));
    let _ = writeln!(out, "function{function}_command={:#06x}", le16(bytes, 4));
    let _ = writeln!(out, "function{function}_status={:#06x}", le16(bytes, 6));
    for (line, piece) in bytes.chunks(16).enumerate() {
        hex_line(out, &format!("function{function}_{:02x}", line * 16), piece);
    }
}

fn read_physical(
    boot: &Bootstrap,
    key: &str,
    physical: u64,
    bytes: usize,
) -> Result<Vec<u8>, String> {
    let grant = boot
        .handle(key)
        .ok_or_else(|| format!("no `{key}` physical grant"))?;
    let memory = sys::mem_physical(grant, physical, bytes as u64)
        .map_err(|error| format!("making {physical:#010x}+{bytes:#x} memory: {error:?}"))?;
    let mapped = match sys::vm_map(memory, 0, bytes as u64, 0, vm::READ) {
        Ok(mapped) => mapped,
        Err(error) => {
            let _ = sys::close(memory);
            return Err(format!(
                "mapping {physical:#010x}+{bytes:#x} read-only: {error:?}"
            ));
        }
    };
    // SAFETY: the kernel accepted an exactly sized read-only mapping backed by the delegated physical range.
    let copy = unsafe { core::slice::from_raw_parts(mapped as *const u8, bytes) }.to_vec();
    let unmapped = sys::vm_unmap(mapped, bytes as u64);
    let _ = sys::close(memory);
    unmapped.map_err(|error| format!("unmapping {physical:#010x}+{bytes:#x}: {error:?}"))?;
    Ok(copy)
}

fn statistics(out: &mut String, name: &str, bytes: &[u8]) {
    let (zero, ff, fnv1a) = bytes.iter().fold(
        (0usize, 0usize, 0x811c_9dc5u32),
        |(zero, ff, hash), byte| {
            (
                zero + usize::from(*byte == 0),
                ff + usize::from(*byte == 0xff),
                (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193),
            )
        },
    );
    let _ = writeln!(out, "{name}_bytes={}", bytes.len());
    let _ = writeln!(out, "{name}_zero={zero}");
    let _ = writeln!(out, "{name}_ff={ff}");
    let _ = writeln!(out, "{name}_fnv1a={fnv1a:08x}");
    hex_line(
        out,
        &format!("{name}_first16"),
        &bytes[..bytes.len().min(16)],
    );
    hex_line(
        out,
        &format!("{name}_last16"),
        &bytes[bytes.len().saturating_sub(16)..],
    );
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

fn run(boot: &Bootstrap) -> Result<(), String> {
    let mut report =
        String::from("transmeta_observe=1\nwrites_to_pci_config_data=0\nflash_commands=0\n");

    let mut leaves = [Cpuid {
        eax: 0,
        ebx: 0,
        ecx: 0,
        edx: 0,
    }; 8];
    for (index, leaf) in leaves.iter_mut().enumerate() {
        *leaf = cpuid(0x8086_0000 + index as u32);
        let _ = writeln!(
            report,
            "cpuid_8086000{index}={:08x},{:08x},{:08x},{:08x}",
            leaf.eax, leaf.ebx, leaf.ecx, leaf.edx
        );
    }
    let _ = writeln!(
        report,
        "recovery_active={}",
        u8::from(leaves[1].edx & 1 != 0)
    );

    let config = Config::claim(boot)?;
    let functions = [
        config.read_function(0),
        config.read_function(1),
        config.read_function(2),
    ];
    drop(config); // Restore CF8 before doing anything else.
    for (function, bytes) in functions.iter().enumerate() {
        config_report(&mut report, function, bytes);
        let expected =
            le16(bytes, 0) == TRANSMETA_VENDOR && le16(bytes, 2) == TRANSMETA_DEVICES[function];
        let _ = writeln!(
            report,
            "function{function}_identity_expected={}",
            u8::from(expected)
        );
    }
    let host = &functions[0];
    let memory = &functions[1];
    let _ = writeln!(report, "host_tom={:#06x}", le16(host, 0x4a));
    let _ = writeln!(report, "host_smram={:#04x}", host[0x72]);
    let _ = writeln!(report, "host_extended_smram={:#04x}", host[0x73]);
    let _ = writeln!(report, "host_lock={:#04x}", host[0xa0]);
    let _ = writeln!(report, "host_a1={:#04x}", host[0xa1]);
    let _ = writeln!(report, "host_oemopt={:#010x}", le32(host, 0xa4));
    let _ = writeln!(report, "memory_control={:#010x}", le32(memory, 0x40));
    let _ = writeln!(report, "bank0_geometry1={:#010x}", le32(memory, 0x60));
    let _ = writeln!(report, "bank0_geometry2={:#010x}", le32(memory, 0x64));
    let _ = writeln!(report, "bank0_error={:#010x}", le32(memory, 0xa8));
    let _ = writeln!(report, "bank1_geometry1={:#010x}", le32(memory, 0xb0));
    let _ = writeln!(report, "bank1_geometry2={:#010x}", le32(memory, 0xb4));
    let _ = writeln!(report, "bank1_error={:#010x}", le32(memory, 0xf8));

    let system_rom = read_physical(boot, "system-rom", SYSTEM_ROM, SYSTEM_ROM_BYTES);
    let legacy_rom = read_physical(boot, "legacy-rom", LEGACY_ROM, LEGACY_ROM_BYTES);
    match &system_rom {
        Ok(bytes) => statistics(&mut report, "system_rom", bytes),
        Err(error) => {
            let _ = writeln!(report, "system_rom_error={error}");
        }
    }
    match &legacy_rom {
        Ok(bytes) => statistics(&mut report, "legacy_rom", bytes),
        Err(error) => {
            let _ = writeln!(report, "legacy_rom_error={error}");
        }
    }
    if let (Ok(system), Ok(legacy)) = (&system_rom, &legacy_rom) {
        let top = &system[SYSTEM_ROM_BYTES - LEGACY_ROM_BYTES..];
        let mismatch = top.iter().zip(legacy).filter(|(a, b)| a != b).count();
        let _ = writeln!(report, "legacy_vs_system_top_mismatch={mismatch}");
    }

    let mut files = Directory::from_bootstrap(boot, "files").ok_or("no `files` directory")?;
    write_and_check(&mut files, REPORT_NAME, report.as_bytes())?;
    if let Ok(bytes) = &system_rom {
        write_and_check(&mut files, SYSTEM_ROM_NAME, bytes)?;
    }
    if let Ok(bytes) = &legacy_rom {
        write_and_check(&mut files, LEGACY_ROM_NAME, bytes)?;
    }
    println!(
        "transmeta-observe: saved read-only recovery, PCI and ROM evidence; no PCI data or flash write"
    );
    Ok(())
}

pub fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("transmeta-observe bootstrap");
    let _ = sys::close(handle);
    match run(&boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("transmeta-observe: failed: {error}");
            1
        }
    }
}
}
