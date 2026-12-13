//! A PC's PCI as its BIOS left it (`platform pc`): configuration through ports 0xCF8 and 0xCFC, each function's
//! interrupt a wired line of the two 8259s that the BIOS routed its pin to, and BARs in memory and in I/O space,
//! already placed.
//!
//! Such a machine has no messages to signal interrupts with (no APIC to take them) and nothing that routes the lines
//! apart, so functions share them: the kernel tells every owner of a line and opens it again when each has answered
//! (kernel/src/platform/pc/irq.rs). It has no IOMMU either: drivers get physical DMA from init, as on the Unmatched.
use crate::function::{COMMAND_DRIVER_BITS, ConfigSpace, Window};
use crate::pc_rules::{ALI_M1533, ALI_M1533_HANG, NoLine, address, line, reaches_guarded, stopped};
use alloc::vec::Vec;
use dross_abi::Error;
use dross_rt::{Handle, bootstrap::Bootstrap, pci, port::Ports, println, sys};

/// The address register (`pc_rules::address`), at the first of the configuration ports.
const ADDRESS: u16 = 0;
/// The four bytes of the register the address selects.
const DATA: u16 = 4;

#[derive(Clone, Copy)]
pub struct Host {
    /// 0xCF8 to 0xCFF. One address register serves every access, so only one thread of one process may use it.
    config: Ports,
    /// The interrupt controllers' lines.
    lines: Handle,
    /// The lines the BIOS made level-triggered: those it routed PCI pins to.
    level: u16,
    /// I/O space, which I/O BARs are grants of.
    io: Handle,
    /// A function with a register nothing may write.
    guarded: Option<u16>,
    socket: Option<crate::pc_sleep::cardbus::Mapping>,
}

impl Host {
    /// The bootstrap's host: its configuration ports, interrupt lines and I/O space, as init hands them on.
    pub fn claim(boot: &Bootstrap) -> Result<Self, &'static str> {
        let grant = boot.handle("resource/pci-config").ok_or("no configuration ports")?;
        let config = Ports::claim(grant, 0xcf8, 8).map_err(|_| "configuration ports refused")?;
        // The address register keeps what is written to it only where this mechanism exists.
        let (before, probe) = (config.read32(ADDRESS), address(0, 0).expect("the first register"));
        config.write32(ADDRESS, probe);
        let kept = config.read32(ADDRESS);
        config.write32(ADDRESS, before);
        if kept != probe {
            return Err("no PCI configuration through ports 0xCF8 and 0xCFC");
        }
        let lines = boot.handle("resource/gsi").ok_or("no interrupt lines")?;
        let io = boot.handle("resource/ioport").ok_or("no I/O space")?;
        let level = boot.value_u64("irq-level-lines").ok_or("no level-triggered lines named")? as u16;
        let mut host = Self { config, lines, level, io, guarded: None, socket: None };
        host.socket = crate::pc_sleep::cardbus::Mapping::claim(&mut host, boot.handle("resource/physical"));
        host.guarded = (0..32u16).map(|device| device << 3).find(|&bdf| host.read32(bdf, 0) == ALI_M1533);
        if let Some(bdf) = host.guarded {
            println!("pcid: {} is ALi's M1533: its register {ALI_M1533_HANG:#x} is never written", pci::bdf_string(bdf));
        }
        Ok(host)
    }
    /// All of physical memory as one window: BARs are where the BIOS put them, and the kernel refuses any that
    /// would lie over RAM when a driver asks for its memory.
    pub fn windows(boot: &Bootstrap) -> Vec<Window> {
        boot.handle("resource/physical").map(|resource| Window { bus: 0, cpu: 0, bytes: 1 << 32, resource }).into_iter().collect()
    }
    fn refused(&self, bdf: u16, offset: u16, width: u16) -> bool {
        let refused = reaches_guarded(self.guarded, bdf, offset, width);
        if refused {
            println!("pcid: {} register {ALI_M1533_HANG:#x} left alone", pci::bdf_string(bdf));
        }
        refused
    }
}

impl ConfigSpace for Host {
    fn ricoh_socket(&mut self, base: u32) -> Option<crate::pc_sleep::cardbus::Socket> {
        self.socket?.sample(base)
    }
    fn read32(&mut self, bdf: u16, offset: u16) -> u32 {
        let Some(address) = address(bdf, offset) else { return u32::MAX };
        self.config.write32(ADDRESS, address);
        self.config.read32(DATA)
    }
    fn write32(&mut self, bdf: u16, offset: u16, value: u32) {
        if let Some(address) = address(bdf, offset).filter(|_| !self.refused(bdf, offset & !3, 4)) {
            self.config.write32(ADDRESS, address);
            self.config.write32(DATA, value);
        }
    }
    fn write16(&mut self, bdf: u16, offset: u16, value: u16) {
        if let Some(address) = address(bdf, offset).filter(|_| !self.refused(bdf, offset & !1, 2)) {
            self.config.write32(ADDRESS, address);
            self.config.write16(DATA + (offset & 2), value);
        }
    }
    fn write8(&mut self, bdf: u16, offset: u16, value: u8) {
        if let Some(address) = address(bdf, offset).filter(|_| !self.refused(bdf, offset, 1)) {
            self.config.write32(ADDRESS, address);
            self.config.write8(DATA + (offset & 3), value);
        }
    }
    fn wired(&self) -> bool {
        true
    }
    /// The line the function's pin is routed to, as its Interrupt Line register says: as the BIOS set it, or acpid
    /// after it routed a pin the BIOS left off (acpi_runtime::links), and only if the BIOS made the line level-triggered.
    fn bind_line(&mut self, bdf: u16, notification: Handle, bits: u64) -> Result<Handle, Error> {
        let name = pci::bdf_string(bdf);
        let line = match line(self.read32(bdf, 8) >> 8, self.read32(bdf, 0x3c), self.level) {
            Ok(line) => line,
            Err(why) => {
                match why {
                    NoLine::CompatibilityIde => println!("pcid: {name} is an IDE controller in compatibility mode: its interrupts are lines 14 and 15"),
                    NoLine::NoPin => {}
                    NoLine::Unrouted(line) => println!("pcid: {name} has no interrupt line from the BIOS (it says {line})"),
                    NoLine::Edge(line) => println!("pcid: {name} names line {line}, which the BIOS left edge-triggered: not a PCI interrupt's"),
                }
                return Err(Error::NotFound);
            }
        };
        let bound = sys::irq_bind_flags(self.lines, line, notification, bits, 0, 0);
        match &bound {
            Ok(_) => println!("pcid: {name} interrupts on line {line}"),
            Err(error) => println!("pcid: {name} line {line}: {error:?}"),
        }
        bound
    }
    fn stopped(&mut self, bdf: u16, command: u32) -> u32 {
        stopped(self.read32(bdf, 8) >> 8, command)
    }
    /// A driver may also turn on I/O decoding, for a function the BIOS left off.
    fn driver_bits(&self) -> u32 {
        COMMAND_DRIVER_BITS | 1
    }
    fn io_space(&self) -> Option<Handle> {
        Some(self.io)
    }
    /// BARs are sized as the systems of these machines' time sized them, with nothing turned off. A function's
    /// fixed addresses go with its decoding (the disk controller's task file, the display's text buffer, the ISA
    /// bridge's timer and interrupt controllers), and the kernel and the drivers init starts beside pcid are
    /// using those; pcid can be switched out between turning decoding off and on again, so it would not be brief.
    /// A BAR is away from its place only from the write that sizes it to the next, and nothing has a BAR yet.
    fn sizes_decoding(&self) -> bool {
        true
    }
}
