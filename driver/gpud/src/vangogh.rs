//! Van Gogh bring-up facts. Engine initialization is not yet implemented.
use gpud_platform::{PciDevice, Region};
use std::io::Write;

pub const DEVICE: u16 = 0x163f;
pub const REGISTER_BAR: u8 = 5;
// Absolute discovery bootstrap register, before SoC15 bases are available.
// Linux amdgpu_discovery.c uses this dword offset on Van Gogh as well.
const RCC_CONFIG_MEMSIZE: usize = 0xde3;

pub fn probe(out: &mut dyn Write, dev: &dyn PciDevice, discovery: Option<&[u8]>) -> anyhow::Result<u32> {
    let regs = dev.map(Region::Bar(REGISTER_BAR))?;
    anyhow::ensure!(regs.len() >= (RCC_CONFIG_MEMSIZE + 1) * 4, "Van Gogh MMIO BAR is too short");
    let mib = regs.read32(RCC_CONFIG_MEMSIZE * 4);
    writeln!(out, "RCC_CONFIG_MEMSIZE               {:#010x}", mib)?;
    writeln!(out, "UMA carveout {mib} MiB")?;
    if let Some(bytes) = discovery {
        let discovery = gpud_platform::discovery::Discovery::parse(bytes)?;
        let ip = discovery.ips.iter().find(|ip| ip.hw_id == 108 && ip.die == 0 && ip.instance == 0)
            .ok_or_else(|| anyhow::anyhow!("discovery has no primary NBIO"))?;
        #[cfg(target_os = "linux")]
        {
            let info = crate::soc15::nbio_probe(&regs, ip)?;
            anyhow::ensure!(info.memsize == mib, "NBIO/absolute memory-size disagreement");
            writeln!(out, "NBIO 7.2.0 memsize {} MiB, revision {}", info.memsize, info.revision)?;
            writeln!(out, "NBIO HDP {:#x}/{:#x}, PCIe {:#x}/{:#x}, port {:#x}/{:#x}",
                info.hdp_request, info.hdp_done, info.pcie_index, info.pcie_data, info.port_index, info.port_data)?;
            let gc = discovery.ips.iter().find(|ip| ip.hw_id == 11 && ip.instance == 0).ok_or_else(|| anyhow::anyhow!("no GC"))?;
            let mm = discovery.ips.iter().find(|ip| ip.hw_id == 34 && ip.instance == 0).ok_or_else(|| anyhow::anyhow!("no MMHUB"))?;
            let hub = crate::soc15::hub_probe(&regs, gc, mm)?;
            writeln!(out, "memory hubs: FB {:#x}, physical {:#x}", hub.framebuffer, hub.physical)?;
            writeln!(out, "  GFX PT/INV/fault {:#x}/{:#x}/{:#x}, MM {:#x}/{:#x}/{:#x}",
                hub.gfx_pt, hub.gfx_req, hub.gfx_fault, hub.mm_pt, hub.mm_req, hub.mm_fault)?;
        }
        #[cfg(not(target_os = "linux"))]
        { let _ = ip; anyhow::bail!("NBIO hardware probe requires the Linux ABI"); }
        #[cfg(target_os = "linux")]
        { let display = discovery.ips.iter().find(|ip| ip.hw_id == 271 && ip.die == 0 && ip.instance == 0)
            .ok_or_else(|| anyhow::anyhow!("discovery has no primary display block"))?;
        for s in crate::dcn::read(&regs, display)? {
            writeln!(out, "DCN HUBP{} blank {} {}x{} pitch field {} format {} rotation {} mirror {} swizzle {} dcc {}",
                s.pipe, s.blank, s.width, s.height, s.pitch_field, s.format, s.rotation, s.mirror, s.swizzle, s.compressed)?;
            writeln!(out, "  surface {:#x}, in use {:#x}, flip {:#x}, VMID {}", s.address, s.in_use, s.flip, s.vmid)?;
        } }
    }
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
        let opts = crate::probe::Options { vfct: None, dump_vbios: None, read_only: true, discovery: None };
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
        let opts = crate::probe::Options { vfct: None, dump_vbios: None, read_only: false, discovery: None };
        let error = crate::probe::probe(&mut out, &dev, &dma, &opts).unwrap_err();
        assert!(error.to_string().contains("read-only"));
        let error = crate::dma_smoke::run(&mut out, &dev, &dma).unwrap_err();
        assert!(error.to_string().contains("Tahiti"));
    }
}
