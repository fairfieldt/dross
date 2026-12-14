//! Bus-master DMA on an IDE channel (SFF-8038i, "Bus Master Programming Interface for IDE ATA Controllers"): the
//! engine's registers, the PRD table that tells it which memory a command's data goes through, and the Ultra DMA mode
//! a disk is driven in.
//!
//! A run drives disks by DMA only when its graph line asks (vaio/HARDWARE.md, "Our machine": DMA commands a controller
//! wasn't set up for have hung that machine). Multiword DMA is never used: the disk there refuses it, and every disk
//! with Ultra DMA has the faster modes.
use crate::identify::Identity;

/// Bus Master Command: bit 0 runs the engine, bit 3 has it write memory (a read from the device).
pub const START: u8 = 0x01;
pub const TO_MEMORY: u8 = 0x08;
/// Bus Master Status. ACTIVE: the engine still has bytes of its table to move. FAILED: a transfer on the PCI bus
/// failed. INTERRUPT: the device raised its interrupt. The last two stay until a 1 is written to them.
pub const ACTIVE: u8 = 0x01;
pub const FAILED: u8 = 0x02;
pub const INTERRUPT: u8 = 0x04;
/// Bits 5 and 6, which say for each device whether the firmware or a driver set it up for DMA, and which every write
/// of Status keeps as they are.
pub const CAPABLE: u8 = 0x60;
/// What to write to Bus Master Status to clear FAILED and INTERRUPT and keep the rest, from what it reads.
pub fn cleared(status: u8) -> u8 {
    status & CAPABLE | FAILED | INTERRUPT
}

/// The bytes of one PRD entry: the memory's address, then its length in bytes (0 for 64 KiB) with bit 31 marking the
/// table's last entry.
pub const ENTRY: usize = 8;
/// The most memory an entry describes, and the boundary none may cross.
const REGION: u64 = 0x1_0000;
const LAST: u32 = 1 << 31;

/// How a controller and a disk come to agree on a transfer mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modes {
    /// The driver sets the controller's timing and then the disk (SET FEATURES) to the fastest Ultra DMA mode both
    /// have, up to this one.
    Set(u8),
    /// The controller is as the firmware left it: a disk is driven by DMA in the Ultra DMA mode it says it is set to,
    /// and in programmed I/O if it is set to none.
    AsLeft,
}

/// A channel's bus-master engine and the memory it moves a command's data through.
pub trait BusMaster {
    /// Writes Bus Master Command.
    fn command(&mut self, value: u8);
    fn status(&mut self) -> u8;
    fn set_status(&mut self, value: u8);
    /// The memory a command's data goes through, as long as the most one command moves.
    fn buffer(&mut self) -> &mut [u8];
    /// Describes the first `bytes` of `buffer` in the PRD table (`describe`) and gives the engine the table's
    /// address.
    fn describe(&mut self, bytes: usize);
    /// Describes `bytes` at a physical bus address instead of `buffer`, and gives the engine the table's address.
    /// This is kept separate from ordinary block I/O: only the explicit physical-memory capture path uses it.
    /// False if the address range cannot be represented by this engine's table.
    fn describe_physical_source(&mut self, address: u64, bytes: usize) -> bool;
    fn modes(&self) -> Modes;
    /// Whether the data of EXT commands may go by DMA.
    fn ext(&self) -> bool;
    /// Sets the controller's timing for `device` to Ultra DMA `mode`, or back to programmed I/O for None. Only for
    /// `Modes::Set`: a controller as the firmware left it keeps its timing.
    fn set_mode(&mut self, device: usize, mode: Option<u8>);
}

/// The Ultra DMA mode to drive a disk of `identity` in on a controller with `modes`, or why it is driven in
/// programmed I/O.
pub fn mode(identity: &Identity, modes: Modes) -> Result<u8, &'static str> {
    match modes {
        Modes::Set(most) => match identity.udma_modes & (1u16 << (most + 1)).wrapping_sub(1) as u8 {
            0 if identity.udma_modes == 0 => Err("the disk has no Ultra DMA mode"),
            0 => Err("the disk has no Ultra DMA mode the controller has"),
            both => Ok(both.ilog2() as u8),
        },
        Modes::AsLeft => identity.udma_now.ok_or("the disk is set to no Ultra DMA mode, and the firmware's controller timing is kept"),
    }
}

/// Writes into `table` the PRD entries for `bytes` of memory at bus address `address`, and returns how many there
/// are: none crosses a 64 KiB boundary, so none holds more than 64 KiB. None if no table can describe the memory: an
/// odd address or length, nothing, memory past 4 GiB, or more entries than `table` holds.
pub fn describe(address: u64, bytes: usize, table: &mut [u8]) -> Option<usize> {
    let end = address.checked_add(bytes as u64)?;
    if !address.is_multiple_of(2) || !bytes.is_multiple_of(2) || bytes == 0 || end > 1 << 32 {
        return None;
    }
    let (mut at, mut entries) = (address, 0);
    while at < end {
        let next = ((at / REGION + 1) * REGION).min(end);
        let entry = table.get_mut(entries * ENTRY..(entries + 1) * ENTRY)?;
        let length = (next - at) as u32 & 0xffff | if next == end { LAST } else { 0 };
        entry[..4].copy_from_slice(&(at as u32).to_le_bytes());
        entry[4..].copy_from_slice(&length.to_le_bytes());
        (at, entries) = (next, entries + 1);
    }
    Some(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identify::tests::{data, mk8026gax, modern};

    fn entries(table: &[u8], count: usize) -> std::vec::Vec<(u32, u32)> {
        table.chunks_exact(ENTRY).take(count).map(|entry| (u32::from_le_bytes(entry[..4].try_into().unwrap()), u32::from_le_bytes(entry[4..].try_into().unwrap()))).collect()
    }

    #[test]
    fn a_table_never_crosses_64_kib() {
        let mut table = [0u8; 4 * ENTRY];
        // A buffer of 255 sectors where the kernel puts one of 128 KiB: on a 128 KiB boundary.
        assert_eq!(describe(0x0040_0000, 255 * 512, &mut table), Some(2));
        assert_eq!(entries(&table, 2), [(0x0040_0000, 0), (0x0041_0000, LAST | 0xfe00)], "64 KiB is a length of 0");
        assert_eq!(describe(0x0040_0000, 512, &mut table), Some(1));
        assert_eq!(entries(&table, 1), [(0x0040_0000, LAST | 512)]);
        // Memory that starts short of a boundary is cut there.
        assert_eq!(describe(0x0040_fe00, 1024 + 0x1_0000, &mut table), Some(3));
        assert_eq!(entries(&table, 3), [(0x0040_fe00, 512), (0x0041_0000, 0), (0x0042_0000, LAST | 512)]);
        assert_eq!(describe(0xffff_0000, 0x1_0000, &mut table), Some(1), "the last 64 KiB below 4 GiB");
    }

    #[test]
    fn memory_a_table_cannot_describe_is_refused() {
        let mut table = [0u8; 2 * ENTRY];
        assert_eq!(describe(0x1001, 512, &mut table), None);
        assert_eq!(describe(0x1000, 511, &mut table), None);
        assert_eq!(describe(0x1000, 0, &mut table), None);
        assert_eq!(describe(0xffff_fe00, 1024, &mut table), None, "past 4 GiB");
        assert_eq!(describe(0x1_0000_0000, 512, &mut table), None);
        assert_eq!(describe(0x0fe00, 0x2_0000, &mut table), None, "three entries for a table of two");
    }

    #[test]
    fn a_controller_that_sets_modes_takes_the_fastest_both_ends_have() {
        let ours = Identity::parse(&data(&mk8026gax())).unwrap();
        assert_eq!(mode(&ours, Modes::Set(5)), Ok(5));
        assert_eq!(mode(&ours, Modes::Set(2)), Ok(2), "a 40-wire cable");
        assert_eq!(mode(&ours, Modes::Set(6)), Ok(5));
        let mut words = mk8026gax();
        words[88] = 0x0007;
        assert_eq!(mode(&Identity::parse(&data(&words)).unwrap(), Modes::Set(5)), Ok(2));
        words[88] = 0;
        assert_eq!(mode(&Identity::parse(&data(&words)).unwrap(), Modes::Set(5)), Err("the disk has no Ultra DMA mode"));
        words[88] = 0x0040;
        assert_eq!(mode(&Identity::parse(&data(&words)).unwrap(), Modes::Set(5)), Err("the disk has no Ultra DMA mode the controller has"));
    }

    #[test]
    fn a_controller_as_the_firmware_left_it_takes_the_mode_the_disk_is_set_to() {
        assert_eq!(mode(&Identity::parse(&data(&modern(1 << 20))).unwrap(), Modes::AsLeft), Ok(5));
        let mut words = modern(1 << 20);
        words[88] = 1 << 10 | 0x3f;
        assert_eq!(mode(&Identity::parse(&data(&words)).unwrap(), Modes::AsLeft), Ok(2));
        // Our disk after power-on, set to no mode: never multiword DMA, which word 63 may say it is set to.
        let mut words = mk8026gax();
        words[63] = 1 << 10 | 7;
        assert!(mode(&Identity::parse(&data(&words)).unwrap(), Modes::AsLeft).is_err());
    }

    #[test]
    fn clearing_status_keeps_the_capable_bits_and_writes_ones_to_the_latches() {
        assert_eq!(cleared(0x67), 0x66);
        assert_eq!(cleared(0x80 | ACTIVE), FAILED | INTERRUPT);
    }
}
