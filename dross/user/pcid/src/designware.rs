//! Exclusive config access to a firmware-initialized FU740 DesignWare host.
//! This is not ECAM: a single aperture is retargeted through outbound iATU.
//! Region 1 is borrowed for one transaction and restored before returning,
//! preserving firmware's memory/I/O windows. No DMA setup.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    LinkDown,
    Unsupported,
    Timeout,
}

pub use dross_abi::io::device_fence as fence;

const ATU: u64 = 0x300200;
const ENABLE: u32 = 1 << 31;

pub struct Host {
    dbi: u64,
    config: u64,
    config_phys: u64,
}

impl Host {
    /// # Safety
    /// Both mappings must remain live, writable device memory, exclusively
    /// owned by this object: 4 MiB DBI and 64 KiB config. `config_phys` is the
    /// physical address of that config mapping, not its userspace address.
    pub unsafe fn claim(dbi: u64, config: u64, config_phys: u64) -> Result<Self, Error> {
        if dbi % 4096 != 0 || config % 4096 != 0 || config_phys % 0x10000 != 0 {
            return Err(Error::Invalid);
        }
        let h = Self {
            dbi,
            config,
            config_phys,
        };
        // FU740 uses unrolled iATU; never write unrecognized register layouts.
        if h.read(dbi + 0x900) != u32::MAX {
            return Err(Error::Unsupported);
        }
        let link = h.read(dbi + 0x72c);
        if link & (1 << 4) == 0 || link & (1 << 29) != 0 {
            return Err(Error::LinkDown);
        }
        Ok(h)
    }
    fn read(&self, address: u64) -> u32 {
        fence();
        let value = unsafe { (address as *const u32).read_volatile() };
        fence();
        value
    }
    fn write(&self, address: u64, value: u32) {
        fence();
        unsafe {
            (address as *mut u32).write_volatile(value);
        }
        fence();
    }
    fn restore(&self, saved: &[u32; 7]) {
        self.write(self.dbi + ATU + 4, 0);
        for i in [0, 2, 3, 4, 5, 6, 1] {
            self.write(self.dbi + ATU + i as u64 * 4, saved[i]);
        }
    }
    pub fn read32(&mut self, bdf: u16, offset: u16) -> Result<u32, Error> {
        self.access(bdf, offset, 4, None)
    }
    pub fn write32(&mut self, bdf: u16, offset: u16, value: u32) -> Result<(), Error> {
        self.access(bdf, offset, 4, Some(value)).map(|_| ())
    }
    /// Subword stores must not acknowledge adjacent W1C status bits.
    pub fn write16(&mut self, bdf: u16, offset: u16, value: u16) -> Result<(), Error> {
        self.access(bdf, offset, 2, Some(value as u32)).map(|_| ())
    }
    pub fn write8(&mut self, bdf: u16, offset: u16, value: u8) -> Result<(), Error> {
        self.access(bdf, offset, 1, Some(value as u32)).map(|_| ())
    }
    fn perform(&self, address: u64, width: u16, value: Option<u32>) -> u32 {
        if let Some(value) = value {
            fence();
            unsafe {
                super::ecam::write(address, width as u8, value);
            }
            fence();
            0
        } else {
            self.read(address)
        }
    }
    fn access(
        &mut self,
        bdf: u16,
        offset: u16,
        width: u16,
        value: Option<u32>,
    ) -> Result<u32, Error> {
        if offset as u32 + width as u32 > 4096 || offset % width != 0 {
            return Err(Error::Invalid);
        }
        let bus = bdf >> 8;
        if bus <= 1 && bdf & 0xf8 != 0 {
            return if value.is_some() {
                Err(Error::Invalid)
            } else {
                Ok(u32::MAX)
            };
        }
        if bus == 0 {
            return Ok(if bdf == 0 {
                self.perform(self.dbi + offset as u64, width, value)
            } else {
                if value.is_some() {
                    return Err(Error::Invalid);
                }
                u32::MAX
            });
        }
        let mut saved = [0; 7];
        for (i, value) in saved.iter_mut().enumerate() {
            *value = self.read(self.dbi + ATU + i as u64 * 4);
        }
        self.write(self.dbi + ATU + 4, 0);
        for (offset, value) in [
            (8, self.config_phys as u32),
            (12, (self.config_phys >> 32) as u32),
            (16, (self.config_phys + 0xffff) as u32),
            (20, (bdf as u32) << 16),
            (24, 0),
            (0, if bus == 1 { 4 } else { 5 }),
            (4, ENABLE),
        ] {
            self.write(self.dbi + ATU + offset, value);
        }
        let mut enabled = false;
        for _ in 0..10000 {
            if self.read(self.dbi + ATU + 4) & ENABLE != 0 {
                enabled = true;
                break;
            }
            core::hint::spin_loop();
        }
        let result = if enabled {
            Ok(self.perform(self.config + offset as u64, width, value))
        } else {
            Err(Error::Timeout)
        };
        self.restore(&saved);
        result
    }
}

/// Translate an entire PCI BAR through one firmware-described memory window.
/// An overlapping start alone is insufficient: the full BAR must fit.
pub fn translate(bus: u64, cpu: u64, size: u64, address: u64, len: u64) -> Option<u64> {
    if len == 0 || address < bus || address.checked_add(len)? > bus.checked_add(size)? {
        return None;
    }
    cpu.checked_add(address - bus)?.checked_add(len)?;
    cpu.checked_add(address - bus)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_reads_restore_the_entire_firmware_register_mapping() {
        let mut dbi = alloc::vec![0xa5a5_a5a5u32; 0x401000 / 4];
        let mut config = alloc::vec![0u32; 0x11000 / 4];
        let base = (dbi.as_mut_ptr() as u64 + 4095) & !4095;
        let aperture = (config.as_mut_ptr() as u64 + 4095) & !4095;
        unsafe {
            (base as *mut u32).write(0xf15e);
            ((base + 0x900) as *mut u32).write(u32::MAX);
            ((base + 0x72c) as *mut u32).write(1 << 4);
            (aperture as *mut u32).write(0x68f9_1002);
        }
        let before = dbi.clone();
        let mut host = unsafe { Host::claim(base, aperture, 0xdf0000000) }.unwrap();
        assert_eq!(host.read32(0x700, 0), Ok(0x68f9_1002));
        assert_eq!(dbi, before);
        unsafe {
            ((aperture + 4) as *mut u32).write(0xa55a_0007);
        }
        host.write16(0x700, 4, 2).unwrap();
        assert_eq!(
            unsafe { ((aperture + 4) as *const u32).read() },
            0xa55a_0002
        );
        host.write32(0x700, 0x30, 0x7032_0001).unwrap();
        assert_eq!(
            unsafe { ((aperture + 0x30) as *const u32).read() },
            0x7032_0001
        );
        assert_eq!(host.write16(0x700, 4095, 0), Err(Error::Invalid));
        assert_eq!(host.write32(0x108, 0, 0), Err(Error::Invalid));
        assert_eq!(host.write32(1, 0, 0), Err(Error::Invalid));
        assert_eq!(dbi, before);
        assert_eq!(host.read32(0, 0), Ok(0xf15e));
        assert_eq!(host.read32(0x100, 0), Ok(0x68f9_1002));
        assert_eq!(host.read32(0x108, 0), Ok(u32::MAX));
        assert_eq!(host.read32(0x700, 4096), Err(Error::Invalid));
        assert_eq!(host.read32(0x700, 2), Err(Error::Invalid));
        assert_eq!(dbi, before);
    }
    #[test]
    fn high_bar_translation_checks_full_range_and_overflow() {
        assert_eq!(
            translate(
                0x2000000000,
                0x3000000000,
                0x20000000,
                0x2010000000,
                0x10000000
            ),
            Some(0x3010000000)
        );
        assert_eq!(
            translate(
                0x2000000000,
                0x3000000000,
                0x20000000,
                0x2010000000,
                0x10000001
            ),
            None
        );
        assert_eq!(translate(0, u64::MAX - 4095, 8192, 0, 8192), None);
        assert_eq!(translate(4096, 0, 8192, 0, 4096), None);
    }
}
