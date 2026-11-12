// SPDX-License-Identifier: GPL-2.0-only
//! Fixed stock resource admission and actual MSS/QMP MMIO adapter. Unwired.
use dross_abi::{Error, io};
use qcom_mss::{self as mss, qmp, reset, startup};
#[derive(Clone, Copy)]
pub(super) struct Resources {
    reservations: crate::paging::mss::Reservations,
}
impl Resources {
    pub(super) fn reservations(&self) -> &crate::paging::mss::Reservations {
        &self.reservations
    }
}
fn property(n: &fdt::node::FdtNode<'_, '_>, name: &str, b: &[u8]) -> bool {
    n.property(name).is_some_and(|p| p.value == b)
}
fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, v: &[u32]) -> bool {
    n.property(name).is_some_and(|p| {
        p.value.len() == v.len() * 4
            && p.value
                .chunks_exact(4)
                .zip(v)
                .all(|(a, b)| a == b.to_be_bytes())
    })
}
/// Exact merged stock node values; metadata admission performs no MMIO or SMC.
pub(super) fn admit(tree: &fdt::Fdt<'_>) -> Result<Resources, Error> {
    let q = tree
        .find_node("/soc/qcom,qmp-aop@c300000")
        .ok_or(Error::NotSupported)?;
    let m = tree
        .find_node("/soc/qcom,mss@4080000")
        .ok_or(Error::NotSupported)?;
    let h = q
        .property("phandle")
        .and_then(|p| p.as_usize())
        .ok_or(Error::NotSupported)?;
    if h>u32::MAX as usize||!property(&q,"compatible",b"qcom,qmp-mbox\0")||!cells(&q,"reg",&[0xc300000,0x100000,0x1799000c,4])||!property(&q,"reg-names",b"msgram\0irq-reg-base\0")||!cells(&q,"qcom,irq-mask",&[1])||!cells(&q,"interrupts",&[0,389,1])||!cells(&q,"mbox-desc-offset",&[0])||!property(&m,"compatible",b"qcom,pil-q6v55-mss\0")||!cells(&m,"reg",&[0x4080000,0x100,0x1f63000,8,0x1f65000,8,0x1f64000,8,0x4180000,0x20,0xc2b0000,4,0xb2e0100,4,0x4180044,4])||!property(&m,"reg-names",b"qdsp6_base\0halt_q6\0halt_modem\0halt_nc\0rmb_base\0restart_reg\0pdc_sync\0alt_reset\0")||!cells(&m,"mboxes",&[h as u32,0])||!property(&m,"mbox-names",b"mss-pil\0")||!property(&m,"qcom,signal-aop",b"")||!property(&m,"qcom,firmware-name",b"modem\0")||!cells(&m,"qcom,mss_pdc_offset",&[9])||!cells(&m,"qcom,mem-protect-id",&[15])||!cells(&m,"interrupts",&[0,266,1])||m.property("interconnects").is_some(){return Err(Error::NotSupported)}
    let mba = tree
        .find_node("/soc/qcom,mss@4080000/qcom,mba-mem@0")
        .ok_or(Error::NotSupported)?;
    if !property(&mba, "compatible", b"qcom,pil-mba-mem\0") {
        return Err(Error::NotSupported);
    }
    let reserved = tree
        .find_node("/reserved-memory")
        .ok_or(Error::NotSupported)?;
    for (node, base, bytes) in [
        (&m, 0x8e000000u64, 0x7800000usize),
        (&mba, 0x96600000, 0x200000),
    ] {
        let reference = node
            .property("memory-region")
            .and_then(|p| p.as_usize())
            .ok_or(Error::NotSupported)?;
        let mut matches = reserved
            .children()
            .filter(|n| n.property("phandle").and_then(|p| p.as_usize()) == Some(reference));
        let region = matches.next().ok_or(Error::NotSupported)?;
        if matches.next().is_some()
            || !property(&region, "no-map", b"")
            || !region.reg().is_some_and(|mut regs| {
                regs.next()
                    .is_some_and(|r| r.starting_address as u64 == base && r.size == Some(bytes))
                    && regs.next().is_none()
            })
        {
            return Err(Error::NotSupported);
        }
    }
    let reserved = tree
        .find_node("/reserved-memory")
        .ok_or(Error::NotSupported)?;
    let mut smem_ranges = reserved.children().filter(|n| {
        property(n, "no-map", b"")
            && n.reg().is_some_and(|mut r| {
                r.next().is_some_and(|r| {
                    r.starting_address as u64 == 0x86000000 && r.size == Some(0x200000)
                }) && r.next().is_none()
            })
    });
    if smem_ranges.next().is_none() || smem_ranges.next().is_some() {
        return Err(Error::NotSupported);
    }
    let smem = tree
        .find_node("/soc/qcom,smem@86000000")
        .ok_or(Error::NotSupported)?;
    let lock = tree
        .find_node("/soc/qcom,ipc-spinlock@1f40000")
        .ok_or(Error::NotSupported)?;
    let smp = tree
        .find_node("/soc/qcom,smp2p-modem@1799000c")
        .ok_or(Error::NotSupported)?;
    if !property(&smem, "compatible", b"qcom,smem\0")
        || !cells(
            &smem,
            "reg",
            &[
                0x86000000, 0x200000, 0x17911008, 4, 0x778000, 0x7000, 0x1fd4000, 8,
            ],
        )
        || !property(&smem, "qcom,mpu-enabled", b"")
        || !property(&lock, "compatible", b"qcom,ipc-spinlock-sfpb\0")
        || !cells(&lock, "reg", &[0x1f40000, 0x8000])
        || !cells(&lock, "qcom,num-locks", &[8])
        || !property(&smp, "compatible", b"qcom,smp2p\0")
        || !cells(&smp, "reg", &[0x1799000c, 4])
        || !cells(&smp, "interrupts", &[0, 451, 1])
        || !cells(&smp, "qcom,remote-pid", &[1])
        || !cells(&smp, "qcom,irq-bitmask", &[1 << 14])
    {
        return Err(Error::NotSupported);
    }
    Ok(Resources {
        reservations: crate::paging::mss::admit(tree)?,
    })
}
fn fence() {
    unsafe { core::arch::asm!("dsb sy", options(nostack, preserves_flags)) }
}
/// Kernel-private owner, created only within the admitted exclusive MSS/QMP
/// lease and whole-boot guard. This object never exposes a writable Memory.
pub(super) struct Mmio {
    _resources: Resources,
}
impl Mmio {
    /// # Safety
    /// Actual source/FDT admission, exclusive singleton broker/coordinator custody
    /// and a live finite BootGuard are retained. This permits initial QMP bootstrap;
    /// it does not manufacture an already-acknowledged MSS power lease.
    /// MSS register/reset operations additionally require the real acknowledged
    /// lease and the current trusted reset/session receipt at their call sites.
    pub(super) unsafe fn new(resources: Resources) -> Self {
        Self {
            _resources: resources,
        }
    }
    fn qmp_address(offset: u32) -> mss::Result<u64> {
        if offset & 3 != 0 || offset >= qmp::BYTES {
            return Err(mss::Error::Range);
        }
        Ok(crate::mem::map_mmio(qmp::BASE, qmp::BYTES as u64) + offset as u64)
    }
    pub(super) fn read_mss(&mut self, b: startup::Block, o: u32) -> mss::Result<u32> {
        let a = match (b, o) {
            (startup::Block::Qdsp, 0x3c | 0x400 | 0x404) => mss::QDSP_BASE + o as u64,
            (startup::Block::Rmb, 0 | 4 | 8 | 12 | 16 | 20 | 24 | 64) => mss::RMB_BASE + o as u64,
            _ => return Err(mss::Error::Range),
        };
        Ok(io::read32(
            crate::mem::map_mmio(a & !4095, 4096) + (a & 4095),
        ))
    }
    pub(super) fn write_mss(&mut self, b: startup::Block, o: u32, v: u32) -> mss::Result<()> {
        match (b, o) {
            (startup::Block::Qdsp, 0x3c | 0x400 | 0x404)
            | (startup::Block::Rmb, 0 | 8 | 16 | 20 | 24) => {}
            _ => return Err(mss::Error::Range),
        }
        let base = if b == startup::Block::Qdsp {
            mss::QDSP_BASE
        } else {
            mss::RMB_BASE
        };
        io::write32(crate::mem::map_mmio(base, 4096) + o as u64, v);
        fence();
        Ok(())
    }
}
impl qmp::Registers for Mmio {
    fn read32(&mut self, o: u32) -> mss::Result<u32> {
        Ok(io::read32(Self::qmp_address(o)?))
    }
    fn write32(&mut self, o: u32, v: u32) -> mss::Result<()> {
        io::write32(Self::qmp_address(o)?, v);
        Ok(())
    }
    fn barrier(&mut self) {
        fence()
    }
    fn kick(&mut self) -> mss::Result<()> {
        fence();
        io::write32(
            crate::mem::map_mmio(qmp::IPC & !4095, 4096) + (qmp::IPC & 4095),
            1,
        );
        fence();
        Ok(())
    }
}
fn reset_address(r: reset::Register) -> u64 {
    match r {
        reset::Register::PdcSync => mss::PDC_BASE,
        reset::Register::AltReset => mss::RMB_BASE + 0x44,
        reset::Register::MssRestart => mss::RESTART_BASE,
    }
}
impl reset::Registers for Mmio {
    fn read(&mut self, r: reset::Register) -> mss::Result<u32> {
        let a = reset_address(r);
        Ok(io::read32(
            crate::mem::map_mmio(a & !4095, 4096) + (a & 4095),
        ))
    }
    fn write(&mut self, r: reset::Register, v: u32) -> mss::Result<()> {
        let a = reset_address(r);
        io::write32(crate::mem::map_mmio(a & !4095, 4096) + (a & 4095), v);
        fence();
        Ok(())
    }
}
