// SPDX-License-Identifier: GPL-2.0-or-later
//! Wi-Fi mode: after the retained mapping, map one more DMA region, enable bus
//! mastering and run the BCM4387 bring-up from `apple-wifi` over BAR0/BAR2.
use super::*;
use apple_wifi::pcie::{self, Bus};
#[path = "native_wifi_service.rs"]
mod service;

/// DMA region for rings and buffers, mapped at this device address.
const DMA_IOVA: u64 = 0x100000;
const DMA_BYTES: u64 = 1 << 20;
/// Start chip operations no earlier than this uptime, so a wired log reader can
/// attach first and a stall still leaves a trail.
const START_NS: u64 = 12_000_000_000;
/// Pause after announcing each early step (see `Bus::step`).
const STEP_PAUSE_MS: u64 = 1000;

pub(super) struct Window {
    view: Mapping,
    _memory: Memory,
    _resource: OwnedHandle,
}
impl Window {
    pub(super) fn map(resource: OwnedHandle, base: u64, size: u64) -> Result<Self, Error> {
        let r = info(resource.as_handle().as_raw())?;
        if r[0] != 8 || r[2] != size || r[5] != base {
            println!("apple-pcie-link: Wi-Fi window {base:#x} rejected kind={} size={} base={:#x}", r[0], r[2], r[5]);
            return Err(Error::AccessDenied);
        }
        let raw = sys::mem_physical(resource.as_handle().as_raw(), base, size)?;
        // SAFETY: successful MEM_PHYSICAL creates a unique Memory slot.
        let memory = unsafe { Memory::from_raw(raw) };
        let view = memory.map(0, size, vm::READ | vm::WRITE)?;
        Ok(Self { view, _memory: memory, _resource: resource })
    }
    fn at(&self, offset: u32, bytes: u32) -> u64 {
        assert!(offset as u64 + bytes as u64 <= self.view.len(), "Wi-Fi window access out of range");
        self.view.address() + offset as u64
    }
}

/// Firmware module: `DWIFI001`, entry count, then (kind, offset, length)
/// triples and data. Built on the host by `dross/aarch64/apple/wifi-module.py`.
struct Module {
    _map: Mapping,
    _memory: Memory,
    base: usize,
    len: usize,
}
impl Module {
    fn open(handle: OwnedHandle) -> Result<Self, Error> {
        // SAFETY: init passes the module as a Memory handle we now own.
        let memory = unsafe { Memory::from_raw(handle.into_raw()) };
        let size = sys::mem_size(memory.as_handle().as_raw())?;
        let map = memory.map(0, size, vm::READ)?;
        let base = map.address() as usize;
        Ok(Self { _map: map, _memory: memory, base, len: size as usize })
    }
    fn bytes(&self) -> &[u8] {
        // SAFETY: the read-only mapping lives as long as self.
        unsafe { core::slice::from_raw_parts(self.base as *const u8, self.len) }
    }
    fn part(&self, kind: u32) -> Option<&[u8]> {
        let b = self.bytes();
        if b.len() < 12 || &b[..8] != b"DWIFI001" {
            return None;
        }
        let count = u32::from_le_bytes(b[8..12].try_into().ok()?) as usize;
        for i in 0..count.min(16) {
            let at = 12 + i * 12;
            let word = |o: usize| u32::from_le_bytes(b[at + o..at + o + 4].try_into().unwrap());
            if b.len() < at + 12 {
                return None;
            }
            if word(0) == kind {
                let (off, len) = (word(4) as usize, word(8) as usize);
                return b.get(off..off.checked_add(len)?);
            }
        }
        None
    }
}

struct WifiBus<'a> {
    config: u64,
    /// The root port's registers, for its MSI doorbell; None leaves MSI off.
    msi_port: Option<u64>,
    /// First bring-up only: pause at each step so the log reader keeps up.
    pause: bool,
    regs: &'a Window,
    tcm: &'a Window,
}
impl Bus for WifiBus<'_> {
    fn enable_msi(&mut self) {
        if let Some(port) = self.msi_port {
            // SAFETY: the owned port page and Wi-Fi ECAM page.
            unsafe { enable_msi(port, self.config) };
        }
    }
    fn cfg_read32(&mut self, offset: u16) -> u32 {
        io::device_fence();
        let v = io::read32(self.config + offset as u64);
        io::device_fence();
        v
    }
    fn cfg_write32(&mut self, offset: u16, value: u32) {
        io::device_fence();
        io::write32(self.config + offset as u64, value);
        io::device_fence();
    }
    fn reg_read32(&mut self, offset: u32) -> u32 {
        io::read32(self.regs.at(offset, 4))
    }
    fn reg_write32(&mut self, offset: u32, value: u32) {
        io::write32(self.regs.at(offset, 4), value);
        io::device_fence();
    }
    fn tcm_read32(&mut self, offset: u32) -> u32 {
        io::read32(self.tcm.at(offset, 4))
    }
    fn tcm_write32(&mut self, offset: u32, value: u32) {
        io::write32(self.tcm.at(offset, 4), value);
    }
    fn tcm_read16(&mut self, offset: u32) -> u16 {
        let address = self.tcm.at(offset, 2);
        let value: u32;
        // SAFETY: an aligned halfword inside the owned BAR2 mapping.
        unsafe { core::arch::asm!("ldrh {v:w}, [{a}]", v = out(reg) value, a = in(reg) address, options(nostack)) };
        value as u16
    }
    fn tcm_write16(&mut self, offset: u32, value: u16) {
        let address = self.tcm.at(offset, 2);
        // SAFETY: an aligned halfword inside the owned BAR2 mapping.
        unsafe { core::arch::asm!("strh {v:w}, [{a}]", v = in(reg) value as u32, a = in(reg) address, options(nostack)) };
    }
    fn tcm_read8(&mut self, offset: u32) -> u8 {
        io::read8(self.tcm.at(offset, 1))
    }
    fn now_ns(&mut self) -> u64 {
        sys::clock()
    }
    fn sleep_us(&mut self, us: u64) {
        if us < 1000 {
            let until = sys::clock() + us * 1000;
            while sys::clock() < until {
                core::hint::spin_loop();
            }
        } else {
            dross_rt::thread::sleep(Duration::from_nanos(us * 1000));
        }
    }
    fn random(&mut self, out: &mut [u8]) {
        if sys::random(out).is_err() {
            let mut x = sys::clock() | 1;
            for b in out {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                *b = x as u8;
            }
        }
    }
    fn dma_release(&mut self) {
        io::dma_release();
        io::device_fence();
    }
    fn dma_acquire(&mut self) {
        io::dma_acquire();
    }
    fn log(&mut self, args: core::fmt::Arguments<'_>) {
        println!("{args}");
    }
    fn step(&mut self, what: &str) {
        println!("wifi: step {what}");
        if self.pause {
            dross_rt::thread::sleep(Duration::from_millis(STEP_PAUSE_MS));
        }
    }
}

/// Halfword COMMAND store; `value` keeps memory decoding on.
unsafe fn command_store(address: u64, value: u16) {
    // SAFETY: caller passes the mapped COMMAND halfword of an owned function.
    unsafe {
        core::arch::asm!("strh {v:w}, [{a}]", v = in(reg) value as u32, a = in(reg) address, options(nostack, preserves_flags));
    }
    io::device_fence();
}

impl<P: PinCtrl> Native<P> {
    pub fn wifi(&mut self) {
        if let Err(error) = self.wifi_inner() {
            println!("apple-pcie-link: Wi-Fi STOP {error:?}");
        }
    }
    fn wifi_inner(&mut self) -> Result<(), Error> {
        let firmware = self.firmware.take().ok_or(Error::NotFound)?;
        let module = Module::open(firmware)?;
        // OETH starts with Info and a down link, before netd's first read.
        if let Some(channel) = &self.ethernet {
            let info = oscar_ethernet::encode(oscar_ethernet::Packet::Info(oscar_ethernet::Info {
                mac: self.wifi_mac.or_else(|| module.part(6).and_then(|m| m.try_into().ok())).unwrap_or([0; 6]),
                mtu: 1500,
                link: oscar_ethernet::Link { up: false, mbps: 0 },
            }))
            .map_err(|_| Error::InvalidArgs)?;
            sys::channel_write(channel.as_handle().as_raw(), &info, &[])?;
        }
        let now = sys::clock();
        if now < START_NS {
            println!("apple-pcie-link: Wi-Fi waiting {} ms for the log reader", (START_NS - now) / 1_000_000);
            dross_rt::thread::sleep_until(Deadline::at_monotonic_ns(START_NS));
        }
        let parts = [1, 2, 3, 4, 5, 6].map(|k| module.part(k));
        let [Some(code), Some(nvram), Some(clm), txcap, calibration, mac] = parts else {
            println!("apple-pcie-link: Wi-Fi firmware module incomplete");
            return Err(Error::InvalidArgs);
        };
        // The device tree's loader data wins over any bundled copy.
        let cal_dt = self.wifi_cal.take();
        let calibration = cal_dt.as_deref().or(calibration);
        let mac: [u8; 6] = match (self.wifi_mac, mac) {
            (Some(m), _) => m,
            (None, Some(m)) => m.try_into().map_err(|_| Error::InvalidArgs)?,
            (None, None) => {
                println!("apple-pcie-link: Wi-Fi has no MAC address");
                return Err(Error::InvalidArgs);
            }
        };
        println!("apple-pcie-link: Wi-Fi loader data from device tree: mac={} calibration={}",
            self.wifi_mac.is_some(), cal_dt.is_some());
        let fw = pcie::Firmware {
            code,
            nvram,
            clm,
            txcap: txcap.unwrap_or(&[]),
            calibration: calibration.unwrap_or(&[]),
            mac,
        };
        println!(
            "apple-pcie-link: Wi-Fi firmware code={} nvram={} clm={} txcap={} cal={}",
            fw.code.len(), fw.nvram.len(), fw.clm.len(), fw.txcap.len(), fw.calibration.len()
        );
        let mut windows = core::mem::take(&mut self.wifi_windows);
        if windows.len() != 2 {
            return Err(Error::NotFound);
        }
        let tcm = Window::map(windows.pop().unwrap(), 0x6c0000000, 0x1000000)?;
        let regs = Window::map(windows.pop().unwrap(), 0x6c1000000, 0x10000)?;
        let port = self.pages[0].view.address();
        let root = self.pages[2].view.address();
        let wifi = self.pages[3].view.address();
        let adopted = self.adopted.take();
        // Bluetooth's DMA region, mapped with Wi-Fi's before any bus mastering. A later run of this owner
        // (adopted state) gets the first run's region in the handoff, and lends it again.
        let bluetooth: Option<Memory>;
        let mut adopted_bluetooth = false;
        let (memory, domain, slot, root_saved) = match adopted {
            // A later run: the cold path, the DMA mapping and the route are the first run's.
            Some(a) => {
                // SAFETY: the previous run's DMA region; the retained domain maps it at DMA_IOVA.
                let memory = unsafe { Memory::from_raw(a.memory.into_raw()) };
                // SAFETY: the previous run's Bluetooth region; the same domain maps it at owner::DMA_IOVA.
                bluetooth = a.bluetooth.map(|h| unsafe { Memory::from_raw(h.into_raw()) });
                adopted_bluetooth = bluetooth.is_some();
                (memory, Some(a.domain), a.saved.state.slot as u64, Some(a.saved.state.root))
            }
            None => {
                // All DART mappings precede bus mastering; MAP compares the whole
                // config inventory with its creation baseline.
                let memory = Memory::create(DMA_BYTES, vm::CONTIGUOUS)?;
                self.dma.as_mut().ok_or(Error::NotFound)?.map_extra(&memory, DMA_BYTES, DMA_IOVA)?;
                println!("apple-pcie-link: Wi-Fi DMA {DMA_BYTES:#x} bytes at IOVA {DMA_IOVA:#x}");
                bluetooth = self.bluetooth_map();
                // apple_pcie_add_device: route the Wi-Fi requester (bus 1, 00.0) to
                // DART stream 0 (iommu-map <0x100 &pcie0_dart 0 1>) in a free slot.
                let slot = (0..apple::RID2SID_ENTRIES as u64)
                    .find(|i| io::read32(port + apple::RID2SID as u64 + 4 * i) & (1 << 31) == 0)
                    .ok_or(Error::NoResources)?;
                io::write32(port + apple::RID2SID as u64 + 4 * slot, (1 << 31) | 0x100);
                io::device_fence();
                let route = io::read32(port + apple::RID2SID as u64 + 4 * slot);
                println!("apple-pcie-link: Wi-Fi RID2SID[{slot}] = {route:#x}");
                if route != (1 << 31) | 0x100 {
                    return Err(Error::Busy);
                }
                // SAFETY: owned root and Wi-Fi ECAM pages; keep MSE, add BME.
                unsafe {
                    command_store(root + 4, 6);
                    command_store(wifi + 4, 6);
                }
                println!(
                    "apple-pcie-link: Wi-Fi BME on; root command={:#x} wifi command={:#x}",
                    io::read32(root + 4) & 0xffff,
                    io::read32(wifi + 4) & 0xffff
                );
                (memory, None, slot, None)
            }
        };
        let view = memory.map(0, DMA_BYTES, vm::READ | vm::WRITE)?;
        // Opens the root port for Bluetooth and starts its bridge; the bridge lets Bluetooth go only once
        // Wi-Fi's firmware is up (`bluetooth::wifi_up`).
        if let Some(region) = bluetooth {
            self.bluetooth_start(region, adopted_bluetooth);
        }
        let msi_port = self.wifi_irq.is_some().then_some(port);
        // Everything the service loop owns, before the chip borrows this owner.
        let store_view = self.store.take();
        let services = self.services.take();
        let ethernet = self.ethernet.take();
        let power = self.power.take();
        let irq = self.wifi_irq.take();
        let stop = self.service_stop.take();
        let resumed = self.resumed;
        let domain = domain.or_else(|| self.dma.as_mut().and_then(|d| d.take_domain()));
        let mut chip = WifiChip {
            port,
            root,
            config: wifi,
            msi: msi_port.is_some(),
            slot,
            regs: &regs,
            tcm: &tcm,
            dma: view.address() as usize,
            fw: &fw,
            root_saved: root_saved.unwrap_or([0; 4]),
            generation: 1,
            memory: &memory,
            domain,
            irq: None,
            native: self,
        };
        let device = if root_saved.is_some() {
            // The chip is off: power it on as after radio off.
            match service::Chip::power_on(&mut chip) {
                Ok(device) => device,
                Err(e) => {
                    println!("apple-pcie-link: Wi-Fi power on after restart failed: {e}");
                    return Ok(());
                }
            }
        } else {
            let bus = WifiBus { config: wifi, msi_port, pause: true, regs: &regs, tcm: &tcm };
            // SAFETY: `view` and `memory` stay alive below, and the device sees
            // the region at DMA_IOVA through the retained DART domain.
            let dma = unsafe { pcie::Dma::new(view.address() as usize, DMA_IOVA, DMA_BYTES as usize) };
            let mut device = match pcie::start(bus, dma, &fw) {
                Ok(device) => device,
                Err(error) => {
                    println!("apple-pcie-link: Wi-Fi start failed {error:?}");
                    core::mem::forget((view, memory, regs, tcm, module));
                    return Ok(());
                }
            };
            if let Err(e) = firmware_up(&mut device, &fw) {
                println!("apple-pcie-link: Wi-Fi preinit failed {e:?}");
            }
            device
        };
        let mut device = device;
        super::bluetooth::wifi_up();
        let seen = match pcie::escan(&mut device, 15_000_000_000) {
            Ok(seen) => {
                let wanted = module.part(7).and_then(|c| c.split(|&b| b == b'\n').next());
                for s in &seen {
                    let configured = wanted.is_some_and(|w| w == &s.ssid[..]);
                    println!("apple-pcie-link: Wi-Fi scan {} configured={configured}", pcie::describe(s));
                }
                seen
            }
            Err(e) => {
                println!("apple-pcie-link: Wi-Fi scan failed {e:?}");
                Vec::new()
            }
        };
        device.console();
        let mut store = service::Store::new(store_view, resumed);
        let mut controller = oscar_wifi_control::service::Controller::new(service::AppleBackend::new(device, seen));
        // A test packet's bundled network, else the networks saved on the device.
        match module.part(7) {
            Some(part) => service::provision(&mut controller, &bundled_network(part)),
            None => match store.load() {
                Ok(networks) => {
                    println!("apple-pcie-link: Wi-Fi {} saved networks", networks.len());
                    service::provision(&mut controller, &networks);
                }
                Err(e) => println!("apple-pcie-link: Wi-Fi saved networks unavailable: {e}"),
            },
        }
        let server = match services.map(|s| oscar_wifi_control::server::Server::register_with(s, resumed)) {
            Some(Ok(server)) => {
                println!("apple-pcie-link: Wi-Fi serving wifi/control");
                Some(server)
            }
            Some(Err(e)) => {
                println!("apple-pcie-link: Wi-Fi control service not registered: {e:?}");
                None
            }
            None => None,
        };
        let wake = service::Wake::new(irq.as_ref(), ethernet.as_ref(), power.as_ref());
        // The MSI resource goes to the next run with the rest of the SoC side.
        chip.irq = irq;
        // Never returns, so the device, its DMA region and windows stay mapped.
        let _keep = (&view, &module);
        service::run(controller, store, server, ethernet, wake, power, chip, stop)
    }
}

/// After `pcie::start`: firmware settings, events, interface up, power save.
fn firmware_up<B: Bus>(device: &mut pcie::Device<B>, fw: &pcie::Firmware) -> apple_wifi::Result<()> {
    device.console();
    device.preinit(fw)?;
    device.console();
    device.enable_events(&[0, 3, 5, 6, 7, 11, 12, 16, 46, 54, 69])?;
    device.set_int(pcie::C_SET_INFRA, 1)?;
    device.set_int(pcie::C_UP, 1)?;
    let before = device.power_mode();
    device.set_power_save(true)?;
    println!("apple-pcie-link: Wi-Fi interface up; power save {before:?} -> PM_FAST");
    Ok(())
}

/// Root port words the power cycle keeps: COMMAND, bus numbers, memory window, prefetch window.
const ROOT_KEPT: [u64; 4] = [0x04, 0x18, 0x20, 0x24];
/// The cold path's Wi-Fi endpoint assignment (registers.rs): BAR0, BAR2 and the BAR0 window.
const WIFI_ENDPOINT: [(u64, u32); 5] = [(0x10, 0xc1000004), (0x14, 0), (0x18, 0xc0000004), (0x1c, 0), (0x80, 0x18000000)];

/// The group's power, after the first bring-up. The SoC side (PMGR domain,
/// clocks, RID2SID, port MSI, the DART domain and its mappings, the MSI
/// binding) stays; the endpoint loses its configuration and firmware.
struct WifiChip<'a, P: PinCtrl> {
    native: &'a mut Native<P>,
    port: u64,
    root: u64,
    config: u64,
    msi: bool,
    slot: u64,
    regs: &'a Window,
    tcm: &'a Window,
    dma: usize,
    fw: &'a pcie::Firmware<'a>,
    root_saved: [u32; 4],
    generation: u32,
    /// What a restart hands to the next run with the link pages and windows.
    memory: &'a Memory,
    domain: Option<OwnedHandle>,
    irq: Option<OwnedHandle>,
}
/// The chip's power state shared with the Bluetooth function's thread.
pub(super) static CHIP: super::chip_power::ChipPower = super::chip_power::ChipPower::new();

impl<'a, P: PinCtrl> service::Chip<WifiBus<'a>> for WifiChip<'a, P> {
    fn retire(&mut self, device: Option<pcie::Device<WifiBus<'a>>>, stop: Handle) -> ! {
        // Quiesce: the chip off (no DMA, no MSI). A chip already off (radio off, suspended) stays so.
        let off = match device {
            Some(device) => match self.power_off(device) {
                Ok(()) => true,
                Err(e) => {
                    println!("apple-pcie-link: Wi-Fi stop: power off failed: {e}");
                    false
                }
            },
            None => true,
        };
        let saved = link::wifi_handoff::Saved {
            state: link::wifi_handoff::State { slot: self.slot as u8, msi: self.msi, off, root: self.root_saved },
            mac: Some(self.fw.mac),
            cal: (!self.fw.calibration.is_empty()).then(|| self.fw.calibration.to_vec()),
        };
        let mut handles: Vec<Handle> = self.native.pages.iter().map(|p| p._resource.as_handle().as_raw()).collect();
        handles.push(self.regs._resource.as_handle().as_raw());
        handles.push(self.tcm._resource.as_handle().as_raw());
        let rest = [self.irq.as_ref(), self.domain.as_ref()];
        if rest.iter().any(|h| h.is_none()) {
            println!("apple-pcie-link: Wi-Fi stop: no MSI resource or DMA domain to hand over; exiting without a handoff");
            sys::exit(0);
        }
        handles.extend(rest.iter().map(|h| h.unwrap().as_handle().as_raw()));
        handles.push(self.memory.as_handle().as_raw());
        handles.extend(super::bluetooth::region());
        // Typed and counted (dross_rt::service::Writer): the next run refuses it whole if a handle differs.
        let mut w = dross_rt::service::Writer::default();
        w.bytes(&saved.encode());
        for &handle in &handles {
            w.handle(handle);
        }
        let mut message = Vec::from(&dross_rt::service::STOPPED[..]);
        message.extend_from_slice(&w.bytes);
        match sys::channel_write(stop, &message, &w.handles) {
            Ok(()) => println!("apple-pcie-link: Wi-Fi stopped (chip off {off}); handed over {} handles", handles.len()),
            Err(e) => println!("apple-pcie-link: Wi-Fi stop: handoff refused {e:?}; exiting without one"),
        }
        sys::exit(0)
    }
    fn shared(&self) -> bool {
        CHIP.wanted(super::chip_power::Function::Bluetooth)
    }
    fn power_off(&mut self, mut device: pcie::Device<WifiBus<'a>>) -> Result<(), alloc::string::String> {
        let _ = device.ioctl(0, 52, &[], 0); // BRCMF_C_DISASSOC
        let _ = device.set_int(pcie::C_DOWN, 1);
        drop(device);
        // Bluetooth (on suspend) stops its DMA first; at most 1 s.
        let bluetooth = CHIP.wanted(super::chip_power::Function::Bluetooth);
        self.generation = CHIP.begin_cycle(bluetooth, sys::clock() + 1_000_000_000);
        // No endpoint access from here until the link is back.
        // SAFETY: the owned Wi-Fi ECAM page; bus mastering off before reset.
        unsafe { command_store(self.config + 4, 2) };
        for (i, offset) in ROOT_KEPT.into_iter().enumerate() {
            self.root_saved[i] = io::read32(self.root + offset);
        }
        let deadline = sys::clock() + 1_900_000_000;
        let result = link::Engine::new(&mut *self.native)
            .power_off(deadline)
            .map_err(|f| alloc::format!("{:?} in {:?}", f.fault, f.phase));
        dross_rt::thread::sleep(Duration::from_millis(10));
        println!("apple-pcie-link: Wi-Fi off: port status {:#x} link {:#x} reset {:#x}",
            io::read32(self.port + 0x804), io::read32(self.port + 0x208), io::read32(self.port + 0x814));
        result
    }
    fn power_on(&mut self) -> Result<pcie::Device<WifiBus<'a>>, alloc::string::String> {
        let started = sys::clock();
        println!("apple-pcie-link: Wi-Fi on: port status {:#x} link {:#x} reset {:#x}",
            io::read32(self.port + 0x804), io::read32(self.port + 0x208), io::read32(self.port + 0x814));
        let link_ns = link::Engine::new(&mut *self.native)
            .relink(started + 1_900_000_000)
            .map_err(|f| alloc::format!("relink {:?} in {:?}", f.fault, f.phase))?;
        // Root port: report and restore anything the cycle changed.
        for (i, offset) in ROOT_KEPT.into_iter().enumerate() {
            let now = io::read32(self.root + offset);
            let kept = self.root_saved[i];
            let mask = if offset == 0x04 { 0xffff } else { u32::MAX };
            if now & mask != kept & mask {
                println!("apple-pcie-link: Wi-Fi root {offset:#x} {now:#x} after relink, restoring {kept:#x}");
                if offset == 0x04 {
                    // SAFETY: the owned root ECAM page.
                    unsafe { command_store(self.root + 4, kept as u16) };
                } else {
                    io::write32(self.root + offset, kept);
                    io::device_fence();
                }
            }
        }
        let route = io::read32(self.port + apple::RID2SID as u64 + 4 * self.slot);
        if route != (1 << 31) | 0x100 {
            println!("apple-pcie-link: Wi-Fi RID2SID[{}] {route:#x} after relink, restoring", self.slot);
            io::write32(self.port + apple::RID2SID as u64 + 4 * self.slot, (1 << 31) | 0x100);
            io::device_fence();
        }
        // The function must answer before anything else touches it.
        let mut tries = 0;
        let id = loop {
            let id = io::read32(self.config);
            if id & 0xffff == 0x14e4 {
                break id;
            }
            tries += 1;
            if tries == 100 {
                return Err(alloc::format!("Wi-Fi function silent 1 s after relink (link {:#x})", io::read32(self.port + 0x208)));
            }
            dross_rt::thread::sleep(Duration::from_millis(10));
        };
        let link = io::read32(self.port + 0x208);
        println!("apple-pcie-link: Wi-Fi function {id:#x} answered {} ms after relink (link {link:#x})", tries * 10);
        for (offset, value) in WIFI_ENDPOINT {
            io::write32(self.config + offset, value);
            io::device_fence();
        }
        // SAFETY: the owned Wi-Fi ECAM page; memory decode and bus mastering.
        unsafe { command_store(self.config + 4, 6) };
        // Bluetooth's set-up after Wi-Fi's, so the root window covers both.
        if !CHIP.restore(self.port, self.root) {
            println!("apple-pcie-link: Wi-Fi power on: Bluetooth set-up failed");
        }
        // The chip was off: nothing reads the region, and the driver starts from zero.
        // SAFETY: the owned DMA mapping, DMA_BYTES long.
        unsafe { core::ptr::write_bytes(self.dma as *mut u8, 0, DMA_BYTES as usize) };
        io::dma_release();
        let bus = WifiBus {
            config: self.config,
            msi_port: self.msi.then_some(self.port),
            pause: false,
            regs: self.regs,
            tcm: self.tcm,
        };
        // SAFETY: the same region and IOVA the retained DART domain maps.
        let dma = unsafe { pcie::Dma::new(self.dma, DMA_IOVA, DMA_BYTES as usize) };
        let mut device = pcie::start(bus, dma, self.fw).map_err(|e| alloc::format!("start {e:?}"))?;
        firmware_up(&mut device, self.fw).map_err(|e| alloc::format!("firmware {e:?}"))?;
        // Bluetooth restarts after Wi-Fi's firmware is up.
        CHIP.powered(self.generation);
        println!(
            "apple-pcie-link: Wi-Fi power on: link {} ms, firmware up {} ms after rail",
            link_ns / 1_000_000,
            (sys::clock() - started) / 1_000_000
        );
        Ok(device)
    }
}

/// pcie-apple.c apple_pcie_setup_port (t8103 layout, which T8112 uses): MSIs
/// written to the doorbell become AIC sources 793 + data; then the Wi-Fi
/// function's MSI capability sends data 0 there, with INTx off.
unsafe fn enable_msi(port: u64, function: u64) {
    const PORT_MSICFG: u64 = 0x124;
    const PORT_MSIBASE: u64 = 0x128;
    const PORT_MSIADDR: u64 = 0x168;
    const DOORBELL: u32 = 0xffff_f000;
    println!(
        "apple-pcie-link: Wi-Fi port MSI before: cfg={:#x} base={:#x} addr={:#x}",
        io::read32(port + PORT_MSICFG),
        io::read32(port + PORT_MSIBASE),
        io::read32(port + PORT_MSIADDR)
    );
    io::write32(port + PORT_MSIADDR, DOORBELL);
    io::write32(port + PORT_MSIBASE, 0);
    io::write32(port + PORT_MSICFG, (5 << 4) | 1); // 32 vectors, enabled
    io::device_fence();
    // Find the MSI capability (ID 5) in the function's list.
    let mut at = io::read32(function + 0x34) & 0xfc;
    let mut hops = 0;
    while at != 0 && hops < 48 && io::read32(function + at as u64) & 0xff != 5 {
        at = (io::read32(function + at as u64) >> 8) & 0xfc;
        hops += 1;
    }
    if at == 0 || hops == 48 {
        println!("apple-pcie-link: Wi-Fi has no MSI capability");
        return;
    }
    let cap = function + at as u64;
    let control = io::read32(cap) >> 16;
    let wide = control & 0x80 != 0;
    io::write32(cap + 4, DOORBELL);
    if wide {
        io::write32(cap + 8, 0);
    }
    let data = cap + if wide { 12 } else { 8 };
    io::write32(data, io::read32(data) & 0xffff_0000);
    // One vector (MME 0), enabled.
    io::write32(cap, (io::read32(cap) & !(0x71 << 16)) | (1 << 16));
    // Command: keep MSE and BME, disable INTx.
    unsafe { command_store(function + 4, 6 | (1 << 10)) };
    io::device_fence();
    println!(
        "apple-pcie-link: Wi-Fi MSI at {at:#x}: control={:#x} address={:#x} data={:#x}; port cfg={:#x} addr={:#x}",
        io::read32(cap) >> 16,
        io::read32(cap + 4),
        io::read32(data) & 0xffff,
        io::read32(port + PORT_MSICFG),
        io::read32(port + PORT_MSIADDR)
    );
}

/// A test packet's bundled network: `SSID\nPASSWORD\nwpa2|wpa3|open\n`.
fn bundled_network(part: &[u8]) -> Vec<oscar_wifi_control::store::Network> {
    use oscar_wifi_control::store::{Kind, Network};
    let mut lines = part.split(|&b| b == b'\n');
    let (Some(ssid), Some(secret), Some(kind)) = (lines.next(), lines.next(), lines.next()) else {
        return Vec::new();
    };
    let kind = match kind { b"open" => Kind::Open, b"wpa3" => Kind::Wpa3, _ => Kind::Wpa2 };
    alloc::vec![Network { kind, ssid: ssid.to_vec(), secret: secret.to_vec() }]
}
