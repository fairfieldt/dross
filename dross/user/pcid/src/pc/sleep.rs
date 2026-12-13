//! PCI part of the private PC S3 barrier. Read-only CHECK. Except for the proven empty
//! unowned CardBus socket, PARK observes BME *after*
//! each engine owner has drained it, not a way to stop a running engine. No BAR sizing,
//! config-image replay, IRQ rebind, release, or bus-master enable on wake.
use crate::function::{COMMAND_DRIVER_BITS, COMMAND_MASTER, ConfigSpace};
use crate::pc_rules::ALI_M1533;
use alloc::vec::Vec;

#[path = "sleep/isa.rs"]
mod isa;
#[path = "sleep/rtl8139.rs"]
pub mod rtl8139;
#[path = "sleep/cardbus.rs"]
pub mod cardbus;

const PIIX3: u32 = 0x7000_8086;
const I440FX: u32 = 0x1237_8086;
const BARS: [u16; 7] = [0x10, 0x14, 0x18, 0x1c, 0x20, 0x24, 0x30];
const PMU: u16 = 0x11 << 3;
const M7101: u32 = 0x7101_10b9;

#[derive(Clone, Copy)]
pub struct Expected {
    pub bdf: u16,
    pub id: u32,
    pub class: u32,
    pub opened: bool,
    pub bound: Option<u16>,
    pub participant: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Fault(pub u16, pub &'static str);
type Result<T> = core::result::Result<T, Fault>;

#[derive(PartialEq, Eq, Debug)]
struct Retained {
    id: u32,
    class_rev: u32,
    header: u8,
    cardbus_control: Option<u16>,
    pin: u8,
    pm: Option<u16>,
}

struct Function {
    // Header 0: six raw BARs and ROM, including their type bits. The unused CardBus
    // socket: socket base, bus numbering, memory and IO windows, legacy base.
    addresses: [u32; 11],
    bdf: u16,
    fixed: Retained,
    command: u16,
    line: u8,
}

pub struct Snapshot {
    functions: Vec<Function>,
    router: u16,
    pirq: u32,
    piru: Option<u8>,
    gp14: Option<u8>,
}

// For an opened type-0 endpoint, reject an inaccessible or malformed capability chain,
// a non-D0 function or an enabled message-signalled interrupt on this PIC-only host.
fn power(c: &mut impl ConfigSpace, bdf: u16, cs: u32) -> Result<Option<u16>> {
    if cs & (1 << 20) == 0 {
        return Ok(None);
    }
    let mut next = c.read32(bdf, 0x34) as u8;
    let mut seen = 0u64;
    let mut pm = None;
    while next != 0 {
        let at = u16::from(next);
        let bit = 1u64 << (at >> 2);
        if at < 0x40 || at & 3 != 0 || seen & bit != 0 {
            return Err(Fault(bdf, "capabilities"));
        }
        seen |= bit;
        let cap = c.read32(bdf, at);
        match cap as u8 {
            0xff => return Err(Fault(bdf, "absent capability")),
            1 => {
                if pm.is_some() || at > 0xf8 || c.read32(bdf, at + 4) & 3 != 0 {
                    return Err(Fault(bdf, "PMCSR not D0"));
                }
                pm = Some(at);
            }
            5 if cap & (1 << 16) != 0 => return Err(Fault(bdf, "MSI enabled")),
            0x11 if cap & (1 << 31) != 0 => return Err(Fault(bdf, "MSI-X enabled")),
            _ => (),
        }
        next = (cap >> 8) as u8;
    }
    Ok(pm)
}

// These Sony DSDT _PRT entries have pin A and _PRS offers shared level IRQ 9
// alone. IDE interrupts through ISA 14/15 independently. See vaio/HARDWARE.md.
fn sony_links(functions: &[Function], pirq: u32, piru: u8) -> Result<()> {
    for f in functions {
        if f.fixed.pin == 0 || f.fixed.class_rev >> 16 == 0x0101 {
            continue;
        }
        let setting = match f.bdf >> 3 {
            6 => pirq >> 28,
            8 => pirq >> 24,
            9 => pirq >> 4,
            10 | 11 | 18 => pirq >> 8,
            12 => pirq,
            15 => pirq >> 16,
            20 => u32::from(piru),
            _ => return Err(Fault(f.bdf, "no supported _PRT entry")),
        } & 0xf;
        if setting != 1 || f.line != 9 || f.fixed.pin != 1 {
            return Err(Fault(f.bdf, "expected INT A on link IRQ 9"));
        }
    }
    Ok(())
}

impl Snapshot {
    /// Compare a fresh bus walk to pcid's inventory. Only the two flat hosts with known
    /// ISA routers are supported. A configured CardBus socket must have no children.
    pub fn read(c: &mut impl ConfigSpace, inventory: &[Expected], check: bool) -> Result<Self> {
        Self::inventory(c, inventory, check, check)
    }

    /// Perform all inventory and route checks before making a bounded change to the
    /// *unowned* socket. Its saved command is always the inhibited value.
    pub fn park(c: &mut impl ConfigSpace, inventory: &[Expected]) -> Result<Self> {
        let mut state = Self::inventory(c, inventory, false, true)?;
        state.valid_routes(inventory)?;
        for f in &mut state.functions {
            if f.fixed.id == cardbus::ID {
                f.command = cardbus::inhibit(c, f.addresses[0], f.command)?;
            }
        }
        Ok(state)
    }

    fn inventory(c: &mut impl ConfigSpace, inventory: &[Expected], check: bool,
                 allow_socket_master: bool) -> Result<Self> {
        let mut functions = Vec::new();
        let mut router = None;
        for dev in 0..32 {
            for fun in 0..8 {
                let bdf = dev * 8 + fun;
                let id = c.read32(bdf, 0);
                if id as u16 == 0xffff {
                    if fun == 0 {
                        break;
                    }
                    continue;
                }
                let expected = inventory
                    .iter()
                    .find(|e| e.bdf == bdf)
                    .ok_or(Fault(bdf, "unexpected function"))?;
                let class_rev = c.read32(bdf, 8);
                let header = (c.read32(bdf, 0x0c) >> 16) as u8;
                if id != expected.id || id as u16 == 0 || class_rev >> 8 != expected.class {
                    return Err(Fault(bdf, "identity"));
                }
                if expected.opened && !expected.participant {
                    return Err(Fault(bdf, "open without a sleep owner"));
                }
                let cs = c.read32(bdf, 4);
                let command = cs as u16;
                isa::check(bdf, id, class_rev, command)?;
                // TM5500/TM5800 BIOS Programmer's Guide §2.3.1 (pp. 27–28):
                // PCICMD.BME is hardwired to one on the CPU host bridge. Never
                // clear it or apply this rule to any other Transmeta function.
                let cpu_bridge = bdf == 0 && id == 0x0395_1279 && class_rev >> 8 == 0x060000
                    && header & 0x7f == 0 && !expected.opened;
                let master = u32::from(command) & COMMAND_MASTER != 0;
                let socket = bdf == cardbus::BDF && id == cardbus::ID && header == 2
                    && !expected.opened && expected.bound.is_none();
                if id == cardbus::ID && !socket {
                    return Err(Fault(bdf, "unsupported/owned CardBus socket"));
                }
                if command == 0xffff
                    || (master != cpu_bridge && !(check && expected.opened) && !(socket && allow_socket_master))
                {
                    return Err(Fault(bdf, "bus master not proven off"));
                }
                let mut addresses = [0; 11];
                let pm = match header & 0x7f {
                    0 => {
                        for (i, off) in BARS.into_iter().enumerate() {
                            addresses[i] = c.read32(bdf, off);
                        }
                        if expected.opened {
                            power(c, bdf, cs)?
                        } else {
                            None
                        }
                    }
                    2 if socket => {
                        for (i, off) in [
                            0x10, 0x18, 0x1c, 0x20, 0x24, 0x28, 0x2c, 0x30, 0x34, 0x38, 0x44,
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            addresses[i] = c.read32(bdf, off);
                        }
                        cardbus::verify(c, addresses[0], command)?;
                        let (bus, last) = ((addresses[1] >> 8) as u8, (addresses[1] >> 16) as u8);
                        if addresses[1] as u8 != 0 {
                            return Err(Fault(bdf, "CardBus primary bus"));
                        }
                        if bus != 0 || last != 0 {
                            if bus == 0 || last < bus || last - bus > 7 {
                                return Err(Fault(bdf, "unsupported CardBus range"));
                            }
                            for n in bus..=last {
                                for function in 0..256 {
                                    let child = (u16::from(n) << 8) | function;
                                    if c.read32(child, 0) as u16 != 0xffff {
                                        return Err(Fault(child, "populated CardBus"));
                                    }
                                }
                            }
                        }
                        None
                    }
                    _ => return Err(Fault(bdf, "unsupported bridge/header")),
                };
                if matches!(id, ALI_M1533 | PIIX3) {
                    if router.replace((bdf, id)).is_some() {
                        return Err(Fault(bdf, "multiple ISA routers"));
                    }
                }
                let routing = c.read32(bdf, 0x3c);
                let fixed = Retained {
                    id,
                    class_rev,
                    header,
                    cardbus_control: socket.then_some((routing >> 16) as u16),
                    pin: (routing >> 8) as u8,
                    pm,
                };
                functions.push(Function {
                    addresses,
                    bdf,
                    fixed,
                    command,
                    line: routing as u8,
                });
                if header & 0x80 == 0 && fun == 0 {
                    break;
                }
            }
        }
        if functions.len() != inventory.len() {
            return Err(Fault(0, "missing function"));
        }
        let (router, id) = router.ok_or(Fault(0, "no supported ISA router"))?;
        let (pirq, piru) = if id == ALI_M1533 {
            (
                c.read32(router, 0x48),
                Some(c.read32(router, 0x74) as u8 & 0xf),
            )
        } else {
            (c.read32(router, 0x60), None)
        };
        let gp14 = if piru.is_some() {
            if c.read32(PMU, 0) != M7101 {
                return Err(Fault(PMU, "missing M7101 GPIO"));
            }
            Some(((c.read32(PMU, 0x88) >> 16) & 3) as u8)
        } else {
            None
        };
        Ok(Self {
            gp14,
            functions,
            router,
            pirq,
            piru,
        })
    }

    pub fn valid_routes(&self, inventory: &[Expected]) -> Result<()> {
        // Do not snapshot a line that no longer targets the IRQ handle held by the
        // driver. WAKE restores the old routing; there is no new interrupt binding.
        for (f, e) in self.functions.iter().zip(inventory) {
            if let Some(bound) = e.bound {
                if f.bdf != e.bdf || u16::from_be_bytes([f.fixed.pin, f.line]) != bound {
                    return Err(Fault(f.bdf, "line no longer bound to this pin"));
                }
                if self.piru.is_none() {
                    // i440FX/PIIX3 PC root slot swizzle (slot 1 pin A is PIRQA).
                    if !(1..=4).contains(&f.fixed.pin) || !(3..16).contains(&f.line) {
                        return Err(Fault(f.bdf, "invalid PIIX3 pin/line"));
                    }
                    let pirq = ((f.bdf >> 3) + u16::from(f.fixed.pin) + 2) % 4;
                    if (self.pirq >> (8 * pirq)) as u8 != f.line {
                        return Err(Fault(f.bdf, "PIIX3 link no longer routes to bound line"));
                    }
                }
            }
        }
        if let Some(piru) = self.piru {
            sony_links(&self.functions, self.pirq, piru)?;
        }
        Ok(())
    }

    /// Validate *all* functions before repairing any. Only an actual wake of the
    /// flat i440FX/PIIX3 host may have reset its previously assigned type-0 BARs.
    pub fn restore(
        &self,
        c: &mut impl ConfigSpace,
        inventory: &[Expected],
        wake: bool,
    ) -> Result<()> {
        let now = Self::read(c, inventory, false)?;
        let piix_wake = wake
            && self.piru.is_none()
            && self
                .functions
                .first()
                .is_some_and(|f| f.bdf == 0 && f.fixed.id == I440FX);
        let decode_intx = (COMMAND_DRIVER_BITS as u16 | 1) & !(COMMAND_MASTER as u16);
        let mut bars = Vec::new();
        for (old, cur) in self.functions.iter().zip(&now.functions) {
            if old.bdf != cur.bdf || old.fixed != cur.fixed {
                return Err(Fault(
                    old.bdf,
                    "identity/header/IRQ pin/PM capability changed",
                ));
            }
            // QEMU also loses the firmware's SERR enable (bit 8). Never restore
            // an unexpected command mode or enable BME on behalf of an owner.
            let reset = piix_wake && cur.command == 0 && old.fixed.header & 0x7f == 0;
            // Do not replay any part of the processor bridge's Command. An
            // unexpected change to its access policy must stop this restore.
            if old.bdf == 0 && old.fixed.id == 0x0395_1279 && old.command != cur.command {
                return Err(Fault(old.bdf, "changed Transmeta bridge command"));
            }
            if old.fixed.id == cardbus::ID && old.command != cur.command {
                return Err(Fault(old.bdf, "changed CardBus command"));
            }
            let allowed = decode_intx | if reset { 1 << 8 } else { 0 };
            if (old.command ^ cur.command) & !allowed != 0 {
                return Err(Fault(old.bdf, "unexpected command"));
            }
            if old.addresses == cur.addresses {
                continue;
            }
            if !reset {
                return Err(Fault(old.bdf, "lost live/retained mapping"));
            }
            for (i, off) in BARS.into_iter().enumerate() {
                let (parked, live) = (old.addresses[i], cur.addresses[i]);
                // Only 32-bit memory and I/O BARs and a disabled expansion ROM.
                // Reject even an unchanged wide BAR here: its high dword must
                // never be mistaken for a separate register to repair.
                let mask = if off == 0x30 {
                    if parked & 0x7ff != 0 {
                        return Err(Fault(old.bdf, "active/reserved ROM"));
                    }
                    0x7ff
                } else if parked & 3 == 1 {
                    3
                } else if parked & 7 == 0 {
                    0xf
                } else {
                    return Err(Fault(old.bdf, "unsupported BAR type"));
                };
                if parked != live {
                    if live != parked & mask {
                        return Err(Fault(old.bdf, "changed BAR assignment/type"));
                    }
                    bars.push((old.bdf, off, parked));
                }
            }
        }
        // Nothing decodes a changed BAR yet. Restore exactly the saved address,
        // without probing sizes or moving a live mapping. Check the whole set
        // after writing, before routing interrupts or reenabling any decode.
        for &(bdf, off, parked) in &bars {
            c.write32(bdf, off, parked);
        }
        if !bars.is_empty() {
            let checked = Self::read(c, inventory, false)?;
            for ((old, cur), check) in self
                .functions
                .iter()
                .zip(&now.functions)
                .zip(&checked.functions)
            {
                if old.bdf != check.bdf
                    || old.fixed != check.fixed
                    || old.addresses != check.addresses
                    || cur.command != check.command
                {
                    return Err(Fault(old.bdf, "BAR restore readback"));
                }
            }
        }
        // Sony _PTS(3) calls USB1.PWRF; _WAK does not invert it. Return
        // *only* the two saved enable bits before the USB owners touch MMIO.
        if self.gp14 != now.gp14 {
            let saved = self.gp14.ok_or(Fault(PMU, "lost M7101 GPIO"))?;
            let live = (c.read32(PMU, 0x88) >> 16) as u8;
            c.write8(PMU, 0x8a, (live & !3) | saved);
            if ((c.read32(PMU, 0x88) >> 16) & 3) as u8 != saved {
                return Err(Fault(PMU, "GP14 readback"));
            }
        }
        let at = if self.piru.is_some() { 0x48 } else { 0x60 };
        for i in 0..4 {
            let value = (self.pirq >> (8 * i)) as u8;
            if value != (now.pirq >> (8 * i)) as u8 {
                c.write8(self.router, at + i, value);
            }
        }
        if let Some(value) = self.piru {
            if now.piru != Some(value) {
                let keep = c.read32(self.router, 0x74) as u8 & 0xf0;
                c.write8(self.router, 0x74, keep | value);
            }
        }
        if c.read32(self.router, at) != self.pirq
            || self
                .piru
                .is_some_and(|v| c.read32(self.router, 0x74) as u8 & 0xf != v)
        {
            return Err(Fault(self.router, "link readback"));
        }
        for (old, cur) in self.functions.iter().zip(&now.functions) {
            if old.line != cur.line {
                c.write8(old.bdf, 0x3c, old.line);
                if c.read32(old.bdf, 0x3c) as u8 != old.line {
                    return Err(Fault(old.bdf, "IRQ line readback"));
                }
            }
            if old.command != cur.command {
                c.write16(old.bdf, 4, old.command);
            }
            if c.read32(old.bdf, 4) as u16 != old.command {
                return Err(Fault(old.bdf, "command readback"));
            }
        }
        // An event can occur during the other functions' readback. It cannot
        // start DMA; do not release the barrier on a latched edge, either.
        for f in &self.functions {
            if f.fixed.id == cardbus::ID {
                cardbus::verify(c, f.addresses[0], f.command)?;
            }
        }
        Ok(())
    }

    /// Sony _PTS(3)'s USB1.PWRF needs exactly the low two bits of PM.GP14.
    /// Permit that field (and its rollback), not general AML PCI writes while parked.
    pub fn firmware_write(
        &self,
        c: &mut impl ConfigSpace,
        bdf: u32,
        at: u64,
        width: u64,
        value: u64,
    ) -> bool {
        self.piru.is_some()
            && bdf == u32::from(PMU)
            && at == 0x8a
            && width == 1
            && value <= 0xff
            && c.read32(PMU, 0) == M7101
            && (((c.read32(PMU, 0x88) >> 16) as u8 ^ value as u8) & !3) == 0
    }
}

#[cfg(test)]
#[path = "sleep/tests.rs"]
mod tests;
