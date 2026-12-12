//! The commands a disk is driven with, as the values its registers take, and which of them carries a transfer.
//!
//! A transfer that lies wholly within the first 0x0FFF_FFFF sectors goes in a 28-bit command, on any disk; one that
//! reaches past them goes in the EXT form, which only a disk with 48-bit addresses is ever asked for (no other has
//! such sectors). A small disk and the low part of a large one are so driven with the same commands, in programmed
//! I/O or by DMA alike.
use crate::identify::{Identity, LBA28_SECTORS};

pub const IDENTIFY_DEVICE: u8 = 0xec;
pub const IDENTIFY_PACKET_DEVICE: u8 = 0xa1;
pub const SET_MULTIPLE_MODE: u8 = 0xc6;
pub const READ_SECTORS: u8 = 0x20;
pub const READ_SECTORS_EXT: u8 = 0x24;
pub const READ_MULTIPLE: u8 = 0xc4;
pub const READ_MULTIPLE_EXT: u8 = 0x29;
pub const WRITE_SECTORS: u8 = 0x30;
pub const WRITE_SECTORS_EXT: u8 = 0x34;
pub const WRITE_MULTIPLE: u8 = 0xc5;
pub const WRITE_MULTIPLE_EXT: u8 = 0x39;
pub const FLUSH_CACHE: u8 = 0xe7;
pub const FLUSH_CACHE_EXT: u8 = 0xea;
pub const STANDBY_IMMEDIATE: u8 = 0xe0;
pub const READ_DMA: u8 = 0xc8;
pub const READ_DMA_EXT: u8 = 0x25;
pub const WRITE_DMA: u8 = 0xca;
pub const WRITE_DMA_EXT: u8 = 0x35;
pub const SET_FEATURES: u8 = 0xef;
/// SET FEATURES' subcommand that sets the transfer mode, given in Count: 0x40 and the Ultra DMA mode.
const SET_TRANSFER_MODE: u8 = 0x03;
const ULTRA_DMA: u8 = 0x40;

/// The most sectors one command carries: all a 28-bit command's Count register can ask for. EXT commands could
/// carry more and aren't asked to, so that every transfer is cut the same way.
pub const MOST: usize = 256;

/// What the Device register carries beside the device's number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Address {
    /// A command with no address.
    None,
    /// Bits 24 to 27 of the address, and the bit that says the address is an LBA.
    Lba28,
    /// The LBA bit alone: the address is in the three address registers, two bytes each.
    Lba48,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Task {
    pub command: u8,
    /// The Features register: 0 but for SET FEATURES.
    pub features: u8,
    /// Sectors: 256 of them are a 28-bit command's 0, and 65536 an EXT command's.
    pub count: u32,
    pub lba: u64,
    pub address: Address,
}

impl Task {
    /// A command with nothing in the address and count registers.
    pub const fn plain(command: u8) -> Self {
        Self { command, features: 0, count: 0, lba: 0, address: Address::None }
    }

    /// SET MULTIPLE MODE: `sectors` to each data block of READ MULTIPLE and WRITE MULTIPLE.
    pub const fn set_multiple(sectors: u8) -> Self {
        Self { count: sectors as u32, ..Self::plain(SET_MULTIPLE_MODE) }
    }

    /// SET FEATURES: Ultra DMA `mode` for transfers by DMA from now on.
    pub const fn set_udma(mode: u8) -> Self {
        Self { features: SET_TRANSFER_MODE, count: (ULTRA_DMA | mode) as u32, ..Self::plain(SET_FEATURES) }
    }

    /// The Device register for the device at `position` (0 or 1). Bits 7 and 5 are set as devices older than ATA-2
    /// require.
    pub fn device(&self, position: usize) -> u8 {
        let select = 0xa0 | (position as u8) << 4;
        match self.address {
            Address::None => select,
            Address::Lba28 => select | 0x40 | (self.lba >> 24) as u8 & 0x0f,
            Address::Lba48 => select | 0x40,
        }
    }

    /// The Features, Count, LBA Low, LBA Mid and LBA High registers.
    pub fn registers(&self) -> [u8; 5] {
        [self.features, self.count as u8, self.lba as u8, (self.lba >> 8) as u8, (self.lba >> 16) as u8]
    }

    /// What an EXT command has the Features register and those four hold first, as their previous bytes; None for any
    /// other command.
    pub fn previous(&self) -> Option<[u8; 5]> {
        (self.address == Address::Lba48).then_some([0, (self.count >> 8) as u8, (self.lba >> 24) as u8, (self.lba >> 32) as u8, (self.lba >> 40) as u8])
    }
}

/// The command that moves `count` sectors (1 to `MOST`) at `lba`, and the sectors in each of its data blocks.
/// `multiple` is the device's block setting, 0 for none: then READ SECTORS and WRITE SECTORS, a sector to a block.
pub fn transfer(identity: &Identity, multiple: u8, write: bool, lba: u64, count: usize) -> (Task, usize) {
    assert!((1..=MOST).contains(&count) && lba + count as u64 <= identity.sectors);
    let extended = needs_ext(lba, count);
    let command = match (write, multiple != 0, extended) {
        (false, false, false) => READ_SECTORS,
        (false, false, true) => READ_SECTORS_EXT,
        (false, true, false) => READ_MULTIPLE,
        (false, true, true) => READ_MULTIPLE_EXT,
        (true, false, false) => WRITE_SECTORS,
        (true, false, true) => WRITE_SECTORS_EXT,
        (true, true, false) => WRITE_MULTIPLE,
        (true, true, true) => WRITE_MULTIPLE_EXT,
    };
    (addressed(command, lba, count, extended), multiple.max(1) as usize)
}

/// The command that moves `count` sectors (1 to `MOST`) at `lba` by DMA.
pub fn dma(identity: &Identity, write: bool, lba: u64, count: usize) -> Task {
    assert!((1..=MOST).contains(&count) && lba + count as u64 <= identity.sectors);
    let extended = needs_ext(lba, count);
    let command = match (write, extended) {
        (false, false) => READ_DMA,
        (false, true) => READ_DMA_EXT,
        (true, false) => WRITE_DMA,
        (true, true) => WRITE_DMA_EXT,
    };
    addressed(command, lba, count, extended)
}

/// Whether a transfer of `count` sectors at `lba` reaches past what 28-bit commands address.
pub fn needs_ext(lba: u64, count: usize) -> bool {
    lba + count as u64 > LBA28_SECTORS
}

fn addressed(command: u8, lba: u64, count: usize, extended: bool) -> Task {
    let address = if extended { Address::Lba48 } else { Address::Lba28 };
    Task { command, features: 0, count: count as u32, lba, address }
}

/// The command that has the device write out its cache.
pub fn flush(identity: &Identity) -> Task {
    Task::plain(if identity.flush_ext { FLUSH_CACHE_EXT } else { FLUSH_CACHE })
}

pub fn name(command: u8) -> &'static str {
    match command {
        IDENTIFY_DEVICE => "IDENTIFY DEVICE",
        IDENTIFY_PACKET_DEVICE => "IDENTIFY PACKET DEVICE",
        SET_MULTIPLE_MODE => "SET MULTIPLE MODE",
        READ_SECTORS => "READ SECTORS",
        READ_SECTORS_EXT => "READ SECTORS EXT",
        READ_MULTIPLE => "READ MULTIPLE",
        READ_MULTIPLE_EXT => "READ MULTIPLE EXT",
        WRITE_SECTORS => "WRITE SECTORS",
        WRITE_SECTORS_EXT => "WRITE SECTORS EXT",
        WRITE_MULTIPLE => "WRITE MULTIPLE",
        WRITE_MULTIPLE_EXT => "WRITE MULTIPLE EXT",
        FLUSH_CACHE => "FLUSH CACHE",
        FLUSH_CACHE_EXT => "FLUSH CACHE EXT",
        STANDBY_IMMEDIATE => "STANDBY IMMEDIATE",
        READ_DMA => "READ DMA",
        READ_DMA_EXT => "READ DMA EXT",
        WRITE_DMA => "WRITE DMA",
        WRITE_DMA_EXT => "WRITE DMA EXT",
        SET_FEATURES => "SET FEATURES",
        _ => "command",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identify::tests::{data, mk8026gax, modern};

    fn large() -> Identity {
        Identity::parse(&data(&modern(400_000_000))).unwrap()
    }

    #[test]
    fn a_transfer_below_the_28_bit_limit_goes_in_a_28_bit_command_on_any_disk() {
        let old = Identity::parse(&data(&mk8026gax())).unwrap();
        for identity in [old, large()] {
            let (task, block) = transfer(&identity, 16, false, 0x0123_4567, 16);
            assert_eq!((task.command, task.address, block), (READ_MULTIPLE, Address::Lba28, 16));
            assert_eq!((task.device(0), task.device(1)), (0xe1, 0xf1));
            assert_eq!((task.registers(), task.previous()), ([0, 16, 0x67, 0x45, 0x23], None));
            assert_eq!(transfer(&identity, 16, true, 8, 3).0.command, WRITE_MULTIPLE);
            assert_eq!(transfer(&identity, 0, false, 8, 3), (Task { command: READ_SECTORS, features: 0, count: 3, lba: 8, address: Address::Lba28 }, 1));
            assert_eq!(transfer(&identity, 0, true, 8, 3).0.command, WRITE_SECTORS);
        }
        // The whole of a disk without 48-bit addresses is within reach, to its last sector, 0x950_F8AF.
        let (last, _) = transfer(&old, 16, false, old.sectors - 1, 1);
        assert_eq!((last.command, last.device(0), last.registers()), (READ_MULTIPLE, 0xe9, [0, 1, 0xaf, 0xf8, 0x50]));
    }

    #[test]
    fn two_hundred_and_fifty_six_sectors_are_the_count_registers_zero() {
        let (task, _) = transfer(&large(), 16, true, 0, 256);
        assert_eq!((task.command, task.registers()[1]), (WRITE_MULTIPLE, 0));
        let (task, _) = transfer(&large(), 16, true, 0x1000_0000, 256);
        assert_eq!((task.command, task.registers()[1], task.previous().unwrap()[1]), (WRITE_MULTIPLE_EXT, 0, 1));
    }

    #[test]
    fn a_transfer_that_reaches_past_the_28_bit_limit_goes_in_an_ext_command() {
        let identity = large();
        // The last sector 28-bit commands reach is 0x0FFF_FFFE.
        assert_eq!(transfer(&identity, 16, false, 0x0fff_fffe, 1).0.command, READ_MULTIPLE);
        assert_eq!(transfer(&identity, 16, false, 0x0fff_ffff - 256, 256).0.command, READ_MULTIPLE);
        assert_eq!(transfer(&identity, 16, false, 0x0fff_ffff, 1).0.command, READ_MULTIPLE_EXT);
        assert_eq!(transfer(&identity, 16, true, 0x0fff_fffe, 2).0.command, WRITE_MULTIPLE_EXT);
        assert_eq!(transfer(&identity, 0, false, 0x0fff_fff0, 16).0.command, READ_SECTORS_EXT);
        assert_eq!(transfer(&identity, 0, true, 0x1000_0000, 1).0.command, WRITE_SECTORS_EXT);
        let huge = Identity::parse(&data(&modern(1 << 40))).unwrap();
        let (task, block) = transfer(&huge, 8, false, 0x12_3456_789a, 0x34);
        assert_eq!((task.command, task.address, block), (READ_MULTIPLE_EXT, Address::Lba48, 8));
        assert_eq!((task.device(0), task.device(1)), (0xe0, 0xf0), "no address bits in the Device register");
        assert_eq!((task.registers(), task.previous()), ([0, 0x34, 0x9a, 0x78, 0x56], Some([0, 0, 0x34, 0x12, 0])));
    }

    #[test]
    fn dma_takes_the_same_address_forms_as_programmed_io() {
        let old = Identity::parse(&data(&mk8026gax())).unwrap();
        let last = dma(&old, false, old.sectors - 1, 1);
        assert_eq!((last.command, last.device(0), last.registers(), last.previous()), (READ_DMA, 0xe9, [0, 1, 0xaf, 0xf8, 0x50], None));
        assert_eq!(dma(&old, true, 0, 256).command, WRITE_DMA);
        let identity = large();
        assert_eq!(dma(&identity, false, 0x0fff_ffff - 255, 255).command, READ_DMA);
        let ext = dma(&identity, true, 0x0fff_fff0, 255);
        assert_eq!((ext.command, ext.address, ext.registers(), ext.previous()), (WRITE_DMA_EXT, Address::Lba48, [0, 255, 0xf0, 0xff, 0xff], Some([0, 0, 0x0f, 0, 0])));
        assert_eq!(dma(&identity, false, 0x1000_0000, 1).command, READ_DMA_EXT);
    }

    #[test]
    fn commands_without_an_address_select_the_device_and_nothing_else() {
        let identify = Task::plain(IDENTIFY_DEVICE);
        assert_eq!((identify.device(0), identify.device(1), identify.registers(), identify.previous()), (0xa0, 0xb0, [0; 5], None));
        assert_eq!(Task::set_multiple(16).registers(), [0, 16, 0, 0, 0]);
        // Ultra DMA mode 5, with the subcommand in Features.
        let udma = Task::set_udma(5);
        assert_eq!((udma.command, udma.device(0), udma.registers()), (SET_FEATURES, 0xa0, [0x03, 0x45, 0, 0, 0]));
        assert_eq!(flush(&large()).command, FLUSH_CACHE_EXT);
        assert_eq!(flush(&Identity::parse(&data(&mk8026gax())).unwrap()).command, FLUSH_CACHE);
    }
}
