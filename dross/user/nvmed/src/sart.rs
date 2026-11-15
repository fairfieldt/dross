//! Apple SART v3 (`apple,t6000-sart`, used by T8112's ANS): the allow-list for the storage coprocessor's own DMA,
//! the RTKit log and crash buffers. Command data goes through the NVMMU TCBs instead. Reference: m1n1 cf37927d src/sart.c.
//!
//! Entries already enabled when the driver starts belong to the boot firmware and are never changed.

pub const ENTRIES: usize = 16;
pub const REGISTER_BYTES: usize = 0x10000;
const CONFIG: usize = 0x00;
const PADDR: usize = 0x40;
const SIZE: usize = 0x80;
const SHIFT: u32 = 12;
const SIZE_MAX: u64 = (1 << 30) - 1;
const ALLOW: u32 = 0xff;

pub trait Io {
    fn read32(&self, offset: usize) -> u32;
    fn write32(&self, offset: usize, value: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub flags: u32,
    pub address: u64,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unaligned,
    TooLarge,
    Full,
    NotFound,
}

pub struct Sart {
    /// Enabled before this driver started.
    pub protected: u16,
    /// Enabled by this driver.
    pub ours: u16,
}

impl Sart {
    pub fn new(io: &impl Io) -> Self {
        let protected = (0..ENTRIES).filter(|&i| Self::entry(io, i).flags != 0).fold(0, |mask, i| mask | 1 << i);
        Self { protected, ours: 0 }
    }

    pub fn entry(io: &impl Io, index: usize) -> Entry {
        Entry {
            flags: io.read32(CONFIG + index * 4),
            address: (io.read32(PADDR + index * 4) as u64) << SHIFT,
            bytes: (io.read32(SIZE + index * 4) as u64) << SHIFT,
        }
    }

    /// Allows the coprocessor to reach `bytes` at physical `address`; returns the entry used.
    pub fn allow(&mut self, io: &impl Io, address: u64, bytes: u64) -> Result<usize, Error> {
        let page = (1u64 << SHIFT) - 1;
        if address & page != 0 || bytes & page != 0 || bytes == 0 || address >> SHIFT > u32::MAX as u64 {
            return Err(Error::Unaligned);
        }
        if bytes >> SHIFT > SIZE_MAX {
            return Err(Error::TooLarge);
        }
        let index = (0..ENTRIES)
            .find(|&i| (self.protected | self.ours) & 1 << i == 0 && Self::entry(io, i).flags == 0)
            .ok_or(Error::Full)?;
        io.write32(PADDR + index * 4, (address >> SHIFT) as u32);
        io.write32(SIZE + index * 4, (bytes >> SHIFT) as u32);
        io.write32(CONFIG + index * 4, ALLOW);
        self.ours |= 1 << index;
        Ok(index)
    }

    /// Removes every entry this driver added. Only once the coprocessor is stopped.
    /// The entry that already allows exactly `address`..+`bytes`, if one does: a restarted driver's kept buffer.
    pub fn find(io: &impl Io, address: u64, bytes: u64) -> Option<usize> {
        (0..ENTRIES).find(|&i| {
            let entry = Self::entry(io, i);
            entry.flags != 0 && entry.address == address && entry.bytes == bytes
        })
    }

    pub fn revoke_all(&mut self, io: &impl Io) {
        for index in (0..ENTRIES).filter(|&i| self.ours & 1 << i != 0) {
            io.write32(CONFIG + index * 4, 0);
            io.write32(PADDR + index * 4, 0);
            io.write32(SIZE + index * 4, 0);
        }
        self.ours = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;

    struct Fake(RefCell<[u32; 0x30]>);
    impl Io for Fake {
        fn read32(&self, offset: usize) -> u32 {
            self.0.borrow()[offset / 4]
        }
        fn write32(&self, offset: usize, value: u32) {
            self.0.borrow_mut()[offset / 4] = value;
        }
    }

    #[test]
    fn a_kept_buffer_finds_its_entry() {
        let fake = Fake(RefCell::new([0; 0x30]));
        let mut sart = Sart::new(&fake);
        let index = sart.allow(&fake, 0x8_1fcb_0000, 0x8000).unwrap();
        // The next run's view: the entry is there and allows exactly that buffer.
        assert_eq!(Sart::find(&fake, 0x8_1fcb_0000, 0x8000), Some(index));
        assert_eq!(Sart::find(&fake, 0x8_1fcb_0000, 0x4000), None);
        assert_eq!(Sart::find(&fake, 0x8_1fcb_8000, 0x8000), None);
    }

    #[test]
    fn firmware_entries_stay_and_ours_are_revoked() {
        let fake = Fake(RefCell::new([0; 0x30]));
        // Entry 1 was left by the boot firmware.
        fake.write32(4, 0xff);
        fake.write32(PADDR + 4, 0x812345);
        fake.write32(SIZE + 4, 4);
        let mut sart = Sart::new(&fake);
        assert_eq!(sart.protected, 0b10);
        assert_eq!(sart.allow(&fake, 0x8_0000_4000, 0x8000), Ok(0));
        assert_eq!(sart.allow(&fake, 0x8_0001_0000, 0x4000), Ok(2));
        assert_eq!(Sart::entry(&fake, 2), Entry { flags: 0xff, address: 0x8_0001_0000, bytes: 0x4000 });
        assert_eq!(sart.allow(&fake, 0x8_0001_0001, 0x4000), Err(Error::Unaligned));
        for _ in 3..ENTRIES {
            sart.allow(&fake, 0x9_0000_0000, 0x1000).unwrap();
        }
        assert_eq!(sart.allow(&fake, 0x9_0000_0000, 0x1000), Err(Error::Full));
        sart.revoke_all(&fake);
        assert_eq!(Sart::entry(&fake, 1), Entry { flags: 0xff, address: 0x812345 << 12, bytes: 0x4000 });
        assert!((0..ENTRIES).filter(|&i| i != 1).all(|i| Sart::entry(&fake, i).flags == 0));
    }
}
