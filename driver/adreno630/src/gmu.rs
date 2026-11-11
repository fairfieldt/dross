// SPDX-License-Identifier: GPL-2.0-only
//! A630 legacy GMU boot/shutdown sequence from Linux v6.12 a6xx_gmu.c.
//! Only GPU-local RSC/PDC are programmed; platform RPMh power votes remain an
//! explicit trusted backend operation. Register constants come from upstream XML.
use crate::{firmware, hfi, regs as r};
use core::mem::ManuallyDrop;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Space {
    Gmu,
    Rscc,
    Pdc,
    PdcSequence,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    New,
    Powered,
    Firmware,
    Ready,
    Stopped,
    Faulted,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    State,
    Configuration,
    Firmware(firmware::Error),
    Hfi(hfi::Error),
    Platform,
    Timeout(Space, u32),
    Dcvs(u32),
}
pub use qcom_platform::adreno::Level;
#[derive(Clone, Copy, Debug)]
pub struct Mapping {
    pub iova: u64,
    pub bytes: u32,
}
pub struct Config<'a> {
    pub hfi: Mapping,
    pub debug: Mapping,
    pub log: Mapping,
    /// ARC vote words resolved by the platform owner from cmd-db and OPPs.
    pub gpu_levels: &'a [Level],
    pub gmu_levels: &'a [Level],
    pub initial_gpu_level: usize,
    pub bandwidth_kbps: u64,
    pub chip_id: u32,
}

/// Hardware adapter owns all grants/mappings and keeps them alive until
/// `power_off` proves DMA cannot resume. No GPU MMIO may precede `power_on`.
/// Firmware/table buffers are already mapped into GMU stream5. The dummy page
/// at GMU IOVA0x60000000 is required by Linux's legacy memory setup.
pub trait Hardware: hfi::Io {
    fn power_on(&mut self, gmu_hz: u64, hub_hz: u64, bandwidth_kbps: u64) -> Result<(), Error>;
    fn dma_ready(&mut self, hfi: Mapping, debug: Mapping, log: Mapping) -> Result<(), Error>;
    fn reg_read(&mut self, space: Space, word: u32) -> u32;
    fn reg_write(&mut self, space: Space, word: u32, value: u32);
    fn device_barrier(&mut self);
    fn delay_us(&mut self, us: u32);
    /// Prove the GPU ring has stopped issuing work before taking its rails down.
    fn gpu_quiescent(&mut self) -> Result<(), Error>;
    /// Kernel-owned clock lease performs the fixed retention operation; no
    /// userspace GPUCC address/value is exposed by this callback.
    fn ensure_gx_retention(&mut self) -> Result<(), Error>;
    fn power_off(&mut self) -> Result<(), Error>;
}

/// On any failed hardware stage, mappings and grants are quarantined. Dropping
/// a faulted owner deliberately retains its backend; recovery is a device reset,
/// not freeing memory underneath a possibly live DMA master.
#[derive(Debug)]
pub enum AccessError<E> {
    Gmu(Error),
    Operation(E),
}
pub struct Owner<I: Hardware> {
    io: ManuallyDrop<I>,
    state: State,
    boot_hold: bool,
}
impl<I: Hardware> Owner<I> {
    pub fn new(io: I) -> Self {
        Self { io: ManuallyDrop::new(io), state: State::New, boot_hold: false }
    }
    pub fn state(&self) -> State {
        self.state
    }
    fn write(&mut self, space: Space, reg: u32, value: u32) {
        self.io.reg_write(space, reg, value);
    }
    fn read(&mut self, space: Space, reg: u32) -> u32 {
        self.io.reg_read(space, reg)
    }
    fn gwrite(&mut self, reg: u32, value: u32) {
        self.write(Space::Gmu, reg, value);
    }
    fn poll(&mut self, space: Space, reg: u32, mask: u32, want: u32, timeout_us: u32) -> Result<(), Error> {
        let start = self.io.now_ns();
        loop {
            if self.read(space, reg) & mask == want {
                return Ok(());
            }
            if self.io.now_ns().wrapping_sub(start) >= timeout_us as u64 * 1000 {
                return Err(Error::Timeout(space, reg));
            }
            self.io.delay_us(1);
        }
    }
    fn rmw(&mut self, reg: u32, or: u32) {
        let v = self.read(Space::Gmu, reg);
        self.gwrite(reg, v | or);
    }
    fn oob(&mut self, set: u32, ack: u32) -> Result<(), Error> {
        self.gwrite(r::GMU_HOST2GMU_INTR_SET, 1 << set);
        let result = self.poll(Space::Gmu, r::GMU_GMU2HOST_INTR_INFO, 1 << ack, 1 << ack, 10_000);
        self.gwrite(r::GMU_GMU2HOST_INTR_CLR, 1 << ack);
        result
    }
    fn rpmh_start(&mut self) -> Result<(), Error> {
        self.gwrite(r::GMU_RSCC_CONTROL_REQ, 2);
        self.poll(Space::Gmu, r::GMU_RSCC_CONTROL_ACK, 2, 2, 10_000)?;
        self.poll(Space::Rscc, r::RSCC_SEQ_BUSY_DRV0, u32::MAX, 0, 10_000)?;
        self.gwrite(r::GMU_RSCC_CONTROL_REQ, 0);
        Ok(())
    }
    fn rpmh_stop(&mut self) -> Result<(), Error> {
        self.gwrite(r::GMU_RSCC_CONTROL_REQ, 1);
        self.poll(Space::Rscc, r::GPU_RSCC_RSC_STATUS0_DRV0, 1 << 16, 1 << 16, 10_000)?;
        self.gwrite(r::GMU_RSCC_CONTROL_REQ, 0);
        Ok(())
    }
    fn rpmh_init(&mut self) -> Result<(), Error> {
        let s = Space::Rscc;
        self.write(s, r::GPU_RSCC_RSC_STATUS0_DRV0, 1 << 24);
        self.write(s, r::RSCC_PDC_SLAVE_ID_DRV0, 1);
        for i in [0, 2, 4] {
            self.write(s, r::RSCC_HIDDEN_TCS_CMD0_DATA + i, if i == 4 { 0x80000000 } else { 0 });
            self.write(s, r::RSCC_HIDDEN_TCS_CMD0_ADDR + i, 0);
        }
        for (reg, value) in [
            (r::RSCC_OVERRIDE_START_ADDR, 0),
            (r::RSCC_PDC_SEQ_START_ADDR, 0x4520),
            (r::RSCC_PDC_MATCH_VALUE_LO, 0x4510),
            (r::RSCC_PDC_MATCH_VALUE_HI, 0x4514),
        ] {
            self.write(s, reg, value);
        }
        for (i, value) in [0xa7a506a0, 0xa1e6a6e7, 0xa2e081e1, 0xe9a982e2, 0x0020e8a8].into_iter().enumerate() {
            self.write(s, r::RSCC_SEQ_MEM_0_DRV0 + i as u32, value);
        }
        for (i, value) in [0xfebea1e1, 0xa5a4a3a2, 0x8382a6e0, 0xbce3e284, 0x002081fc].into_iter().enumerate() {
            self.write(Space::PdcSequence, r::PDC_GPU_SEQ_MEM_0 + i as u32, value);
        }
        for (enable, wait, control, msg, addr, data, on) in [
            (
                r::PDC_GPU_TCS1_CMD_ENABLE_BANK,
                r::PDC_GPU_TCS1_CMD_WAIT_FOR_CMPL_BANK,
                r::PDC_GPU_TCS1_CONTROL,
                r::PDC_GPU_TCS1_CMD0_MSGID,
                r::PDC_GPU_TCS1_CMD0_ADDR,
                r::PDC_GPU_TCS1_CMD0_DATA,
                false,
            ),
            (
                r::PDC_GPU_TCS3_CMD_ENABLE_BANK,
                r::PDC_GPU_TCS3_CMD_WAIT_FOR_CMPL_BANK,
                r::PDC_GPU_TCS3_CONTROL,
                r::PDC_GPU_TCS3_CMD0_MSGID,
                r::PDC_GPU_TCS3_CMD0_ADDR,
                r::PDC_GPU_TCS3_CMD0_DATA,
                true,
            ),
        ] {
            self.write(Space::Pdc, enable, 7);
            self.write(Space::Pdc, wait, 0);
            self.write(Space::Pdc, control, 0);
            for (i, (a, v)) in [
                (0x30010, if on { 2 } else { 1 }),
                (0x30000, if on { 3 } else { 0 }),
                (0x30080, if on { 3 } else { 0 }),
            ]
            .into_iter()
            .enumerate()
            {
                self.write(Space::Pdc, msg + i as u32 * 4, 0x10108);
                self.write(Space::Pdc, addr + i as u32 * 4, a);
                self.write(Space::Pdc, data + i as u32 * 4, v);
            }
        }
        self.write(Space::Pdc, r::PDC_GPU_SEQ_START_ADDR, 0);
        self.write(Space::Pdc, r::PDC_GPU_ENABLE_PDC, 0x80000001);
        self.io.device_barrier();
        self.rpmh_stop()
    }

    pub fn start(&mut self, image: &[u8], config: &Config<'_>) -> Result<(), Error> {
        if self.state != State::New {
            return Err(Error::State);
        }
        firmware::gmu(image).map_err(Error::Firmware)?;
        validate(config)?;
        let result = self.start_inner(image, config);
        if result.is_err() {
            self.state = State::Faulted;
        }
        result
    }
    fn start_inner(&mut self, image: &[u8], c: &Config<'_>) -> Result<(), Error> {
        self.io.power_on(200_000_000, 150_000_000, c.bandwidth_kbps)?;
        self.state = State::Powered;
        if self.read(Space::Gmu, r::GMU_CM3_SYSRESET) & 1 == 0 {
            return Err(Error::Platform);
        }
        self.io.dma_ready(c.hfi, c.debug, c.log)?;
        let mut hfi = hfi::Hfi::init(&mut *self.io, c.hfi.iova).map_err(Error::Hfi)?;
        self.gwrite(r::GMU_AO_HOST_INTERRUPT_CLR, u32::MAX);
        self.gwrite(r::GMU_AO_HOST_INTERRUPT_MASK, !(1 | 1 << 3 | 1 << 5));
        self.rpmh_init()?;
        self.gwrite(r::GMU_GENERAL_7, 1);
        self.rpmh_start()?;
        // This owner has no accepted warm-restart cohort. CM3 is held in
        // reset, so always load the verified input and request a cold HFI boot;
        // never execute unverified retained firmware from a prior owner.
        for (i, bytes) in image.chunks_exact(4).enumerate() {
            self.gwrite(r::GMU_CM3_ITCM_START + i as u32, u32::from_le_bytes(bytes.try_into().unwrap()));
        }
        self.io.device_barrier();
        self.state = State::Firmware;
        for (reg, value) in [
            (r::GMU_CM3_FW_INIT_RESULT, 0),
            (r::GMU_CM3_BOOT_CONFIG, 2),
            (r::GMU_HFI_QTBL_ADDR, c.hfi.iova as u32),
            (r::GMU_HFI_QTBL_INFO, 1),
            (r::GMU_AHB_FENCE_RANGE_0, 0x80000000 | (0xa << 18) | 0xa0),
            (r::GMU_CM3_CFG, 0x4052),
            (r::GMU_HFI_SFR_ADDR, (c.chip_id & 0xffff0000) | ((c.chip_id << 4) & 0xf000) | ((c.chip_id << 8) & 0xf00)),
            (r::GPU_GMU_CX_GMU_PWR_COL_CP_MSG, c.log.iova as u32 | (c.log.bytes / 4096 - 1)),
            (r::GMU_SYS_BUS_CONFIG, 1),
            (r::GMU_ICACHE_CONFIG, 1),
            (r::GMU_DCACHE_CONFIG, 1),
            // Active-only first bringup: CPU controls SPTPRAC; no idle collapse enabled.
            (r::GMU_PWR_COL_INTER_FRAME_CTRL, 0x9c40400),
        ] {
            self.gwrite(reg, value);
        }
        self.rmw(r::GMU_RPMH_CTRL, 1 | 1 << 4 | 1 << 8 | 1 << 9 | 1 << 10 | 1 << 11);
        let version = self.read(Space::Gmu, r::GMU_CM3_DTCM_START + 0xff8);
        self.gwrite(r::GMU_CM3_SYSRESET, 1);
        self.gwrite(r::GPU_GMU_CX_GMU_PWR_COL_CP_RESP, 0);
        self.gwrite(r::GMU_CM3_SYSRESET, 0);
        let (mask, result) = if version <= 0x20010004 { (u32::MAX, 0xbabeface) } else { (0x1ff, 0x100) };
        self.poll(Space::Gmu, r::GMU_CM3_FW_INIT_RESULT, mask, result, 10_000)?;
        self.gwrite(r::GMU_BOOT_SLUMBER_OPTION, 0);
        let vote = c.gpu_levels.last().unwrap().vote;
        self.gwrite(r::GMU_GX_VOTE_IDX, vote & 0xff);
        self.gwrite(r::GMU_MX_VOTE_IDX, (vote >> 8) & 0xff);
        self.oob(22, 30)?;
        self.boot_hold = true;
        self.gwrite(r::GMU_GX_SPTPRAC_POWER_CONTROL, 0x778000);
        self.poll(Space::Gmu, r::GMU_SPTPRAC_PWR_CLK_STATUS, 0x38, 0x28, 100)?;
        self.gwrite(r::GMU_HFI_CTRL_INIT, 1);
        self.poll(Space::Gmu, r::GMU_HFI_CTRL_STATUS, 1, 1, 10_000)?;
        self.io.device_barrier();
        self.hfi_start(&mut hfi, c, 1)?;
        self.gwrite(r::GMU_GMU2HOST_INTR_CLR, u32::MAX);
        self.gwrite(r::GMU_GMU2HOST_INTR_MASK, !(1 << 23));
        self.gwrite(r::GMU_DCVS_ACK_OPTION, 0);
        self.gwrite(r::GMU_DCVS_PERF_SETTING, (3 << 28) | c.initial_gpu_level as u32);
        self.gwrite(r::GMU_DCVS_BW_SETTING, 0xff);
        self.oob(23, 31)?;
        self.gwrite(r::GMU_HOST2GMU_INTR_SET, 1 << 31);
        let error = self.read(Space::Gmu, r::GMU_DCVS_RETURN);
        if error != 0 {
            return Err(Error::Dcvs(error));
        }
        self.state = State::Ready;
        Ok(())
    }
    fn hfi_start(&mut self, hfi: &mut hfi::Hfi, c: &Config<'_>, boot: u32) -> Result<(), Error> {
        let timeout = 5_000_000;
        let mut response = [0u32; 16];
        hfi.request(&mut *self.io, 0, &[0, c.debug.iova as u32, c.debug.bytes, boot], &mut response, timeout)
            .map_err(Error::Hfi)?;
        hfi.request(&mut *self.io, 1, &[(1 << 28) | (1 << 19) | (1 << 17)], &mut response, timeout)
            .map_err(Error::Hfi)?;
        let mut perf = [0u32; 42];
        perf[0] = c.gpu_levels.len() as u32;
        perf[1] = c.gmu_levels.len() as u32;
        for (i, level) in c.gpu_levels.iter().enumerate() {
            perf[2 + i * 2] = level.vote;
            perf[3 + i * 2] = level.khz;
        }
        for (i, level) in c.gmu_levels.iter().enumerate() {
            perf[34 + i * 2] = level.vote;
            perf[35 + i * 2] = level.khz;
        }
        hfi.request(&mut *self.io, 4, &perf, &mut response, timeout).map_err(Error::Hfi)?;
        hfi.request(&mut *self.io, 3, &hfi::bandwidth_table(), &mut response, timeout).map_err(Error::Hfi)?;
        hfi.request(&mut *self.io, 5, &[], &mut response, timeout).map_err(Error::Hfi)?;
        Ok(())
    }
    /// Run a trusted GPU operation while real GMU GPU_SET OOB acknowledges
    /// the power hold. Any operation failure quarantines the owner and keeps
    /// that hold; callers cannot obtain a free-standing powered boolean.
    pub fn with_gpu_hold<T, E>(&mut self, operation: impl FnOnce(&mut I) -> Result<T, E>) -> Result<T, AccessError<E>> {
        if self.state != State::Ready {
            return Err(AccessError::Gmu(Error::State));
        }
        if let Err(error) = self.oob(16, 24) {
            self.state = State::Faulted;
            return Err(AccessError::Gmu(error));
        }
        match operation(&mut *self.io) {
            Ok(value) => {
                self.gwrite(r::GMU_HOST2GMU_INTR_SET, 1 << 24);
                Ok(value)
            }
            Err(error) => {
                self.state = State::Faulted;
                Err(AccessError::Operation(error))
            }
        }
    }
    /// Release the BOOT_SLUMBER OOB only after GPU register/CP initialization.
    pub fn release_boot_hold(&mut self) -> Result<(), Error> {
        if self.state != State::Ready || !self.boot_hold {
            return Err(Error::State);
        }
        self.gwrite(r::GMU_HOST2GMU_INTR_SET, 1 << 30);
        self.boot_hold = false;
        Ok(())
    }
    pub fn stop(&mut self) -> Result<(), Error> {
        if self.state == State::New {
            self.state = State::Stopped;
            return Ok(());
        }
        if self.state != State::Ready {
            return Err(Error::State);
        }
        let result = self.stop_inner();
        self.state = if result.is_ok() { State::Stopped } else { State::Faulted };
        result
    }
    fn stop_inner(&mut self) -> Result<(), Error> {
        self.io.gpu_quiescent()?;
        if self.boot_hold {
            self.release_boot_hold()?;
        }
        self.gwrite(r::GMU_CX_GMU_POWER_COUNTER_ENABLE, 0);
        self.io.ensure_gx_retention()?;
        self.gwrite(r::GMU_GX_SPTPRAC_POWER_CONTROL, 0x778001);
        self.poll(Space::Gmu, r::GMU_SPTPRAC_PWR_CLK_STATUS, 4, 4, 10_000)?;
        self.gwrite(r::GMU_BOOT_SLUMBER_OPTION, 1);
        self.oob(22, 30)?;
        self.gwrite(r::GMU_HOST2GMU_INTR_SET, 1 << 30);
        self.poll(Space::Gmu, r::GPU_GMU_CX_GMU_RPMH_POWER_STATE, u32::MAX, 0xf, 10_000)?;
        self.gwrite(r::GMU_AO_AHB_FENCE_CTRL, 0);
        self.gwrite(r::GMU_AO_HOST_INTERRUPT_MASK, u32::MAX);
        self.gwrite(r::GMU_GMU2HOST_INTR_MASK, u32::MAX);
        self.gwrite(r::GMU_CM3_SYSRESET, 1);
        self.io.device_barrier();
        self.rpmh_stop()?;
        self.io.power_off()
    }
    /// Consume only a stopped owner. Faulted owners retain their backend until
    /// a supervisor performs a full hardware reset and tears down scoped DMA.
    pub fn into_stopped(self) -> Result<I, Self> {
        if self.state != State::Stopped {
            return Err(self);
        }
        let mut this = ManuallyDrop::new(self);
        // SAFETY: state proves all hardware stopped; this suppresses duplicate drops.
        Ok(unsafe { ManuallyDrop::take(&mut this.io) })
    }
}
fn validate(c: &Config<'_>) -> Result<(), Error> {
    for m in [c.hfi, c.debug, c.log] {
        if m.iova & 4095 != 0
            || m.bytes == 0
            || m.bytes % 4096 != 0
            || m.iova.checked_add(m.bytes as u64).is_none_or(|v| v > 1 << 32)
        {
            return Err(Error::Configuration);
        }
    }
    if c.hfi.bytes != hfi::BYTES as u32
        || c.debug.bytes != 16384
        || c.log.bytes != 16384
        || c.bandwidth_kbps == 0
        || c.gpu_levels.len() < 2
        || c.gpu_levels.len() > 16
        || c.gmu_levels.is_empty()
        || c.gmu_levels.len() > 4
        || c.initial_gpu_level == 0
        || c.initial_gpu_level >= c.gpu_levels.len()
        || c.gpu_levels[0].khz != 0
        || ![0x06030001, 0x06030002].contains(&c.chip_id)
    {
        return Err(Error::Configuration);
    }
    for (i, a) in [c.hfi, c.debug, c.log].into_iter().enumerate() {
        for b in [c.hfi, c.debug, c.log].into_iter().skip(i + 1) {
            if a.iova < b.iova + b.bytes as u64 && b.iova < a.iova + a.bytes as u64 {
                return Err(Error::Configuration);
            }
        }
    }
    for pair in c.gpu_levels.windows(2) {
        if pair[0].khz >= pair[1].khz {
            return Err(Error::Configuration);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        vec::Vec,
    };
    struct Fake {
        mem: [u32; 4096],
        writes: Vec<(Space, u32, u32)>,
        now: u64,
        powered: bool,
        firmware_runs: bool,
        clock_denied: bool,
        loaded: usize,
        off: bool,
        dropped: Arc<AtomicUsize>,
    }
    impl Fake {
        fn new() -> Self {
            Self {
                mem: [0; 4096],
                writes: Vec::new(),
                now: 0,
                powered: false,
                firmware_runs: true,
                clock_denied: false,
                loaded: 0,
                off: false,
                dropped: Arc::new(AtomicUsize::new(0)),
            }
        }
    }
    impl Drop for Fake {
        fn drop(&mut self) {
            self.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }
    impl hfi::Io for Fake {
        fn words(&self) -> usize {
            self.mem.len()
        }
        fn read(&mut self, w: usize) -> u32 {
            self.mem[w]
        }
        fn write(&mut self, w: usize, v: u32) {
            self.mem[w] = v;
        }
        fn publish(&mut self) {}
        fn acquire(&mut self) {}
        fn doorbell(&mut self) {
            let read = self.mem[7 + 10] as usize;
            let cmd = self.mem[1024 + read];
            let words = ((cmd >> 8) & 255) as usize;
            self.mem[7 + 10] = ((read + words) % 1024) as u32;
            let w = self.mem[7 + 12 + 11] as usize;
            for (n, v) in [(2 << 16) | (3 << 8) | 126, cmd, 0].into_iter().enumerate() {
                self.mem[2048 + (w + n) % 1024] = v;
            }
            self.mem[7 + 12 + 11] = ((w + 3) % 1024) as u32;
        }
        fn now_ns(&mut self) -> u64 {
            self.now
        }
        fn pause(&mut self) {
            self.now += 1000;
        }
    }
    impl Hardware for Fake {
        fn power_on(&mut self, g: u64, h: u64, b: u64) -> Result<(), Error> {
            assert_eq!((g, h), (200_000_000, 150_000_000));
            assert!(b > 0);
            if self.clock_denied {
                return Err(Error::Platform);
            }
            self.powered = true;
            Ok(())
        }
        fn dma_ready(&mut self, _: Mapping, _: Mapping, _: Mapping) -> Result<(), Error> {
            assert!(self.powered);
            Ok(())
        }
        fn reg_read(&mut self, s: Space, w: u32) -> u32 {
            assert!(self.powered, "MMIO before clocks");
            match (s, w) {
                (Space::Gmu, r::GMU_CM3_SYSRESET) => 1,
                (Space::Gmu, r::GMU_CM3_FW_INIT_RESULT) => {
                    if self.firmware_runs {
                        assert_eq!(self.loaded, 8192);
                        0xbabeface
                    } else {
                        0
                    }
                }
                (Space::Gmu, r::GMU_RSCC_CONTROL_ACK) => 2,
                (Space::Rscc, r::GPU_RSCC_RSC_STATUS0_DRV0) => 1 << 16,
                (Space::Gmu, r::GMU_SPTPRAC_PWR_CLK_STATUS) => {
                    if self
                        .writes
                        .iter()
                        .rev()
                        .any(|(_, r, v)| *r == super::r::GMU_GX_SPTPRAC_POWER_CONTROL && *v == 0x778001)
                    {
                        4
                    } else {
                        0x28
                    }
                }
                (Space::Gmu, r::GMU_HFI_CTRL_STATUS) => 1,
                (Space::Gmu, r::GMU_GMU2HOST_INTR_INFO) => (1 << 30) | (1 << 31),
                (Space::Gmu, r::GPU_GMU_CX_GMU_RPMH_POWER_STATE) => 0xf,
                _ => 0,
            }
        }
        fn reg_write(&mut self, s: Space, w: u32, v: u32) {
            assert!(self.powered, "MMIO before clocks");
            if s == Space::Gmu && (r::GMU_CM3_ITCM_START..r::GMU_CM3_ITCM_START + 8192).contains(&w) {
                self.loaded += 1;
            }
            self.writes.push((s, w, v));
        }
        fn device_barrier(&mut self) {}
        fn delay_us(&mut self, us: u32) {
            self.now += us as u64 * 1000;
        }
        fn gpu_quiescent(&mut self) -> Result<(), Error> {
            Ok(())
        }
        fn ensure_gx_retention(&mut self) -> Result<(), Error> {
            self.reg_write(Space::Gmu, r::GPU_CC_GX_GDSCR, 1 << 11);
            Ok(())
        }
        fn power_off(&mut self) -> Result<(), Error> {
            self.off = true;
            Ok(())
        }
    }
    fn config<'a>(levels: &'a [Level]) -> Config<'a> {
        Config {
            hfi: Mapping { iova: 0x60010000, bytes: 16384 },
            debug: Mapping { iova: 0x60020000, bytes: 16384 },
            log: Mapping { iova: 0x60030000, bytes: 16384 },
            gpu_levels: levels,
            gmu_levels: &[Level { vote: 0, khz: 0 }, Level { vote: 1, khz: 200000 }],
            initial_gpu_level: 1,
            bandwidth_kbps: 1648000,
            chip_id: 0x06030002,
        }
    }
    const LEVELS: [Level; 2] = [Level { vote: 0, khz: 0 }, Level { vote: 0x0101, khz: 257000 }];
    #[test]
    fn full_cold_boot_hfi_and_shutdown_preserve_dma_until_quiescent() {
        let f = Fake::new();
        let dropped = f.dropped.clone();
        let mut owner = Owner::new(f);
        owner.start(&[0; 32768], &config(&LEVELS)).unwrap();
        assert_eq!(owner.state(), State::Ready);
        assert!(owner.boot_hold);
        owner.release_boot_hold().unwrap();
        assert_eq!(owner.release_boot_hold(), Err(Error::State));
        owner.stop().unwrap();
        let io = match owner.into_stopped() {
            Ok(io) => io,
            Err(_) => panic!("stopped"),
        };
        assert!(io.off);
        assert_eq!(dropped.load(Ordering::SeqCst), 0);
        drop(io);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }
    #[test]
    fn stalled_firmware_is_bounded_and_quarantines_backend() {
        let mut io = Fake::new();
        io.firmware_runs = false;
        let dropped = io.dropped.clone();
        let mut owner = Owner::new(io);
        assert_eq!(
            owner.start(&[0; 32768], &config(&LEVELS)),
            Err(Error::Timeout(Space::Gmu, r::GMU_CM3_FW_INIT_RESULT))
        );
        assert_eq!(owner.state(), State::Faulted);
        assert_eq!(owner.io.now, 10_000_000);
        assert_eq!(owner.stop(), Err(Error::State));
        assert!(!owner.io.off);
        // Real fault ownership is intentionally retained until a supervisor reset.
        drop(owner);
        assert_eq!(dropped.load(Ordering::SeqCst), 0);
    }
    #[test]
    fn denied_clock_grant_never_touches_mmio() {
        let mut f = Fake::new();
        f.clock_denied = true;
        let mut owner = Owner::new(f);
        assert_eq!(owner.start(&[0; 32768], &config(&LEVELS)), Err(Error::Platform));
        assert!(owner.io.writes.is_empty());
        assert_eq!(owner.state(), State::Faulted);
    }
    #[test]
    fn invalid_mapping_and_votes_are_refused_before_power() {
        let mut owner = Owner::new(Fake::new());
        let mut c = config(&LEVELS);
        c.debug.iova = c.hfi.iova;
        assert_eq!(owner.start(&[0; 32768], &c), Err(Error::Configuration));
        assert!(!owner.io.powered);
        c.debug.iova = 0x60020000;
        c.initial_gpu_level = 0;
        assert_eq!(owner.start(&[0; 32768], &c), Err(Error::Configuration));
        assert!(!owner.io.powered);
        owner.stop().unwrap();
        assert!(owner.into_stopped().is_ok());
    }
}
