//! PCI interrupts routed through the firmware's tables, on a machine whose interrupts are the two 8259s' lines (the
//! PIC model, which uACPI starts in and the 32-bit PC keeps). A PCI root bridge's `_PRT` names the interrupt link
//! (PNP0C0F) each device's pin is wired to, and the link's `_CRS`, `_PRS` and `_SRS` say and set the line the chipset's
//! router sends it to. A BIOS routes what it boots with and may leave a link off: the Sony VAIO PCG-C1MSX leaves its
//! second USB controller's after a cold start. Each function's Interrupt Line register (0x3c) is where the line is
//! written down, by the BIOS at its start and here after a link changes, and where the PCI service reads it
//! (user/pcid/src/pc.rs).
//!
//! Configuration space is the host's (`Host::pci_read` and `pci_write`), as the AML's is. Only bus 0: a root bridge's
//! `_PRT` describes the devices on its own bus.
use crate::resources::{self, Resource};
use crate::{Arg, INVALID_ARGUMENT, NOT_FOUND, PciAddress, Result, Runtime, Status, host};
use alloc::{ffi::CString, format, vec::Vec};
use core::ffi::CStr;

/// The Interrupt Line register; the Interrupt Pin register follows it.
const INTERRUPT: usize = 0x3c;
/// What the Interrupt Line register says for a function with no line.
pub const NO_LINE: u8 = 0xff;

/// One entry of a root bridge's `_PRT`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    /// The device on the bridge's bus, and its function (0xffff for all of them, as `_PRT` always has).
    pub device: u8,
    pub function: u16,
    /// 0 for INTA to 3 for INTD.
    pub pin: u8,
    /// The link, by absolute path; None for a fixed interrupt, which `index` then is.
    pub link: Option<CString>,
    pub index: u32,
}

/// A function on bus 0 with an interrupt pin, as its registers were read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Function {
    pub device: u8,
    pub function: u8,
    /// Class, subclass and programming interface.
    pub class: u32,
    /// 1 for INTA to 4 for INTD, as the Interrupt Pin register says.
    pub pin: u8,
    /// The Interrupt Line register.
    pub line: u8,
}
impl Function {
    pub fn bdf(&self) -> u16 {
        (self.device as u16) << 3 | self.function as u16
    }
    /// Whether the register names a line a PCI pin can have: 3 to 15, since 0 to 2 are the timer's, the keyboard's
    /// and the second controller's. The PCI service takes no other (user/pcid/src/pc/rules.rs).
    pub fn routed(&self) -> bool {
        (3..16).contains(&self.line)
    }
    /// An IDE controller with a channel in compatibility mode interrupts on ISA lines 14 and 15, not through its pin.
    pub fn compatibility_ide(&self) -> bool {
        self.class >> 8 == 0x0101 && self.class & 0x05 != 0x05
    }
    /// The pin as a letter, for logs.
    pub fn pin_name(&self) -> char {
        (b'A' + self.pin.wrapping_sub(1).min(25)) as char
    }
}

/// What became of a function the BIOS left without a line (`Routing::route_unrouted`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Its pin's link was already on `line` (or the pin has a fixed interrupt, `link` None): only the register was
    /// behind, and now says it.
    Recorded { function: Function, link: Option<CString>, line: u8 },
    /// The link was off: its `_SRS` put it on `line`, which its `_CRS` then read back, and the register says it.
    Routed { function: Function, link: CString, line: u8 },
    /// The bridge's `_PRT` has no entry for the pin.
    NoEntry { function: Function },
    /// None of the lines the link's `_PRS` offers (`possible`, a mask) is one known to be level-triggered.
    NoLine { function: Function, link: Option<CString>, possible: u16 },
    /// The link's `_SRS` ran, but its `_CRS` says it is on `now`, not `line`.
    NotTaken { function: Function, link: CString, line: u8, now: Option<u8> },
    /// AML or a configuration access failed.
    Failed { function: Function, link: Option<CString>, status: Status },
}

/// The line to put a link that has none on: of the lines its `_PRS` offers (`possible`, a mask), one that PCI already
/// uses (`others`: the lines the other links are on, which the BIOS made level-triggered when it routed them) or the
/// SCI's (`sci`: level-triggered and shareable by ACPI's rules); of those the one most links share, then the SCI's,
/// then the lowest. None if the link offers none of them: a line the BIOS left edge-triggered is an ISA device's, and
/// the PCI service refuses it.
pub fn choose(possible: u16, others: &[u8], sci: Option<u8>) -> Option<u8> {
    (3..16u8)
        .filter(|&line| possible >> line & 1 != 0)
        .map(|line| (others.iter().filter(|&&other| other == line).count(), sci == Some(line), line))
        .filter(|&(sharing, sci, _)| sharing > 0 || sci)
        .max_by_key(|&(sharing, sci, line)| (sharing, sci, core::cmp::Reverse(line)))
        .map(|(_, _, line)| line)
}

/// The line a resource template names: an IRQ descriptor's lowest bit or an Extended Interrupt's first line, if it
/// is one a PCI pin can have.
pub fn line_of(template: &[Resource]) -> Option<u8> {
    template
        .iter()
        .find_map(|resource| match *resource {
            Resource::Irq { mask, .. } => Some((mask != 0).then(|| mask.trailing_zeros()).unwrap_or(0)),
            Resource::ExtendedIrq { first, .. } => Some(first),
            _ => None,
        })
        .and_then(|line| u8::try_from(line).ok())
        .filter(|line| (3..16).contains(line))
}

/// The lines a resource template offers, as a mask: an IRQ descriptor's, or an Extended Interrupt's below 16.
pub fn lines_offered(template: &[Resource]) -> u16 {
    template.iter().fold(0, |mask, resource| match *resource {
        Resource::Irq { mask: lines, .. } | Resource::ExtendedIrq { mask: lines, .. } => mask | lines,
        _ => mask,
    })
}

fn method(object: &CStr, name: &str) -> CString {
    CString::new(format!("{}.{name}", object.to_str().unwrap_or("?"))).expect("ACPI path")
}
fn template(runtime: &mut Runtime, link: &CStr, name: &str) -> Result<Vec<Resource>> {
    resources::parse(runtime.evaluate(&method(link, name), &[])?.bytes()?).ok_or(INVALID_ARGUMENT)
}
/// The line a link is on now: None when its `_STA` says it is off, or its `_CRS` names no line.
pub fn current(runtime: &mut Runtime, link: &CStr) -> Result<Option<u8>> {
    // A link without `_STA` is on (ACPI's default, 0x0f); bit 1 is "enabled".
    match runtime.evaluate(&method(link, "_STA"), &[]) {
        Ok(status) if status.integer().is_ok_and(|status| status & 2 == 0) => return Ok(None),
        _ => {}
    }
    Ok(line_of(&template(runtime, link, "_CRS")?))
}
/// The lines a link's `_PRS` offers, as a mask.
pub fn possible(runtime: &mut Runtime, link: &CStr) -> Result<u16> {
    Ok(lines_offered(&template(runtime, link, "_PRS")?))
}

fn config(device: u8, function: u8, offset: usize, width: u8) -> Result<u32> {
    host().pci_read(PciAddress { segment: 0, bus: 0, device, function }, offset, width)
}

/// Every function on bus 0 with an interrupt pin, read through the host.
fn scan() -> Vec<Function> {
    let mut found = Vec::new();
    for device in 0..32u8 {
        let present = |function| config(device, function, 0, 2).is_ok_and(|vendor| vendor != 0xffff && vendor != 0);
        if !present(0) {
            continue;
        }
        let functions = if config(device, 0, 0x0e, 1).is_ok_and(|header| header & 0x80 != 0) { 8 } else { 1 };
        for function in (0..functions).filter(|&function| present(function)) {
            let (Ok(class), Ok(interrupt)) = (config(device, function, 8, 4), config(device, function, INTERRUPT, 2)) else {
                continue;
            };
            let pin = (interrupt >> 8) as u8;
            if (1..=4).contains(&pin) {
                found.push(Function { device, function, class: class >> 8, pin, line: interrupt as u8 });
            }
        }
    }
    found
}

/// The first PCI root bridge's routing and the functions on its bus.
pub struct Routing {
    /// The bridge (PNP0A03), by absolute path.
    pub bridge: CString,
    pub routes: Vec<Route>,
    pub functions: Vec<Function>,
    /// The FADT's SCI line, if it is one of the 8259s'.
    pub sci: Option<u8>,
}

impl Routing {
    /// The first root bridge's `_PRT` and the functions with a pin on bus 0. Reads only: nothing is set.
    pub fn read(runtime: &mut Runtime) -> Result<Self> {
        let bridge = runtime.find_devices(c"PNP0A03")?.into_iter().next().ok_or(NOT_FOUND)?;
        let routes = runtime.pci_routing(&bridge)?;
        let sci = runtime.sci_interrupt().ok().and_then(|line| u8::try_from(line).ok()).filter(|line| *line < 16);
        Ok(Self { bridge, routes, functions: scan(), sci })
    }
    /// The `_PRT` entry of a function's pin.
    pub fn route_of(&self, function: &Function) -> Option<&Route> {
        self.routes.iter().find(|route| {
            route.device == function.device
                && (route.function == 0xffff || route.function == function.function as u16)
                && route.pin == function.pin.wrapping_sub(1)
        })
    }
    /// The functions whose pin `link` carries.
    fn behind(&self, link: &CStr) -> Vec<usize> {
        (0..self.functions.len())
            .filter(|&i| self.route_of(&self.functions[i]).and_then(|route| route.link.as_deref()) == Some(link))
            .collect()
    }
    /// Writes `line` into a function's Interrupt Line register.
    fn record(&mut self, index: usize, line: u8) -> Result<()> {
        let function = &mut self.functions[index];
        let address = PciAddress { segment: 0, bus: 0, device: function.device, function: function.function };
        host().pci_write(address, INTERRUPT, 1, line as u32)?;
        function.line = line;
        Ok(())
    }
    /// Sets `link` (any path that names it) on `line` through its `_SRS`, with the kind of descriptor its `_PRS`
    /// uses, or turns it off through its `_DIS` (`line` None), then writes what its `_CRS` says now into the Interrupt
    /// Line register of every function behind it (0xff for off). Returns the line it is on now and those functions.
    pub fn set(&mut self, runtime: &mut Runtime, link: &CStr, line: Option<u8>) -> Result<(Option<u8>, Vec<Function>)> {
        let link = runtime.absolute_path(link)?;
        match line {
            Some(line) => {
                let offered = template(runtime, &link, "_PRS")?;
                let template = resources::link_template(&offered, line).ok_or(INVALID_ARGUMENT)?;
                runtime.evaluate(&method(&link, "_SRS"), &[Arg::Buffer(&template)])?;
            }
            None => {
                runtime.evaluate(&method(&link, "_DIS"), &[])?;
            }
        }
        let now = current(runtime, &link)?;
        let mut changed = Vec::new();
        for index in self.behind(&link) {
            self.record(index, now.unwrap_or(NO_LINE))?;
            changed.push(self.functions[index]);
        }
        Ok((now, changed))
    }
    /// The lines the links other than `link` are on now, one entry for each link.
    fn other_lines(&self, runtime: &mut Runtime, link: &CStr) -> Vec<u8> {
        let mut links: Vec<&CStr> = Vec::new();
        for other in self.routes.iter().filter_map(|route| route.link.as_deref()) {
            if other != link && !links.contains(&other) {
                links.push(other);
            }
        }
        links.into_iter().filter_map(|other| current(runtime, other).ok().flatten()).collect()
    }
    /// Gives a line to each function whose Interrupt Line register names none (`Function::routed`), except an IDE
    /// controller in compatibility mode: the line its pin's link is on, after putting the link on one (`choose`)
    /// if it was off. A fixed interrupt in `_PRT` is the line itself.
    pub fn route_unrouted(&mut self, runtime: &mut Runtime) -> Vec<Outcome> {
        let mut outcomes = Vec::new();
        for index in 0..self.functions.len() {
            let function = self.functions[index];
            if function.routed() || function.compatibility_ide() {
                continue;
            }
            let Some(route) = self.route_of(&function).cloned() else {
                outcomes.push(Outcome::NoEntry { function });
                continue;
            };
            let outcome = match route.link {
                None => match u8::try_from(route.index).ok().filter(|line| (3..16).contains(line)) {
                    Some(line) => match self.record(index, line) {
                        Ok(()) => Outcome::Recorded { function, link: None, line },
                        Err(status) => Outcome::Failed { function, link: None, status },
                    },
                    None => Outcome::NoLine { function, link: None, possible: 0 },
                },
                Some(link) => self.route_link(runtime, index, link),
            };
            outcomes.push(outcome);
        }
        outcomes
    }
    fn route_link(&mut self, runtime: &mut Runtime, index: usize, link: CString) -> Outcome {
        let function = self.functions[index];
        let failed = |link: CString, status| Outcome::Failed { function, link: Some(link), status };
        match current(runtime, &link) {
            Ok(Some(line)) => {
                return match self.record(index, line) {
                    Ok(()) => Outcome::Recorded { function, link: Some(link), line },
                    Err(status) => failed(link, status),
                };
            }
            Ok(None) => {}
            Err(status) => return failed(link, status),
        }
        let offered = match template(runtime, &link, "_PRS") {
            Ok(offered) => offered,
            Err(status) => return failed(link, status),
        };
        let possible = lines_offered(&offered);
        let others = self.other_lines(runtime, &link);
        let Some(line) = choose(possible, &others, self.sci) else {
            return Outcome::NoLine { function, link: Some(link), possible };
        };
        let Some(template) = resources::link_template(&offered, line) else {
            return Outcome::NoLine { function, link: Some(link), possible };
        };
        if let Err(status) = runtime.evaluate(&method(&link, "_SRS"), &[Arg::Buffer(&template)]) {
            return failed(link, status);
        }
        match current(runtime, &link) {
            Ok(Some(now)) if now == line => match self.record(index, line) {
                Ok(()) => Outcome::Routed { function, link, line },
                Err(status) => failed(link, status),
            },
            Ok(now) => Outcome::NotTaken { function, link, line, now },
            Err(status) => failed(link, status),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_goes_on_the_line_pci_already_shares() {
        // The VAIO: every link offers line 9 only, the SCI's and the other links'.
        assert_eq!(choose(1 << 9, &[9, 9, 9, 9, 9, 9], Some(9)), Some(9));
        assert_eq!(choose(1 << 9, &[], Some(9)), Some(9));
        // QEMU's pc: links offer 5, 10 and 11; SeaBIOS put the others on 10, 10 and 11; the SCI is on 9.
        let qemu = 1 << 5 | 1 << 10 | 1 << 11;
        assert_eq!(choose(qemu, &[10, 10, 11], Some(9)), Some(10));
        assert_eq!(choose(qemu, &[11, 10, 11], Some(9)), Some(11));
        // A tie goes to the SCI's line, then to the lowest.
        assert_eq!(choose(1 << 9 | 1 << 11, &[9, 11], Some(9)), Some(9));
        assert_eq!(choose(1 << 10 | 1 << 11, &[11, 10], Some(9)), Some(10));
    }

    #[test]
    fn a_link_offering_only_lines_nothing_shares_gets_none() {
        // Line 5 is offered, but nothing says it is level-triggered.
        assert_eq!(choose(1 << 5 | 1 << 10, &[11], Some(9)), None);
        assert_eq!(choose(0, &[9], Some(9)), None);
        // Lines 0 to 2 are never a pin's, whatever is offered or shared.
        assert_eq!(choose(0b111, &[0, 1, 2], Some(2)), None);
    }

    #[test]
    fn a_template_names_a_line_only_if_a_pin_can_have_it() {
        assert_eq!(line_of(&[Resource::Irq { mask: 1 << 9, flags: Some(0x18) }]), Some(9));
        // An unrouted VAIO link's _CRS (mask 0), and QEMU's (Interrupt {0}).
        assert_eq!(line_of(&[Resource::Irq { mask: 0, flags: Some(0x18) }]), None);
        assert_eq!(line_of(&[Resource::ExtendedIrq { flags: 9, first: 0, mask: 1 }]), None);
        assert_eq!(line_of(&[Resource::ExtendedIrq { flags: 9, first: 11, mask: 1 << 11 }]), Some(11));
        assert_eq!(line_of(&[Resource::Other(0x86)]), None);
        assert_eq!(lines_offered(&[Resource::Irq { mask: 0x200, flags: Some(0x18) }]), 0x200);
        assert_eq!(lines_offered(&[Resource::ExtendedIrq { flags: 9, first: 5, mask: 0xc20 }]), 0xc20);
    }

    #[test]
    fn functions_name_their_lines_pins_and_ide_mode() {
        let usb = Function { device: 0x0f, function: 0, class: 0x0c_0310, pin: 1, line: 0xff };
        assert_eq!((usb.bdf(), usb.routed(), usb.compatibility_ide(), usb.pin_name()), (0x78, false, false, 'A'));
        for line in [0, 1, 2, 16, 0xff] {
            assert!(!Function { line, ..usb }.routed());
        }
        assert!(Function { line: 9, ..usb }.routed());
        // The VAIO's M5229 (both channels in compatibility mode), and one with both native.
        assert!(Function { class: 0x01_01a0, ..usb }.compatibility_ide());
        assert!(!Function { class: 0x01_0185, ..usb }.compatibility_ide());
        assert_eq!(Function { pin: 4, ..usb }.pin_name(), 'D');
    }
}
