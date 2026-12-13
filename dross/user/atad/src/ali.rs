//! ALi's M5229 IDE controller at revision C4, the C1MSX's (vaio/HARDWARE.md), set up for Ultra DMA as Linux's
//! pata_ali sets up that revision: `ali_init_chipset`, `ali_c2_cable_detect`, `ali_set_dmamode`, and
//! `ali_lock_sectors` with `ATA_FLAG_PIO_LBA48` for what one command moves.
//!
//! Two things pata_ali does are left out. Its programmed I/O timing (registers 0x58 to 0x5b) stays as the BIOS set
//! it, which programmed I/O on this machine is proven with. And the ISA bridge's register 0x79, which pata_ali writes
//! only beside ALi's own north bridge (the C1MSX has Transmeta's), is never written; pcid refuses it anyway.

pub const VENDOR: u16 = 0x10b9;
pub const DEVICE: u16 = 0x5229;
pub const C4: u8 = 0xc4;
/// The most sectors one DMA command moves: pata_ali keeps revisions before C5 to 255.
pub const SECTORS: usize = 255;
/// Before revision C5 the data of EXT commands goes in programmed I/O only.
pub const EXT_BY_DMA: bool = false;

/// Bit 0 or 1 set: the primary's or the secondary's cable has 40 wires. The setup sets bit 5.
const CABLE: u16 = 0x4a;
/// Bit 0 turns on cable detection and Ultra DMA ("Cable and UDMA" in pata_ali), which also sets bit 3.
const ULTRA: u16 = 0x4b;
/// Bit 0 lets an ATAPI device's DMA through; pata_ali sets it whether DMA is used or not.
const CD_ROM: u16 = 0x53;
/// One register for each channel, a nibble for each device: 0x05 runs an ATA disk's FIFO for programmed I/O, 0x08
/// for DMA.
const FIFO: u16 = 0x54;
const FIFO_PIO: u8 = 0x05;
const FIFO_DMA: u8 = 0x08;
/// One register for each channel, a nibble for each device: its Ultra DMA mode, by `UDMA_TIMING`; 0 for none.
const UDMA: u16 = 0x56;
const UDMA_TIMING: [u8; 7] = [0xc, 0xb, 0xa, 0x9, 0x8, 0xf, 0xd];
/// The fastest Ultra DMA mode of revision C4, and the fastest over 40 wires.
const MOST: u8 = 5;
const MOST_40_WIRES: u8 = 2;

/// The registers the chipset's setup changes, the first of them the cable's.
pub const CHIPSET: [u16; 3] = [CABLE, ULTRA, CD_ROM];

/// The chipset's setup: the value each of `CHIPSET` takes, from `now`, what they hold. It is the same for both
/// channels and for every run. Bit 0 of `ULTRA` is also what `ali_set_dmamode` sets for modes 3 and up.
pub fn chipset(now: [u8; 3]) -> [u8; 3] {
    [now[0] | 0x20, now[1] | 0x01 | 0x08, now[2] | 0x01]
}

/// Whether channel `port` (0 primary, 1 secondary) has a 40-wire cable, from what the cable's register holds after
/// the setup.
pub fn forty_wires(cable: u8, port: usize) -> bool {
    cable >> port & 1 != 0
}

/// The fastest Ultra DMA mode a cable carries.
pub fn most(forty_wires: bool) -> u8 {
    if forty_wires { MOST_40_WIRES } else { MOST }
}

/// Bus Master Status of the primary channel with the simplex bit (7) cleared, from what it reads; pata_ali writes
/// this, so that both channels may run DMA at once.
pub fn without_simplex(status: u8) -> u8 {
    status & 0x60
}

/// Channel `port`'s FIFO and Ultra DMA registers.
pub fn timing_registers(port: usize) -> [u16; 2] {
    [FIFO + port as u16, UDMA + port as u16]
}

/// The values of `timing_registers(port)` that set the ATA disk at `device` (0 or 1) to Ultra DMA `mode`, or back to
/// programmed I/O for None, from `now`, what they hold: the device's nibble of each. pata_ali writes the FIFO first
/// for DMA and last for programmed I/O.
pub fn timing(now: [u8; 2], device: usize, mode: Option<u8>) -> [u8; 2] {
    let shift = 4 * device;
    let nibble = |now: u8, value: u8| now & !(0x0f << shift) | value << shift;
    match mode {
        Some(mode) => [nibble(now[0], FIFO_DMA), nibble(now[1], UDMA_TIMING[mode as usize])],
        None => [nibble(now[0], FIFO_PIO), nibble(now[1], 0)],
    }
}

/// For the C1MSX's identified C4, compatibility interface a0 and validated BAR4
/// only. Its unused secondary engine reads all ones even at cold boot
/// (results/vaio-era-20261212/ide-dma-0-1-*). Neither an all-ones *primary* nor a
/// partially floating secondary is proof; PCI BME is separately disabled/read back.
pub fn sleep_engines_idle(command: u8, status: u8, second: u8, second_status: u8, second_table: u32) -> bool {
    command & 1 == 0 && status & 1 == 0 && (
        second & 1 == 0 && second_status & 1 == 0
        || (second, second_status, second_table) == (0xff, 0xff, u32::MAX)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_secondary_may_match_the_floating_register_file() {
        assert!(sleep_engines_idle(0, 0xa0, 0xff, 0xff, u32::MAX));
        assert!(sleep_engines_idle(0, 0x20, 0, 0, 0));
        assert!(!sleep_engines_idle(0xff, 0xff, 0, 0, 0));
        assert!(!sleep_engines_idle(1, 0, 0xff, 0xff, u32::MAX));
        assert!(!sleep_engines_idle(0, 0, 1, 1, u32::MAX));
        assert!(!sleep_engines_idle(0, 0, 0xff, 0xff, 0));
    }

    #[test]
    fn the_setup_sets_bits_and_keeps_the_rest() {
        assert_eq!(CHIPSET, [0x4a, 0x4b, 0x53]);
        assert_eq!(chipset([0x01, 0x80, 0x40]), [0x21, 0x89, 0x41]);
        assert_eq!(chipset([0xff; 3]), [0xff; 3]);
    }

    #[test]
    fn a_40_wire_cable_carries_ultra_dma_2() {
        assert_eq!((forty_wires(0x21, 0), forty_wires(0x21, 1)), (true, false));
        assert_eq!((forty_wires(0x22, 0), forty_wires(0x22, 1)), (false, true));
        assert!(!forty_wires(0x20, 0));
        assert_eq!((most(true), most(false)), (2, 5));
    }

    #[test]
    fn each_device_has_its_own_nibble_of_its_channels_registers() {
        assert_eq!((timing_registers(0), timing_registers(1)), ([0x54, 0x56], [0x55, 0x57]));
        assert_eq!(timing([0x55, 0x00], 0, Some(5)), [0x58, 0x0f]);
        assert_eq!(timing([0x55, 0x00], 1, Some(2)), [0x85, 0xa0]);
        assert_eq!(timing([0x00, 0x33], 0, Some(0)), [0x08, 0x3c]);
        assert_eq!(timing([0x55, 0x00], 0, None), [0x55, 0x00]);
        assert_eq!(timing([0xff, 0xff], 1, None), [0x5f, 0x0f]);
        assert_eq!(timing([0, 0], 0, Some(3)), [0x08, 0x09]);
    }

    #[test]
    fn simplex_is_cleared_with_nothing_else_written() {
        assert_eq!(without_simplex(0xe5), 0x60);
        assert_eq!(without_simplex(0x80), 0);
    }
}
