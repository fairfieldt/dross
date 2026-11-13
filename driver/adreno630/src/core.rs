// SPDX-License-Identifier: GPL-2.0-only
//! A630 GPU core/SQE/CP bootstrap from Linux v6.12 a6xx_hw_init. The native
//! adapter must already own GPU stream0 mappings before GMU raises GX.
use crate::{
    catalog, core_regs as r,
    firmware::Sqe,
    gmu::{self, Hardware, Space},
    pm4,
};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Configuration,
    MissingGpuDma,
    Timeout,
    Device(u32),
    Destination,
    Completion,
    Platform,
    Packet(pm4::Error),
}
#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub iova: u64,
    pub bytes: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub ring: Region,
    pub shadow: Region,
    pub fence: Region,
    pub sqe: Region,
}
pub trait Io: Hardware {
    /// Returned only from actual scoped GPU DMA objects, never from bootstrap
    /// scalar claims or physical/identity-address guesses.
    fn gpu_layout(&self) -> Option<Layout>;
    fn gpu_read(&mut self, word: u32) -> u32;
    fn gpu_write(&mut self, word: u32, value: u32);
    fn upload_sqe(&mut self, code: &[u8]) -> Result<(), Error>;
    fn ring_write(&mut self, word: usize, value: u32);
    fn ring_publish(&mut self);
    fn writable_destination(&self, dst: pm4::Buffer) -> bool;
    /// True only for an exact live owner allocation mapped with device EXECUTE.
    /// It must exclude the private ring/SQE/shadow/fence allocations.
    fn executable_source(&self, _src: pm4::Buffer) -> bool {
        false
    }
    /// CPU reads from the exact scoped NC backing, with acquire ordering.
    fn fence_read(&mut self) -> u32;
    fn destination_read(&mut self, dst: pm4::Buffer, word: usize) -> Result<u32, Error>;
    /// Stage exact phone-signed ZAP into its fixed reservation and invoke the
    /// kernel PAS13 lifecycle. An input-validation pass is not authentication.
    fn authenticate_zap(&mut self) -> Result<(), Error>;
}
/// Only bootstrap produces this cursor, after both CP_ME_INIT and the signed
/// secure-mode switch have completed. It represents no application authority.
pub struct Ready {
    write: usize,
    layout: Layout,
    sequence: u32,
    active: bool,
}
fn write64<I: Io>(io: &mut I, word: u32, value: u64) {
    io.gpu_write(word, value as u32);
    io.gpu_write(word + 1, (value >> 32) as u32);
}
fn rmw_gmu<I: Io>(io: &mut I, word: u32, clear: u32, set: u32) {
    let value = io.reg_read(Space::Gmu, word);
    io.reg_write(Space::Gmu, word, (value & !clear) | set);
}
fn idle<I: Io>(io: &mut I, write: usize) -> Result<(), Error> {
    let start = io.now_ns();
    loop {
        let irq = io.gpu_read(r::RBBM_INT_0_STATUS);
        if irq & catalog::FATAL_MASK != 0 {
            return Err(Error::Device(irq));
        }
        if io.gpu_read(r::CP_RB_RPTR) == write as u32
            && io.gpu_read(r::RBBM_STATUS) & !1 == 0
            && io.reg_read(Space::Gmu, r::GPU_GMU_AO_GPU_CX_BUSY_STATUS) & (1 << 23) == 0
        {
            return Ok(());
        }
        if io.now_ns().wrapping_sub(start) >= 1_000_000_000 {
            return Err(Error::Timeout);
        }
        io.pause();
    }
}
fn flush<I: Io>(io: &mut I, ready: &mut Ready, packet: &[u32]) -> Result<(), Error> {
    let words = ready.layout.ring.bytes as usize / 4;
    if packet.len() + 3 >= words {
        return Err(Error::Configuration);
    }
    let pointer = io.gpu_read(r::CP_RB_RPTR) as usize;
    if pointer >= words || (pointer + words - ready.write - 1) % words < packet.len() + 3 {
        return Err(Error::Configuration);
    }
    let shadow = ready.layout.shadow.iova;
    for word in packet.iter().copied().chain([
        pm4::packet(0x62, 2).map_err(Error::Packet)?,
        shadow as u32,
        (shadow >> 32) as u32,
    ]) {
        io.ring_write(ready.write, word);
        ready.write = (ready.write + 1) % words;
    }
    io.ring_publish();
    io.device_barrier();
    io.gpu_write(r::CP_RB_WPTR, ready.write as u32);
    idle(io, ready.write)
}
fn validate(layout: Layout, sqe: &Sqe<'_>) -> Result<(), Error> {
    if layout.ring.bytes != 32768
        || layout.shadow.bytes < 4096
        || layout.fence.bytes < 4096
        || sqe.code.len() > layout.sqe.bytes as usize
    {
        return Err(Error::Configuration);
    }
    let regions = [layout.ring, layout.shadow, layout.fence, layout.sqe];
    for (i, a) in regions.iter().enumerate() {
        if a.iova < 4096
            || a.iova & 4095 != 0
            || a.bytes == 0
            || a.bytes % 4096 != 0
            || a.iova.checked_add(a.bytes as u64).is_none_or(|e| e > 1 << 32)
        {
            return Err(Error::Configuration);
        }
        // GMEM occupies [1MiB,2MiB) in the GPU's VA space.
        if a.iova < 0x200000 && a.iova + a.bytes as u64 > 0x100000 {
            return Err(Error::Configuration);
        }
        for b in &regions[i + 1..] {
            if a.iova < b.iova + b.bytes as u64 && b.iova < a.iova + a.bytes as u64 {
                return Err(Error::Configuration);
            }
        }
    }
    Ok(())
}
pub fn bootstrap<I: Io>(owner: &mut gmu::Owner<I>, sqe: &Sqe<'_>) -> Result<Ready, gmu::AccessError<Error>> {
    let ready = owner.with_gpu_hold(|io| bootstrap_held(io, sqe))?;
    owner.release_boot_hold().map_err(gmu::AccessError::Gmu)?;
    Ok(ready)
}
fn bootstrap_held<I: Io>(io: &mut I, sqe: &Sqe<'_>) -> Result<Ready, Error> {
    let layout = io.gpu_layout().ok_or(Error::MissingGpuDma)?;
    validate(layout, sqe)?;
    io.upload_sqe(sqe.code)?;
    io.gpu_write(r::RBBM_SECVID_TSB_CNTL, 0);
    write64(io, r::RBBM_SECVID_TSB_TRUSTED_BASE, 0);
    io.gpu_write(r::RBBM_SECVID_TSB_TRUSTED_SIZE, 0);
    for word in [
        r::CP_ADDR_MODE_CNTL,
        r::VSC_ADDR_MODE_CNTL,
        r::GRAS_ADDR_MODE_CNTL,
        r::RB_ADDR_MODE_CNTL,
        r::PC_ADDR_MODE_CNTL,
        r::HLSQ_ADDR_MODE_CNTL,
        r::VFD_ADDR_MODE_CNTL,
        r::VPC_ADDR_MODE_CNTL,
        r::UCHE_ADDR_MODE_CNTL,
        r::SP_ADDR_MODE_CNTL,
        r::TPL1_ADDR_MODE_CNTL,
        r::RBBM_SECVID_TSB_ADDR_MODE_CNTL,
    ] {
        io.gpu_write(word, 1);
    }
    io.reg_write(Space::Gmu, r::GPU_GMU_AO_GMU_CGC_MODE_CNTL, 0x00020202);
    io.reg_write(Space::Gmu, r::GPU_GMU_AO_GMU_CGC_DELAY_CNTL, 0x10111);
    io.reg_write(Space::Gmu, r::GPU_GMU_AO_GMU_CGC_HYST_CNTL, 0x5555);
    if io.gpu_read(r::RBBM_CLOCK_CNTL) != 0x8aa8aa02 {
        rmw_gmu(io, r::GPU_GMU_GX_SPTPRAC_CLOCK_CONTROL, 1, 0);
        for &(word, value) in catalog::HWC_GATING {
            io.gpu_write(word, value);
        }
        rmw_gmu(io, r::GPU_GMU_GX_SPTPRAC_CLOCK_CONTROL, 0, 1);
        io.gpu_write(r::RBBM_CLOCK_CNTL, 0x8aa8aa02);
    }
    io.gpu_write(r::RBBM_VBIF_CLIENT_QOS_CNTL, 3);
    io.gpu_write(r::VBIF_GATE_OFF_WRREQ_EN, 9);
    io.gpu_write(r::RBBM_PERFCTR_GPU_BUSY_MASKED, u32::MAX);
    write64(io, r::UCHE_WRITE_RANGE_MAX, 0x0001ffffffffffc0);
    write64(io, r::UCHE_TRAP_BASE, 0x0001fffffffff000);
    write64(io, r::UCHE_WRITE_THRU_BASE, 0x0001fffffffff000);
    write64(io, r::UCHE_GMEM_RANGE_MIN, 0x100000);
    write64(io, r::UCHE_GMEM_RANGE_MAX, 0x1fffff);
    for (word, value) in [
        (r::UCHE_FILTER_CNTL, 0x804),
        (r::UCHE_CACHE_WAYS, 4),
        (r::CP_ROQ_THRESHOLDS_2, 0x010000c0),
        (r::CP_ROQ_THRESHOLDS_1, 0x8040362c),
        (r::CP_MEM_POOL_SIZE, 128),
        (r::PC_DBG_ECO_CNTL, 0x00180000),
        (r::CP_AHB_CNTL, 1),
        (r::RBBM_PERFCTR_CNTL, 1),
        (r::CP_PERFCTR_CP_SEL_BASE, 0),
        // Source A630 UBWC: highest bank bit15 =>hbb2, swizzle6, rest0.
        (r::RB_NC_MODE_CNTL, 4),
        (r::TPL1_NC_MODE_CNTL, 4),
        (r::SP_NC_MODE_CNTL, 4),
        (r::UCHE_MODE_CNTL, 2 << 21),
        (r::RBBM_NC_MODE_CNTL, 0),
        (r::RBBM_INTERFACE_HANG_INT_CNTL, (1 << 30) | 0x1fffff),
        (r::UCHE_CLIENT_PF, (1 << 7) | 1),
    ] {
        io.gpu_write(word, value);
    }
    io.reg_write(Space::Gmu, r::GPU_GMU_AO_GPU_CX_BUSY_MASK, 0xff000000);
    rmw_gmu(io, r::GMU_CX_GMU_POWER_COUNTER_SELECT_0, 0xff, 1 << 5);
    io.reg_write(Space::Gmu, r::GMU_CX_GMU_POWER_COUNTER_ENABLE, 1);
    io.gpu_write(r::CP_PROTECT_CNTL, 1 | 2 | 8);
    for (i, value) in catalog::PROTECT.iter().copied().enumerate() {
        io.gpu_write(r::CP_PROTECT_BASE + i as u32, value);
    }
    io.gpu_write(r::RBBM_INT_0_MASK, catalog::INT_MASK);
    if io.gpu_read(r::CP_RB_RPTR) != 0 || io.gpu_read(r::CP_RB_WPTR) != 0 {
        return Err(Error::Configuration);
    }
    write64(io, r::CP_SQE_INSTR_BASE, layout.sqe.iova);
    write64(io, r::CP_RB_BASE, layout.ring.iova);
    io.gpu_write(r::CP_RB_CNTL, (1 << 27) | (2 << 8) | 12);
    write64(io, r::CP_RB_RPTR_ADDR, layout.shadow.iova);
    io.gpu_write(r::CP_SQE_CNTL, 1);
    let mut ready = Ready { write: 0, layout, sequence: io.fence_read(), active: true };
    flush(io, &mut ready, &[pm4::packet(0x48, 8).map_err(Error::Packet)?, 0x2f, 3, 0x20000000, 0, 0, 0, 0, 0])?;
    // No SECVID_TRUST_CNTL fallback. Only a kernel-authenticated, phone-signed
    // PAS13 ZAP operation may qualify the non-secure CP transition.
    io.authenticate_zap()?;
    flush(io, &mut ready, &[pm4::packet(0x66, 1).map_err(Error::Packet)?, 0])?;
    Ok(ready)
}
/// First actual CP proof, still distinct from shader/raster acceleration.
/// The destination must be an owner's mapped Memory object; backend tracks
/// its capability extent before this helper is allowed to emit a packet.
pub fn memory_write<I: Io>(
    owner: &mut gmu::Owner<I>,
    ready: &mut Ready,
    dst: pm4::Buffer,
    values: &[u32],
) -> Result<(), gmu::AccessError<Error>> {
    owner.with_gpu_hold(|io| memory_write_held(io, ready, dst, values))
}
fn memory_write_held<I: Io>(io: &mut I, ready: &mut Ready, dst: pm4::Buffer, values: &[u32]) -> Result<(), Error> {
    if !ready.active {
        return Err(Error::Configuration);
    }
    if !io.writable_destination(dst) {
        return Err(Error::Destination);
    }
    if values.len() > 1000 {
        return Err(Error::Configuration);
    }
    // The completion must differ from the actual current word; repeating
    // a previous expected value cannot qualify a fresh hardware job.
    let sequence = io.fence_read().wrapping_add(1);
    ready.sequence = sequence;
    let mut packet = [0u32; 1024];
    let count = pm4::write(dst, 0, values, &mut packet).map_err(Error::Packet)?;
    let fence = pm4::Buffer::new(ready.layout.fence.iova, ready.layout.fence.bytes as u64).map_err(Error::Packet)?;
    let count = count + pm4::fence(fence, 0, sequence, &mut packet[count..]).map_err(Error::Packet)?;
    flush(io, ready, &packet[..count])?;
    let start = io.now_ns();
    while io.fence_read() != sequence {
        if io.now_ns().wrapping_sub(start) >= 1_000_000_000 {
            return Err(Error::Timeout);
        }
        io.pause();
    }
    for (word, expected) in values.iter().copied().enumerate() {
        if io.destination_read(dst, word)? != expected {
            return Err(Error::Completion);
        }
    }
    Ok(())
}

/// One command stream generated by the trusted userspace Vulkan driver.
/// Offset is bytes; length is dwords, matching Linux a6xx_submit.
#[derive(Clone, Copy)]
pub struct Indirect {
    pub source: pm4::Buffer,
    pub offset: u64,
    pub words: u32,
}

/// Submit a bounded list of trusted driver command streams and wait for a
/// fresh device-written cache-flush fence. There is one hardware ring/context;
/// callers serialize it and retain every referenced BO until completion.
///
/// # Safety
/// All command programs and their nested GPU addresses must come from the
/// trusted driver, with their live scoped BOs retained for the entire call.
/// This is not an untrusted-client PM4 validation or submission interface.
pub unsafe fn submit_indirect<I: Io>(
    owner: &mut gmu::Owner<I>,
    ready: &mut Ready,
    entries: &[Indirect],
) -> Result<u32, gmu::AccessError<Error>> {
    owner.with_gpu_hold(|io| submit_indirect_held(io, ready, entries))
}

/// Stable device counter sample under the same real GPU_SET power hold.
pub fn timestamp<I: Io>(owner: &mut gmu::Owner<I>, ready: &Ready) -> Result<u64,gmu::AccessError<Error>> {
    owner.with_gpu_hold(|io| {
        if !ready.active {return Err(Error::Configuration);}
        for _ in 0..8 {
            let high=io.gpu_read(r::CP_ALWAYS_ON_COUNTER+1);
            let low=io.gpu_read(r::CP_ALWAYS_ON_COUNTER);
            if io.gpu_read(r::CP_ALWAYS_ON_COUNTER+1)==high {
                return Ok(u64::from(low)|(u64::from(high)<<32));
            }
        }
        Err(Error::Completion)
    })
}

fn submit_indirect_held<I: Io>(io: &mut I, ready: &mut Ready, entries: &[Indirect]) -> Result<u32, Error> {
    if !ready.active || entries.is_empty() || entries.len() > 32 {
        return Err(Error::Configuration);
    }
    // Linux a6xx_submit invalidates depth/color CCU before the IB sequence.
    let mut packet = [0u32; 137];
    packet[..4].copy_from_slice(&[pm4::packet(0x46, 1).map_err(Error::Packet)?, 0x18,
        pm4::packet(0x46, 1).map_err(Error::Packet)?, 0x19]);
    let mut count = 4;
    for entry in entries {
        if !io.executable_source(entry.source) {
            return Err(Error::Destination);
        }
        count += pm4::indirect(entry.source, entry.offset, entry.words, &mut packet[count..])
            .map_err(Error::Packet)?;
    }
    let sequence = io.fence_read().wrapping_add(1);
    let fence = pm4::Buffer::new(ready.layout.fence.iova, ready.layout.fence.bytes as u64).map_err(Error::Packet)?;
    count += pm4::fence(fence, 0, sequence, &mut packet[count..]).map_err(Error::Packet)?;
    // Exact owned NC command/shader/data mappings are published before WPTR.
    io.device_barrier();
    ready.sequence = sequence;
    flush(io, ready, &packet[..count])?;
    let start = io.now_ns();
    while io.fence_read() != sequence {
        if io.now_ns().wrapping_sub(start) >= 1_000_000_000 {
            return Err(Error::Timeout);
        }
        io.pause();
    }
    Ok(sequence)
}

/// Halt the CP only after its owned ring drains. DMA backing remains pinned
/// until the subsequent GMU slumber/reset and system reset; no reclamation
/// follows merely from this register acknowledgement.
pub fn halt<I: Io>(owner: &mut gmu::Owner<I>, ready: &mut Ready) -> Result<(), gmu::AccessError<Error>> {
    owner.with_gpu_hold(|io| {
        if !ready.active {
            return Err(Error::Configuration);
        }
        idle(io, ready.write)?;
        io.gpu_write(r::CP_SQE_CNTL, 3);
        io.gpu_write(r::RBBM_INT_0_MASK, 0);
        io.device_barrier();
        idle(io, ready.write)?;
        ready.active = false;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{collections::BTreeMap, vec, vec::Vec};
    struct Fake {
        regs: BTreeMap<u32, u32>,
        ring: Vec<u32>,
        read: usize,
        time: u64,
        authenticated: bool,
        zap_ok: bool,
        fence: u32,
        memory: [u32; 4],
        execute: bool,
        secure: bool,
        indirect: Vec<(u64,u32)>,
    }
    impl Fake {
        fn new() -> Self {
            Self {
                regs: BTreeMap::new(),
                ring: vec![0; 8192],
                read: 0,
                time: 0,
                authenticated: false,
                zap_ok: true,
                fence: 0,
                memory: [0; 4],
                execute: true,
                secure: false,
                indirect: Vec::new(),
            }
        }
    }
    impl crate::hfi::Io for Fake {
        fn words(&self) -> usize {
            0
        }
        fn read(&mut self, _: usize) -> u32 {
            0
        }
        fn write(&mut self, _: usize, _: u32) {}
        fn publish(&mut self) {}
        fn acquire(&mut self) {}
        fn doorbell(&mut self) {}
        fn now_ns(&mut self) -> u64 {
            self.time
        }
        fn pause(&mut self) {
            self.time += 100_000_000;
        }
    }
    impl Hardware for Fake {
        fn power_on(&mut self, _: u64, _: u64, _: u64) -> Result<(), gmu::Error> {
            Ok(())
        }
        fn dma_ready(&mut self, _: gmu::Mapping, _: gmu::Mapping, _: gmu::Mapping) -> Result<(), gmu::Error> {
            Ok(())
        }
        fn reg_read(&mut self, _: Space, _: u32) -> u32 {
            0
        }
        fn reg_write(&mut self, _: Space, _: u32, _: u32) {}
        fn device_barrier(&mut self) {}
        fn delay_us(&mut self, u: u32) {
            self.time += u as u64 * 1000;
        }
        fn gpu_quiescent(&mut self) -> Result<(), gmu::Error> {
            Ok(())
        }
        fn ensure_gx_retention(&mut self) -> Result<(), gmu::Error> {
            Ok(())
        }
        fn power_off(&mut self) -> Result<(), gmu::Error> {
            Ok(())
        }
    }
    impl Io for Fake {
        fn gpu_layout(&self) -> Option<Layout> {
            Some(Layout {
                ring: Region { iova: 0x1000000, bytes: 32768 },
                shadow: Region { iova: 0x1010000, bytes: 4096 },
                fence: Region { iova: 0x1020000, bytes: 4096 },
                sqe: Region { iova: 0x1030000, bytes: 40960 },
            })
        }
        fn gpu_read(&mut self, w: u32) -> u32 {
            *self.regs.get(&w).unwrap_or(&0)
        }
        fn gpu_write(&mut self, w: u32, v: u32) {
            self.regs.insert(w, v);
            if w == r::CP_RB_WPTR {
                let end = v as usize;
                while self.read != end {
                    let head = self.ring[self.read];
                    let count = (head & 0x3fff) as usize;
                    let op = (head >> 16) & 0x7f;
                    let get = |n: usize| self.ring[(self.read + n) % 8192];
                    match op {
                        0x66 => {
                            assert!(self.authenticated);
                            self.secure = true;
                        }
                        0x3d if self.execute => {
                            assert!(self.secure);
                            for n in 0..count - 2 {
                                self.memory[n] = get(n + 3);
                            }
                        }
                        0x46 if self.execute => {
                            self.fence = get(4);
                        }
                        0x3f => {
                            assert!(self.secure);
                            self.indirect.push((u64::from(get(1)) | (u64::from(get(2)) << 32), get(3)));
                        }
                        _ => {}
                    }
                    self.read = (self.read + count + 1) % 8192;
                }
                self.regs.insert(r::CP_RB_RPTR, v);
            }
        }
        fn upload_sqe(&mut self, _: &[u8]) -> Result<(), Error> {
            Ok(())
        }
        fn ring_write(&mut self, w: usize, v: u32) {
            self.ring[w] = v;
        }
        fn ring_publish(&mut self) {}
        fn writable_destination(&self, d: pm4::Buffer) -> bool {
            d.extent() == (0x2000000, 4096)
        }
        fn executable_source(&self, b: pm4::Buffer) -> bool {
            b.extent() == (0x3000000,4096)
        }
        fn fence_read(&mut self) -> u32 {
            self.fence
        }
        fn destination_read(&mut self, _: pm4::Buffer, w: usize) -> Result<u32, Error> {
            Ok(self.memory[w])
        }
        fn authenticate_zap(&mut self) -> Result<(), Error> {
            if !self.zap_ok {
                return Err(Error::Platform);
            }
            self.authenticated = true;
            Ok(())
        }
    }
    fn firmware() -> Vec<u8> {
        let mut b = vec![0u8; 16];
        b[4..8].copy_from_slice(&0x190u32.to_le_bytes());
        b
    }
    #[test]
    fn signed_zap_gate_precedes_secure_transition() {
        let b = firmware();
        let sqe = crate::firmware::sqe(&b).unwrap();
        let mut io = Fake::new();
        io.zap_ok = false;
        assert!(matches!(bootstrap_held(&mut io, &sqe), Err(Error::Platform)));
        assert!(!io.secure);
    }
    #[test]
    fn cp_owned_write_requires_fresh_fence_and_readback() {
        let b = firmware();
        let sqe = crate::firmware::sqe(&b).unwrap();
        let mut io = Fake::new();
        let mut ready = bootstrap_held(&mut io, &sqe).unwrap();
        let dst = pm4::Buffer::new(0x2000000, 4096).unwrap();
        memory_write_held(&mut io, &mut ready, dst, &[0xface1234, 0xa630]).unwrap();
        assert_eq!(io.memory[..2], [0xface1234, 0xa630]);
        io.execute = false;
        assert_eq!(memory_write_held(&mut io, &mut ready, dst, &[1]), Err(Error::Timeout));
    }
    #[test]
    fn unowned_destination_never_enters_ring() {
        let b = firmware();
        let sqe = crate::firmware::sqe(&b).unwrap();
        let mut io = Fake::new();
        let mut ready = bootstrap_held(&mut io, &sqe).unwrap();
        let before = io.read;
        assert_eq!(
            memory_write_held(&mut io, &mut ready, pm4::Buffer::new(0x2100000, 4096).unwrap(), &[1]),
            Err(Error::Destination)
        );
        assert_eq!(io.read, before);
    }
    #[test]
    fn trusted_indirect_requires_owned_extent_and_fresh_device_fence() {
        let b=firmware();let sqe=crate::firmware::sqe(&b).unwrap();
        let mut io=Fake::new();let mut ready=bootstrap_held(&mut io,&sqe).unwrap();
        let source=pm4::Buffer::new(0x3000000,4096).unwrap();
        let entries=[Indirect{source,offset:4,words:8},Indirect{source,offset:128,words:16}];
        assert_eq!(submit_indirect_held(&mut io,&mut ready,&entries).unwrap(),1);
        assert_eq!(io.indirect,[(0x3000004,8),(0x3000080,16)]);
        let before=io.read;
        let bad=[Indirect{source:pm4::Buffer::new(0x4000000,4096).unwrap(),offset:0,words:1}];
        assert_eq!(submit_indirect_held(&mut io,&mut ready,&bad),Err(Error::Destination));
        assert_eq!(io.read,before);
        let bad=[Indirect{source,offset:4092,words:2}];
        assert_eq!(submit_indirect_held(&mut io,&mut ready,&bad),Err(Error::Packet(pm4::Error::Destination)));
        assert_eq!(io.read,before);
        io.execute=false;
        assert_eq!(submit_indirect_held(&mut io,&mut ready,&entries),Err(Error::Timeout));
        assert_eq!(io.fence,1); // A previous completion does not satisfy this job.
    }
}
