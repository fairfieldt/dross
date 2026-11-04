//! Van Gogh bring-up facts. Engine initialization is not yet implemented.
use gpud_platform::{PciDevice, Region};
use std::io::Write;

pub const DEVICE: u16 = 0x163f;
pub const REGISTER_BAR: u8 = 5;
// Absolute discovery bootstrap register, before SoC15 bases are available.
// Linux amdgpu_discovery.c uses this dword offset on Van Gogh as well.
const RCC_CONFIG_MEMSIZE: usize = 0xde3;

pub fn probe(out: &mut dyn Write, dev: &dyn PciDevice) -> anyhow::Result<u32> {
    let regs = dev.map(Region::Bar(REGISTER_BAR))?;
    anyhow::ensure!(regs.len() >= (RCC_CONFIG_MEMSIZE + 1) * 4, "Van Gogh MMIO BAR is too short");
    let mib = regs.read32(RCC_CONFIG_MEMSIZE * 4);
    writeln!(out, "RCC_CONFIG_MEMSIZE               {:#010x}", mib)?;
    writeln!(out, "UMA carveout {mib} MiB")?;
    writeln!(out, "Van Gogh engine initialization is pending")?;
    Ok((mib == 0 || mib == u32::MAX) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpud_platform::{
        DmaSpace,
        mock::{MockDevice, MockDma},
    };

    #[test]
    fn read_only_probe_uses_bar5_and_does_not_need_si_registers_or_dma() {
        let dev = MockDevice::new("0000:04:00.0".parse().unwrap(), 0x1002, DEVICE, &[(0, 4096), (5, 512 << 10)]);
        dev.map(Region::Bar(5)).unwrap().write32(RCC_CONFIG_MEMSIZE * 4, 1024);
        // Deliberately provide no DMA address space and no BAR2. Mapping either fails.
        let dma = MockDma::new(&[]);
        let mut out = Vec::new();
        let opts = crate::probe::Options { vfct: None, dump_vbios: None, read_only: true };
        assert_eq!(crate::probe::probe(&mut out, &dev, &dma, &opts).unwrap(), 0);
        assert!(String::from_utf8(out).unwrap().contains("UMA carveout 1024 MiB"));
        assert!(dma.mappings().is_empty());
        assert!(dma.alloc(4096, gpud_platform::DmaAccess::ReadWrite).is_err());
    }

    #[test]
    fn write_probe_and_si_dma_smoke_reject_vangogh_before_mapping_any_bars() {
        let dev = MockDevice::new("0000:04:00.0".parse().unwrap(), 0x1002, DEVICE, &[]);
        let dma = MockDma::new(&[]);
        let mut out = Vec::new();
        let opts = crate::probe::Options { vfct: None, dump_vbios: None, read_only: false };
        let error = crate::probe::probe(&mut out, &dev, &dma, &opts).unwrap_err();
        assert!(error.to_string().contains("read-only"));
        let error = crate::dma_smoke::run(&mut out, &dev, &dma).unwrap_err();
        assert!(error.to_string().contains("Tahiti"));
    }
}
