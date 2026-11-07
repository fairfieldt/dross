//! One PCI function served to its driver over pcid's protocol, for a platform with no pcid: the function's configuration, its
//! command register's driver bits, and its register BAR. No IOMMU domains or vectors, so a driver goes on with physical DMA and polling.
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

pub trait ConfigSpace {
    fn read32(&mut self, bdf: u16, offset: u16) -> u32;
    fn write32(&mut self, bdf: u16, offset: u16, value: u32);
    fn write16(&mut self, bdf: u16, offset: u16, value: u16);
    fn allocate_msi(&mut self, _notification: Handle, _bits: u64) -> Result<(u64, u16), Error> { Err(Error::NotFound) }
    /// Called only after MSI-X and bus mastering have been disabled.
    fn release_msi(&mut self) -> Result<(), Error> { Ok(()) }
    /// Whether nothing else has placed BARs on this host: QEMU's.
    fn unassigned(&self) -> bool {
        false
    }
}

/// QEMU virt's host: configuration space mapped whole.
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
    fn unassigned(&self) -> bool {
        true
    }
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

/// Turns the function's driver bits off: nothing masters the bus once this is done.
pub fn stop_function(config: &mut impl ConfigSpace, bdf: u16) {
    let command = config.read32(bdf, COMMAND) & 0xffff;
    config.write16(bdf, COMMAND, (command & !COMMAND_DRIVER_BITS) as u16);
}

/// The part of pcid's protocol a driver of one function uses.
pub struct Broker<C: ConfigSpace> {
    pub config: C,
    pub bdf: u16,
    pub class: u32,
    pub info: Info,
    pub resource: Handle,
    interrupts: Option<msix::Enabled>,
}

impl<C: ConfigSpace> Broker<C> {
    pub fn new(config: C, bdf: u16, class: u32, info: Info, resource: Handle) -> Self {
        Self { config, bdf, class, info, resource, interrupts: None }
    }
    pub fn stop(&mut self) -> Result<(), Error> {
        stop_function(&mut self.config, self.bdf);
        self.disable_irqs().map(|_| ())
    }
    fn disable_irqs(&mut self) -> Result<u64, Error> {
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
                let value = current & !COMMAND_DRIVER_BITS | request.c as u32 & COMMAND_DRIVER_BITS;
                self.config.write16(self.bdf, COMMAND, value as u16);
                (Ok(0), Vec::new(), None)
            }
            op::MAP_BAR if own && request.a == 0 => match sys::mem_physical(self.resource, self.info.bars[0].phys, self.info.bars[0].size) {
                Ok(memory) => (Ok(0), Vec::new(), Some(memory)),
                Err(error) => (Err(error), Vec::new(), None),
            },
            // No IOMMU domain and no vector: the driver goes on with explicit physical DMA and polling.
            op::DISABLE_IRQS if own => (self.disable_irqs(), Vec::new(), None),
            op::DOMAIN | op::MSI if own => (Err(Error::NotFound), Vec::new(), None),
            _ => (Err(Error::AccessDenied), Vec::new(), None),
        }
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
            let (status, payload, handle) = if request.op == op::MSI && request.bdf == self.bdf as u32
                && attached == 1 && self.interrupts.is_none() {
                match msix::Enabled::enable(&mut self.config, &self.info, self.resource, handles[0], request.a, request.c) {
                    Ok((enabled, token)) => { self.interrupts = Some(enabled); (Ok(0), Vec::new(), Some(token)) },
                    Err(error) => { let _ = sys::close(handles[0]); (Err(error), Vec::new(), None) }
                }
            } else {
                for &handle in &handles[..attached] { let _ = sys::close(handle); }
                self.answer(request)
            };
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
}
