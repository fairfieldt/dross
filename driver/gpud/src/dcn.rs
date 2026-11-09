//! DCN 3.0.1 current-mode intake and bounded firmware-mode surface handoff.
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

/// Preserve firmware timing, pitch and tiling. Only the surface address and
/// flip mode are changed, using hubp3_program_surface_flip_and_addr ordering.
#[cfg(any(target_os="linux",target_os="dross"))]
pub struct Scanout<'a> {
    regs: &'a Mmio,
    low: usize,
    high: usize,
    flip: usize,
    in_use: usize,
    in_use_high: usize,
    saved_address: u64,
    saved_flip: u32,
    changed: bool,
}

impl Surface {
    /// Pixels per line of the accepted LCD surface. Display Core programs pitch minus one
    /// (hubp2_program_size); firmware leaves 832 in the field for the same 832-pixel surface.
    pub fn stride(&self) -> u32 {
        if self.pitch_field == DC_PITCH_FIELD { FIRMWARE_PITCH_FIELD } else { self.pitch_field }
    }
}

const FIRMWARE_PITCH_FIELD: u32 = 832;
const DC_PITCH_FIELD: u32 = 831;

#[cfg(any(target_os="linux",target_os="dross"))]
impl<'a> Scanout<'a> {
    /// `display_core`: Display Core has programmed this plane, so its pitch field is accepted too.
    pub fn acquire(regs: &'a Mmio, ip: &Ip, display_core: bool) -> anyhow::Result<(Self, Surface)> {
        let mut active = read(regs, ip)?.into_iter().filter(|s| s.width != 0 && s.height != 0);
        let s = active.next().ok_or_else(|| anyhow::anyhow!("no active DCN surface"))?;
        anyhow::ensure!(active.next().is_none(), "multiple DCN surfaces are active");
        // Start with the accepted LCD firmware mode. In particular, do not
        // reinterpret or reprogram its pitch field as a Linux pitch input.
        let pitch = s.pitch_field == FIRMWARE_PITCH_FIELD || (display_core && s.pitch_field == DC_PITCH_FIELD);
        anyhow::ensure!(!s.blank && s.width == 800 && s.height == 1280 && pitch
            && s.format == 8 && s.rotation == 0 && !s.mirror && s.swizzle == 0
            && !s.compressed && s.vmid == 0 && s.address != 0 && s.address == s.in_use,
            "unsupported firmware surface");
        anyhow::ensure!(s.flip & (1 | 0x100 | 0x200) == 0, "DCN update is locked or pending");
        let offset = |reg| ip.register_offset(2, reg + s.pipe * STRIDE, regs.len());
        let control = offset(SURFACE_CONTROL)?;
        anyhow::ensure!(regs.read32(control) & 0xf0001 == 0, "encrypted surface is unsupported");
        Ok((Self { regs, low: offset(ADDRESS)?, high: offset(ADDRESS + 1)?, flip: offset(FLIP)?,
            in_use: offset(IN_USE)?, in_use_high: offset(IN_USE + 1)?,
            saved_address: s.address, saved_flip: s.flip, changed: false }, s))
    }

    fn program(&self, address: u64) {
        // No stereo and a vblank-latched flip. Preserve all other firmware bits.
        self.regs.write32(self.flip, self.saved_flip & !(2 | 0x3000 | 0x10000));
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        self.regs.write32(self.high, (address >> 32) as u32);
        self.regs.write32(self.low, address as u32);
        let _ = self.regs.read32(self.flip); // flush posted writes
    }

    fn wait(&self, address: u64) -> anyhow::Result<()> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
        loop {
            let high = self.regs.read32(self.in_use_high) & 0xffff;
            let low = self.regs.read32(self.in_use);
            if high == self.regs.read32(self.in_use_high) & 0xffff
                && ((high as u64) << 32 | low as u64) == address
                && self.regs.read32(self.flip) & 0x100 == 0 { return Ok(()); }
            anyhow::ensure!(std::time::Instant::now() < deadline, "DCN flip did not latch");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// The caller owns and retains the VRAM backing until scanout is restored.
    pub fn flip(&mut self, address: u64) -> anyhow::Result<()> {
        anyhow::ensure!(address != 0 && address < (1 << 48) && address & 0xff == 0,
            "invalid DCN surface address");
        self.changed = true;
        self.program(address);
        self.wait(address)
    }

    pub fn restore(&mut self) -> anyhow::Result<()> {
        if !self.changed { return Ok(()); }
        self.program(self.saved_address);
        let result = self.wait(self.saved_address);
        self.regs.write32(self.flip, self.saved_flip);
        if result.is_ok() { self.changed = false; }
        result
    }
}

#[cfg(any(target_os="linux",target_os="dross"))]
impl Drop for Scanout<'_> {
    fn drop(&mut self) { let _ = self.restore(); }
}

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

    #[cfg(any(target_os="linux",target_os="dross"))]
    #[test]
    fn scanout_rejects_unsupported_or_pending_modes_before_writes() {
        let discovery = Discovery::parse(include_bytes!("../../platform/tests/data/steamdeck-lcd-discovery.bin")).unwrap();
        let ip = discovery.ips.into_iter().find(|ip| ip.hw_id == 271).unwrap();
        let dev = MockDevice::new("0000:04:00.0".parse().unwrap(), 0x1002, 0x163f, &[(5, 512 << 10)]);
        let regs = dev.map(Region::Bar(5)).unwrap();
        let offset = |reg| ip.register_offset(2, reg, regs.len()).unwrap();
        regs.write32(offset(VIEWPORT), 800 | 1280 << 16);
        regs.write32(offset(PITCH), 832);
        regs.write32(offset(CONFIG), 8);
        regs.write32(offset(ADDRESS + 1), 0xf4);
        regs.write32(offset(IN_USE + 1), 0xf4);
        // Acquiring and dropping an unchanged surface must do no writes.
        let mut before = vec![0; regs.len()/4]; regs.read_dwords(0, &mut before);
        drop(Scanout::acquire(&regs, &ip, false).unwrap());
        let mut after = vec![0; regs.len()/4]; regs.read_dwords(0, &mut after);
        assert_eq!(after, before);
        for (reg, bad) in [(FLIP, 0x100), (FLIP, 1), (FLIP, 0x200), (TILING, 4),
            (SURFACE_CONTROL, 2), (SURFACE_CONTROL, 1), (VMID, 1), (PITCH, 831),
            (CONFIG, 8 | 1 << 8), (VIEWPORT + STRIDE, 800 | 1280 << 16)] {
            let saved = regs.read32(offset(reg));
            regs.write32(offset(reg), bad);
            regs.read_dwords(0, &mut before);
            assert!(Scanout::acquire(&regs, &ip, false).is_err(), "register {reg:#x}");
            regs.read_dwords(0, &mut after);
            assert_eq!(after, before);
            regs.write32(offset(reg), saved);
        }
        // Display Core's field for the same surface is accepted only once it owns the mode.
        regs.write32(offset(PITCH), DC_PITCH_FIELD);
        let (_, surface) = Scanout::acquire(&regs, &ip, true).unwrap();
        assert_eq!(surface.stride(), 832);
        regs.write32(offset(PITCH), 830);
        assert!(Scanout::acquire(&regs, &ip, true).is_err());
    }

    #[test]
    fn stride_is_the_surface_width_in_pixels_from_either_owner() {
        let surface = |pitch_field| Surface { pipe: 0, blank: false, width: 800, height: 1280, pitch_field,
            format: 8, rotation: 0, mirror: false, swizzle: 0, compressed: false, address: 0, in_use: 0, flip: 0, vmid: 0 };
        assert_eq!(surface(FIRMWARE_PITCH_FIELD).stride(), 832);
        assert_eq!(surface(DC_PITCH_FIELD).stride(), 832);
    }
}
