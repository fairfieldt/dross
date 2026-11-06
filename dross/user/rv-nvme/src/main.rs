//! Runs nvmed on RV64, where nothing else owns PCI: reports every function and bridge, and if there is an NVMe endpoint
//! starts nvmed and its clients as separate processes, serving nvmed the part of pcid's protocol it uses.
//! Its one function's configuration, command register writes only; physical DMA and polling, because this has no IOMMU
//! domains or vectors to offer. See user/nvmed/README.md.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, vec, vec::Vec};
use dross_abi::{rights, vm};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    owned::OwnedHandle,
    pci::{self, Bar, Info, Request, op},
    println, sys,
};
use nvmed::controller::CLASS;
use pcid::designware::{self, Host};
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
const ACCOUNT_BYTES: u64 = 256 << 20;
const RUN_MS: u64 = 900_000;
const RECLAIM_MS: u64 = 5_000;
const COMMAND: u16 = 4;
/// Memory, bus master and INTx disable: all a driver may change in the command register.
const COMMAND_DRIVER_BITS: u32 = 1 << 1 | 1 << 2 | 1 << 10;
const COMMAND_MASTER: u32 = 1 << 2;

enum Config {
    Ecam(u64, u64),
    Bridge(Host),
}

impl Config {
    fn read32(&mut self, bdf: u16, offset: u16) -> u32 {
        match self {
            Config::Ecam(base, bytes) => {
                let at = (bdf as u64) << 12 | offset as u64 & !3;
                if at >= *bytes {
                    return u32::MAX;
                }
                designware::fence();
                // SAFETY: inside the mapped configuration space.
                let value = unsafe { ((*base + at) as *const u32).read_volatile() };
                designware::fence();
                value
            }
            Config::Bridge(host) => host.read32(bdf, offset & !3).unwrap_or(u32::MAX),
        }
    }
    fn write32(&mut self, bdf: u16, offset: u16, value: u32) {
        match self {
            Config::Ecam(..) => self.ecam_write(bdf, offset, 4, value),
            Config::Bridge(host) => {
                let _ = host.write32(bdf, offset, value);
            }
        }
    }
    fn write16(&mut self, bdf: u16, offset: u16, value: u16) {
        match self {
            Config::Ecam(..) => self.ecam_write(bdf, offset, 2, value as u32),
            Config::Bridge(host) => {
                let _ = host.write16(bdf, offset, value);
            }
        }
    }
    fn ecam_write(&mut self, bdf: u16, offset: u16, width: u8, value: u32) {
        let Config::Ecam(base, bytes) = self else { unreachable!() };
        let at = (bdf as u64) << 12 | offset as u64;
        if at < *bytes {
            designware::fence();
            // SAFETY: inside the mapped configuration space, and aligned by the callers here.
            unsafe { pcid::ecam::write(*base + at, width, value) };
            designware::fence();
        }
    }
}

fn map(resource: Handle, physical: u64, bytes: u64) -> Result<u64, Error> {
    let memory = sys::mem_physical(resource, physical, bytes)?;
    sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE)
}

fn descriptor(boot: &Bootstrap, key: &str) -> Option<(u64, u64)> {
    let mut words = boot.value(key)?.split_whitespace().map(|word| u64::from_str_radix(word.strip_prefix("0x")?, 16).ok());
    Some((words.next()??, words.next()??))
}

fn claim(boot: &Bootstrap) -> Result<(&'static str, Config), &'static str> {
    match boot.value("platform") {
        Some("pci-ecam") => {
            let (base, bytes) = descriptor(boot, "ecam").ok_or("no ECAM")?;
            let mapped = map(boot.handle("resource/ecam").ok_or("no ECAM")?, base, bytes).map_err(|_| "mapping ECAM")?;
            Ok(("pci-ecam", Config::Ecam(mapped, bytes)))
        }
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

/// Walks what firmware has numbered, reporting everything. The first NVMe endpoint's BDF.
fn enumerate(config: &mut Config) -> Option<u16> {
    let mut found = None;
    let mut buses = [false; 256];
    buses[0] = true;
    for bus in 0..256u16 {
        if !buses[bus as usize] {
            continue;
        }
        for device in 0..32u16 {
            for function in 0..8u16 {
                let bdf = bus << 8 | device << 3 | function;
                let id = config.read32(bdf, 0);
                if id & 0xffff == 0xffff {
                    if function == 0 {
                        break;
                    }
                    continue;
                }
                let class = config.read32(bdf, 8) >> 8;
                let multifunction = config.read32(bdf, 12) >> 16 & 0x80 != 0;
                println!("rv-nvme: PCI {:02x}:{:02x}.{function} {:04x}:{:04x} class {class:06x}", bus, device, id & 0xffff, id >> 16);
                if class >> 8 == 0x0604 {
                    let routing = config.read32(bdf, 0x18);
                    let (secondary, subordinate) = ((routing >> 8 & 0xff) as usize, (routing >> 16 & 0xff) as usize);
                    if let Some(port) = pcid::port::read(|at| config.read32(bdf, at)) {
                        println!("rv-nvme: PCI {:02x}:{:02x}.{function} {port}, to bus {secondary:02x}", bus, device);
                    }
                    if secondary > bus as usize && secondary <= subordinate {
                        buses[secondary] = true;
                    }
                }
                if class == CLASS && found.is_none() {
                    found = Some(bdf);
                    if let Some(port) = pcid::port::read(|at| config.read32(bdf, at)) {
                        println!("rv-nvme: PCI {:02x}:{:02x}.{function} {port}", bus, device);
                    }
                }
                if function == 0 && !multifunction {
                    break;
                }
            }
        }
    }
    found
}

struct Window {
    bus: u64,
    cpu: u64,
    bytes: u64,
    resource: Handle,
}

fn windows(boot: &Bootstrap) -> Vec<Window> {
    let count = boot.value_u64("windows").unwrap_or(0);
    (0..count)
        .filter_map(|index| {
            let (cpu, bytes) = descriptor(boot, &format!("window/{index}"))?;
            let bus = boot.value_u64(&format!("bus-window/{index}"))?;
            let resource = boot.handle(&format!("resource/window/{index}"))?;
            Some(Window { bus, cpu, bytes, resource })
        })
        .collect()
}

/// BAR 0's place and size, with decoding off from here until the driver turns it on. Only QEMU leaves it unassigned;
/// otherwise firmware has placed it. The window it's in and the CPU address.
fn register_bar(config: &mut Config, bdf: u16, windows: &[Window]) -> Result<(Bar, Handle), &'static str> {
    let command = config.read32(bdf, COMMAND) & 0xffff;
    config.write16(bdf, COMMAND, (command & !0x7) as u16);
    let low = config.read32(bdf, 0x10);
    if low & 1 != 0 {
        return Err("BAR 0 is not memory");
    }
    let wide = low & 6 == 4;
    let high = if wide { config.read32(bdf, 0x14) } else { 0 };
    config.write32(bdf, 0x10, u32::MAX);
    if wide {
        config.write32(bdf, 0x14, u32::MAX);
    }
    let size_low = config.read32(bdf, 0x10) & !0xf;
    let size_high = if wide { config.read32(bdf, 0x14) } else { u32::MAX };
    let size = (!((size_high as u64) << 32 | size_low as u64)).wrapping_add(1);
    let mut bus = (high as u64) << 32 | (low & !0xf) as u64;
    if bus == 0 && matches!(config, Config::Ecam(..)) {
        let window = windows.iter().find(|window| window.bytes >= size).ok_or("no window for BAR 0")?;
        bus = window.bus;
    }
    config.write32(bdf, 0x10, bus as u32 | low & 0xf);
    if wide {
        config.write32(bdf, 0x14, (bus >> 32) as u32);
    }
    if bus == 0 || size == 0 || !size.is_power_of_two() {
        return Err("BAR 0 unassigned");
    }
    let (cpu, resource) = windows
        .iter()
        .find_map(|window| Some((designware::translate(window.bus, window.cpu, window.bytes, bus, size)?, window.resource)))
        .ok_or("BAR 0 outside the delegated windows")?;
    Ok((Bar { phys: cpu, size, flags: if wide { Bar::MEM64 } else { 0 } }, resource))
}

/// The part of pcid's protocol nvmed uses, for one function.
struct Broker<'a> {
    config: &'a mut Config,
    bdf: u16,
    info: Info,
    resource: Handle,
}

impl Broker<'_> {
    fn answer(&mut self, request: Request) -> (Result<u64, Error>, Vec<u8>, Option<Handle>) {
        let own = request.bdf == self.bdf as u32;
        let width = request.b;
        let aligned = [1, 2, 4].contains(&width) && request.a.is_multiple_of(width) && request.a + width <= 4096;
        match request.op {
            op::FIND if request.a == 1 << 63 | CLASS as u64 => (Ok(self.bdf as u64), Vec::new(), None),
            op::OPEN if own => (Ok(0), self.info.encode(), None),
            op::CONFIG_READ if own && aligned => {
                let word = self.config.read32(self.bdf, request.a as u16 & !3);
                let value = word >> ((request.a & 3) * 8);
                let mask = if width == 4 { u32::MAX } else { (1 << (width * 8)) - 1 };
                (Ok((value & mask) as u64), Vec::new(), None)
            }
            op::CONFIG_WRITE if own && request.a == COMMAND as u64 && width == 2 => {
                let current = self.config.read32(self.bdf, COMMAND) & 0xffff;
                let value = current & !COMMAND_DRIVER_BITS | request.c as u32 & COMMAND_DRIVER_BITS;
                self.config.write16(self.bdf, COMMAND, value as u16);
                (Ok(0), Vec::new(), None)
            }
            op::MAP_BAR if own && request.a == 0 => match sys::mem_physical(self.resource, self.info.bars[0].phys, self.info.bars[0].size) {
                Ok(memory) => (Ok(0), Vec::new(), Some(memory)),
                Err(error) => (Err(error), Vec::new(), None),
            },
            // No IOMMU domain and no vector: nvmed goes on with explicit physical DMA and polling.
            op::DOMAIN | op::MSI | op::DISABLE_IRQS if own => (Err(Error::NotFound), Vec::new(), None),
            _ => (Err(Error::AccessDenied), Vec::new(), None),
        }
    }

    /// Answers everything waiting. False once the driver can't be answered, or has gone.
    fn serve(&mut self, channel: Handle) -> bool {
        let mut bytes = [0u8; 64];
        let mut handles = [Handle(0); 2];
        loop {
            let (length, attached) = match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                Ok(read) => read,
                Err(Error::ShouldWait | Error::TimedOut) => return true,
                Err(_) => return false,
            };
            for &handle in &handles[..attached] {
                let _ = sys::close(handle);
            }
            let Some(request) = Request::decode(&bytes[..length]) else {
                return false;
            };
            let (status, payload, handle) = self.answer(request);
            let reply = pci::reply(status, &payload);
            if sys::channel_write(channel, &reply, handle.as_slice()).is_err() {
                return false;
            }
        }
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
    let found = enumerate(&mut config);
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
    let mut broker = Broker { config: &mut config, bdf, info, resource };
    let Ok(account) = account(system) else {
        println!("rv-nvme: account FAIL");
        return 1;
    };
    let account_raw = raw(&account);
    let (pci_channel, mut children) = match launch(boot, account_raw, writable) {
        Ok(launched) => launched,
        Err(error) => {
            println!("rv-nvme: starting programs: {error:?} FAIL");
            stop_function(broker.config, bdf);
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
    let master_was_on = config.read32(bdf, COMMAND) & COMMAND_MASTER != 0;
    stop_function(&mut config, bdf);
    let master_off = config.read32(bdf, COMMAND) & COMMAND_MASTER == 0;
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

fn stop_function(config: &mut Config, bdf: u16) {
    let command = config.read32(bdf, COMMAND) & 0xffff;
    config.write16(bdf, COMMAND, (command & !COMMAND_DRIVER_BITS) as u16);
}

fn main(handle: Handle) -> i32 {
    let (boot, system) = rv_storage::platform::read(handle).expect("rv-nvme bootstrap");
    let code = run(&boot, system);
    rv_storage::platform::finish(boot, handle, system, code)
}
