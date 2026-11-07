//! Runs nvmed on RV64, where nothing else owns PCI: reports every function and bridge, and if there is an NVMe endpoint
//! starts nvmed and its clients as separate processes, serving nvmed the part of pcid's protocol it uses.
//! Its one function's configuration, command register writes only; physical DMA and polling, because this has no IOMMU
//! domains or vectors to offer. See user/nvmed/README.md.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{vec, vec::Vec};
use dross_abi::{rights, vm};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    owned::OwnedHandle,
    pci::Info,
    println, sys,
};
use nvmed::controller::CLASS;
use pcid::designware::Host;
use pcid::function::{Broker, COMMAND, COMMAND_MASTER, ConfigSpace, Ecam, claim_ecam, descriptor, enumerate, map, register_bar, stop_function, windows};
use rv_storage::probe::{pair, raw, spawn_image};
dross_rt::main!(main);

const NVMED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_NVMED"));
const CHECK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_NVME_CHECK"));
const FSD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_FSD"));
const FIXTURE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fixture.bin"));
const FIXTURE_BYTES: &str = env!("DROSS_RV_NVME_FIXTURE_BYTES");
/// What the check does, fixed when this is built. Only `read-only` may run on a disk whose contents matter.
const MODE: &str = env!("DROSS_RV_NVME_MODE");
/// The one real drive whose owner has said it may be erased: the Intel 600p in the Unmatched's M.2 slot.
const ERASABLE: u32 = 0xf1a5_8086;
/// `files-speed` peaks at 323 MiB: fsd's caches and write queue, and two copies of its 32 MiB file:
/// results/rv64-files-speed-20261106/speed-budget512.log.
const ACCOUNT_BYTES: u64 = 512 << 20;
const RUN_MS: u64 = 900_000;
const RECLAIM_MS: u64 = 5_000;
enum Config {
    Ecam(Ecam),
    Bridge(Host),
}

impl ConfigSpace for Config {
    fn read32(&mut self, bdf: u16, offset: u16) -> u32 {
        match self {
            Config::Ecam(ecam) => ecam.read32(bdf, offset),
            Config::Bridge(host) => host.read32(bdf, offset & !3).unwrap_or(u32::MAX),
        }
    }
    fn write32(&mut self, bdf: u16, offset: u16, value: u32) {
        match self {
            Config::Ecam(ecam) => ecam.write32(bdf, offset, value),
            Config::Bridge(host) => {
                let _ = host.write32(bdf, offset, value);
            }
        }
    }
    fn write16(&mut self, bdf: u16, offset: u16, value: u16) {
        match self {
            Config::Ecam(ecam) => ecam.write16(bdf, offset, value),
            Config::Bridge(host) => {
                let _ = host.write16(bdf, offset, value);
            }
        }
    }
    fn unassigned(&self) -> bool {
        matches!(self, Config::Ecam(_))
    }
}

fn claim(boot: &Bootstrap) -> Result<(&'static str, Config), &'static str> {
    match boot.value("platform") {
        Some("pci-ecam") => Ok(("pci-ecam", Config::Ecam(claim_ecam(boot).ok_or("no ECAM")?))),
        Some("fu740-pcie") => {
            let (dbi, dbi_bytes) = descriptor(boot, "dbi").ok_or("no DBI")?;
            let (config, config_bytes) = descriptor(boot, "config").ok_or("no config")?;
            let dbi = map(boot.handle("resource/dbi").ok_or("no DBI")?, dbi, dbi_bytes).map_err(|_| "mapping DBI")?;
            let mapped = map(boot.handle("resource/config").ok_or("no config")?, config, config_bytes).map_err(|_| "mapping config")?;
            // SAFETY: these mappings live until the system exits, and this is the only program using them.
            let host = unsafe { Host::claim(dbi, mapped, config) }.map_err(|_| "PCIe link down: run pci enum in U-Boot before booting")?;
            Ok(("fu740-pcie", Config::Bridge(host)))
        }
        _ => Err("no PCIe host"),
    }
}

fn fixture_memory() -> Result<OwnedHandle, Error> {
    let bytes = (FIXTURE.len() as u64).next_multiple_of(4096);
    // SAFETY: a new handle with one owner.
    let memory = unsafe { OwnedHandle::from_raw(sys::mem_create(bytes, 0)?) };
    let at = sys::vm_map(raw(&memory), 0, bytes, 0, vm::READ | vm::WRITE)?;
    // SAFETY: a fresh mapping of at least this many bytes.
    unsafe { core::ptr::copy_nonoverlapping(FIXTURE.as_ptr(), at as *mut u8, FIXTURE.len()) };
    sys::vm_unmap(at, bytes)?;
    Ok(memory)
}

struct Child {
    name: &'static str,
    process: OwnedHandle,
    exit: Option<i64>,
}

fn account(system: Handle) -> Result<OwnedHandle, Error> {
    // SAFETY: a new handle with one owner.
    Ok(unsafe { OwnedHandle::from_raw(sys::account_create(system, ACCOUNT_BYTES)?) })
}

/// Starts the programs for `MODE`. The PCI end this keeps, and what to wait for.
fn launch(boot: &Bootstrap, account: Handle, writable: bool) -> Result<(OwnedHandle, Vec<Child>), Error> {
    let (pci_ours, pci_theirs) = pair()?;
    let (block_driver, block_client) = pair()?;
    let (report, done) = pair()?;
    let authority = boot.handle("resource/dma-physical").ok_or(Error::NotFound)?;
    // SAFETY: a new handle with one owner, passed on.
    let authority = unsafe { OwnedHandle::from_raw(sys::dup(authority, rights::READ | rights::WRITE | rights::DUPLICATE | rights::TRANSFER)?) };
    let write_value = [("writable", "1")];
    let values: &[(&str, &str)] = if writable { &write_value } else { &[] };
    let mut children = Vec::new();
    let handles = vec![("pci", pci_theirs), ("block", block_driver), ("report", report), ("resource/dma-physical", authority)];
    children.push(Child { name: "nvmed", process: spawn_image(account, NVMED, "nvmed", handles, values)?, exit: None });
    let mode = [("mode", MODE), ("fixture-bytes", FIXTURE_BYTES)];
    if matches!(MODE, "files" | "files-fail" | "files-speed") {
        let (files, directory) = pair()?;
        let (stop, service) = pair()?;
        let handles = vec![("block", block_client), ("files", directory), ("service", service)];
        children.push(Child { name: "fsd", process: spawn_image(account, FSD, "fsd", handles, values)?, exit: None });
        let handles = vec![("files", files), ("stop", stop), ("done", done)];
        children.push(Child { name: "nvme-check", process: spawn_image(account, CHECK, "nvme-check", handles, &mode)?, exit: None });
    } else {
        let mut handles = vec![("block", block_client), ("done", done)];
        if MODE == "install" {
            handles.push(("fixture", fixture_memory()?));
        }
        children.push(Child { name: "nvme-check", process: spawn_image(account, CHECK, "nvme-check", handles, &mode)?, exit: None });
    }
    Ok((pci_ours, children))
}

fn run(boot: &Bootstrap, system: Option<Handle>) -> i32 {
    let (platform, mut config) = match claim(boot) {
        Ok(claimed) => claimed,
        Err(why) => {
            println!("rv-nvme: {why} FAIL");
            return 1;
        }
    };
    let found = enumerate(&mut config, CLASS, "rv-nvme");
    let Some(bdf) = found else {
        println!("rv-nvme: no NVMe endpoint; PCI report PASS");
        return 0;
    };
    let writable = MODE != "read-only";
    let id = config.read32(bdf, 0);
    if platform == "fu740-pcie" {
        // What fails on request only fails in QEMU, and nothing else on a real bus may be written.
        if matches!(MODE, "block" | "hang" | "files-fail") {
            println!("rv-nvme: mode {MODE} needs QEMU's failure injection; refused FAIL");
            return 1;
        }
        if writable && id != ERASABLE {
            println!("rv-nvme: mode {MODE} would write to {:08x}, which nobody has said may be erased; refused FAIL", id);
            return 1;
        }
    }
    let Some(system) = system else {
        println!("rv-nvme: no system resource FAIL");
        return 1;
    };
    let windows = windows(boot);
    let (bar, resource) = match register_bar(&mut config, bdf, &windows) {
        Ok(found) => found,
        Err(why) => {
            println!("rv-nvme: {why} FAIL");
            return 1;
        }
    };
    println!("rv-nvme: NVMe endpoint {:02x}:{:02x}.{} registers {:#x}, {} KiB", bdf >> 8, bdf >> 3 & 31, bdf & 7, bar.phys, bar.size >> 10);
    let mut info = Info { bdf, vendor: id as u16, device: (id >> 16) as u16, class: CLASS, bars: Default::default() };
    info.bars[0] = bar;
    let mut broker = Broker { config, bdf, class: CLASS, info, resource };
    let Ok(account) = account(system) else {
        println!("rv-nvme: account FAIL");
        return 1;
    };
    let account_raw = raw(&account);
    let (pci_channel, mut children) = match launch(boot, account_raw, writable) {
        Ok(launched) => launched,
        Err(error) => {
            println!("rv-nvme: starting programs: {error:?} FAIL");
            stop_function(&mut broker.config, bdf);
            return 1;
        }
    };
    let wake = sys::notify_create().expect("notification");
    sys::channel_bind(raw(&pci_channel), wake, 1).expect("PCI channel");
    let deadline = sys::after_ms(RUN_MS);
    let mut serving = true;
    let mut timed_out = false;
    while children.iter().any(|child| child.exit.is_none()) {
        serving = serving && broker.serve(raw(&pci_channel));
        for child in children.iter_mut().filter(|child| child.exit.is_none()) {
            if let Ok(code) = sys::process_wait(raw(&child.process), 0) {
                println!("rv-nvme: {} exited with {code}", child.name);
                child.exit = Some(code);
            }
        }
        if sys::clock() >= deadline {
            println!("rv-nvme: the check's deadline passed");
            timed_out = true;
            break;
        }
        let _ = sys::notify_wait(wake, sys::after_ms(5));
    }
    // Whatever happened to nvmed, nothing masters the bus once this is done.
    let master_was_on = broker.config.read32(bdf, COMMAND) & COMMAND_MASTER != 0;
    stop_function(&mut broker.config, bdf);
    let master_off = broker.config.read32(bdf, COMMAND) & COMMAND_MASTER == 0;
    // A filesystem that can't write may not mount, and a stuck controller can't stop cleanly: nvme-check judges those.
    let may_fail = |child: &Child| child.name == "fsd" && MODE == "files-fail" || child.name == "nvmed" && MODE == "hang";
    let exits_good = children.iter().all(|child| child.exit == Some(0) || may_fail(child) && child.exit.is_some());
    if timed_out {
        // A driver still running holds its pinned memory, so the account can't empty. The kernel keeps it until reboot.
        println!("rv-nvme: FAIL");
        return 1;
    }
    drop(children);
    let until = sys::after_ms(RECLAIM_MS);
    let charge = loop {
        let charge = sys::account_info(account_raw).map_or(u64::MAX, |info| info[0]);
        if charge == 0 || sys::clock() >= until {
            break charge;
        }
        let _ = sys::notify_wait(wake, sys::after_ms(5));
    };
    let passed = exits_good && master_off && !master_was_on && charge == 0;
    println!(
        "rv-nvme: {MODE}: programs {}, bus master {}, child account charge {charge} {}",
        if exits_good { "exited well" } else { "failed" },
        if master_was_on { "left on" } else { "off" },
        if passed { "PASS" } else { "FAIL" }
    );
    if passed { 0 } else { 1 }
}

fn main(handle: Handle) -> i32 {
    let (boot, system) = rv_storage::platform::read(handle).expect("rv-nvme bootstrap");
    let code = run(&boot, system);
    rv_storage::platform::finish(boot, handle, system, code)
}
