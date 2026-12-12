//! What a PC's host decides, apart from the ports and system calls that carry it out (pc.rs).
use crate::function::{COMMAND_INTX_OFF, COMMAND_MASTER};

const ENABLE: u32 = 1 << 31;
/// ALi's M1533 ISA bridge, and the register of it that hangs a Sony C1 when written (dross/vaio/HARDWARE.md).
pub const ALI_M1533: u32 = 0x1533_10b9;
pub const ALI_M1533_HANG: u16 = 0x79;

/// What `offset` of `bdf` is called in the address register (port 0xCF8), for the 256 bytes this mechanism
/// reaches: bit 31 enables, then bus, device and function, and the register's four-byte group.
pub fn address(bdf: u16, offset: u16) -> Option<u32> {
    (offset < 0x100).then(|| ENABLE | (bdf as u32) << 8 | (offset & 0xfc) as u32)
}

/// Whether a write of `width` bytes at `offset` of `bdf` would reach the register of `guarded` that nothing may
/// write. The data port takes one, two or four bytes, so the write is refused whole.
pub fn reaches_guarded(guarded: Option<u16>, bdf: u16, offset: u16, width: u16) -> bool {
    guarded == Some(bdf) && offset <= ALI_M1533_HANG && offset + width > ALI_M1533_HANG
}

/// Why a function has no wired line to interrupt on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoLine {
    /// An IDE controller with a channel in compatibility mode: it interrupts on ISA lines 14 and 15, which its
    /// driver has from init, and not through its pin.
    CompatibilityIde,
    /// The function has no interrupt pin.
    NoPin,
    /// The BIOS routed the pin nowhere, or its register says nothing a controller has.
    Unrouted(u32),
    /// The BIOS left the line edge-triggered: not a PCI interrupt's, whatever the register says. Making it
    /// level-triggered would hold an ISA device's idle line as a request forever.
    Edge(u32),
}

/// Whether `class` (class, subclass and programming interface) is an IDE controller with a channel in
/// compatibility mode: programming interface bits 0 and 2 say the primary and the secondary channel are native.
fn compatibility_ide(class: u32) -> bool {
    class >> 8 == 0x0101 && class & 0x05 != 0x05
}

/// The line the BIOS routed a function's pin to. `class` is the function's class, subclass and programming
/// interface; `routing` its Interrupt Line and Interrupt Pin registers (offset 0x3c); `level` the lines the BIOS
/// made level-triggered. Lines 0 to 2 are the timer's, the keyboard's and the second controller's.
pub fn line(class: u32, routing: u32, level: u16) -> Result<u32, NoLine> {
    if compatibility_ide(class) {
        return Err(NoLine::CompatibilityIde);
    }
    let (line, pin) = (routing & 0xff, routing >> 8 & 0xff);
    if pin == 0 {
        return Err(NoLine::NoPin);
    }
    if !(3..16).contains(&line) {
        return Err(NoLine::Unrouted(line));
    }
    if level >> line & 1 == 0 {
        return Err(NoLine::Edge(line));
    }
    Ok(line)
}

/// The command register of a function nobody drives, from what it was: no bus mastering, and the pin held off
/// where the function has the bit for it (PCI 2.3). An IDE controller in compatibility mode keeps that bit as it
/// is: on some (Intel's ICH5 and later) it stops the ISA lines too, which the controller's driver has from init
/// and pcid never turns back on. Memory and I/O decoding stay as they are: the kernel's console may be this
/// function's memory or ports.
pub fn stopped(class: u32, command: u32) -> u32 {
    let stopped = command & !COMMAND_MASTER;
    if compatibility_ide(class) { stopped } else { stopped | COMMAND_INTX_OFF }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_name_bus_device_function_and_register() {
        assert_eq!(address(0, 0), Some(0x8000_0000));
        assert_eq!(address(0x0c << 3, 0x10), Some(0x8000_6010));
        assert_eq!(address(1 << 8 | 0x1f << 3 | 7, 0xfe), Some(0x8001_fffc));
        assert_eq!(address(0, 0xff), Some(0x8000_00fc));
        assert_eq!(address(0, 0x100), None);
        assert_eq!(address(0, 0xfff), None);
    }

    #[test]
    fn every_write_that_reaches_the_guarded_register_is_refused() {
        let bridge = Some(7 << 3);
        // The byte itself, the two-byte group it ends and the four-byte group it sits in.
        assert!(reaches_guarded(bridge, 7 << 3, 0x79, 1));
        assert!(reaches_guarded(bridge, 7 << 3, 0x78, 2));
        assert!(reaches_guarded(bridge, 7 << 3, 0x78, 4));
        // Its neighbours on every side.
        assert!(!reaches_guarded(bridge, 7 << 3, 0x78, 1));
        assert!(!reaches_guarded(bridge, 7 << 3, 0x7a, 1));
        assert!(!reaches_guarded(bridge, 7 << 3, 0x7a, 2));
        assert!(!reaches_guarded(bridge, 7 << 3, 0x76, 2));
        assert!(!reaches_guarded(bridge, 7 << 3, 0x74, 4));
        assert!(!reaches_guarded(bridge, 7 << 3, 0x7c, 4));
        // Another function's register 0x79, and a machine without the bridge.
        assert!(!reaches_guarded(bridge, 8 << 3, 0x79, 1));
        assert!(!reaches_guarded(bridge, 7 << 3 | 1, 0x78, 4));
        assert!(!reaches_guarded(None, 7 << 3, 0x79, 1));
    }

    #[test]
    fn a_function_interrupts_on_the_level_line_the_bios_routed_its_pin_to() {
        // The C1MSX: everything on line 9, with lines 9 and 11 level-triggered.
        let level = 1 << 9 | 1 << 11;
        assert_eq!(line(0x0c_0310, 0x0109, level), Ok(9));
        assert_eq!(line(0x02_0000, 0x020b, level), Ok(11));
        // Pin D, and the registers above the two this reads.
        assert_eq!(line(0x04_0100, 0x1234_0409, level), Ok(9));
    }

    #[test]
    fn a_function_without_a_usable_line_has_none() {
        let level = 1 << 9 | 1 << 11;
        assert_eq!(line(0x06_0000, 0x0000, level), Err(NoLine::NoPin));
        assert_eq!(line(0x06_0000, 0x0009, level), Err(NoLine::NoPin));
        // Unassigned (the BIOS writes 0 or 0xff), and the lines no PCI pin can have.
        for unrouted in [0, 1, 2, 16, 0xff] {
            assert_eq!(line(0x0c_0310, 0x0100 | unrouted, level), Err(NoLine::Unrouted(unrouted)));
        }
        // A register that names an ISA line the BIOS never made level-triggered.
        assert_eq!(line(0x0c_0310, 0x0105, level), Err(NoLine::Edge(5)));
        assert_eq!(line(0x0c_0310, 0x010a, level), Err(NoLine::Edge(10)));
        assert_eq!(line(0x0c_0310, 0x010f, 0), Err(NoLine::Edge(15)));
    }

    #[test]
    fn an_ide_controller_has_its_pin_only_with_both_channels_native() {
        let level = 1 << 9;
        // Compatibility mode on both channels (the C1MSX's M5229 says 0xa0; QEMU's PIIX3 0x80), or on one of them.
        for interface in [0xa0, 0x80, 0x8a, 0xfa, 0x00, 0x81, 0x84] {
            assert_eq!(line(0x01_0100 | interface, 0x0109, level), Err(NoLine::CompatibilityIde));
        }
        assert_eq!(line(0x01_0185, 0x0109, level), Ok(9));
        assert_eq!(line(0x01_018f, 0x0109, level), Ok(9));
        // Other storage classes have nothing to do with ISA's lines.
        assert_eq!(line(0x01_0601, 0x0109, level), Ok(9));
        assert_eq!(line(0x01_0000, 0x0109, level), Ok(9));
    }

    #[test]
    fn stopping_ends_bus_mastering_and_the_pin_and_nothing_else() {
        let usb = 0x0c_0310;
        assert_eq!(stopped(usb, 0x0007), 0x0403);
        assert_eq!(stopped(usb, 0x0403), 0x0403);
        assert_eq!(stopped(usb, 0x0146), 0x0542);
        assert_eq!(stopped(usb, 0), 0x0400);
    }

    #[test]
    fn stopping_an_ide_controller_on_isa_lines_leaves_its_interrupt_bit() {
        // The C1MSX's controller, and one whose BIOS or driver had set the bit.
        assert_eq!(stopped(0x01_01a0, 0x0005), 0x0001);
        assert_eq!(stopped(0x01_018a, 0x0405), 0x0401);
        // With both channels native the interrupt is the pin, as for any function.
        assert_eq!(stopped(0x01_0185, 0x0005), 0x0401);
    }
}
