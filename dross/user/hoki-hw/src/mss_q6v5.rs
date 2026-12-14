// SPDX-License-Identifier: GPL-2.0-only
//! Pure, trait-abstracted Qualcomm SDM429W / MSM8953 / QDSP6v5.6 self-authenticating
//! Modem Subsystem (MSS / MPSS) remoteproc boot & shutdown driver for Fossil Gen 6 (`hoki`).
//!
//! Matches Linux `drivers/remoteproc/qcom_q6v5_mss.c` (`MSS_MSM8937` / `MSS_MSM8953`
//! with `qcom,override-acc-1 = <0x80800000>`, `qcom,qdsp6v56-1-8-inrush-current`,
//! `qcom,pil-mss-memsetup`, `qcom,pil-self-auth`) and `sda429-hoki.dts` (`qcom,mss@4080000`):
//! - `qdsp6_base`: `0x0408_0000` (4 KiB window; `QDSP6SS_STRAP_ACC` at `+0x110`)
//! - `rmb_base`:   `0x0402_0000`
//! - `halt_q6`:    `0x0194_f000`
//! - `halt_modem`: `0x0195_0000`
//! - `halt_nc`:    `0x0195_1000`
//! - `restart`:    `0x0187_1000` (`GCC_MSS_BCR` = `GCC_BASE + 0x71000`)
//! - `modem_region@0`: `0x8680_0000` (`0x01f0_0000`, 31 MiB)
//! - GCC MSS clocks (`GCC_BASE = 0x0180_0000`, from `gcc-msm8953.c` & `sda429-hoki.dts`):
//!   - `iface_clk` (`GCC_MSS_CFG_AHB_CLK`):     enable/halt `+0x49000` (`0x0184_9000`), `BIT(0)`
//!   - `bus_clk`   (`GCC_MSS_Q6_BIMC_AXI_CLK`): enable/halt `+0x49004` (`0x0184_9004`), `BIT(0)`
//!   - `mem_clk`   (`GCC_BOOT_ROM_AHB_CLK`):    vote `+0x45004` (`0x0184_5004`) `BIT(7)`, halt `+0x1300c` (`0x0181_300c`)

extern crate alloc;

use alloc::vec::Vec;
use core::sync::atomic::{Ordering, compiler_fence};

// ---------------------------------------------------------------------------
// SDM429W (`sda429-hoki.dts` `qcom,mss@4080000`) physical register bases
// ---------------------------------------------------------------------------

pub const QDSP6_BASE: u64 = 0x0408_0000;
pub const RMB_BASE: u64 = 0x0402_0000;
pub const HALT_Q6_BASE: u64 = 0x0194_f000;
pub const HALT_MODEM_BASE: u64 = 0x0195_0000;
pub const HALT_NC_BASE: u64 = 0x0195_1000;
pub const GCC_BASE: u64 = 0x0180_0000;
pub const GCC_MSS_RESTART_PHYS: u64 = 0x0187_1000;

/// GCC MSS clock register offsets relative to `GCC_BASE` (`0x0180_0000`).
pub const GCC_MSS_CFG_AHB_CBCR_OFF: usize = 0x49000;
pub const GCC_MSS_Q6_BIMC_AXI_CBCR_OFF: usize = 0x49004;
pub const GCC_APCS_CLOCK_BRANCH_ENA_VOTE_OFF: usize = 0x45004;
pub const GCC_BOOT_ROM_AHB_VOTE_BIT: u32 = 1 << 7;
pub const GCC_BOOT_ROM_AHB_CBCR_OFF: usize = 0x1300c;
pub const GCC_MSS_BCR_OFF: usize = 0x71000;
pub const GCC_CBCR_CLKEN: u32 = 1 << 0;
pub const GCC_CBCR_CLKOFF: u32 = 1 << 31;

/// `modem_region@0` from `sda429-hoki.dts` (`memory-region = <0xb6>`).
pub const MODEM_REGION_PHYS: u32 = 0x8680_0000;
pub const MODEM_REGION_SIZE: usize = 0x01f0_0000;

/// TZ PAS peripheral ID for MPSS (`qcom,pas-id = <0x05>`).
pub const MPSS_PAS_ID: u32 = 5;

/// Maximum MBA binary size enforced by PBL/MBA (`SZ_1M`).
pub const MBA_MAX_SIZE: usize = 1024 * 1024;

// ---------------------------------------------------------------------------
// RMB (Register Mailbox) offsets & values (`0x0402_0000`)
// ---------------------------------------------------------------------------

pub const RMB_MBA_IMAGE_REG: usize = 0x00;
pub const RMB_PBL_STATUS_REG: usize = 0x04;
pub const RMB_MBA_COMMAND_REG: usize = 0x08;
pub const RMB_MBA_STATUS_REG: usize = 0x0c;
pub const RMB_PMI_META_DATA_REG: usize = 0x10;
pub const RMB_PMI_CODE_START_REG: usize = 0x14;
pub const RMB_PMI_CODE_LENGTH_REG: usize = 0x18;
pub const RMB_MBA_MSS_STATUS_REG: usize = 0x40;
pub const RMB_MBA_ALT_RESET_REG: usize = 0x44;

pub const RMB_CMD_META_DATA_READY: u32 = 0x1;
pub const RMB_CMD_LOAD_READY: u32 = 0x2;

pub const RMB_PBL_SUCCESS: u32 = 0x1;

pub const RMB_MBA_XPU_UNLOCKED: u32 = 0x1;
pub const RMB_MBA_XPU_UNLOCKED_SCRIBBLED: u32 = 0x2;
pub const RMB_MBA_META_DATA_AUTH_SUCCESS: u32 = 0x3;
pub const RMB_MBA_AUTH_COMPLETE: u32 = 0x4;

// ---------------------------------------------------------------------------
// QDSP6SS v5.6 register offsets & bitfields (`0x0408_0000`)
// ---------------------------------------------------------------------------

pub const QDSP6SS_RESET_REG: usize = 0x014;
pub const QDSP6SS_GFMUX_CTL_REG: usize = 0x020;
pub const QDSP6SS_PWR_CTL_REG: usize = 0x030;
pub const QDSP6SS_XO_CBCR_REG: usize = 0x038;
pub const QDSP6SS_MEM_PWR_CTL_REG: usize = 0x0b0;
pub const QDSP6SS_STRAP_ACC_REG: usize = 0x110;

pub const Q6SS_STOP_CORE: u32 = 1 << 0;
pub const Q6SS_CORE_ARES: u32 = 1 << 1;
pub const Q6SS_BUS_ARES_ENABLE: u32 = 1 << 2;

pub const Q6SS_CLK_ENABLE: u32 = 1 << 1;

pub const Q6SS_CBCR_CLKEN: u32 = 1 << 0;
pub const Q6SS_CBCR_CLKOFF: u32 = 1 << 31;

pub const Q6SS_L2DATA_STBY_N: u32 = 1 << 18;
pub const Q6SS_SLP_RET_N: u32 = 1 << 19;
pub const Q6SS_CLAMP_IO: u32 = 1 << 20;
pub const QDSP6V56_CLAMP_WL: u32 = 1 << 21;
pub const QDSP6V56_CLAMP_QMC_MEM: u32 = 1 << 22;
pub const QDSP6V56_BHS_ON: u32 = 1 << 24;
pub const QDSP6V56_LDO_BYP: u32 = 1 << 25;

/// `qcom,override-acc-1 = <0x80800000>` in `sda429-hoki.dts` (`QDSP6SS_ACC_OVERRIDE_VAL_9607`).
pub const QDSP6SS_ACC_OVERRIDE_SDM429W: u32 = 0x8080_0000;

/// `qcom,qdsp6v56-1-8-inrush-current`: bits 19..=6 descending, then bits 0..=5 ascending.
const QDSP6V56_MEM_PWR_TOP_BIT: u32 = 19;
const QDSP6V56_MEM_PWR_REVERSE_SPLIT: u32 = 6;

// ---------------------------------------------------------------------------
// TCSR AXI Halt register offsets (`0x0194_f000`, `0x0195_0000`, `0x0195_1000`)
// ---------------------------------------------------------------------------

pub const AXI_HALTREQ_REG: usize = 0x00;
pub const AXI_HALTACK_REG: usize = 0x04;
pub const AXI_IDLE_REG: usize = 0x08;

// ---------------------------------------------------------------------------
// Polling timeouts (from `qcom_q6v5_mss.c`)
// ---------------------------------------------------------------------------

pub const XO_CBCR_TIMEOUT_US: u32 = 200;
pub const HALT_ACK_TIMEOUT_MS: u32 = 100;
pub const PBL_BOOT_TIMEOUT_MS: u32 = 1_000;
pub const MBA_BOOT_TIMEOUT_MS: u32 = 5_000;
pub const METADATA_AUTH_TIMEOUT_MS: u32 = 1_000;
pub const MPSS_AUTH_TIMEOUT_MS: u32 = 10_000;

// ---------------------------------------------------------------------------
// ELF32 / Qualcomm MDT constants
// ---------------------------------------------------------------------------

const ELF_MAGIC: [u8; 4] = *b"\x7fELF";
const ELFCLASS32: u8 = 1;
const ELFDATA2LSB: u8 = 1;
const PT_LOAD: u32 = 1;
const QCOM_MDT_TYPE_MASK: u32 = 7 << 24;
const QCOM_MDT_TYPE_HASH: u32 = 2 << 24;
const QCOM_MDT_RELOCATABLE: u32 = 1 << 27;

// ---------------------------------------------------------------------------
// RPM-over-SMD PM660 SMPS voltage-level constants (`sda429-hoki.dts`)
// ---------------------------------------------------------------------------

/// `pm660_s1_level` (`vdd_cx-supply`, `smpa` #1).
pub const RPM_SMPA_CX_ID: u32 = 1;
/// `pm660_s2_level` (`vdd_mx-supply`, `smpa` #2).
pub const RPM_SMPA_MX_ID: u32 = 2;
/// `pm660_s6_level` (`vdd_mss-supply`, `smpa` #6).
pub const RPM_SMPA_MSS_ID: u32 = 6;
/// `pm660_l12` (`vdd_pll-supply`, `ldoa` #12, 1.8 V).
pub const RPM_LDOA_PLL_ID: u32 = 12;
pub const RPM_VDD_PLL_UV: u32 = 1_800_000;

pub const RPM_VOLTAGE_LEVEL_OFF: u32 = 0x000;
pub const RPM_VOLTAGE_LEVEL_NOMINAL: u32 = 0x100;
pub const RPM_VOLTAGE_LEVEL_TURBO: u32 = 0x180;

/// Hardware register & platform abstraction for SDM429W Q6v5.6 MSS bring-up.
///
/// The physical register windows are:
/// - `qdsp6`: `0x0408_0000` (4 KiB)
/// - `rmb`: `0x0402_0000` (4 KiB)
/// - `halt_q6`: `0x0194_f000`
/// - `halt_modem`: `0x0195_0000`
/// - `halt_nc`: `0x0195_1000`
/// - `restart`: `0x0187_1000` (`GCC_MSS_BCR`)
pub trait MssRegs {
    fn read_qdsp6(&self, off: usize) -> u32;
    fn write_qdsp6(&mut self, off: usize, val: u32);

    fn read_rmb(&self, off: usize) -> u32;
    fn write_rmb(&mut self, off: usize, val: u32);

    fn read_halt_q6(&self, off: usize) -> u32;
    fn write_halt_q6(&mut self, off: usize, val: u32);

    fn read_halt_modem(&self, off: usize) -> u32;
    fn write_halt_modem(&mut self, off: usize, val: u32);

    fn read_halt_nc(&self, off: usize) -> u32;
    fn write_halt_nc(&mut self, off: usize, val: u32);

    fn read_restart(&self) -> u32;
    fn write_restart(&mut self, val: u32);

    fn sleep_ms(&mut self, ms: u32);

    /// Invokes TZ `QCOM_SCM_PIL_PAS_MEM_SETUP(PAS_ID=5, phys, size)`.
    fn pas_mem_setup(&mut self, phys: u64, size: u64) -> Result<(), ()>;

    /// Microsecond delay for QDSP6SS BHS / memory bank inrush-current ramp.
    /// Hardware implementations should spin or sleep at least `us` microseconds.
    fn delay_us(&mut self, us: u32) {
        if us >= 1000 {
            self.sleep_ms(us / 1000);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MssError {
    MbaTooLarge,
    XoCbcrTimeout,
    PblTimeout,
    PblStatus(u32),
    MbaTimeout,
    MbaStatus(i32),
    InvalidElf,
    MetadataTooLarge,
    MetadataAuthTimeout,
    MetadataAuthFailed(i32),
    PasMemSetupFailed,
    SegmentOutOfRange,
    SegmentLoadFailed(usize),
    MpssAuthTimeout,
    MpssAuthFailed(i32),
}

/// Summary of the AXI halt status for each MSS bus port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AxiHaltReport {
    pub q6_idle: bool,
    pub modem_idle: bool,
    pub nc_idle: bool,
}

impl AxiHaltReport {
    pub const fn all_idle(self) -> bool {
        self.q6_idle && self.modem_idle && self.nc_idle
    }
}

/// Parsed ELF32 program header from `modem.mdt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Elf32Phdr {
    pub index: usize,
    pub p_type: u32,
    pub p_offset: u32,
    pub p_vaddr: u32,
    pub p_paddr: u32,
    pub p_filesz: u32,
    pub p_memsz: u32,
    pub p_flags: u32,
    pub p_align: u32,
}

impl Elf32Phdr {
    /// Matches `q6v5_phdr_valid()` in `qcom_q6v5_mss.c`.
    pub const fn is_loadable(self) -> bool {
        self.p_type == PT_LOAD
            && (self.p_flags & QCOM_MDT_TYPE_MASK) != QCOM_MDT_TYPE_HASH
            && self.p_memsz != 0
    }

    pub const fn is_hash(self) -> bool {
        (self.p_flags & QCOM_MDT_TYPE_MASK) == QCOM_MDT_TYPE_HASH
    }

    pub const fn is_relocatable(self) -> bool {
        (self.p_flags & QCOM_MDT_RELOCATABLE) != 0
    }
}

/// Result metadata returned by [`q6v5_mpss_load`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MpssLoadInfo {
    pub boot_addr: u32,
    pub reloc_base: u32,
    pub relocated: bool,
    pub segments_loaded: usize,
    pub total_memsz: u32,
}

// ---------------------------------------------------------------------------
// Volatile Normal-NC buffer helpers
// ---------------------------------------------------------------------------

fn volatile_copy(dst: &mut [u8], src: &[u8]) {
    debug_assert_eq!(dst.len(), src.len());
    let ptr = dst.as_mut_ptr();
    for (i, &b) in src.iter().enumerate() {
        // SAFETY: `i < dst.len()`, writing into caller-owned Normal-NC staging slice.
        unsafe { core::ptr::write_volatile(ptr.add(i), b) };
    }
    compiler_fence(Ordering::SeqCst);
}

fn volatile_zero(dst: &mut [u8]) {
    let ptr = dst.as_mut_ptr();
    for i in 0..dst.len() {
        // SAFETY: `i < dst.len()`, zero-filling BSS tail in Normal-NC staging slice.
        unsafe { core::ptr::write_volatile(ptr.add(i), 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

// ---------------------------------------------------------------------------
// ELF32 / MDT parsing helpers
// ---------------------------------------------------------------------------

fn le16(b: &[u8], off: usize) -> Result<u16, MssError> {
    let s = b.get(off..off + 2).ok_or(MssError::InvalidElf)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn le32(b: &[u8], off: usize) -> Result<u32, MssError> {
    let s = b.get(off..off + 4).ok_or(MssError::InvalidElf)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Parse ELF32 program headers from a `modem.mdt` (or monolithic `.mbn`) header.
pub fn parse_elf32_phdrs(mdt: &[u8]) -> Result<Vec<Elf32Phdr>, MssError> {
    if mdt.len() < 52 || mdt[0..4] != ELF_MAGIC || mdt[4] != ELFCLASS32 || mdt[5] != ELFDATA2LSB {
        return Err(MssError::InvalidElf);
    }
    let e_phoff = le32(mdt, 28)? as usize;
    let e_phentsize = le16(mdt, 42)? as usize;
    let e_phnum = le16(mdt, 44)? as usize;
    if e_phentsize < 32 || e_phnum == 0 || e_phnum > 128 {
        return Err(MssError::InvalidElf);
    }
    let table_end = e_phoff
        .checked_add(e_phentsize.checked_mul(e_phnum).ok_or(MssError::InvalidElf)?)
        .ok_or(MssError::InvalidElf)?;
    if table_end > mdt.len() {
        return Err(MssError::InvalidElf);
    }
    let mut phdrs = Vec::with_capacity(e_phnum);
    for index in 0..e_phnum {
        let off = e_phoff + index * e_phentsize;
        phdrs.push(Elf32Phdr {
            index,
            p_type: le32(mdt, off)?,
            p_offset: le32(mdt, off + 4)?,
            p_vaddr: le32(mdt, off + 8)?,
            p_paddr: le32(mdt, off + 12)?,
            p_filesz: le32(mdt, off + 16)?,
            p_memsz: le32(mdt, off + 20)?,
            p_flags: le32(mdt, off + 24)?,
            p_align: le32(mdt, off + 28)?,
        });
    }
    Ok(phdrs)
}

/// Copy `modem.mdt` authentication metadata (`ehdr + phdrs + hash segment`) into `mdata_buf`.
/// Returns the metadata byte length written.
fn stage_mdt_metadata<F>(
    mdt: &[u8],
    phdrs: &[Elf32Phdr],
    mdata_buf: &mut [u8],
    load_segment: &mut F,
) -> Result<usize, MssError>
where
    F: FnMut(usize, &mut [u8]) -> Result<usize, MssError>,
{
    let header_size = phdrs.first().ok_or(MssError::InvalidElf)?.p_filesz as usize;
    if header_size < 52 || header_size > mdt.len() {
        return Err(MssError::InvalidElf);
    }
    if let Some(hash) = phdrs.iter().find(|p| p.is_hash()) {
        let hash_size = hash.p_filesz as usize;
        let total = header_size.checked_add(hash_size).ok_or(MssError::MetadataTooLarge)?;
        if total > mdata_buf.len() {
            return Err(MssError::MetadataTooLarge);
        }
        if mdt.len() == total {
            // Standard split `.mdt` file: ELF header + phdrs immediately followed by hash segment.
            volatile_copy(&mut mdata_buf[..total], mdt);
        } else if let Some(hash_end) = (hash.p_offset as usize).checked_add(hash_size)
            && hash_end <= mdt.len()
        {
            // Non-split / monolithic ELF file: copy header then hash segment from its p_offset.
            volatile_copy(&mut mdata_buf[..header_size], &mdt[..header_size]);
            volatile_copy(&mut mdata_buf[header_size..total], &mdt[hash.p_offset as usize..hash_end]);
        } else {
            // Split metadata where hash segment lives in `modem.bXX`.
            volatile_copy(&mut mdata_buf[..header_size], &mdt[..header_size]);
            let mut tmp = alloc::vec![0u8; hash_size];
            let got = load_segment(hash.index, &mut tmp)?;
            if got != hash_size {
                return Err(MssError::SegmentLoadFailed(hash.index));
            }
            volatile_copy(&mut mdata_buf[header_size..total], &tmp);
        }
        Ok(total)
    } else {
        // Fallback when caller already passed pre-assembled metadata without a separate HASH phdr.
        if mdt.len() > mdata_buf.len() {
            return Err(MssError::MetadataTooLarge);
        }
        volatile_copy(&mut mdata_buf[..mdt.len()], mdt);
        Ok(mdt.len())
    }
}

// ---------------------------------------------------------------------------
// AXI halt, reset, and RMB polling
// ---------------------------------------------------------------------------

fn halt_single_axi_port<R: MssRegs>(
    regs: &mut R,
    read: fn(&R, usize) -> u32,
    write: fn(&mut R, usize, u32),
) -> bool {
    // Already idle?
    if read(regs, AXI_IDLE_REG) != 0 {
        return true;
    }

    // Assert halt request.
    write(regs, AXI_HALTREQ_REG, 1);

    // Wait up to HALT_ACK_TIMEOUT_MS (100 ms) for HALTACK.
    for _ in 0..HALT_ACK_TIMEOUT_MS {
        if read(regs, AXI_HALTACK_REG) != 0 {
            break;
        }
        regs.sleep_ms(1);
    }

    let idle = read(regs, AXI_IDLE_REG) != 0;

    // Clear halt request (port stays halted until GCC_MSS_RESTART reset).
    write(regs, AXI_HALTREQ_REG, 0);
    idle
}

/// Halt all three SDM429W MSS AXI ports (`halt_q6`, `halt_modem`, `halt_nc`)
/// in the exact order used by `qcom_q6v5_mss.c:q6v5_mba_reclaim()`.
pub fn q6v5_halt_axi_ports<R: MssRegs>(regs: &mut R) -> AxiHaltReport {
    let q6_idle = halt_single_axi_port(regs, R::read_halt_q6, R::write_halt_q6);
    let modem_idle = halt_single_axi_port(regs, R::read_halt_modem, R::write_halt_modem);
    let nc_idle = halt_single_axi_port(regs, R::read_halt_nc, R::write_halt_nc);
    AxiHaltReport { q6_idle, modem_idle, nc_idle }
}

/// Assert `GCC_MSS_RESTART` (`0x0187_1000` = `1`).
pub fn q6v5_reset_assert<R: MssRegs>(regs: &mut R) {
    regs.write_restart(1);
    let _ = regs.read_restart();
}

/// Deassert `GCC_MSS_RESTART` (`0x0187_1000` = `0`).
pub fn q6v5_reset_deassert<R: MssRegs>(regs: &mut R) {
    regs.write_restart(0);
    let _ = regs.read_restart();
}

fn rmb_pbl_wait<R: MssRegs>(regs: &mut R, timeout_ms: u32) -> Result<u32, MssError> {
    for _ in 0..=timeout_ms {
        let val = regs.read_rmb(RMB_PBL_STATUS_REG);
        if val != 0 {
            return Ok(val);
        }
        regs.sleep_ms(1);
    }
    Err(MssError::PblTimeout)
}

/// Wait on `RMB_MBA_STATUS_REG`:
/// - If `expected == 0`, returns on the first nonzero value (or negative error).
/// - Otherwise waits until `val == expected` (or aborts immediately on `(val as i32) < 0`).
fn rmb_mba_wait<R: MssRegs>(regs: &mut R, expected: u32, timeout_ms: u32) -> Result<i32, MssError> {
    for _ in 0..=timeout_ms {
        let val = regs.read_rmb(RMB_MBA_STATUS_REG) as i32;
        if val < 0 {
            return Ok(val);
        }
        if expected == 0 && val != 0 {
            return Ok(val);
        }
        if expected != 0 && (val as u32) == expected {
            return Ok(val);
        }
        regs.sleep_ms(1);
    }
    Err(MssError::MbaTimeout)
}

// ---------------------------------------------------------------------------
// QDSP6v5.6 power-up & core reset sequence (SDM429W / MSM8937 / MSM8953)
// ---------------------------------------------------------------------------

/// Execute the QDSP6SS v5.6 power-up and core start sequence (`q6v5proc_reset`)
/// for SDM429W (`qcom,override-acc-1 = <0x80800000>`, `qcom,qdsp6v56-1-8-inrush-current`),
/// then wait for `RMB_PBL_STATUS == 1`.
pub fn q6v56_reset<R: MssRegs>(regs: &mut R) -> Result<(), MssError> {
    // 1. Override ACC strap (`qcom,override-acc-1 = <0x80800000>`).
    regs.write_qdsp6(QDSP6SS_STRAP_ACC_REG, QDSP6SS_ACC_OVERRIDE_SDM429W);

    // 2. Assert resets & stop core.
    let mut val = regs.read_qdsp6(QDSP6SS_RESET_REG);
    val |= Q6SS_CORE_ARES | Q6SS_BUS_ARES_ENABLE | Q6SS_STOP_CORE;
    regs.write_qdsp6(QDSP6SS_RESET_REG, val);

    // 3. Enable QDSP6SS XO CBCR (required before turning on BHS) and wait for CLKOFF == 0.
    val = regs.read_qdsp6(QDSP6SS_XO_CBCR_REG);
    val |= Q6SS_CBCR_CLKEN;
    regs.write_qdsp6(QDSP6SS_XO_CBCR_REG, val);

    let mut xo_ready = false;
    for _ in 0..=XO_CBCR_TIMEOUT_US {
        if (regs.read_qdsp6(QDSP6SS_XO_CBCR_REG) & Q6SS_CBCR_CLKOFF) == 0 {
            xo_ready = true;
            break;
        }
        regs.delay_us(1);
    }
    if !xo_ready {
        return Err(MssError::XoCbcrTimeout);
    }

    // 4. Enable block headswitch (BHS) and wait 1 us to stabilize.
    val = regs.read_qdsp6(QDSP6SS_PWR_CTL_REG);
    val |= QDSP6V56_BHS_ON;
    regs.write_qdsp6(QDSP6SS_PWR_CTL_REG, val);
    val |= regs.read_qdsp6(QDSP6SS_PWR_CTL_REG);
    regs.delay_us(1);

    // 5. Put LDO in bypass mode.
    val |= QDSP6V56_LDO_BYP;
    regs.write_qdsp6(QDSP6SS_PWR_CTL_REG, val);

    // 6. Deassert QDSP6 compiler memory clamp.
    val = regs.read_qdsp6(QDSP6SS_PWR_CTL_REG);
    val &= !QDSP6V56_CLAMP_QMC_MEM;
    regs.write_qdsp6(QDSP6SS_PWR_CTL_REG, val);

    // 7. Deassert memory peripheral sleep and L2 memory standby.
    val |= Q6SS_L2DATA_STBY_N | Q6SS_SLP_RET_N;
    regs.write_qdsp6(QDSP6SS_PWR_CTL_REG, val);

    // 8. Turn on L1, L2, ETB, and JU memories one bit at a time with
    //    `qdsp6v56-1-8-inrush-current` order: bits 19..=6 descending, then 0..=5 ascending.
    let mut mem = regs.read_qdsp6(QDSP6SS_MEM_PWR_CTL_REG);
    for bit in (QDSP6V56_MEM_PWR_REVERSE_SPLIT..=QDSP6V56_MEM_PWR_TOP_BIT).rev() {
        mem |= 1 << bit;
        regs.write_qdsp6(QDSP6SS_MEM_PWR_CTL_REG, mem);
        mem = regs.read_qdsp6(QDSP6SS_MEM_PWR_CTL_REG);
        regs.delay_us(1);
    }
    for bit in 0..QDSP6V56_MEM_PWR_REVERSE_SPLIT {
        mem |= 1 << bit;
        regs.write_qdsp6(QDSP6SS_MEM_PWR_CTL_REG, mem);
        mem = regs.read_qdsp6(QDSP6SS_MEM_PWR_CTL_REG);
        regs.delay_us(1);
    }

    // 9. Remove word-line clamp.
    val = regs.read_qdsp6(QDSP6SS_PWR_CTL_REG);
    val &= !QDSP6V56_CLAMP_WL;
    regs.write_qdsp6(QDSP6SS_PWR_CTL_REG, val);

    // 10. Remove IO clamp.
    val &= !Q6SS_CLAMP_IO;
    regs.write_qdsp6(QDSP6SS_PWR_CTL_REG, val);

    // 11. Bring core out of reset.
    val = regs.read_qdsp6(QDSP6SS_RESET_REG);
    val &= !Q6SS_CORE_ARES;
    regs.write_qdsp6(QDSP6SS_RESET_REG, val);

    // 12. Turn on QDSP6 core clock.
    val = regs.read_qdsp6(QDSP6SS_GFMUX_CTL_REG);
    val |= Q6SS_CLK_ENABLE;
    regs.write_qdsp6(QDSP6SS_GFMUX_CTL_REG, val);

    // 13. Start core execution.
    val = regs.read_qdsp6(QDSP6SS_RESET_REG);
    val &= !Q6SS_STOP_CORE;
    regs.write_qdsp6(QDSP6SS_RESET_REG, val);

    // 14. Wait for PBL status == RMB_PBL_SUCCESS (1).
    let pbl = rmb_pbl_wait(regs, PBL_BOOT_TIMEOUT_MS)?;
    if pbl != RMB_PBL_SUCCESS {
        return Err(MssError::PblStatus(pbl));
    }
    Ok(())
}

/// Stage `MBA.MBN` into the Normal-NC `mba_buf` at `mba_phys`, deassert `GCC_MSS_RESTART`,
/// write `RMB_MBA_IMAGE`, power up QDSP6v5.6, and wait for MBA unlock
/// (`RMB_MBA_STATUS == 1 || 2`).
///
/// Caller must have enabled RPM regulators (`pm660_s6_level`, `pm660_s1_level`,
/// `pm660_s2_level` at `0x180`, `pm660_l12` at 1.8 V), RPM XO, and GCC MSS clocks
/// (`GCC_MSS_CFG_AHB_CLK`, `GCC_MSS_Q6_BIMC_AXI_CLK`, `GCC_BOOT_ROM_AHB_CLK`).
pub fn q6v5_mba_load<R: MssRegs>(
    regs: &mut R,
    mba_phys: u32,
    mba_buf: &mut [u8],
    mba_image: &[u8],
) -> Result<u32, MssError> {
    if mba_image.is_empty() || mba_image.len() > MBA_MAX_SIZE || mba_image.len() > mba_buf.len() {
        return Err(MssError::MbaTooLarge);
    }

    // Load MBA.MBN into Normal-NC buffer before releasing Q6 from reset.
    volatile_copy(&mut mba_buf[..mba_image.len()], mba_image);

    // Deassert GCC_MSS_RESTART (`0x0187_1000` = 0).
    q6v5_reset_deassert(regs);

    // Publish MBA physical address to PBL.
    regs.write_rmb(RMB_MBA_IMAGE_REG, mba_phys);

    // Power up QDSP6SS v5.6 and wait for PBL handoff.
    if let Err(err) = q6v56_reset(regs) {
        q6v5_reset_assert(regs);
        return Err(err);
    }

    // Wait for MBA to unlock XPU (`1` or `2`).
    match rmb_mba_wait(regs, 0, MBA_BOOT_TIMEOUT_MS) {
        Ok(status)
            if status as u32 == RMB_MBA_XPU_UNLOCKED
                || status as u32 == RMB_MBA_XPU_UNLOCKED_SCRIBBLED =>
        {
            Ok(status as u32)
        }
        Ok(status) => {
            q6v5_halt_axi_ports(regs);
            q6v5_reset_assert(regs);
            Err(MssError::MbaStatus(status))
        }
        Err(err) => {
            q6v5_halt_axi_ports(regs);
            q6v5_reset_assert(regs);
            Err(err)
        }
    }
}

/// Authenticate `modem.mdt` metadata with MBA, invoke `pas_mem_setup`, stream `MODEM.B*`
/// segments into `mpss_buf` (`mpss_phys`, default `0x8680_0000`), trigger
/// `RMB_CMD_LOAD_READY`, and wait for `RMB_MBA_STATUS == RMB_MBA_AUTH_COMPLETE (4)`.
///
/// `load_segment(phdr_index, dst)` is called for each split `.bNN` segment whose bytes
/// are not embedded inside `mdt`; it must fill `dst` and return the byte count written.
pub fn q6v5_mpss_load<R, F>(
    regs: &mut R,
    mdata_phys: u32,
    mdata_buf: &mut [u8],
    mpss_phys: u32,
    mpss_buf: &mut [u8],
    mdt: &[u8],
    mut load_segment: F,
) -> Result<MpssLoadInfo, MssError>
where
    R: MssRegs,
    F: FnMut(usize, &mut [u8]) -> Result<usize, MssError>,
{
    let phdrs = parse_elf32_phdrs(mdt)?;

    // 1. Initialize RMB validator.
    regs.write_rmb(RMB_PMI_CODE_LENGTH_REG, 0);

    // 2. Stage metadata and ask MBA to authenticate the ELF header & hash table.
    let _mdata_len = stage_mdt_metadata(mdt, &phdrs, mdata_buf, &mut load_segment)?;
    regs.write_rmb(RMB_PMI_META_DATA_REG, mdata_phys);
    regs.write_rmb(RMB_MBA_COMMAND_REG, RMB_CMD_META_DATA_READY);

    match rmb_mba_wait(regs, RMB_MBA_META_DATA_AUTH_SUCCESS, METADATA_AUTH_TIMEOUT_MS) {
        Ok(s) if s as u32 == RMB_MBA_META_DATA_AUTH_SUCCESS => {}
        Ok(s) => return Err(MssError::MetadataAuthFailed(s)),
        Err(MssError::MbaTimeout) => return Err(MssError::MetadataAuthTimeout),
        Err(e) => return Err(e),
    }

    // 3. Scan loadable segments to determine relocation & address bounds.
    let mut relocate = false;
    let mut min_addr = u32::MAX;
    let mut max_addr = 0u32;
    let mut any_loadable = false;
    for phdr in &phdrs {
        if !phdr.is_loadable() {
            continue;
        }
        any_loadable = true;
        if phdr.is_relocatable() {
            relocate = true;
        }
        if phdr.p_paddr < min_addr {
            min_addr = phdr.p_paddr;
        }
        let end = phdr.p_paddr.checked_add(phdr.p_memsz).ok_or(MssError::SegmentOutOfRange)?;
        let aligned_end = (end.checked_add(0xfff).ok_or(MssError::SegmentOutOfRange)?) & !0xfff;
        if aligned_end > max_addr {
            max_addr = aligned_end;
        }
    }
    if !any_loadable || max_addr < min_addr {
        return Err(MssError::InvalidElf);
    }

    // 4. SDM429W (`qcom,pil-mss-memsetup`): inform TZ of MPSS DDR bounds before loading.
    regs.pas_mem_setup(u64::from(mpss_phys), mpss_buf.len() as u64)
        .map_err(|()| MssError::PasMemSetupFailed)?;

    let mpss_reloc = if relocate { min_addr } else { mpss_phys };
    let boot_addr = if relocate { mpss_phys } else { min_addr };

    // 5. Stream MODEM.B* segments into Normal-NC `mpss_buf` and advance RMB_PMI_CODE_LENGTH.
    let mut total_size: u32 = 0;
    let mut segments_loaded = 0usize;
    for phdr in &phdrs {
        if !phdr.is_loadable() {
            continue;
        }
        if phdr.p_filesz > phdr.p_memsz {
            return Err(MssError::SegmentOutOfRange);
        }
        let offset = phdr
            .p_paddr
            .checked_sub(mpss_reloc)
            .ok_or(MssError::SegmentOutOfRange)? as usize;
        let memsz = phdr.p_memsz as usize;
        let filesz = phdr.p_filesz as usize;
        let seg_end = offset.checked_add(memsz).ok_or(MssError::SegmentOutOfRange)?;
        if seg_end > mpss_buf.len() {
            return Err(MssError::SegmentOutOfRange);
        }

        if filesz > 0 {
            let p_off = phdr.p_offset as usize;
            if p_off < mdt.len() {
                let src_end = p_off.checked_add(filesz).ok_or(MssError::InvalidElf)?;
                if src_end > mdt.len() {
                    return Err(MssError::InvalidElf);
                }
                volatile_copy(&mut mpss_buf[offset..offset + filesz], &mdt[p_off..src_end]);
            } else {
                let mut staging = alloc::vec![0u8; filesz];
                let got = load_segment(phdr.index, &mut staging)?;
                if got != filesz {
                    return Err(MssError::SegmentLoadFailed(phdr.index));
                }
                volatile_copy(&mut mpss_buf[offset..offset + filesz], &staging);
            }
        }
        if memsz > filesz {
            volatile_zero(&mut mpss_buf[offset + filesz..offset + memsz]);
        }

        total_size = total_size
            .checked_add(phdr.p_memsz)
            .ok_or(MssError::SegmentOutOfRange)?;
        segments_loaded += 1;

        if regs.read_rmb(RMB_PMI_CODE_LENGTH_REG) == 0 {
            regs.write_rmb(RMB_PMI_CODE_START_REG, boot_addr);
            regs.write_rmb(RMB_MBA_COMMAND_REG, RMB_CMD_LOAD_READY);
        }
        regs.write_rmb(RMB_PMI_CODE_LENGTH_REG, total_size);

        let status = regs.read_rmb(RMB_MBA_STATUS_REG) as i32;
        if status < 0 {
            return Err(MssError::MpssAuthFailed(status));
        }
    }

    // 6. Wait for MBA to finish authenticating and booting MPSS (`RMB_MBA_STATUS == 4`).
    match rmb_mba_wait(regs, RMB_MBA_AUTH_COMPLETE, MPSS_AUTH_TIMEOUT_MS) {
        Ok(s) if s as u32 == RMB_MBA_AUTH_COMPLETE => Ok(MpssLoadInfo {
            boot_addr,
            reloc_base: mpss_reloc,
            relocated: relocate,
            segments_loaded,
            total_memsz: total_size,
        }),
        Ok(s) => Err(MssError::MpssAuthFailed(s)),
        Err(MssError::MbaTimeout) => Err(MssError::MpssAuthTimeout),
        Err(e) => Err(e),
    }
}

/// Complete SDM429W MSS start sequence (`q6v5_mba_load` -> `q6v5_mpss_load`).
/// Halts AXI ports and asserts `GCC_MSS_RESTART` if MPSS loading fails after MBA boot.
#[allow(clippy::too_many_arguments)]
pub fn q6v5_start<R, F>(
    regs: &mut R,
    mba_phys: u32,
    mba_buf: &mut [u8],
    mba_image: &[u8],
    mdata_phys: u32,
    mdata_buf: &mut [u8],
    mpss_phys: u32,
    mpss_buf: &mut [u8],
    mdt: &[u8],
    load_segment: F,
) -> Result<MpssLoadInfo, MssError>
where
    R: MssRegs,
    F: FnMut(usize, &mut [u8]) -> Result<usize, MssError>,
{
    let _mba_status = q6v5_mba_load(regs, mba_phys, mba_buf, mba_image)?;
    match q6v5_mpss_load(regs, mdata_phys, mdata_buf, mpss_phys, mpss_buf, mdt, load_segment) {
        Ok(info) => Ok(info),
        Err(err) => {
            let _ = q6v5_stop(regs);
            Err(err)
        }
    }
}

/// Clean SDM429W MSS shutdown (`q6v5_halt_axi_ports` + `GCC_MSS_RESTART` assert).
/// Safe to call before restart or driver reload to quiesce all modem DMA ports.
pub fn q6v5_stop<R: MssRegs>(regs: &mut R) -> AxiHaltReport {
    let report = q6v5_halt_axi_ports(regs);
    q6v5_reset_assert(regs);
    report
}

// ---------------------------------------------------------------------------
// RPM-over-SMD PM660 SMPS voltage-level / corner request packet builders
// ---------------------------------------------------------------------------

/// Build a 40-byte Qualcomm RPM-over-SMD `smpa` voltage-level (`vlvl`) request packet.
///
/// Used on Fossil Gen 6 (`hoki`, SDM429W) for MSS rails declared in `sda429-hoki.dts`:
/// - `pm660_s6_level`: `rsc_id = 6` (`vdd_mss-uV = <0x180>`)
/// - `pm660_s1_level`: `rsc_id = 1` (`vdd_cx-voltage = <0x180>`)
/// - `pm660_s2_level`: `rsc_id = 2` (`vdd_mx-uV = <0x180>`)
///
/// Pass `level = 0` (`RPM_VOLTAGE_LEVEL_OFF`) to release the vote.
pub fn build_rpm_smps_level_packet(msg_id: u32, rsc_id: u32, level: u32) -> [u8; 40] {
    build_rpm_smps_kvp_packet(msg_id, rsc_id, b"vlvl", level)
}

/// Build a 40-byte Qualcomm RPM-over-SMD `smpa` voltage-corner (`corn`) request packet.
pub fn build_rpm_smps_corner_packet(msg_id: u32, rsc_id: u32, corner: u32) -> [u8; 40] {
    build_rpm_smps_kvp_packet(msg_id, rsc_id, b"corn", corner)
}

fn build_rpm_smps_kvp_packet(msg_id: u32, rsc_id: u32, key: &[u8; 4], value: u32) -> [u8; 40] {
    let mut pkt = [0u8; 40];
    pkt[0..4].copy_from_slice(b"req\0");
    pkt[4..8].copy_from_slice(&32u32.to_le_bytes());
    pkt[8..12].copy_from_slice(&msg_id.to_le_bytes());
    pkt[12..16].copy_from_slice(&0u32.to_le_bytes()); // RPM_ACTIVE_SET
    pkt[16..20].copy_from_slice(b"smpa");
    pkt[20..24].copy_from_slice(&rsc_id.to_le_bytes());
    pkt[24..28].copy_from_slice(&12u32.to_le_bytes());
    pkt[28..32].copy_from_slice(key);
    pkt[32..36].copy_from_slice(&4u32.to_le_bytes());
    pkt[36..40].copy_from_slice(&value.to_le_bytes());
    pkt
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    struct FakeMssRegs {
        qdsp6_reset: u32,
        qdsp6_gfmux: u32,
        qdsp6_pwr_ctl: u32,
        qdsp6_xo_cbcr: u32,
        qdsp6_mem_pwr_ctl: u32,
        qdsp6_strap_acc: u32,
        mem_pwr_writes: Vec<u32>,

        rmb_mba_image: u32,
        rmb_pbl_status: u32,
        rmb_mba_command: u32,
        rmb_mba_status: u32,
        rmb_pmi_meta_data: u32,
        rmb_pmi_code_start: u32,
        rmb_pmi_code_length: u32,
        rmb_mba_status_after_load: u32,

        halt_q6: [u32; 3],
        halt_modem: [u32; 3],
        halt_nc: [u32; 3],
        restart: u32,

        pas_calls: Vec<(u64, u64)>,
        pas_fail: bool,
        sleeps_ms: u32,
        delays_us: u32,
        expected_code_len: u32,
    }

    impl FakeMssRegs {
        fn new(expected_code_len: u32) -> Self {
            Self {
                qdsp6_reset: 0,
                qdsp6_gfmux: 0,
                qdsp6_pwr_ctl: Q6SS_CLAMP_IO | QDSP6V56_CLAMP_WL | QDSP6V56_CLAMP_QMC_MEM,
                qdsp6_xo_cbcr: Q6SS_CBCR_CLKOFF,
                qdsp6_mem_pwr_ctl: 0,
                qdsp6_strap_acc: 0,
                mem_pwr_writes: Vec::new(),

                rmb_mba_image: 0,
                rmb_pbl_status: 0,
                rmb_mba_command: 0,
                rmb_mba_status: 0,
                rmb_pmi_meta_data: 0,
                rmb_pmi_code_start: 0,
                rmb_pmi_code_length: 0,
                rmb_mba_status_after_load: RMB_MBA_AUTH_COMPLETE,

                halt_q6: [0, 0, 0],
                halt_modem: [0, 0, 0],
                halt_nc: [0, 0, 0],
                restart: 1,

                pas_calls: Vec::new(),
                pas_fail: false,
                sleeps_ms: 0,
                delays_us: 0,
                expected_code_len,
            }
        }
    }

    impl MssRegs for FakeMssRegs {
        fn read_qdsp6(&self, off: usize) -> u32 {
            match off {
                QDSP6SS_RESET_REG => self.qdsp6_reset,
                QDSP6SS_GFMUX_CTL_REG => self.qdsp6_gfmux,
                QDSP6SS_PWR_CTL_REG => self.qdsp6_pwr_ctl,
                QDSP6SS_XO_CBCR_REG => self.qdsp6_xo_cbcr,
                QDSP6SS_MEM_PWR_CTL_REG => self.qdsp6_mem_pwr_ctl,
                QDSP6SS_STRAP_ACC_REG => self.qdsp6_strap_acc,
                _ => 0,
            }
        }

        fn write_qdsp6(&mut self, off: usize, val: u32) {
            match off {
                QDSP6SS_RESET_REG => {
                    self.qdsp6_reset = val;
                    // Once core clock is enabled and STOP_CORE + CORE_ARES are cleared, PBL & MBA boot.
                    if (val & (Q6SS_STOP_CORE | Q6SS_CORE_ARES)) == 0
                        && (self.qdsp6_gfmux & Q6SS_CLK_ENABLE) != 0
                        && self.restart == 0
                        && self.rmb_mba_image != 0
                    {
                        self.rmb_pbl_status = RMB_PBL_SUCCESS;
                        self.rmb_mba_status = RMB_MBA_XPU_UNLOCKED;
                    }
                }
                QDSP6SS_GFMUX_CTL_REG => self.qdsp6_gfmux = val,
                QDSP6SS_PWR_CTL_REG => self.qdsp6_pwr_ctl = val,
                QDSP6SS_XO_CBCR_REG => {
                    self.qdsp6_xo_cbcr = if (val & Q6SS_CBCR_CLKEN) != 0 {
                        val & !Q6SS_CBCR_CLKOFF
                    } else {
                        val | Q6SS_CBCR_CLKOFF
                    };
                }
                QDSP6SS_MEM_PWR_CTL_REG => {
                    self.qdsp6_mem_pwr_ctl = val;
                    self.mem_pwr_writes.push(val);
                }
                QDSP6SS_STRAP_ACC_REG => self.qdsp6_strap_acc = val,
                _ => {}
            }
        }

        fn read_rmb(&self, off: usize) -> u32 {
            match off {
                RMB_MBA_IMAGE_REG => self.rmb_mba_image,
                RMB_PBL_STATUS_REG => self.rmb_pbl_status,
                RMB_MBA_COMMAND_REG => self.rmb_mba_command,
                RMB_MBA_STATUS_REG => self.rmb_mba_status,
                RMB_PMI_META_DATA_REG => self.rmb_pmi_meta_data,
                RMB_PMI_CODE_START_REG => self.rmb_pmi_code_start,
                RMB_PMI_CODE_LENGTH_REG => self.rmb_pmi_code_length,
                _ => 0,
            }
        }

        fn write_rmb(&mut self, off: usize, val: u32) {
            match off {
                RMB_MBA_IMAGE_REG => self.rmb_mba_image = val,
                RMB_MBA_COMMAND_REG => {
                    self.rmb_mba_command = val;
                    if val == RMB_CMD_META_DATA_READY && self.rmb_pmi_meta_data != 0 {
                        self.rmb_mba_status = RMB_MBA_META_DATA_AUTH_SUCCESS;
                    }
                }
                RMB_PMI_META_DATA_REG => self.rmb_pmi_meta_data = val,
                RMB_PMI_CODE_START_REG => self.rmb_pmi_code_start = val,
                RMB_PMI_CODE_LENGTH_REG => {
                    self.rmb_pmi_code_length = val;
                    if self.rmb_mba_command == RMB_CMD_LOAD_READY
                        && val >= self.expected_code_len
                        && self.expected_code_len > 0
                    {
                        self.rmb_mba_status = self.rmb_mba_status_after_load;
                    }
                }
                _ => {}
            }
        }

        fn read_halt_q6(&self, off: usize) -> u32 {
            self.halt_q6[off / 4]
        }
        fn write_halt_q6(&mut self, off: usize, val: u32) {
            self.halt_q6[off / 4] = val;
            if off == AXI_HALTREQ_REG && val == 1 {
                self.halt_q6[AXI_HALTACK_REG / 4] = 1;
                self.halt_q6[AXI_IDLE_REG / 4] = 1;
            }
        }

        fn read_halt_modem(&self, off: usize) -> u32 {
            self.halt_modem[off / 4]
        }
        fn write_halt_modem(&mut self, off: usize, val: u32) {
            self.halt_modem[off / 4] = val;
            if off == AXI_HALTREQ_REG && val == 1 {
                self.halt_modem[AXI_HALTACK_REG / 4] = 1;
                self.halt_modem[AXI_IDLE_REG / 4] = 1;
            }
        }

        fn read_halt_nc(&self, off: usize) -> u32 {
            self.halt_nc[off / 4]
        }
        fn write_halt_nc(&mut self, off: usize, val: u32) {
            self.halt_nc[off / 4] = val;
            if off == AXI_HALTREQ_REG && val == 1 {
                self.halt_nc[AXI_HALTACK_REG / 4] = 1;
                self.halt_nc[AXI_IDLE_REG / 4] = 1;
            }
        }

        fn read_restart(&self) -> u32 {
            self.restart
        }
        fn write_restart(&mut self, val: u32) {
            self.restart = val;
        }

        fn sleep_ms(&mut self, ms: u32) {
            self.sleeps_ms = self.sleeps_ms.saturating_add(ms);
        }

        fn pas_mem_setup(&mut self, phys: u64, size: u64) -> Result<(), ()> {
            self.pas_calls.push((phys, size));
            if self.pas_fail { Err(()) } else { Ok(()) }
        }

        fn delay_us(&mut self, us: u32) {
            self.delays_us = self.delays_us.saturating_add(us);
        }
    }

    fn build_fake_split_mdt() -> Vec<u8> {
        // 4 program headers:
        // [0] NULL header segment (filesz = 52 + 4*32 = 180)
        // [1] HASH segment (filesz = 64)
        // [2] PT_LOAD relocatable segment (paddr=0x8680_0000, filesz=16, memsz=32) -> .b02
        // [3] PT_LOAD relocatable segment (paddr=0x8680_1000, filesz=8, memsz=16)  -> .b03
        let hdr_size = 52 + 4 * 32;
        let hash_size = 64;
        let mut mdt = vec![0u8; hdr_size + hash_size];
        mdt[0..4].copy_from_slice(&ELF_MAGIC);
        mdt[4] = ELFCLASS32;
        mdt[5] = ELFDATA2LSB;
        mdt[6] = 1;
        mdt[20..24].copy_from_slice(&1u32.to_le_bytes()); // e_version
        mdt[28..32].copy_from_slice(&52u32.to_le_bytes()); // e_phoff
        mdt[40..42].copy_from_slice(&52u16.to_le_bytes()); // e_ehsize
        mdt[42..44].copy_from_slice(&32u16.to_le_bytes()); // e_phentsize
        mdt[44..46].copy_from_slice(&4u16.to_le_bytes()); // e_phnum

        let write_phdr = |buf: &mut [u8], idx: usize, ty: u32, off: u32, paddr: u32, fsz: u32, msz: u32, flg: u32| {
            let at = 52 + idx * 32;
            buf[at..at + 4].copy_from_slice(&ty.to_le_bytes());
            buf[at + 4..at + 8].copy_from_slice(&off.to_le_bytes());
            buf[at + 8..at + 12].copy_from_slice(&paddr.to_le_bytes());
            buf[at + 12..at + 16].copy_from_slice(&paddr.to_le_bytes());
            buf[at + 16..at + 20].copy_from_slice(&fsz.to_le_bytes());
            buf[at + 20..at + 24].copy_from_slice(&msz.to_le_bytes());
            buf[at + 24..at + 28].copy_from_slice(&flg.to_le_bytes());
            buf[at + 28..at + 32].copy_from_slice(&0x1000u32.to_le_bytes());
        };

        write_phdr(&mut mdt, 0, 0, 0, 0, hdr_size as u32, 0, 0);
        write_phdr(&mut mdt, 1, 0, 0x1000, 0, hash_size as u32, hash_size as u32, QCOM_MDT_TYPE_HASH);
        write_phdr(
            &mut mdt,
            2,
            PT_LOAD,
            0x2000,
            MODEM_REGION_PHYS,
            16,
            32,
            QCOM_MDT_RELOCATABLE,
        );
        write_phdr(
            &mut mdt,
            3,
            PT_LOAD,
            0x3000,
            MODEM_REGION_PHYS + 0x1000,
            8,
            16,
            QCOM_MDT_RELOCATABLE,
        );
        // Hash payload bytes at end of `.mdt`
        mdt[hdr_size..hdr_size + hash_size].fill(0x5a);
        mdt
    }

    #[test]
    fn full_mba_mpss_and_shutdown_state_machine() {
        let mdt = build_fake_split_mdt();
        let mut regs = FakeMssRegs::new(32 + 16);

        let mba_image = [0xdeu8; 64];
        let mut mba_buf = vec![0u8; 4096];
        let mut mdata_buf = vec![0u8; 4096];
        let mut mpss_buf = vec![0xffu8; 0x2000];

        let info = q6v5_start(
            &mut regs,
            0x85b0_0000,
            &mut mba_buf,
            &mba_image,
            0x85c0_0000,
            &mut mdata_buf,
            MODEM_REGION_PHYS,
            &mut mpss_buf,
            &mdt,
            |seg_idx, dst| match seg_idx {
                2 => {
                    dst.fill(0x22);
                    Ok(dst.len())
                }
                3 => {
                    dst.fill(0x33);
                    Ok(dst.len())
                }
                _ => Err(MssError::SegmentLoadFailed(seg_idx)),
            },
        )
        .expect("full MSS boot should succeed");

        // Verify QDSP6SS v5.6 register sequence
        assert_eq!(regs.qdsp6_strap_acc, QDSP6SS_ACC_OVERRIDE_SDM429W);
        assert_eq!(regs.qdsp6_mem_pwr_ctl, (1 << 20) - 1);
        assert_eq!(regs.mem_pwr_writes.len(), 20);
        // Verify inrush-current bit order: bit 19 first, ..., bit 6 (14th write), then bit 0..5.
        assert_eq!(regs.mem_pwr_writes[0], 1 << 19);
        assert_eq!(regs.mem_pwr_writes[13], 0x000f_ffc0);
        assert_eq!(regs.mem_pwr_writes[14], 0x000f_ffc1);
        assert_eq!(regs.mem_pwr_writes[19], 0x000f_ffff);

        assert_eq!(
            regs.qdsp6_pwr_ctl & (Q6SS_CLAMP_IO | QDSP6V56_CLAMP_WL | QDSP6V56_CLAMP_QMC_MEM),
            0
        );
        assert_ne!(regs.qdsp6_pwr_ctl & QDSP6V56_BHS_ON, 0);
        assert_ne!(regs.qdsp6_pwr_ctl & QDSP6V56_LDO_BYP, 0);
        assert_ne!(regs.qdsp6_gfmux & Q6SS_CLK_ENABLE, 0);
        assert_eq!(regs.qdsp6_reset & (Q6SS_STOP_CORE | Q6SS_CORE_ARES), 0);
        assert_eq!(regs.restart, 0);

        // Verify MBA/metadata/MPSS buffers and PAS mem setup
        assert_eq!(&mba_buf[..64], &mba_image);
        assert_eq!(&mdata_buf[..mdt.len()], &mdt[..]);
        assert_eq!(regs.pas_calls, vec![(u64::from(MODEM_REGION_PHYS), 0x2000)]);
        assert_eq!(&mpss_buf[0..16], &[0x22; 16]);
        assert_eq!(&mpss_buf[16..32], &[0x00; 16]); // BSS zero-filled
        assert_eq!(&mpss_buf[0x1000..0x1008], &[0x33; 8]);
        assert_eq!(&mpss_buf[0x1008..0x1010], &[0x00; 8]); // BSS zero-filled

        assert_eq!(regs.rmb_mba_image, 0x85b0_0000);
        assert_eq!(regs.rmb_pmi_meta_data, 0x85c0_0000);
        assert_eq!(regs.rmb_pmi_code_start, MODEM_REGION_PHYS);
        assert_eq!(regs.rmb_pmi_code_length, 48);
        assert_eq!(regs.rmb_mba_command, RMB_CMD_LOAD_READY);
        assert_eq!(regs.rmb_mba_status, RMB_MBA_AUTH_COMPLETE);

        assert_eq!(info.boot_addr, MODEM_REGION_PHYS);
        assert_eq!(info.segments_loaded, 2);
        assert_eq!(info.total_memsz, 48);
        assert!(info.relocated);

        // Verify clean shutdown halts all 3 AXI ports and asserts GCC_MSS_RESTART
        let halt = q6v5_stop(&mut regs);
        assert!(halt.all_idle());
        assert_eq!(regs.halt_q6[AXI_HALTREQ_REG / 4], 0);
        assert_eq!(regs.halt_modem[AXI_HALTREQ_REG / 4], 0);
        assert_eq!(regs.halt_nc[AXI_HALTREQ_REG / 4], 0);
        assert_eq!(regs.restart, 1);
    }

    #[test]
    fn mpss_failure_halts_axi_and_asserts_reset() {
        let mdt = build_fake_split_mdt();
        let mut regs = FakeMssRegs::new(48);
        regs.rmb_mba_status_after_load = (-19i32) as u32;

        let mut mba_buf = vec![0u8; 4096];
        let mut mdata_buf = vec![0u8; 4096];
        let mut mpss_buf = vec![0u8; 0x2000];

        let err = q6v5_start(
            &mut regs,
            0x85b0_0000,
            &mut mba_buf,
            &[0xaa; 32],
            0x85c0_0000,
            &mut mdata_buf,
            MODEM_REGION_PHYS,
            &mut mpss_buf,
            &mdt,
            |_, dst| {
                dst.fill(1);
                Ok(dst.len())
            },
        )
        .unwrap_err();

        assert_eq!(err, MssError::MpssAuthFailed(-19));
        assert_eq!(regs.restart, 1);
        assert_eq!(regs.halt_q6[AXI_IDLE_REG / 4], 1);
        assert_eq!(regs.halt_modem[AXI_IDLE_REG / 4], 1);
        assert_eq!(regs.halt_nc[AXI_IDLE_REG / 4], 1);
    }

    #[test]
    fn rpm_smps_level_and_corner_packets_match_smd_wire_format() {
        let pkt = build_rpm_smps_level_packet(7, RPM_SMPA_MSS_ID, RPM_VOLTAGE_LEVEL_TURBO);
        assert_eq!(&pkt[0..4], b"req\0");
        assert_eq!(u32::from_le_bytes(pkt[4..8].try_into().unwrap()), 32);
        assert_eq!(u32::from_le_bytes(pkt[8..12].try_into().unwrap()), 7);
        assert_eq!(u32::from_le_bytes(pkt[12..16].try_into().unwrap()), 0);
        assert_eq!(&pkt[16..20], b"smpa");
        assert_eq!(u32::from_le_bytes(pkt[20..24].try_into().unwrap()), 6);
        assert_eq!(u32::from_le_bytes(pkt[24..28].try_into().unwrap()), 12);
        assert_eq!(&pkt[28..32], b"vlvl");
        assert_eq!(u32::from_le_bytes(pkt[32..36].try_into().unwrap()), 4);
        assert_eq!(u32::from_le_bytes(pkt[36..40].try_into().unwrap()), 0x180);

        let corn = build_rpm_smps_corner_packet(8, RPM_SMPA_CX_ID, RPM_VOLTAGE_LEVEL_TURBO);
        assert_eq!(&corn[16..20], b"smpa");
        assert_eq!(u32::from_le_bytes(corn[20..24].try_into().unwrap()), 1);
        assert_eq!(&corn[28..32], b"corn");
        assert_eq!(u32::from_le_bytes(corn[36..40].try_into().unwrap()), 0x180);
    }
}
