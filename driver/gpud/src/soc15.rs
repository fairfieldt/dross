//! Read-only access through Linux's NBIO function table, with parsed firmware bases.
use gpud_platform::{Mmio, discovery::Ip};

#[repr(C)]
#[derive(Default, Debug)]
pub struct NbioInfo {
    pub memsize: u32,
    pub revision: u32,
    pub hdp_request: u32,
    pub hdp_done: u32,
    pub pcie_index: u32,
    pub pcie_data: u32,
    pub port_index: u32,
    pub port_data: u32,
}

unsafe extern "C" {
    fn gpud_nbio_probe(mmio: *mut core::ffi::c_void, length: usize, bases: *const u32,
        count: usize, version: u32, out: *mut NbioInfo) -> i32;
}

pub fn nbio_probe(regs: &Mmio, ip: &Ip) -> anyhow::Result<NbioInfo> {
    anyhow::ensure!(ip.die == 0 && ip.hw_id == 108 && ip.instance == 0 && ip.version == [7, 2, 0], "unsupported NBIO instance/version");
    let bases: Vec<u32> = (0..ip.bases.len()).map(|i| {
        Ok(u32::try_from(ip.segment_base(i)?)?)
    }).collect::<anyhow::Result<_>>()?;
    let mut out = NbioInfo::default();
    // SAFETY: the live MMIO mapping, immutable bases and output remain valid for
    // this synchronous call. C validates count, version and both direct reads.
    let result = unsafe { gpud_nbio_probe(regs.as_ptr().cast(), regs.len(), bases.as_ptr(),
        bases.len(), 7 << 24 | 2 << 16, &mut out) };
    anyhow::ensure!(result == 0, "NBIO probe failed: {result}");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpud_platform::{PciDevice, Region, discovery::Discovery, mock::MockDevice};
    #[test]
    fn imported_nbio_uses_captured_bases_and_never_writes() {
        let discovery = Discovery::parse(include_bytes!("../../platform/tests/data/steamdeck-lcd-discovery.bin")).unwrap();
        let mut ip = discovery.ips.into_iter().find(|ip| ip.hw_id == 108).unwrap();
        let dev = MockDevice::new("0000:04:00.0".parse().unwrap(), 0x1002, 0x163f, &[(5, 512 << 10)]);
        let regs = dev.map(Region::Bar(5)).unwrap();
        regs.write32(0xde3 * 4, 1024);
        regs.write32(0xd31 * 4, 3 << 24);
        let mut before = vec![0; regs.len()/4]; regs.read_dwords(0, &mut before);
        let out = nbio_probe(&regs, &ip).unwrap();
        assert_eq!(out.memsize, 1024); assert_eq!(out.revision, 3);
        let mut after = vec![0; regs.len()/4]; regs.read_dwords(0, &mut after);
        assert_eq!(after, before);
        ip.bases[2] = u32::MAX as u64;
        assert!(nbio_probe(&regs, &ip).is_err());
        ip.bases.truncate(2);
        assert!(nbio_probe(&regs, &ip).is_err());
    }
}
