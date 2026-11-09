//! Van Gogh register probe and firmware-mode display acceptance.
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
        #[cfg(any(target_os="linux",target_os="dross"))]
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
        #[cfg(not(any(target_os="linux",target_os="dross")))]
        { let _ = ip; anyhow::bail!("NBIO hardware probe requires the Linux ABI"); }
        #[cfg(any(target_os="linux",target_os="dross"))]
        { let display = discovery.ips.iter().find(|ip| ip.hw_id == 271 && ip.die == 0 && ip.instance == 0)
            .ok_or_else(|| anyhow::anyhow!("discovery has no primary display block"))?;
        for s in crate::dcn::read(&regs, display)? {
            writeln!(out, "DCN HUBP{} blank {} {}x{} pitch field {} format {} rotation {} mirror {} swizzle {} dcc {}",
                s.pipe, s.blank, s.width, s.height, s.pitch_field, s.format, s.rotation, s.mirror, s.swizzle, s.compressed)?;
            writeln!(out, "  surface {:#x}, in use {:#x}, flip {:#x}, VMID {}", s.address, s.in_use, s.flip, s.vmid)?;
        } }
    }
    Ok((mib == 0 || mib == u32::MAX) as u32)
}

/// Bounded display acceptance; the CPU fills these buffers. GPU rendering is
/// brought up separately and must not be inferred from a successful flip.
#[cfg(any(target_os="linux",target_os="dross"))]
pub fn display_test(dev: &dyn PciDevice, bytes: &[u8]) -> anyhow::Result<()> {
    anyhow::ensure!(dev.config_u16(0)? == 0x1002 && dev.config_u16(2)? == DEVICE, "expected Van Gogh");
    let d = gpud_platform::discovery::Discovery::parse(bytes)?;
    let find = |id| d.ips.iter().find(|ip| ip.hw_id == id && ip.instance == 0)
        .ok_or_else(|| anyhow::anyhow!("missing IP {id}"));
    let regs = dev.map(Region::Bar(REGISTER_BAR))?;
    let hub = crate::soc15::hub_probe(&regs, find(11)?, find(34)?)?;
    let vram = dev.map(Region::Bar(0))?;
    let (mut scanout, surface) = crate::dcn::Scanout::acquire(&regs, find(271)?, false)?;
    let size = surface.pitch_field as u64 * surface.height as u64 * 4;
    let original = surface.address.checked_sub(hub.framebuffer)
        .ok_or_else(|| anyhow::anyhow!("scanout precedes framebuffer base"))?;
    const START: u64 = 16 << 20;
    const STEP: u64 = 8 << 20;
    anyhow::ensure!(original.checked_add(size).is_some_and(|end| end <= START)
        && START + STEP + size <= vram.len() as u64, "display buffer ranges overlap or exceed BAR0");
    println!("display-test: {}x{}, stride {}; FB {:#x}; physical high {:#x} low {:#x}",
        surface.width, surface.height, surface.pitch_field, hub.framebuffer,
        hub.physical >> 32, hub.physical as u32);
    for buffer in 0..2u64 {
        let offset = START + buffer * STEP;
        for y in 0..surface.height {
            for x in 0..surface.pitch_field {
                let color = if x >= surface.width { 0 } else if (x / 80 + y / 80) & 1 == 0 {
                    if buffer == 0 { 0xff_20_80_e0 } else { 0xff_e0_80_20 }
                } else { 0xff_20_20_20 };
                vram.write32(offset as usize + (y * surface.pitch_field + x) as usize * 4, color);
            }
        }
    }
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    for buffer in [0, 1, 0] {
        let address = hub.framebuffer.checked_add(START + buffer * STEP)
            .ok_or_else(|| anyhow::anyhow!("display address overflow"))?;
        scanout.flip(address)?;
        println!("display-test: buffer {buffer} latched at {address:#x}");
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
    scanout.restore()?;
    println!("display-test: original surface restored");
    Ok(())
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
