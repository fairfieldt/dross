//! Cedar/Evergreen read-only display state. Offsets are bytes, unlike SI's
//! dword offsets. Definitions: Linux radeon/{evergreend.h,evergreen_reg.h}.
//! Does not initialize memory, clocks, outputs, or GPU engines.
pub const ID: u32 = 0x68f9_1002;
pub const REGISTER_BYTES: u64 = 128 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Display {
    pub control: u32,
    pub graphics_enable: u32,
    pub format: u32,
    pub surface: u64,
    pub pitch: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub vram_mib: u32,
    pub framebuffer_location: u32,
    pub displays: [Display; 2],
}
/// Caller must have checked PCI identity and mapped Cedar's register BAR.
pub fn snapshot(mut read: impl FnMut(u32) -> u32) -> Snapshot {
    Snapshot {
        vram_mib: read(0x5428),
        framebuffer_location: read(0x2024),
        displays: core::array::from_fn(|i| {
            let offset = i as u32 * 0xc00;
            Display {
                control: read(0x6e70 + offset),
                graphics_enable: read(0x6800 + offset),
                format: read(0x6804 + offset),
                surface: ((read(0x681c + offset) as u64) << 32) | (read(0x6810 + offset) as u64 & !0xff),
                pitch: read(0x6818 + offset),
            }
        }),
    }
}

/// PCI config and mapped register/ROM access for this exclusively owned card.
/// ROM bytes must be readable throughout the 128 KiB ROM aperture. Only the
/// legacy image length is copied; command tables are not executed here.
pub trait RomAccess {
    fn config_read(&mut self, offset: u16) -> crate::Result<u32>;
    fn config_write(&mut self, offset: u16, value: u32) -> crate::Result<()>;
    fn register_read(&mut self, offset: u32) -> u32;
    fn register_write(&mut self, offset: u32, value: u32);
    fn rom_byte(&mut self, offset: usize) -> u8;
}

// radeon_bios.c:r700_read_disabled_bios, also used for Cedar. Save every
// affected register before changing any, and restore even on a failed read.
const ROM_REGISTERS: [u32; 6] = [0x0c40, 0x5420, 0x0330, 0x0338, 0x0300, 0x1600];
struct RomGuard<'a, T: RomAccess> {
    io: &'a mut T,
    pci_rom: u32,
    registers: Option<[u32; 6]>,
    active: bool,
}
impl<T: RomAccess> RomGuard<'_, T> {
    fn restore_registers(&mut self) {
        if let Some(saved) = self.registers.take() {
            for (offset, value) in ROM_REGISTERS.into_iter().zip(saved) {
                self.io.register_write(offset, value);
            }
        }
    }
    fn finish(mut self) -> crate::Result<()> {
        self.restore_registers();
        self.io.config_write(0x30, self.pci_rom)?;
        self.active = false;
        Ok(())
    }
    fn signature(&mut self) -> bool {
        self.io.rom_byte(0) == 0x55 && self.io.rom_byte(1) == 0xaa
    }
    fn enable_internal_rom(&mut self) {
        let saved = core::array::from_fn(|i| self.io.register_read(ROM_REGISTERS[i]));
        self.registers = Some(saved);
        let values = [
            saved[0] & !(1 << 21),
            saved[1] & !(1 << 1),
            saved[2] & !0x101,
            saved[3] & !0x101,
            saved[4] & !(3 << 16),
            saved[5] | (1 << 1),
        ];
        for (offset, value) in ROM_REGISTERS.into_iter().zip(values) {
            self.io.register_write(offset, value);
        }
    }
}
impl<T: RomAccess> Drop for RomGuard<'_, T> {
    fn drop(&mut self) {
        if self.active {
            self.restore_registers();
            let _ = self.io.config_write(0x30, self.pci_rom);
        }
    }
}

/// Copy this Cedar card's assigned ROM, then restore PCI decoding and all
/// temporary internal-ROM settings. Does not enable bus mastering, relocate
/// the ROM BAR, write clock/memory initialization, or start GPU engines.
pub fn read_rom(io: &mut impl RomAccess) -> crate::Result<alloc::vec::Vec<u8>> {
    use crate::Error;
    if io.config_read(0)? != ID {
        return Err(Error::Unsupported("Cedar ROM access requires 1002:68f9".into()));
    }
    if io.config_read(4)? & 2 == 0 {
        return Err(Error::Invalid("PCI memory decoding disabled".into()));
    }
    let pci_rom = io.config_read(0x30)?;
    if pci_rom & !0x7ff == 0 || pci_rom == u32::MAX {
        return Err(Error::NotFound("assigned PCI ROM BAR".into()));
    }
    let mut guard = RomGuard { io, pci_rom, registers: None, active: true };
    let result = (|| {
        guard.io.config_write(0x30, pci_rom | 1)?;
        if !guard.signature() {
            guard.enable_internal_rom();
        }
        if !guard.signature() {
            return Err(Error::Invalid("Cedar ROM signature after enabling access".into()));
        }
        let length = guard.io.rom_byte(2) as usize * 512;
        if !(512..=128 * 1024).contains(&length) {
            return Err(Error::Invalid("Cedar legacy ROM length".into()));
        }
        let mut bytes = alloc::vec::Vec::with_capacity(length);
        for offset in 0..length {
            bytes.push(guard.io.rom_byte(offset));
        }
        Ok(bytes)
    })();
    guard.finish()?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Rom {
        pci: u32,
        registers: [u32; 6],
        writes: usize,
        fallback: bool,
        valid: bool,
        length: u8,
    }
    impl RomAccess for Rom {
        fn config_read(&mut self, offset: u16) -> crate::Result<u32> {
            Ok(match offset {
                0 => ID,
                4 => 7,
                0x30 => self.pci,
                _ => panic!("unexpected config read"),
            })
        }
        fn config_write(&mut self, offset: u16, value: u32) -> crate::Result<()> {
            assert_eq!(offset, 0x30);
            self.pci = value;
            Ok(())
        }
        fn register_read(&mut self, offset: u32) -> u32 {
            self.registers[ROM_REGISTERS.iter().position(|&v| v == offset).unwrap()]
        }
        fn register_write(&mut self, offset: u32, value: u32) {
            self.writes += 1;
            self.registers[ROM_REGISTERS.iter().position(|&v| v == offset).unwrap()] = value;
        }
        fn rom_byte(&mut self, offset: usize) -> u8 {
            assert!(offset < 128 * 1024);
            if self.pci & 1 == 0
                || !self.valid
                || (self.fallback && (self.registers[1] & 2 != 0 || self.registers[5] & 2 == 0))
            {
                return 0xff;
            }
            match offset {
                0 => 0x55,
                1 => 0xaa,
                2 => self.length,
                _ => 0,
            }
        }
    }
    #[test]
    fn rom_reads_restore_decoding_and_all_temporary_registers() {
        for fallback in [false, true] {
            for valid in [false, true] {
                for length in [0, 1, 128] {
                    let original = [0xaabbccdd, 0x1234567f, 0x65430101, 0x76540101, 0x555f1234, 0xff000000];
                    let mut io = Rom { pci: 0x70320000, registers: original, writes: 0, fallback, valid, length };
                    let result = read_rom(&mut io);
                    assert_eq!(result.is_ok(), valid && length != 0);
                    if let Ok(bytes) = result {
                        assert_eq!(bytes.len(), length as usize * 512);
                    }
                    assert_eq!(io.pci, 0x70320000);
                    assert_eq!(io.registers, original);
                    if !fallback && valid {
                        assert_eq!(io.writes, 0);
                    }
                }
            }
        }
    }
}
