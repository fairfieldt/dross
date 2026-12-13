//! One PCI function served to its driver over pcid's protocol, for a platform with no pcid: the function's configuration, its
//! command register's driver bits, register BAR, and optional platform-provided MSI-X route. DMA has no IOMMU isolation.
use crate::designware;
use alloc::{format, vec::Vec};
use dross_abi::Error;
use dross_rt::bootstrap::Bootstrap;
use dross_rt::pci::{self, Bar, Info, Request, op};
use dross_rt::{Handle, println, sys};

mod msix;

pub const COMMAND: u16 = 4;
/// Memory, bus master and INTx disable: all a driver may change in the command register.
pub const COMMAND_DRIVER_BITS: u32 = 1 << 1 | 1 << 2 | 1 << 10;
pub const COMMAND_MASTER: u32 = 1 << 2;
/// Keeps the function's interrupt pin off its line (PCI 2.3; older functions have no such bit).
pub const COMMAND_INTX_OFF: u32 = 1 << 10;

pub trait ConfigSpace {
    fn read32(&mut self, bdf: u16, offset: u16) -> u32;
    fn write32(&mut self, bdf: u16, offset: u16, value: u32);
    fn write16(&mut self, bdf: u16, offset: u16, value: u16);
    /// One byte, without touching its neighbours (which may hold W1C status).
    fn write8(&mut self, bdf: u16, offset: u16, value: u8);
    /// Read-only sample of the C1MSX socket at its original firmware-assigned base.
    fn ricoh_socket(&mut self, _base: u32) -> Option<crate::pc_sleep::cardbus::Socket> { None }
    fn allocate_msi(&mut self, _notification: Handle, _bits: u64) -> Result<(u64, u16), Error> { Err(Error::NotFound) }
    /// Called only after MSI-X and bus mastering have been disabled.
    fn release_msi(&mut self) -> Result<(), Error> { Ok(()) }
    /// Whether nothing else has placed BARs on this host: QEMU's.
    fn unassigned(&self) -> bool {
        false
    }
    /// Whether interrupts here are wired lines that functions share, and not messages (a PC with no APIC).
    fn wired(&self) -> bool {
        false
    }
    /// On a wired host: the line the function's pin is on, bound to signal `bits` on `notification`.
    fn bind_line(&mut self, _bdf: u16, _notification: Handle, _bits: u64) -> Result<Handle, Error> {
        Err(Error::NotFound)
    }
    /// The command register of function `bdf` once stopped, from what it was: none of the driver's bits.
    fn stopped(&mut self, _bdf: u16, command: u32) -> u32 {
        command & !COMMAND_DRIVER_BITS
    }
    /// The command register bits a driver may change.
    fn driver_bits(&self) -> u32 {
        COMMAND_DRIVER_BITS
    }
    /// I/O space, on a host that has it: what I/O BARs are grants of.
    fn io_space(&self) -> Option<Handle> {
        None
    }
    /// Whether functions go on decoding their memory and ports while their BARs are sized.
    fn sizes_decoding(&self) -> bool {
        false
    }
}

/// QEMU virt's host: configuration space mapped whole.
#[derive(Clone, Copy)]
pub struct Ecam {
    pub base: u64,
    pub bytes: u64,
}

impl Ecam {
    fn write(&self, bdf: u16, offset: u16, width: u8, value: u32) {
        let at = (bdf as u64) << 12 | offset as u64;
        if at < self.bytes {
            designware::fence();
            // SAFETY: inside the mapped configuration space, and aligned by the callers here.
            unsafe { crate::ecam::write(self.base + at, width, value) };
            designware::fence();
        }
    }
}

impl ConfigSpace for Ecam {
    fn read32(&mut self, bdf: u16, offset: u16) -> u32 {
        let at = (bdf as u64) << 12 | offset as u64 & !3;
        if at >= self.bytes {
            return u32::MAX;
        }
        designware::fence();
        // SAFETY: inside the mapped configuration space.
        let value = unsafe { ((self.base + at) as *const u32).read_volatile() };
        designware::fence();
        value
    }
    fn write32(&mut self, bdf: u16, offset: u16, value: u32) {
        self.write(bdf, offset, 4, value);
    }
    fn write16(&mut self, bdf: u16, offset: u16, value: u16) {
        self.write(bdf, offset, 2, value as u32);
    }
    fn write8(&mut self, bdf: u16, offset: u16, value: u8) {
        self.write(bdf, offset, 1, value as u32);
    }
    fn unassigned(&self) -> bool {
        true
    }
}

impl crate::assign::Config for Ecam {
    fn read32(&mut self, bdf: u16, offset: u16) -> Option<u32> {
        Some(ConfigSpace::read32(self, bdf, offset))
    }
    fn write32(&mut self, bdf: u16, offset: u16, value: u32) -> Option<()> {
        ConfigSpace::write32(self, bdf, offset, value);
        Some(())
    }
    fn write16(&mut self, bdf: u16, offset: u16, value: u16) -> Option<()> {
        ConfigSpace::write16(self, bdf, offset, value);
        Some(())
    }
}

/// A capability's offset in a function's list, if it has one.
pub fn capability(config: &mut impl ConfigSpace, bdf: u16, id: u8) -> Option<u16> {
    if config.read32(bdf, COMMAND) & (1 << 20) == 0 {
        return None;
    }
    let mut at = config.read32(bdf, 0x34) & 0xfc;
    for _ in 0..48 {
        if at < 0x40 {
            return None;
        }
        let header = config.read32(bdf, at as u16);
        if header & 0xff == id as u32 {
            return Some(at as u16);
        }
        at = header >> 8 & 0xfc;
    }
    None
}

/// A type-0 function's BARs, as bus addresses, sized with decoding off unless the host has them sized as they
/// decode (`ConfigSpace::sizes_decoding`).
pub fn size_bars(config: &mut impl ConfigSpace, bdf: u16) -> [Bar; 6] {
    let mut bars = [Bar::default(); 6];
    let command = config.read32(bdf, COMMAND) & 0xffff;
    let quiet = !config.sizes_decoding();
    if quiet {
        config.write16(bdf, COMMAND, (command & !3) as u16);
    }
    let mut i = 0;
    while i < 6 {
        let at = 0x10 + i as u16 * 4;
        let low = config.read32(bdf, at);
        config.write32(bdf, at, u32::MAX);
        let probe = config.read32(bdf, at);
        config.write32(bdf, at, low);
        if probe == 0 || probe == u32::MAX && low == u32::MAX {
            i += 1;
            continue;
        }
        if low & 1 != 0 {
            let size = (!(probe & !3) & 0xffff) + 1;
            bars[i] = Bar { phys: (low & !3) as u64, size: size as u64, flags: Bar::IO };
            i += 1;
            continue;
        }
        let wide = low >> 1 & 3 == 2 && i < 5;
        let mut phys = (low & !0xf) as u64;
        let mut mask = (probe & !0xf) as u64 | 0xffff_ffff_0000_0000;
        if wide {
            let high = config.read32(bdf, at + 4);
            config.write32(bdf, at + 4, u32::MAX);
            let probe_high = config.read32(bdf, at + 4);
            config.write32(bdf, at + 4, high);
            phys |= (high as u64) << 32;
            mask = (probe_high as u64) << 32 | (probe & !0xf) as u64;
        }
        let mut flags = if wide { Bar::MEM64 } else { 0 };
        if low & 8 != 0 {
            flags |= Bar::PREFETCH;
        }
        bars[i] = Bar { phys, size: (!mask).wrapping_add(1), flags };
        i += if wide { 2 } else { 1 };
    }
    if quiet {
        config.write16(bdf, COMMAND, command as u16);
    }
    bars
}

pub fn map(resource: Handle, physical: u64, bytes: u64) -> Result<u64, Error> {
    let memory = sys::mem_physical(resource, physical, bytes)?;
    sys::vm_map(memory, 0, bytes, 0, dross_abi::vm::READ | dross_abi::vm::WRITE)
}

pub fn descriptor(boot: &Bootstrap, key: &str) -> Option<(u64, u64)> {
    let mut words = boot.value(key)?.split_whitespace().map(|word| u64::from_str_radix(word.strip_prefix("0x")?, 16).ok());
    Some((words.next()??, words.next()??))
}

/// The bootstrap's ECAM, on a host that has one.
pub fn claim_ecam(boot: &Bootstrap) -> Option<Ecam> {
    if boot.value("platform") != Some("pci-ecam") {
        return None;
    }
    let (base, bytes) = descriptor(boot, "ecam")?;
    let mapped = map(boot.handle("resource/ecam")?, base, bytes).ok()?;
    Some(Ecam { base: mapped, bytes })
}

/// Walks what firmware has numbered, reporting everything under `label`. The first function of `class`.
pub fn enumerate(config: &mut impl ConfigSpace, class: u32, label: &str) -> Option<u16> {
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
                let this = config.read32(bdf, 8) >> 8;
                let multifunction = config.read32(bdf, 12) >> 16 & 0x80 != 0;
                println!("{label}: PCI {:02x}:{:02x}.{function} {:04x}:{:04x} class {this:06x}", bus, device, id & 0xffff, id >> 16);
                if this >> 8 == 0x0604 {
                    let routing = config.read32(bdf, 0x18);
                    let (secondary, subordinate) = ((routing >> 8 & 0xff) as usize, (routing >> 16 & 0xff) as usize);
                    if let Some(port) = crate::port::read(|at| config.read32(bdf, at)) {
                        println!("{label}: PCI {:02x}:{:02x}.{function} {port}, to bus {secondary:02x}", bus, device);
                    }
                    if secondary > bus as usize && secondary <= subordinate {
                        buses[secondary] = true;
                    }
                }
                if this == class && found.is_none() {
                    found = Some(bdf);
                }
                if function == 0 && !multifunction {
                    break;
                }
            }
        }
    }
    found
}

pub struct Window {
    pub bus: u64,
    pub cpu: u64,
    pub bytes: u64,
    pub resource: Handle,
}

pub fn windows(boot: &Bootstrap) -> Vec<Window> {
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
/// otherwise firmware or the PCI owner has placed it. The window it's in and the CPU address.
pub fn register_bar(config: &mut impl ConfigSpace, bdf: u16, windows: &[Window]) -> Result<(Bar, Handle), &'static str> {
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
    if bus == 0 && config.unassigned() {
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

/// Whether the firmware's AML may write `width` bytes at `offset` of a function (`op::FIRMWARE_CONFIG_WRITE`): never the
/// IDs, the BARs or the expansion ROM, which pcid has read and handed out as they are, and, on a function a driver has
/// opened, not the command and status registers either, which are that driver's and pcid's (bus mastering, the pin).
/// The rest is the firmware's own business as on any OS: the routing registers of the PCI interrupt links, power
/// management, chipset registers. The configuration ports reach 256 bytes.
pub fn firmware_write_allowed(offset: u16, width: u16, opened: bool) -> bool {
    let end = offset + width;
    let overlaps = |start: u16, stop: u16| offset < stop && end > start;
    [1, 2, 4].contains(&width)
        && offset % width == 0
        && end <= 0x100
        && !overlaps(0, 4)
        && !overlaps(0x10, 0x28)
        && !overlaps(0x30, 0x34)
        && !(opened && overlaps(4, 8))
}

/// Turns the function's driver bits off: nothing masters the bus once this is done.
pub fn stop_function(config: &mut impl ConfigSpace, bdf: u16) {
    let command = config.read32(bdf, COMMAND) & 0xffff;
    let stopped = config.stopped(bdf, command);
    config.write16(bdf, COMMAND, stopped as u16);
}

/// The part of pcid's protocol a driver of one function uses.
pub struct Broker<C: ConfigSpace> {
    pub config: C,
    pub bdf: u16,
    pub class: u32,
    pub info: Info,
    pub resource: Handle,
    /// Each BAR's physical-memory grant: the host window it lies in.
    pub bar_resources: [Handle; 6],
    interrupts: Option<msix::Enabled>,
    /// A plain MSI route, for a function with no MSI-X: the notification it signals.
    msi_route: Option<Handle>,
    /// On a wired host: the driver has the function's line, and the pin is let onto it.
    line: Option<u16>, // low 16 bits of the routing register at the wired binding
    msi: Option<u16>,
    msix: Option<u16>,
    /// Serves the whole function (`function`), not BAR 0 and the command register alone (`new`).
    whole: bool,
    /// The expansion ROM, as BAR 6: its CPU address, size and window.
    pub rom: Option<(u64, u64, Handle)>,
}

impl<C: ConfigSpace> Broker<C> {
    pub fn new(config: C, bdf: u16, class: u32, info: Info, resource: Handle) -> Self {
        Self { config, bdf, class, info, resource, bar_resources: [resource; 6], interrupts: None, msi_route: None, line: None, msi: None, msix: None, whole: false, rom: None }
    }
    /// A broker for a whole function: every memory BAR, each in its own window, and configuration writes as pcid
    /// allows them (not the IDs, BARs, ROM, or the MSI and MSI-X capabilities).
    pub fn function(mut config: C, info: Info, bar_resources: [Handle; 6]) -> Self {
        let (msi, msix) = (capability(&mut config, info.bdf, 0x05), capability(&mut config, info.bdf, 0x11));
        Self { bdf: info.bdf, class: info.class, resource: bar_resources[0], bar_resources, info, config, interrupts: None, msi_route: None, line: None, msi, msix, whole: true, rom: None }
    }
    /// What a driver may write, by pcid's rule (pcid main.rs `write_allowed`). A broker made with `new` takes only the
    /// command register's driver bits.
    fn write_allowed(&mut self, offset: u16, width: u16) -> bool {
        let end = offset + width;
        let overlaps = |start: u16, stop: u16| offset < stop && end > start;
        if overlaps(0, 4) || overlaps(0x10, 0x28) || overlaps(0x30, 0x34) || end > 0x1000 {
            return false;
        }
        if let Some(at) = self.msi {
            let control = self.config.read32(self.bdf, at) >> 16;
            let len = if control & 0x80 != 0 { 14 } else { 10 } + if control & 0x100 != 0 { 10 } else { 0 };
            if overlaps(at, at + len) {
                return false;
            }
        }
        !self.msix.is_some_and(|at| overlaps(at, at + 12))
    }
    pub fn wired_routing(&self) -> Option<u16> { self.line }
    pub fn stop(&mut self) -> Result<(), Error> {
        stop_function(&mut self.config, self.bdf);
        self.disable_irqs().map(|_| ())
    }
    fn disable_irqs(&mut self) -> Result<u64, Error> {
        if self.line.is_some() {
            // The pin comes off the line, where the function has the bit for it. The binding is the driver's
            // handle and goes with the driver; a function too old for the bit is quiet once its driver's next
            // run has reset it, and until then the kernel holds a line that won't go quiet to a slow rate.
            let command = self.config.read32(self.bdf, COMMAND) & 0xffff;
            self.config.write16(self.bdf, COMMAND, (command | COMMAND_INTX_OFF) as u16);
            self.line = None;
            return Ok(0);
        }
        if let (Some(at), Some(notification)) = (self.msi, self.msi_route) {
            let control = (self.config.read32(self.bdf, at) >> 16) as u16;
            self.config.write16(self.bdf, at + 2, control & !1);
            if self.config.read32(self.bdf, at) >> 16 & 1 != 0 {
                return Err(Error::Busy);
            }
            self.config.release_msi()?;
            let _ = sys::close(notification);
            self.msi_route = None;
            return Ok(0);
        }
        if let Some(enabled) = self.interrupts.take() {
            if let Err(enabled) = enabled.disable(&mut self.config, self.bdf) {
                self.interrupts = Some(enabled); return Err(Error::Busy);
            }
        } else {
            // Setup can fail after the shared receiver has acquired resources
            // but before an Enabled exists. Its quarantine must still surface.
            self.config.release_msi()?;
        }
        Ok(0)
    }
    fn answer(&mut self, request: Request) -> (Result<u64, Error>, Vec<u8>, Option<Handle>) {
        let own = request.bdf == self.bdf as u32;
        let width = request.b;
        let aligned = [1, 2, 4].contains(&width) && request.a.is_multiple_of(width) && request.a + width <= 4096;
        match request.op {
            op::FIND if request.a == 1 << 63 | self.class as u64 => (Ok(self.bdf as u64), Vec::new(), None),
            op::OPEN if own => (Ok(0), self.info.encode(), None),
            op::CONFIG_READ if own && aligned => {
                let word = self.config.read32(self.bdf, request.a as u16 & !3);
                let value = word >> ((request.a & 3) * 8);
                let mask = if width == 4 { u32::MAX } else { (1 << (width * 8)) - 1 };
                (Ok((value & mask) as u64), Vec::new(), None)
            }
            op::CONFIG_WRITE if own && request.a == COMMAND as u64 && width == 2 => {
                let current = self.config.read32(self.bdf, COMMAND) & 0xffff;
                let bits = self.config.driver_bits();
                let value = current & !bits | request.c as u32 & bits;
                self.config.write16(self.bdf, COMMAND, value as u16);
                (Ok(0), Vec::new(), None)
            }
            // The expansion ROM's decode enable, so a driver can read its card's ROM (Cedar's ATOM BIOS); its address
            // stays where pcid placed it.
            op::CONFIG_WRITE if own && self.whole && request.a == 0x30 && width == 4
                && (request.c as u32 ^ self.config.read32(self.bdf, 0x30)) & !1 == 0 => {
                self.config.write32(self.bdf, 0x30, request.c as u32);
                (Ok(0), Vec::new(), None)
            }
            op::CONFIG_WRITE if own && aligned && self.whole
                && self.write_allowed(request.a as u16, width as u16) => {
                let at = request.a as u16;
                match width {
                    1 => self.config.write8(self.bdf, at, request.c as u8),
                    2 => self.config.write16(self.bdf, at, request.c as u16),
                    _ => self.config.write32(self.bdf, at, request.c as u32),
                }
                (Ok(0), Vec::new(), None)
            }
            op::MAP_BAR if own && self.whole && request.a == 6 => match self.rom {
                Some((cpu, bytes, resource)) => match sys::mem_physical(resource, cpu, bytes) {
                    Ok(memory) => (Ok(0), Vec::new(), Some(memory)),
                    Err(error) => (Err(error), Vec::new(), None),
                },
                None => (Err(Error::NotFound), Vec::new(), None),
            },
            // An I/O BAR, on a host with I/O space: its ports as a grant, which the driver enables for itself.
            op::MAP_BAR if own && self.whole && request.a < 6 && self.info.bars[request.a as usize].flags & Bar::IO != 0 => {
                let bar = self.info.bars[request.a as usize];
                if bar.size == 0 || self.config.io_space().is_none() {
                    return (Err(Error::InvalidArgs), Vec::new(), None);
                }
                match sys::resource_sub(self.bar_resources[request.a as usize], bar.phys, bar.size) {
                    Ok(ports) => (Ok(0), Vec::new(), Some(ports)),
                    Err(error) => (Err(error), Vec::new(), None),
                }
            }
            op::MAP_BAR if own && (request.a == 0 || self.whole && request.a < 6) => {
                let bar = self.info.bars[request.a as usize];
                if bar.size == 0 || bar.flags & Bar::IO != 0 {
                    return (Err(Error::InvalidArgs), Vec::new(), None);
                }
                let base = bar.phys & !0xfff;
                let size = (bar.phys + bar.size - base).next_multiple_of(4096);
                // b = 1: the BAR as a physical-memory grant of its own, from which the driver makes memory for parts
                // of it (gpud hands out Cedar's VRAM buffers this way).
                let grant = if request.b == 1 && self.whole {
                    sys::resource_sub(self.bar_resources[request.a as usize], base, size)
                } else {
                    sys::mem_physical(self.bar_resources[request.a as usize], base, size)
                };
                match grant {
                    Ok(memory) => (Ok(0), Vec::new(), Some(memory)),
                    Err(error) => (Err(error), Vec::new(), None),
                }
            }
            // No IOMMU domain or plain MSI. MSI-X attachments are handled by serve below.
            op::DISABLE_IRQS if own => (self.disable_irqs(), Vec::new(), None),
            op::DOMAIN | op::MSI | op::MSI_VECTOR if own => (Err(Error::NotFound), Vec::new(), None),
            _ => (Err(Error::AccessDenied), Vec::new(), None),
        }
    }

    /// A function's one MSI, routed through the platform's receiver to `notification`.
    fn enable_msi(&mut self, notification: Handle, bits: u64, index: u64) -> Result<Handle, Error> {
        let at = self.msi.ok_or(Error::NotFound)?;
        if index != 0 || bits == 0 || self.msi_route.is_some() {
            return Err(Error::InvalidArgs);
        }
        let control = (self.config.read32(self.bdf, at) >> 16) as u16;
        if control & 1 != 0 {
            return Err(Error::Busy);
        }
        let token = sys::dup(notification, dross_abi::rights::ALL)?;
        let (address, data) = match self.config.allocate_msi(notification, bits) {
            Ok(route) => route,
            Err(error) => { let _ = sys::close(token); return Err(error); }
        };
        let wide = control & 0x80 != 0;
        if !wide && address >> 32 != 0 {
            let _ = self.config.release_msi();
            let _ = sys::close(token);
            return Err(Error::OutOfRange);
        }
        self.config.write32(self.bdf, at + 4, address as u32);
        if wide {
            self.config.write32(self.bdf, at + 8, (address >> 32) as u32);
        }
        self.config.write16(self.bdf, at + if wide { 12 } else { 8 }, data);
        if control & 0x100 != 0 {
            // Per-vector masking: unmask the one vector.
            self.config.write32(self.bdf, at + if wide { 16 } else { 12 }, 0);
        }
        // One vector, enabled.
        self.config.write16(self.bdf, at + 2, (control & !0x70) | 1);
        self.msi_route = Some(notification);
        println!("pci-function: {:04x} MSI address={address:#x} data={data}", self.bdf);
        Ok(token)
    }

    /// The function's wired line, for a host with no messages: the reply's handle is the line's binding.
    fn enable_line(&mut self, notification: Handle, bits: u64, index: u64) -> Result<Handle, Error> {
        if index != 0 || bits == 0 {
            return Err(Error::InvalidArgs);
        }
        if self.line.is_some() {
            return Err(Error::Busy);
        }
        let routing = self.config.read32(self.bdf, 0x3c) as u16;
        let irq = self.config.bind_line(self.bdf, notification, bits)?;
        let command = self.config.read32(self.bdf, COMMAND) & 0xffff;
        self.config.write16(self.bdf, COMMAND, (command & !COMMAND_INTX_OFF) as u16);
        self.line = Some(routing);
        Ok(irq)
    }

    /// One request and the handles it carried: the reply's status, payload and handle.
    pub fn request(&mut self, request: Request, handles: &[Handle]) -> (Result<u64, Error>, Vec<u8>, Option<Handle>) {
        let irq_request = matches!(request.op, op::MSI | op::MSI_VECTOR)
            && request.bdf == self.bdf as u32 && handles.len() == 1 && self.interrupts.is_none();
        if irq_request && self.whole && self.config.wired() {
            let bound = self.enable_line(handles[0], request.a, request.c);
            // The binding holds the notification itself.
            let _ = sys::close(handles[0]);
            return match bound {
                Ok(irq) => (Ok(op::WIRED), Vec::new(), Some(irq)),
                Err(error) => (Err(error), Vec::new(), None),
            };
        }
        if irq_request
            && self.msix.is_none() && self.whole {
            return match self.enable_msi(handles[0], request.a, request.c) {
                Ok(token) => (Ok(0), Vec::new(), Some(token)),
                Err(error) => { let _ = sys::close(handles[0]); (Err(error), Vec::new(), None) }
            };
        }
        if irq_request {
            return match msix::Enabled::enable(&mut self.config, &self.info, self.bar_resources[0], handles[0], request.a, request.c) {
                Ok((enabled, token)) => { self.interrupts = Some(enabled); (Ok(0), Vec::new(), Some(token)) },
                Err(error) => { let _ = sys::close(handles[0]); (Err(error), Vec::new(), None) }
            };
        }
        for &handle in handles { let _ = sys::close(handle); }
        self.answer(request)
    }

    /// Answers everything waiting. False once the driver can't be answered, or has gone.
    pub fn serve(&mut self, channel: Handle) -> bool {
        let mut bytes = [0u8; 64];
        let mut handles = [Handle(0); 2];
        loop {
            let (length, attached) = match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                Ok(read) => read,
                Err(Error::ShouldWait | Error::TimedOut) => return true,
                Err(_) => return false,
            };
            let Some(request) = Request::decode(&bytes[..length]) else {
                for &handle in &handles[..attached] { let _ = sys::close(handle); }
                return false;
            };
            let (status, payload, handle) = self.request(request, &handles[..attached]);
            let reply = pci::reply(status, &payload);
            if sys::channel_write(channel, &reply, handle.as_slice()).is_err() {
                if let Some(handle) = handle { let _ = sys::close(handle); }
                return false;
            }
        }
    }
}

impl<C: ConfigSpace> Drop for Broker<C> {
    fn drop(&mut self) {
        if self.stop().is_err() {
            if let Some(enabled) = self.interrupts.take() { core::mem::forget(enabled); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_firmware_writes_routing_and_power_registers_but_never_ids_bars_rom_or_a_drivers_command() {
        // An ALi M1533's PCI interrupt routing (0x48-0x4b) and a power management register.
        assert!(firmware_write_allowed(0x48, 4, false));
        assert!(firmware_write_allowed(0x4a, 1, true));
        assert!(firmware_write_allowed(0xe0, 2, true));
        // The command register of a function nobody has opened, but not of one a driver has.
        assert!(firmware_write_allowed(4, 2, false));
        assert!(!firmware_write_allowed(4, 2, true));
        assert!(!firmware_write_allowed(6, 2, true));
        assert!(!firmware_write_allowed(4, 4, true));
        assert!(firmware_write_allowed(8, 4, true));
        // IDs, every BAR, the ROM, whichever width reaches them.
        for (offset, width) in [(0, 1), (2, 2), (0, 4), (0x10, 4), (0x24, 4), (0x26, 2), (0x30, 4), (0x33, 1)] {
            assert!(!firmware_write_allowed(offset, width, false), "{offset:#x}/{width}");
        }
        assert!(firmware_write_allowed(0x2c, 4, false));
        assert!(firmware_write_allowed(0x3c, 1, true));
        // Widths the configuration ports don't have, a misaligned register, and past the 256 bytes they reach.
        for (offset, width) in [(0x40, 3), (0x40, 8), (0x41, 2), (0x42, 4), (0xfe, 4), (0x100, 1), (0xffc, 4)] {
            assert!(!firmware_write_allowed(offset, width, false), "{offset:#x}/{width}");
        }
    }

    #[test]
    fn failed_setup_quarantine_is_checked_without_an_enabled_route_and_on_retry() {
        struct FailedSetup { command: u16, releases: usize }
        impl ConfigSpace for FailedSetup {
            fn read32(&mut self, _: u16, at: u16) -> u32 {
                assert_eq!(at, COMMAND); self.command as u32
            }
            fn write16(&mut self, _: u16, at: u16, value: u16) {
                assert_eq!(at, COMMAND); self.command = value;
            }
            fn write32(&mut self, _: u16, _: u16, _: u32) { unreachable!() }
            fn write8(&mut self, _: u16, _: u16, _: u8) { unreachable!() }
            fn release_msi(&mut self) -> Result<(), Error> {
                self.releases += 1;
                Err(Error::NoResources)
            }
        }
        let config = FailedSetup { command: COMMAND_DRIVER_BITS as u16, releases: 0 };
        let info = Info { bdf: 0x600, vendor: 0x8086, device: 0xf1a5, class: 0x010802, bars: Default::default() };
        let mut broker = Broker::new(config, 0x600, 0x010802, info, Handle(0));
        assert_eq!(broker.stop(), Err(Error::NoResources));
        assert_eq!(broker.config.command as u32 & COMMAND_DRIVER_BITS, 0);
        assert_eq!(broker.stop(), Err(Error::NoResources));
        assert_eq!(broker.config.releases, 2);
        assert!(broker.interrupts.is_none());
    }
    /// A function's configuration space as words, with an MSI capability (64-bit, no masking) at 0x50.
    struct Space { words: [u32; 1024], releases: usize, route: (u64, u16) }
    impl Space {
        fn new() -> Self {
            let mut words = [0u32; 1024];
            words[0] = 0x0010_1b36;
            words[1] = 1 << 20;
            words[0x34 / 4] = 0x50;
            words[0x50 / 4] = 0x0080_0005;
            Self { words, releases: 0, route: (0x8000_1000, 7) }
        }
    }
    impl ConfigSpace for Space {
        fn read32(&mut self, _: u16, at: u16) -> u32 { self.words[at as usize / 4] }
        fn write32(&mut self, _: u16, at: u16, value: u32) { self.words[at as usize / 4] = value; }
        fn write16(&mut self, _: u16, at: u16, value: u16) {
            let word = &mut self.words[at as usize / 4];
            let shift = (at & 2) * 8;
            *word = *word & !(0xffff << shift) | (value as u32) << shift;
        }
        fn write8(&mut self, _: u16, at: u16, value: u8) {
            let word = &mut self.words[at as usize / 4];
            let shift = (at & 3) * 8;
            *word = *word & !(0xff << shift) | (value as u32) << shift;
        }
        fn allocate_msi(&mut self, _: Handle, _: u64) -> Result<(u64, u16), Error> { Ok(self.route) }
        fn release_msi(&mut self) -> Result<(), Error> { self.releases += 1; Ok(()) }
    }
    fn whole() -> Broker<Space> {
        let info = Info { bdf: 0x100, vendor: 0x1b36, device: 0x10, class: 0x0c0330, bars: Default::default() };
        Broker::function(Space::new(), info, [Handle(0); 6])
    }
    #[test]
    fn a_whole_function_writes_its_registers_but_not_ids_bars_rom_or_msi() {
        let mut broker = whole();
        assert_eq!(broker.msi, Some(0x50));
        for (at, width, allowed) in [(0x40, 4, true), (0x44, 2, true), (0x4c, 1, true), (0x00, 4, false), (0x10, 4, false),
                                     (0x24, 4, false), (0x30, 4, false), (0x50, 4, false), (0x5c, 2, false), (0x60, 4, true)] {
            assert_eq!(broker.write_allowed(at, width), allowed, "{at:#x}+{width}");
        }
        let request = Request { op: op::CONFIG_WRITE, bdf: 0x100, a: 0x44, b: 2, c: 0xbeef };
        assert!(broker.answer(request).0.is_ok());
        assert_eq!(broker.config.words[0x44 / 4] & 0xffff, 0xbeef);
        let request = Request { op: op::CONFIG_WRITE, bdf: 0x100, a: 0x10, b: 4, c: 0 };
        assert_eq!(broker.answer(request).0, Err(Error::AccessDenied));
        // The ROM's enable bit, and nothing else of its BAR.
        broker.config.words[0x30 / 4] = 0xc000_0000;
        assert!(broker.answer(Request { op: op::CONFIG_WRITE, bdf: 0x100, a: 0x30, b: 4, c: 0xc000_0001 }).0.is_ok());
        assert_eq!(broker.config.words[0x30 / 4], 0xc000_0001);
        assert_eq!(broker.answer(Request { op: op::CONFIG_WRITE, bdf: 0x100, a: 0x30, b: 4, c: 0xd000_0001 }).0, Err(Error::AccessDenied));
    }
    #[test]
    fn plain_msi_is_programmed_enabled_and_torn_down() {
        let mut broker = whole();
        broker.msi_route = Some(Handle(9));
        // Enabled by an earlier run's route: a second enable is refused, and disabling releases the route once.
        broker.config.words[0x50 / 4] |= 1 << 16;
        assert_eq!(broker.disable_irqs(), Ok(0));
        assert_eq!(broker.config.words[0x50 / 4] >> 16 & 1, 0);
        assert_eq!(broker.config.releases, 1);
        assert!(broker.msi_route.is_none());
    }

}
