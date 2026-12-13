//! pcid on a host with no IOMMU: the FU740's DesignWare host on the Unmatched, QEMU virt's ECAM, or a PC that has only
//! configuration ports and wired interrupt lines (pc.rs). The kernel describes the host to init (`platform fu740-pcie`,
//! `pci-ecam` or `pc`, the config grants, the memory windows, the MSI receiver's PLIC source and physical DMA), and init
//! hands that here. Each client opens functions as on x86_64, with the same protocol, and gets their configuration
//! (filtered as pcid filters it), every memory BAR, on a PC every I/O BAR, and an interrupt: an MSI-X vector routed
//! through the host's receiver, or on a PC the wired line the function's pin is on. There are no domains, and drivers
//! use physical DMA, which init grants them itself. When a client goes, or init releases a run that ended, its functions
//! stop mastering the bus and their interrupts are turned off before another run can open them.
use alloc::{format, string::String, vec::Vec};
use dross_abi::Error;
use dross_rt::bootstrap::Bootstrap;
use dross_rt::pci::{self, Bar, Info, Request, op};
use dross_rt::{FOREVER, Handle, println, sys};
use dross_rt::protocol::vaio_sleep::{Gate, Op, Status};
use pcid::pc_sleep::{Expected, Fault, Snapshot};
use pcid::designware;
use pcid::fu740::Bus;
use pcid::function::{Broker, ConfigSpace, Window, size_bars, windows};

struct Function {
    info: Info,
    /// The host window each BAR is in, as a physical-memory grant.
    resources: [Handle; 6],
    /// The expansion ROM: CPU address, size and window.
    rom: Option<(u64, u64, Handle)>,
    owner: Option<usize>,
    broker: Option<Broker<Bus>>,
}

/// Every function on the buses firmware (or the assignment above) numbered, with its BARs as CPU addresses.
fn enumerate(bus: &mut Bus, windows: &[Window]) -> Vec<Function> {
    let mut functions = Vec::new();
    let mut buses = [false; 256];
    buses[0] = true;
    for number in 0..256u16 {
        if !buses[number as usize] {
            continue;
        }
        for device in 0..32u16 {
            for function in 0..8u16 {
                let bdf = number << 8 | device << 3 | function;
                let id = bus.read32(bdf, 0);
                if id & 0xffff == 0xffff {
                    if function == 0 {
                        break;
                    }
                    continue;
                }
                let class = bus.read32(bdf, 8) >> 8;
                let header = (bus.read32(bdf, 12) >> 16 & 0xff) as u8;
                let mut bars = [Bar::default(); 6];
                let mut resources = [Handle(0); 6];
                let mut rom = None;
                if header & 0x7f == 0 {
                    // The ROM's size, with decoding off as for the BARs: what it reads back with all address bits set.
                    let assigned = bus.read32(bdf, 0x30);
                    bus.write32(bdf, 0x30, !1);
                    let mask = bus.read32(bdf, 0x30) & !0x7ff;
                    bus.write32(bdf, 0x30, assigned);
                    let (address, bytes) = ((assigned & !0x7ff) as u64, (!mask as u64 & 0xffff_ffff) + 1);
                    if mask != 0 && address != 0 {
                        rom = windows.iter().find_map(|w| Some((designware::translate(w.bus, w.cpu, w.bytes, address, bytes)?, bytes, w.resource)));
                    }
                    for (i, bar) in size_bars(bus, bdf).into_iter().enumerate() {
                        if bar.size == 0 {
                            continue;
                        }
                        if bar.flags & Bar::IO != 0 {
                            // Ports, where the host has I/O space, wherever its firmware put them.
                            match bus.io_space() {
                                Some(resource) if bar.phys != 0 && bar.phys + bar.size <= 0x1_0000 => {
                                    bars[i] = bar;
                                    resources[i] = resource;
                                }
                                Some(_) => println!("pcid: {} BAR {i} has no I/O ports assigned", pci::bdf_string(bdf)),
                                None => {}
                            }
                            continue;
                        }
                        if bar.phys == 0 {
                            println!("pcid: {} BAR {i} ({:#x} bytes) has no address assigned", pci::bdf_string(bdf), bar.size);
                            continue;
                        }
                        match windows.iter().find_map(|w| Some((designware::translate(w.bus, w.cpu, w.bytes, bar.phys, bar.size)?, w.resource))) {
                            Some((cpu, resource)) => {
                                bars[i] = Bar { phys: cpu, ..bar };
                                resources[i] = resource;
                            }
                            None => println!("pcid: {} BAR {i} {:#x}+{:#x} is outside the host's windows", pci::bdf_string(bdf), bar.phys, bar.size),
                        }
                    }
                } else if class >> 8 == 0x0604 {
                    let routing = bus.read32(bdf, 0x18);
                    let (secondary, subordinate) = ((routing >> 8 & 0xff) as u16, (routing >> 16 & 0xff) as u16);
                    if let Some(port) = pcid::port::read(|at| bus.read32(bdf, at)) {
                        println!("pcid: {} {port}, to bus {secondary:02x}", pci::bdf_string(bdf));
                    }
                    if secondary > number && secondary <= subordinate {
                        buses[secondary as usize] = true;
                    }
                }
                let info = Info { bdf, vendor: id as u16, device: (id >> 16) as u16, class, bars };
                functions.push(Function { info, resources, rom, owner: None, broker: None });
                if function == 0 && header & 0x80 == 0 {
                    break;
                }
            }
        }
    }
    functions
}

struct Pcid {
    bus: Bus,
    functions: Vec<Function>,
    /// The client init marked as the firmware's (`%pci=firmware`, the ACPI service): its AML reads and writes any
    /// function's registers through here, as pcid owns the configuration ports.
    firmware: Option<usize>,
    /// The firmware's reads and writes so far, and its writes refused.
    firmware_reads: u64,
    firmware_writes: u64,
    firmware_refused: u64,
    participants: u64,
    parked: Option<Snapshot>,
    owner_lost: bool,
}

/// How many of the firmware's writes are logged one by one: AML writes configuration rarely, and on a machine being
/// brought up each is worth seeing.
const FIRMWARE_WRITES_LOGGED: u64 = 32;

/// The bridges between the root and `bdf`, nearest the root first.
fn ancestors(functions: &[Function], bus: &mut Bus, bdf: u16) -> Vec<u16> {
    let mut found: Vec<(u16, u32)> = functions.iter().filter(|f| f.info.class >> 8 == 0x0604).filter_map(|f| {
        let routing = bus.read32(f.info.bdf, 0x18);
        let (secondary, subordinate) = (routing >> 8 & 0xff, routing >> 16 & 0xff);
        ((secondary..=subordinate).contains(&((bdf >> 8) as u32))).then_some((f.info.bdf, secondary))
    }).collect();
    found.sort_by_key(|&(_, secondary)| secondary);
    found.into_iter().map(|(bridge, _)| bridge).collect()
}

impl Pcid {
    // Not a driver takeover. On the identified Sony the one pre-client call
    // can relinquish firmware's unused permission. Every S3 phase is read-only
    // w.r.t. this endpoint and rejects a changed engine/permission.
    fn unused_lan(&mut self, phase: pcid::pc_sleep::rtl8139::Phase) -> Result<(), Fault> {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        if let Bus::Pc(host) = &mut self.bus {
            use pcid::pc_sleep::rtl8139::{BDF, examine};
            let Some(f) = self.functions.iter().find(|f| f.info.bdf == BDF
                && f.info.vendor == 0x10ec && f.info.device == 0x8139) else { return Ok(()) };
            if !self.functions.iter().any(|f| f.info.bdf == 0 && f.info.vendor == 0x1279 && f.info.device == 0x0395) {
                return Ok(()); // in particular, not the vaio-vm's emulated NIC
            }
            let resource = f.resources[0];
            return examine(host, &f.info, f.owner.is_some() || f.broker.is_some(), phase,
                |base, count| dross_rt::port::Ports::claim(resource, base, count).map_err(|_| "RTL ports denied"),
                |tcr, s| println!("pcid: 00:0b.0 RTL TCR={tcr:08x} DMA sample {s:x?}")).map_err(|why| Fault(BDF, why));
        }
        let _ = phase;
        Ok(())
    }

    fn sleep(&mut self, op: Op) -> Status {
        let inventory: Vec<_> = self.functions.iter().map(|f| Expected {
            bdf: f.info.bdf, id: u32::from(f.info.device) << 16 | u32::from(f.info.vendor),
            bound: f.broker.as_ref().and_then(Broker::wired_routing),
            class: f.info.class, opened: f.owner.is_some(),
            participant: f.owner.is_some_and(|i| self.participants & (1 << i) != 0),
        }).collect();
        let result = self.unused_lan(pcid::pc_sleep::rtl8139::Phase::Verify).and_then(|()| match op {
            Op::Check | Op::Park => Snapshot::read(&mut self.bus, &inventory, op == Op::Check)
                .and_then(|state| {
                    state.valid_routes(&inventory)?;
                    if op == Op::Park { self.parked = Some(state); }
                    Ok(())
                }),
            Op::Cancel | Op::Wake => {
                let result = if self.owner_lost { Err(Fault(0, "owner lost while parked")) }
                    else { self.parked.as_ref().ok_or(Fault(0, "no PCI state"))
                        .and_then(|s| s.restore(&mut self.bus, &inventory, op == Op::Wake)) };
                if result.is_ok() { self.parked = None; }
                result
            }
        });
        match result {
            Ok(()) => Status::Done,
            Err(Fault(bdf, why)) => {
                println!("pcid: S3 {op:?}: {}: {why}", pci::bdf_string(bdf));
                // On CHECK the bus is still live. Report the other functions too:
                // a host bridge can hide a second, unrelated endpoint refusal.
                if op == Op::Check {
                    for f in &inventory {
                        let command = self.bus.read32(f.bdf, 4) as u16;
                        let route = self.bus.read32(f.bdf, 0x3c) as u16;
                        println!("pcid: S3 inventory {} id={:08x} command={command:04x} irq={route:04x} owned={} participant={}",
                            pci::bdf_string(f.bdf), f.id, f.opened, f.participant);
                    }
                }
                if matches!(op, Op::Check | Op::Park) { Status::Refused } else { Status::Uncertain }
            }
        }
    }
    fn find(&self, bdf: u32) -> Result<usize, Error> {
        self.functions.iter().position(|f| f.info.bdf as u32 == bdf).ok_or(Error::NotFound)
    }
    /// Stops one function: no bus mastering, no MSI-X, its vector freed. A function that doesn't read back stopped
    /// stays with its owner, quarantined, so no other run gets it.
    fn release_function(&mut self, i: usize) -> Result<(), Error> {
        let f = &mut self.functions[i];
        if let Some(broker) = f.broker.as_mut() {
            broker.stop()?;
            let command = broker.config.read32(f.info.bdf, pcid::function::COMMAND);
            if command & pcid::function::COMMAND_MASTER != 0 && command != u32::MAX {
                return Err(Error::Busy);
            }
        }
        f.broker = None;
        f.owner = None;
        println!("pcid: {} released", pci::bdf_string(f.info.bdf));
        Ok(())
    }
    fn release(&mut self, client: usize) -> (u32, u32) {
        let (mut released, mut retained) = (0, 0);
        for i in 0..self.functions.len() {
            if self.functions[i].owner == Some(client) {
                match self.release_function(i) {
                    Ok(()) => released += 1,
                    Err(error) => {
                        println!("pcid: {} remains quarantined: {error:?}", pci::bdf_string(self.functions[i].info.bdf));
                        retained += 1;
                    }
                }
            }
        }
        (released, retained)
    }
    /// The firmware's access to any function's register (`op::FIRMWARE_CONFIG_READ` and `WRITE`).
    fn firmware(&mut self, client: usize, r: Request) -> Result<u64, Error> {
        if self.firmware != Some(client) {
            return Err(Error::AccessDenied);
        }
        let (bdf, offset, width) = (u16::try_from(r.bdf).map_err(|_| Error::InvalidArgs)?, r.a, r.b);
        if ![1, 2, 4].contains(&width) || offset % width != 0 || offset > 0x100 - width {
            return Err(Error::InvalidArgs);
        }
        let offset = offset as u16;
        if r.op == op::FIRMWARE_CONFIG_READ {
            self.firmware_reads += 1;
            let word = self.bus.read32(bdf, offset & !3) >> ((offset & 3) * 8);
            return Ok(u64::from(if width == 4 { word } else { word & ((1 << (width * 8)) - 1) }));
        }
        if let Some(state) = &self.parked {
            if !state.firmware_write(&mut self.bus, r.bdf, r.a, r.b, r.c) { return Err(Error::Busy); }
        }
        let opened = self.functions.iter().any(|f| f.info.bdf == bdf && f.owner.is_some());
        if !pcid::function::firmware_write_allowed(offset, width as u16, opened) {
            self.firmware_refused += 1;
            println!("pcid: firmware write to {} {offset:#x}/{width} = {:#x} refused", pci::bdf_string(bdf), r.c);
            return Err(Error::AccessDenied);
        }
        self.firmware_writes += 1;
        if self.firmware_writes <= FIRMWARE_WRITES_LOGGED {
            println!("pcid: firmware writes {} {offset:#x}/{width} = {:#x} ({} reads so far)", pci::bdf_string(bdf), r.c,
                self.firmware_reads);
        }
        match width {
            1 => self.bus.write8(bdf, offset, r.c as u8),
            2 => self.bus.write16(bdf, offset, r.c as u16),
            _ => self.bus.write32(bdf, offset, r.c as u32),
        }
        Ok(0)
    }
    fn handle(&mut self, client: usize, r: Request, sent: &[Handle]) -> (Result<u64, Error>, Vec<u8>, Option<Handle>) {
        let close = |sent: &[Handle]| for &h in sent { let _ = sys::close(h); };
        match r.op {
            _ if self.parked.is_some() && !matches!(r.op,
                    op::FIRMWARE_CONFIG_READ | op::FIRMWARE_CONFIG_WRITE | op::LIST | op::FIND) => {
                close(sent);
                (Err(Error::Busy), Vec::new(), None)
            }
            op::FIRMWARE_CONFIG_READ | op::FIRMWARE_CONFIG_WRITE => {
                close(sent);
                (self.firmware(client, r), Vec::new(), None)
            }
            op::LIST => {
                close(sent);
                (Ok(self.functions.len() as u64), self.functions.iter().flat_map(|f| f.info.encode()).collect(), None)
            }
            op::FIND => {
                close(sent);
                let found = self.functions.iter().filter(|f| if r.a >> 63 != 0 {
                    f.info.class == r.a as u32 & 0xff_ffff
                } else {
                    (f.info.vendor as u64) << 16 | f.info.device as u64 == r.a
                }).nth(r.b as usize);
                (found.map(|f| f.info.bdf as u64).ok_or(Error::NotFound), Vec::new(), None)
            }
            op::OPEN => {
                close(sent);
                let i = match self.find(r.bdf) { Ok(i) => i, Err(e) => return (Err(e), Vec::new(), None) };
                let another = self.bus.another();
                let f = &mut self.functions[i];
                match f.owner {
                    Some(owner) if owner != client => return (Err(Error::Busy), Vec::new(), None),
                    _ => f.owner = Some(client),
                }
                if f.broker.is_none() {
                    // The path to the function forwards memory and its DMA, as Linux's pci_set_master leaves bridges.
                    // Bridges stay so: other functions behind them may be running.
                    let bdf = self.functions[i].info.bdf;
                    for bridge in ancestors(&self.functions, &mut self.bus, bdf) {
                        let command = self.bus.read32(bridge, pcid::function::COMMAND) & 0xffff;
                        if command & 6 != 6 {
                            self.bus.write16(bridge, pcid::function::COMMAND, (command | 6) as u16);
                            println!("pcid: bridge {} forwards memory and bus mastering", pci::bdf_string(bridge));
                        }
                    }
                }
                let f = &mut self.functions[i];
                if f.broker.is_none() {
                    let mut broker = Broker::function(another, f.info, f.resources);
                    broker.rom = f.rom;
                    f.broker = Some(broker);
                }
                (Ok(0), f.info.encode(), None)
            }
            op::RELEASE_ALL => {
                // init's proof that the run ended: any exit status, as a crash is the usual reason.
                let ended = sent.len() == 1 && sys::process_wait(sent[0], sys::clock()).is_ok();
                close(sent);
                if !ended {
                    return (Err(Error::InvalidArgs), Vec::new(), None);
                }
                match self.release(client) {
                    (count, 0) => (Ok(op::RELEASED | u64::from(count)), Vec::new(), None),
                    _ => (Err(Error::Busy), Vec::new(), None),
                }
            }
            op::RELEASE => {
                let result = (|| {
                    let i = self.find(r.bdf)?;
                    if self.functions[i].owner != Some(client) { return Err(Error::AccessDenied); }
                    if sent.len() != 1 || sys::process_wait(sent[0], sys::clock())? != 0 { return Err(Error::Busy); }
                    self.release_function(i).map(|()| 0)
                })();
                close(sent);
                (result, Vec::new(), None)
            }
            _ => {
                let owned = self.find(r.bdf).ok().filter(|&i| self.functions[i].owner == Some(client));
                match owned.and_then(|i| self.functions[i].broker.as_mut()) {
                    Some(broker) => broker.request(r, sent),
                    None => {
                        close(sent);
                        (Err(Error::AccessDenied), Vec::new(), None)
                    }
                }
            }
        }
    }
}

pub fn main(b: Bootstrap) -> i32 {
    let mut bus = Bus::claim(&b).expect("pcid: the board's PCIe host");
    let windows = match &bus {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Bus::Pc(_) => pcid::pc::Host::windows(&b),
        _ => windows(&b),
    };
    // The FU740's owner assigns what U-Boot left unassigned when it claims the host. QEMU's ECAM has nothing assigned.
    if let Bus::Ecam(ecam) = &mut bus {
        let spans: Vec<(u64, u64)> = windows.iter().map(|w| (w.bus, w.bytes)).collect();
        match pcid::assign::assign_missing(ecam, &spans) {
            Ok(assigned) => println!("pcid: ECAM BARs {}", if assigned { "assigned" } else { "already assigned" }),
            Err(error) => println!("pcid: ECAM BAR assignment failed: {error:?}"),
        }
    }
    let t0 = sys::clock();
    let mut p = Pcid { functions: enumerate(&mut bus, &windows), bus, firmware: None, firmware_reads: 0, firmware_writes: 0,
        firmware_refused: 0, participants: 0, parked: None, owner_lost: false };
    println!("pcid: {} functions on {} in {} us", p.functions.len(), b.value("platform").unwrap_or("?"), (sys::clock() - t0) / 1000);
    for f in &p.functions {
        let mut bars = String::new();
        for (i, bar) in f.info.bars.iter().enumerate().filter(|(_, b)| b.size != 0) {
            bars.push_str(&format!(" bar{i} {}{:#x}+{:#x}", if bar.flags & Bar::IO != 0 { "io " } else { "" }, bar.phys, bar.size));
        }
        println!("pcid: {} {:04x}:{:04x} class {:06x}{bars}", pci::bdf_string(f.info.bdf), f.info.vendor, f.info.device, f.info.class);
    }
    let named: Vec<(&str, Handle)> = b.handles.iter().filter(|(n, _)| n.starts_with("client/")).map(|(n, h)| (&n[7..], *h)).collect();
    let clients: Vec<Handle> = named.iter().map(|&(_, h)| h).collect();
    let mut sleep = b.handle("s3-owner").filter(|_| b.value("platform") == Some("pc"));
    assert!(clients.len() + usize::from(sleep.is_some()) <= 64, "pcid client notification bits");
    if let Some(name) = b.value("firmware-client") {
        p.firmware = named.iter().position(|&(n, _)| n == name);
        match p.firmware {
            Some(_) => println!("pcid: client {name} is the firmware's: its AML reaches every function's configuration through pcid"),
            None => println!("pcid: no client {name} for the firmware"),
        }
    }
    let n = sys::notify_create().unwrap();
    if sleep.is_some() {
        if let Err(Fault(bdf, why)) = p.unused_lan(pcid::pc_sleep::rtl8139::Phase::BeforeClients) {
            println!("pcid: unused NIC {}: {why}; no S3 until proven idle", pci::bdf_string(bdf));
        }
    }
    let mut gate = Gate::default();
    if let Some(ch) = sleep {
        sys::channel_bind(ch, n, 1 << clients.len()).unwrap();
        for (i, &(name, _)) in named.iter().enumerate() {
            if b.value(&format!("sleep-client/{name}")) == Some("1") { p.participants |= 1 << i; }
        }
    }
    for (i, &c) in clients.iter().enumerate() {
        sys::channel_bind(c, n, 1 << i).unwrap();
    }
    let mut live: u64 = if clients.len() == 64 { u64::MAX } else { (1 << clients.len()) - 1 };
    let mut buf = [0u8; 256];
    let mut hs = [Handle(0); 4];
    while live != 0 || p.parked.is_some() || sleep.is_some() {
        let bits = sys::notify_wait(n, FOREVER).unwrap();
        if let Some(ch) = sleep.filter(|_| bits & (1 << clients.len()) != 0) {
            loop {
                match gate.poll(ch, |r| p.sleep(r.op)) {
                    Ok(true) => continue,
                    Ok(false) => break,
                    Err(e) => {
                        println!("pcid: S3 channel {e:?}");
                        // Losing the coordinator cannot unpark PCI.
                        if e == Error::PeerClosed { sleep = None; let _ = sys::close(ch); }
                        break;
                    }
                }
            }
        }
        for (i, &c) in clients.iter().enumerate() {
            if bits & live & 1 << i == 0 {
                continue;
            }
            loop {
                match sys::channel_read(c, &mut buf, &mut hs, 0) {
                    Ok((nb, nh)) => {
                        let request = Request::decode(&buf[..nb]);
                        if request.is_some_and(|r| r.op == op::RELEASE_FOR_RESTART) {
                            pcid::restart::reply(&hs[..nh], || {
                                if p.parked.is_some() {
                                    // restart::reply verified that the old run has actually ended.
                                    p.owner_lost |= p.functions.iter().any(|f| f.owner == Some(i)) || p.firmware == Some(i);
                                    return Err(Error::Busy);
                                }
                                let (released, retained) = p.release(i);
                                Ok(if retained == 0 {
                                    pci::ReleaseAll::Released(released)
                                } else {
                                    pci::ReleaseAll::Quarantined(retained)
                                })
                            });
                            continue;
                        }
                        let (status, payload, handle) = match request {
                            Some(r) => p.handle(i, r, &hs[..nh]),
                            None => {
                                for &h in &hs[..nh] { let _ = sys::close(h); }
                                (Err(Error::InvalidArgs), Vec::new(), None)
                            }
                        };
                        if sys::channel_write(c, &pci::reply(status, &payload), handle.as_slice()).is_err()
                            && let Some(handle) = handle {
                            let _ = sys::close(handle);
                        }
                    }
                    Err(Error::PeerClosed) => {
                        if p.parked.is_some() {
                            p.owner_lost |= p.firmware == Some(i) || p.functions.iter().any(|f| f.owner == Some(i));
                        } else {
                            p.release(i);
                        }
                        live &= !(1 << i);
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
    }
    0
}
