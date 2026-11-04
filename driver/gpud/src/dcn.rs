//! DCN 3.0.1 current-mode intake, without changing a display register.
//! Register/field facts: Linux dcn_3_0_1_{offset,sh_mask}.h and
//! display/dc/hubp/dcn20/dcn20_hubp.c (size, rotation, address and read_state).
use gpud_platform::{Mmio, discovery::Ip};

#[derive(Debug)]
pub struct Surface {
    pub pipe: u32,
    pub blank: bool,
    pub width: u32,
    pub height: u32,
    /// Retain the register field exactly; firmware readback differs from the
    /// Linux programmer's pitch-minus-one input on this GOP mode.
    pub pitch_field: u32,
    pub format: u32,
    pub rotation: u32,
    pub mirror: bool,
    pub swizzle: u32,
    pub compressed: bool,
    pub address: u64,
    pub in_use: u64,
    pub flip: u32,
    pub vmid: u32,
}

// All four HUBPs use DMU segment 2; each following instance is 0xdc dwords later.
const STRIDE: u32 = 0xdc;
const CONFIG: u32 = 0x5e5;
const TILING: u32 = 0x5e7;
const VIEWPORT: u32 = 0x5ea;
const CONTROL: u32 = 0x5f3;
const PITCH: u32 = 0x607;
const VMID: u32 = 0x609;
const ADDRESS: u32 = 0x60a;
const SURFACE_CONTROL: u32 = 0x61a;
const FLIP: u32 = 0x61b;
const IN_USE: u32 = 0x625;

pub fn read(regs: &Mmio, ip: &Ip) -> anyhow::Result<Vec<Surface>> {
    anyhow::ensure!(ip.die == 0 && ip.hw_id == 271 && ip.instance == 0 && ip.version == [3, 0, 1],
        "unsupported DCN instance/version");
    let mut out = Vec::new();
    for pipe in 0..4 {
        let read = |reg| -> anyhow::Result<u32> {
            Ok(regs.read32(ip.register_offset(2, reg + pipe * STRIDE, regs.len())?))
        };
        let control = read(CONTROL)?;
        // A gated block may return all ones. Never infer an active surface from that.
        if control == u32::MAX { continue; }
        let viewport = read(VIEWPORT)?;
        let config = read(CONFIG)?;
        let address = |low| -> anyhow::Result<u64> {
            for _ in 0..3 {
                let hi = read(low + 1)? & 0xffff;
                let lo = read(low)?;
                if hi == read(low + 1)? & 0xffff { return Ok((hi as u64) << 32 | lo as u64); }
            }
            anyhow::bail!("DCN surface address changed during capture")
        };
        out.push(Surface {
            pipe, blank: control & 1 != 0,
            width: viewport & 0x3fff, height: viewport >> 16 & 0x3fff,
            pitch_field: read(PITCH)? & 0x3fff,
            format: config & 0x7f, rotation: config >> 8 & 3, mirror: config & (1 << 10) != 0,
            swizzle: read(TILING)? & 31, compressed: read(SURFACE_CONTROL)? & 2 != 0,
            address: address(ADDRESS)?, in_use: address(IN_USE)?, flip: read(FLIP)?, vmid: read(VMID)? & 15,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpud_platform::{PciDevice, Region, discovery::Discovery, mock::MockDevice};
    #[test]
    fn captured_dmu_bases_decode_a_linear_portrait_surface_without_writes() {
        let discovery = Discovery::parse(include_bytes!("../../platform/tests/data/steamdeck-lcd-discovery.bin")).unwrap();
        let mut ip = discovery.ips.into_iter().find(|ip| ip.hw_id == 271).unwrap();
        let dev = MockDevice::new("0000:04:00.0".parse().unwrap(), 0x1002, 0x163f, &[(5, 512 << 10)]);
        let regs = dev.map(Region::Bar(5)).unwrap();
        let offset = |reg| ip.register_offset(2, reg, regs.len()).unwrap();
        regs.write32(offset(VIEWPORT), 800 | 1280 << 16);
        regs.write32(offset(PITCH), 831);
        regs.write32(offset(CONFIG), 8 | 1 << 8 | 1 << 10);
        regs.write32(offset(ADDRESS), 0x800000);
        regs.write32(offset(ADDRESS + 1), 0x12);
        regs.write32(offset(IN_USE), 0x800000);
        regs.write32(offset(IN_USE + 1), 0x12);
        for pipe in 1..4 { regs.write32(offset(CONTROL + pipe * STRIDE), 1); }
        let mut before = vec![0; regs.len()/4]; regs.read_dwords(0, &mut before);
        let surfaces = read(&regs, &ip).unwrap();
        let s = &surfaces[0];
        assert_eq!((s.width, s.height, s.pitch_field, s.format), (800, 1280, 831, 8));
        assert_eq!((s.rotation, s.mirror, s.swizzle, s.compressed), (1, true, 0, false));
        assert_eq!(s.address, 0x1200800000); assert_eq!(s.in_use, s.address);
        assert_eq!(s.vmid, 0);
        assert!(!s.blank && surfaces[1..].iter().all(|s| s.blank));
        let mut after = vec![0; regs.len()/4]; regs.read_dwords(0, &mut after);
        assert_eq!(after, before);
        ip.bases[2] = 0xffff_ffff;
        assert!(read(&regs, &ip).is_err());
    }
}
