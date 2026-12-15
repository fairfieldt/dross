// SPDX-License-Identifier: GPL-2.0-only
//! Fossil Gen 6 (hoki, Qualcomm SDM429W / Snapdragon Wear 4100+) board support:
//! - Early MDP5 continuous-splash handoff (convert active pipe to XRGB8888 + enable command-mode autorefresh).
//! - PM660 SPMI v2 reboot-to-bootloader reason + IMEM cookie + PS_HOLD reset fallback.
//! - Scoped MMIO and IRQ capabilities delegated to userspace watch drivers (PMIC/RTC/FG/haptics, buttons, I2C touch, USB).
use alloc::{format, string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use dross_abi::{Error, io, rights};

use crate::{
    memory::Memory,
    object::{Entry, Object},
    resource::{Kind, Resource},
};

static IS_HOKI: AtomicBool = AtomicBool::new(false);
static RAMOOPS_VA: AtomicU64 = AtomicU64::new(0);
static RAMOOPS_LEN: AtomicUsize = AtomicUsize::new(0);

// Persistent ramoops console region discovered from lk2nd (`oem ramoops regions`):
// 256 KiB at 0xbffc_0000 using Linux `persistent_ram_buffer` header (sig=0x43474244, start, size).
const RAMOOPS_PHYS: u64 = 0xbffc_0000;
const RAMOOPS_SIZE: u64 = 0x0004_0000;
const RAMOOPS_VA_BASE: u64 = 0xffff_fff2_0000_0000;
const RAMOOPS_SIG: u32 = 0x4347_4244; // "DBGC"
const RAMOOPS_HEADER: usize = 12;
const RAMOOPS_CAP: usize = (RAMOOPS_SIZE as usize) - RAMOOPS_HEADER;

const MDP_BASE: u64 = 0x01a0_0000;
const MDP_SIZE: u64 = 0x0008_0000;
const MDP_HW_REV: u64 = 0x01000;
const MDP_CTL0_FLUSH: u64 = 0x02018;
const MDP_CTL0_START: u64 = 0x0201c;
const MDP_PP0_NEW: u64 = 0x71000;
const MDP_PP0_OLD: u64 = 0x12d00;
const PP_SYNC_CONFIG_VSYNC: u64 = 0x004;
const PP_AUTOREFRESH_CONFIG: u64 = 0x030;

// (pipe offset from MDP_BASE, CTL_FLUSH bit)
const MDP_PIPES: [(u64, u32); 3] = [
    (0x05000, 1 << 0),  // VIG_0
    (0x15000, 1 << 3),  // RGB_0
    (0x25000, 1 << 11), // DMA_0
];
const PIPE_SRC0_ADDR: u64 = 0x14;
const PIPE_SRC_YSTRIDE: u64 = 0x24;
const PIPE_SRC_FORMAT: u64 = 0x30;
const PIPE_SRC_UNPACK_PATTERN: u64 = 0x34;

// MDP5 XRGB8888 (B, G, R, X in little-endian memory -> PixelFormat::Bgr) matching lk2nd cont-splash/pipe.c.
const SSPP_SRC_FORMAT_XRGB8888: u32 =
    (3 << 9) | (3 << 6) | (3 << 4) | (3 << 2) | 3 | (1 << 17) | (3 << 12);
const SSPP_SRC_UNPACK_XRGB: u32 = (3 << 24) | (2 << 16) | (0 << 8) | 1;

// SPMI PMIC Arbiter v2/v3 (SDM429W)
const SPMI_CORE: u64 = 0x0200_f000;
const SPMI_CORE_SIZE: u64 = 0x1000;
const SPMI_CHNLS: u64 = 0x0240_0000;
const SPMI_CHNLS_SIZE: u64 = 0x0080_0000;
const SPMI_OBSRVR: u64 = 0x02c0_0000;
const SPMI_OBSRVR_SIZE: u64 = 0x0080_0000;
const SPMI_CNFG: u64 = 0x0200_a000;
const SPMI_CNFG_SIZE: u64 = 0x3000;

const IMEM_RESTART_REASON: u64 = 0x0860_065c;
const RESTART_BOOTLOADER_COOKIE: u32 = 0x7766_5500;
const PSHOLD_ADDR: u64 = 0x004a_b000;

// TLMM (qcom,sdm429w-pinctrl) at 0x0100_0000, stride 0x1000 per GPIO.
const TLMM_BASE: u64 = 0x0100_0000;
// Physical buttons + touch + DMIC0 + Speaker (I2C2/QuatMI2S/TFA98xx) + NFC (PN544) + Blackghost (SPI3/RSB):
// I2C2 SDA=6, SCL=7; SPI3=8..11; QuatMI2S=12,13,94,95; I2C4=14,15; Top=35; BG-RSB=40; BG-IRQ=43;
// BG2AP=44,72; AP2BG=61,62; Touch=64,65; PA-RST=68, PA-INT=73; Aux=74; DMIC0=89,90;
// NFC eSE=93, VEN=125, IRQ=126, FWDL=130.
const WATCH_GPIOS: [u32; 26] = [
    6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 35, 40, 43, 44, 61, 62, 64, 65, 68, 72, 73, 74, 89, 90,
    93, 94,
];
const WATCH_GPIOS_EXT: [u32; 15] = [20, 21, 22, 23, 47, 57, 76, 77, 78, 79, 80, 95, 125, 126, 130];

// GCC (`qcom,gcc-sdm429w`) at 0x0180_0000 for BLSP1 QUP2/3/4, HS-USB, SDCC1, and Crypto (TZ PAS auth).
const GCC_BASE: u64 = 0x0180_0000;
const GCC_SIZE: u64 = 0x0008_0000;
const GCC_BLSP1_AHB_HALT: u64 = 0x01008;
const GCC_BLSP2_AHB_HALT: u64 = 0x0b008;
const GCC_BLSP2_UART2_CBCR: u64 = 0x0d02c;
const GCC_BLSP2_UART2_CMD_RCGR: u64 = 0x0d034;
const GCC_BLSP2_UART2_CFG_RCGR: u64 = 0x0d038;
const GCC_BOOT_ROM_AHB_HALT: u64 = 0x1300c;
const GCC_MSS_CFG_AHB_CBCR: u64 = 0x49000;
const GCC_MSS_Q6_BIMC_AXI_CBCR: u64 = 0x49004;
const GCC_BLSP1_QUP2_I2C_CMD_RCGR: u64 = 0x03000;
const GCC_BLSP1_QUP2_I2C_CFG_RCGR: u64 = 0x03004;
const GCC_BLSP1_QUP2_I2C_CBCR: u64 = 0x03010;
const GCC_BLSP1_QUP3_SPI_CBCR: u64 = 0x0401c;
const GCC_BLSP1_QUP3_SPI_CMD_RCGR: u64 = 0x04024;
const GCC_BLSP1_QUP3_SPI_CFG_RCGR: u64 = 0x04028;
const GCC_BLSP1_QUP4_I2C_CMD_RCGR: u64 = 0x05000;
const GCC_BLSP1_QUP4_I2C_CFG_RCGR: u64 = 0x05004;
const GCC_BLSP1_QUP4_I2C_CBCR: u64 = 0x05020;
const GCC_CRYPTO_CMD_RCGR: u64 = 0x16004;
const GCC_CRYPTO_CFG_RCGR: u64 = 0x16008;
const GCC_CRYPTO_CBCR: u64 = 0x1601c;
const GCC_CRYPTO_AXI_CBCR: u64 = 0x16020;
const GCC_CRYPTO_AHB_CBCR: u64 = 0x16024;
const GCC_APCS_CLOCK_BRANCH_ENA_VOTE: u64 = 0x45004;
const GCC_CRYPTO_VOTE_BITS: u32 = (1 << 0) | (1 << 1) | (1 << 2);
const GCC_BLSP1_AHB_VOTE_BIT: u32 = 1 << 10;
const GCC_BLSP2_AHB_VOTE_BIT: u32 = 1 << 20;
const GCC_BOOT_ROM_AHB_VOTE_BIT: u32 = 1 << 7;
const GCC_USB_HS_SYSTEM_CBCR: u64 = 0x41004;
const GCC_USB_HS_AHB_CBCR: u64 = 0x41008;
const GCC_USB_HS_SYSTEM_CMD_RCGR: u64 = 0x41010;
const GCC_USB_HS_SYSTEM_CFG_RCGR: u64 = 0x41014;
// gpll0 (src=1) / 6 -> 133.33 MHz, matching lk2nd msm8952-clock.c F(133330000, gpll0, 6, 0, 0).
const GCC_USB_HS_SYSTEM_CFG_GPLL0_DIV6: u32 = (1 << 8) | 11;
const GCC_SDCC1_APPS_CMD_RCGR: u64 = 0x42004;
const GCC_SDCC1_APPS_CFG_RCGR: u64 = 0x42008;
const GCC_SDCC1_APPS_CBCR: u64 = 0x42018;
const GCC_SDCC1_AHB_CBCR: u64 = 0x4201c;
const GCC_CBCR_CLK_ENABLE: u32 = 1 << 0;
const GCC_CBCR_CLK_OFF: u32 = 1 << 31;

// BLSP QUPv2 I2C buses (all 8 instances so userspace can probe touch/sensors cleanly).
// (name, base, GIC SPI number -> INTID = 32 + spi)
const I2C_BUSES: [(&str, u64, u32); 8] = [
    ("hoki-i2c1", 0x078b_5000, 95),
    ("hoki-i2c2", 0x078b_6000, 96),
    ("hoki-i2c3", 0x078b_7000, 97),
    ("hoki-i2c4", 0x078b_8000, 98),
    ("hoki-i2c5", 0x07af_5000, 299),
    ("hoki-i2c6", 0x07af_6000, 300),
    ("hoki-i2c7", 0x07af_7000, 301),
    ("hoki-i2c8", 0x07af_8000, 302),
];

const USB_CORE_BASE: u64 = 0x078d_b000;
const USB_PHY_BASE: u64 = 0x0006_c000;
const USB_CORE_SPI: u32 = 134;
// Reserved `no-map` 64 KiB DMA buffer in watch/hoki.dts for ChipIdea CI13XXX QH/TD/EP0 buffers.
const USB_DMA_PHYS: u64 = 0xbff7_0000;
const USB_DMA_SIZE: u64 = 0x0001_0000;

const DSI0_BASE: u64 = 0x01a9_4000;

// eMMC SDHC1 (`sdhc@7824900`), SMEM (`0x8630_0000`), APCS IPC (`0x0b01_1008`),
// ADSP firmware (`0x8860_0000`), Audio DMA (`0xbff3_0000`), Digital Codec (`0x0c0f_0000`).
const SDHC1_BASE: u64 = 0x0782_4000;
const SDHC1_SIZE: u64 = 0x2000;
const SDCC1_CLK_BASE: u64 = 0x0184_2000;
const APCS_IPC_PAGE: u64 = 0x0b01_1000;
const LPASS_MUX_BASE: u64 = 0x0c05_1000;
const DIG_CODEC_BASE: u64 = 0x0c0f_0000;
const SLIMBUS_BASE: u64 = 0x0c14_0000;
const SLIMBUS_SIZE: u64 = 0x0002_c000;
const PRONTO_PMU_BASE: u64 = 0x0a21_b000;
const PRONTO_PMU_SIZE: u64 = 0x3000;
const WCNSS_MMIO_BASE: u64 = 0x0a00_0000;
const WCNSS_MMIO_SIZE: u64 = 0x0028_0000;
const WLAN_TX_SPI: u32 = 145;
const WLAN_RX_SPI: u32 = 146;
const UART6_BASE: u64 = 0x07af_0000;
const UART6_CLK_BASE: u64 = 0x0180_d000;
const UART6_SPI: u32 = 307;
const MSS_Q6_BASE: u64 = 0x0408_0000;
const MSS_RMB_BASE: u64 = 0x0402_0000;
const MSS_HALT_BASE: u64 = 0x0194_f000;
const MSS_HALT_SIZE: u64 = 0x3000;
const MSS_RST_BASE: u64 = 0x0187_1000;
const RPM_MSG_BASE: u64 = 0x0006_0000;
const RPM_MSG_SIZE: u64 = 0x8000;
const SMEM_PHYS: u64 = 0x8630_0000;
const SMEM_SIZE: u64 = 0x0010_0000;
const MODEM_FW_PHYS: u64 = 0x8680_0000;
const MODEM_FW_SIZE: u64 = 0x01f0_0000;
const ADSP_FW_PHYS: u64 = 0x8870_0000;
const ADSP_FW_SIZE: u64 = 0x0200_0000;
const WCNSS_FW_PHYS: u64 = 0x8b00_0000;
const WCNSS_FW_SIZE: u64 = 0x0090_0000;
const RMTFS_BUF_PHYS: u64 = 0xbfb0_0000;
const RMTFS_BUF_SIZE: u64 = 0x0020_0000;
const MBA_FW_PHYS: u64 = 0xbfd0_0000;
const MBA_FW_SIZE: u64 = 0x0010_0000;
const WLAN_DMA_PHYS: u64 = 0xbfe0_0000;
const WLAN_DMA_SIZE: u64 = 0x0010_0000;
const DSI_DMA_PHYS: u64 = 0xbff2_0000;
const DSI_DMA_SIZE: u64 = 0x0001_0000;
const AUDIO_DMA_PHYS: u64 = 0xbff3_0000;
const AUDIO_DMA_SIZE: u64 = 0x0004_0000;

/// Scoped `Kind::SecureFirmware` resource ID for Fossil Gen 6 TZ PAS (ADSP=1, Modem=5, WCNSS=6).
pub const HOKI_ADSP_PAS_SCOPE: u64 = 0x484f_4b49;
const ADSP_PAS_ID: u64 = 1;
const MODEM_PAS_ID: u64 = 5;
const WCNSS_PAS_ID: u64 = 6;

pub fn is_hoki(fdt: &fdt::Fdt<'_>) -> bool {
    fdt.find_node("/").and_then(|n| n.compatible()).is_some_and(|c| {
        c.all().any(|s| matches!(s, "qcom,sdm429w" | "qcom,sdm429w-qrd" | "fossil,hoki"))
    })
}

pub fn active() -> bool {
    IS_HOKI.load(Ordering::Acquire)
}

/// Map the lk2nd persistent ramoops console (`0xbffc_0000`, 256 KiB, non-cached) as early as possible
/// in `a64_boot` so every kernel log line and early fault survives reboot (`fastboot oem ramoops console`).
pub fn init_ramoops(fdt: &fdt::Fdt<'_>, root_table: *mut u64, image_offset: u64) {
    if !is_hoki(fdt) {
        return;
    }
    IS_HOKI.store(true, Ordering::Release);
    let mapper = super::map::Mapper { offset: image_offset };
    let attrs = (1u64 << 10) | (2u64 << 2) | (1u64 << 53) | (1u64 << 54); // ACCESSED | ATTR_NONCACHED | PXN | UXN
    let ok = unsafe { mapper.map(root_table, RAMOOPS_VA_BASE, RAMOOPS_PHYS, RAMOOPS_SIZE, attrs) };
    if !ok {
        return;
    }
    unsafe {
        core::arch::asm!("dsb ishst", "isb");
        let hdr = RAMOOPS_VA_BASE as *mut u32;
        hdr.add(0).write_volatile(RAMOOPS_SIG);
        hdr.add(1).write_volatile(0); // start
        hdr.add(2).write_volatile(0); // size
    }
    RAMOOPS_LEN.store(0, Ordering::Release);
    RAMOOPS_VA.store(RAMOOPS_VA_BASE, Ordering::Release);
    ramoops_str("hoki: ramoops console online\n");
}

pub fn ramoops_put(b: u8) {
    let base = RAMOOPS_VA.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    let idx = RAMOOPS_LEN.fetch_add(1, Ordering::AcqRel);
    let pos = idx % RAMOOPS_CAP;
    let next_start = ((pos + 1) % RAMOOPS_CAP) as u32;
    let size = (idx + 1).min(RAMOOPS_CAP) as u32;
    unsafe {
        ((base + RAMOOPS_HEADER as u64) as *mut u8).add(pos).write_volatile(b);
        let hdr = base as *mut u32;
        hdr.add(1).write_volatile(next_start);
        hdr.add(2).write_volatile(size);
    }
}

pub fn ramoops_str(s: &str) {
    for b in s.bytes() {
        ramoops_put(b);
    }
}

/// Detect SDM429W/Hoki early and configure the live MDP5 continuous-splash pipe for XRGB8888 + autorefresh.
pub fn init_early(fdt: &fdt::Fdt<'_>, framebuffer: Option<&bootinfo::Framebuffer>) {
    if !is_hoki(fdt) {
        return;
    }
    IS_HOKI.store(true, Ordering::Release);
    let Some(fb) = framebuffer else {
        return;
    };
    let mdp = crate::mem::map_mmio(MDP_BASE, MDP_SIZE);
    let rev = io::read32(mdp + MDP_HW_REV);
    let mut active_pipe = None;
    for &(off, flush_bit) in &MDP_PIPES {
        let addr = io::read32(mdp + off + PIPE_SRC0_ADDR);
        if addr != 0 {
            active_pipe = Some((off, flush_bit, addr));
            break;
        }
    }
    if let Some((pipe_off, flush_bit, old_addr)) = active_pipe {
        // Switch the active continuous-splash pipe to 32-bit XRGB8888 pointing at fb.base.
        let stride_bytes = fb.stride.saturating_mul(4);
        io::write32(mdp + pipe_off + PIPE_SRC_FORMAT, SSPP_SRC_FORMAT_XRGB8888);
        io::write32(mdp + pipe_off + PIPE_SRC_UNPACK_PATTERN, SSPP_SRC_UNPACK_XRGB);
        io::write32(mdp + pipe_off + PIPE_SRC_YSTRIDE, stride_bytes);
        if old_addr != fb.base as u32 {
            io::write32(mdp + pipe_off + PIPE_SRC0_ADDR, fb.base as u32);
        }
        io::write32(mdp + MDP_CTL0_FLUSH, flush_bit);
        let pp0 = if rev >= 0x1005_0000 { MDP_PP0_NEW } else { MDP_PP0_OLD };
        let auto_on = (io::read32(mdp + pp0 + PP_AUTOREFRESH_CONFIG) & (1 << 31)) != 0;
        if !auto_on {
            // Only enable autorefresh when the bootloader left it off; rewriting
            // PP_SYNC_CONFIG_VSYNC / CTL0_START while TE-synced autorefresh is active
            // stalls the DSI command-mode panel mid-frame.
            let height = fb.height.max(1);
            let vsync_count = 19_200_000u32 / (height * 45);
            io::write32(mdp + pp0 + PP_SYNC_CONFIG_VSYNC, vsync_count | (1 << 19));
            io::write32(mdp + pp0 + PP_AUTOREFRESH_CONFIG, (1 << 31) | 1);
            io::write32(mdp + MDP_CTL0_START, 1);
        }
        crate::println!(
            "hoki-display: mdp rev {rev:#x}, pipe {pipe_off:#x} ({old_addr:#x} -> {:#x}, {}x{} XRGB8888, autorefresh={})",
            fb.base,
            fb.width,
            fb.height,
            if auto_on { "preserved" } else { "enabled" }
        );
    } else {
        crate::println!("hoki-display: mdp rev {rev:#x}, no active splash pipe found");
    }
    enable_blsp1_clocks();
    enable_usb_hs_clocks();
    enable_sdcc1_clocks();
    enable_crypto_clocks_and_probe_adsp();
    let dsi = crate::mem::map_mmio(DSI0_BASE, 4096);
    crate::println!(
        "hoki-dsi0: ctrl={:#x} st0={:#x} dma_ctl={:#x} intr={:#x}",
        io::read32(dsi + 0x000),
        io::read32(dsi + 0x004),
        io::read32(dsi + 0x038),
        io::read32(dsi + 0x10c)
    );
}

fn scm_call_raw(mut r: [u64; 8]) -> [u64; 8] {
    unsafe {
        core::arch::asm!(
            "smc #0",
            inlateout("x0") r[0],
            inlateout("x1") r[1],
            inlateout("x2") r[2],
            inlateout("x3") r[3],
            inlateout("x4") r[4],
            inlateout("x5") r[5],
            inlateout("x6") r[6],
            inlateout("x7") r[7],
            clobber_abi("C"),
            options(nostack),
        );
    }
    r
}

fn scm_call(x0: u64, x1: u64, x2: u64, x3: u64, x4: u64) -> (u64, u64, u64, u64) {
    let r = scm_call_raw([x0, x1, x2, x3, x4, 0, 0, 0]);
    (r[0], r[1], r[2], r[3])
}

fn scm_call_retry(x0: u64, x1: u64, x2: u64, x3: u64, x4: u64) -> (u64, u64) {
    let orig = [x0, x1, x2, x3, x4, 0, 0, 0];
    let mut req = orig;
    for _ in 0..128 {
        let r = scm_call_raw(req);
        match r[0] as i64 {
            1 => {
                // Interrupted: Linux resumes with x0=1, original args, and saved x6.
                req = orig;
                req[0] = 1;
                req[6] = r[6];
            }
            -12 | -13 | -2 => {
                for _ in 0..200_000 {
                    core::hint::spin_loop();
                }
                req = orig;
            }
            _ => return (r[0], r[1]),
        }
    }
    (u64::MAX, 0)
}

/// Scoped Qualcomm TZ PAS operations for Fossil Gen 6 subsystems (`ADSP = 1`, `Modem = 4`, `WCNSS = 6`).
/// Physical addresses are hardcoded to the FDT-verified `no-map` regions (`AUDIO_DMA_PHYS` for ADSP MDT,
/// `DSI_DMA_PHYS + 0x1000` for WCNSS/Modem MDT staging, and fixed firmware carves).
pub fn pas_op(pas_id: u64, op: u64, req_size: u64) -> Result<u64, Error> {
    if !active() {
        return Err(Error::NotSupported);
    }
    let (mdt_phys, fw_phys, fw_size) = match pas_id {
        ADSP_PAS_ID => (AUDIO_DMA_PHYS, ADSP_FW_PHYS, ADSP_FW_SIZE),
        WCNSS_PAS_ID => (DSI_DMA_PHYS + 0x1000, WCNSS_FW_PHYS, WCNSS_FW_SIZE),
        MODEM_PAS_ID => (DSI_DMA_PHYS + 0x1000, MODEM_FW_PHYS, MODEM_FW_SIZE),
        _ => return Err(Error::InvalidArgs),
    };
    let setup_size = if req_size != 0 && req_size <= fw_size {
        (req_size + 0xfff) & !0xfff
    } else {
        fw_size
    };
    let (r0, r1) = match op {
        // 0: PAS_SUPPORTED(pas_id)
        0 => scm_call_retry(0x4200_0207, 1, pas_id, 0, 0),
        // 1: PAS_INIT_IMAGE(pas_id, mdt_phys)
        1 => scm_call_retry(0x4200_0201, 0x82, pas_id, mdt_phys, 0),
        // 2: PAS_MEM_SETUP(pas_id, fw_phys, setup_size) — matches Linux `qcom_mdt_load`
        // (`max_addr - min_addr` rounded to 4 KiB) so trailing DDR pools (e.g. Pronto BMU PDUs)
        // remain outside the TZ XPU lock.
        2 => scm_call_retry(0x4200_0202, 3, pas_id, fw_phys, setup_size),
        // 3: PAS_AUTH_AND_RESET(pas_id)
        3 => scm_call_retry(0x4200_0205, 1, pas_id, 0, 0),
        // 4: PAS_SHUTDOWN(pas_id)
        4 => scm_call_retry(0x4200_0206, 1, pas_id, 0, 0),
        _ => return Err(Error::InvalidArgs),
    };
    crate::println!("hoki-pas({pas_id}): op={op} sz={setup_size:#x} -> r0={r0:#x} r1={r1:#x}");
    if r0 != 0 {
        return Err(Error::Io);
    }
    Ok(r1)
}

fn enable_crypto_clocks_and_probe_adsp() {
    let gcc = crate::mem::map_mmio(GCC_BASE, GCC_SIZE);
    let vote = io::read32(gcc + GCC_APCS_CLOCK_BRANCH_ENA_VOTE);
    io::write32(gcc + GCC_APCS_CLOCK_BRANCH_ENA_VOTE, vote | GCC_CRYPTO_VOTE_BITS);
    let cur_cfg = io::read32(gcc + GCC_CRYPTO_CFG_RCGR);
    if cur_cfg == 0 {
        // gpll0 (src=1) / 10 = 80 MHz -> (1 << 8) | 19 = 0x113
        io::write32(gcc + GCC_CRYPTO_CFG_RCGR, (1 << 8) | 19);
        io::write32(gcc + GCC_CRYPTO_CMD_RCGR, 1);
        for _ in 0..50_000 {
            if (io::read32(gcc + GCC_CRYPTO_CMD_RCGR) & 1) == 0 {
                break;
            }
            core::hint::spin_loop();
        }
    }
    let wait_on = |off: u64| -> bool {
        for _ in 0..50_000 {
            if (io::read32(gcc + off) & GCC_CBCR_CLK_OFF) == 0 {
                return true;
            }
            core::hint::spin_loop();
        }
        false
    };
    let ahb = wait_on(GCC_CRYPTO_AHB_CBCR);
    let axi = wait_on(GCC_CRYPTO_AXI_CBCR);
    let core_clk = wait_on(GCC_CRYPTO_CBCR);
    crate::println!("hoki-clk: crypto ahb={ahb} axi={axi} core={core_clk}");

    let p64 = scm_call(0xc200_0601, 1, 0x8200_0601, 0, 0);
    let pas_adsp = scm_call(0x4200_0207, 1, ADSP_PAS_ID, 0, 0);
    let pas_wcnss = scm_call(0x4200_0207, 1, WCNSS_PAS_ID, 0, 0);
    let pas_modem = scm_call(0x4200_0207, 1, MODEM_PAS_ID, 0, 0);
    crate::println!(
        "hoki-scm: probe64=({:#x},{:#x}) pas(1)=({:#x},{:#x}) pas(6)=({:#x},{:#x}) pas(5)=({:#x},{:#x})",
        p64.0, p64.1, pas_adsp.0, pas_adsp.1, pas_wcnss.0, pas_wcnss.1, pas_modem.0, pas_modem.1
    );
}

/// Enable GCC_USB_HS_AHB_CLK and GCC_USB_HS_SYSTEM_CLK (133.33 MHz from GPLL0) so userspace
/// `hoki-usbd` can safely initialize the ChipIdea CI13XXX HS-USB device controller at 0x078db000.
fn enable_usb_hs_clocks() {
    let gcc = crate::mem::map_mmio(GCC_BASE, GCC_SIZE);
    let ahb = io::read32(gcc + GCC_USB_HS_AHB_CBCR);
    io::write32(gcc + GCC_USB_HS_AHB_CBCR, ahb | GCC_CBCR_CLK_ENABLE);
    let mut ahb_ok = false;
    for _ in 0..50_000 {
        if (io::read32(gcc + GCC_USB_HS_AHB_CBCR) & GCC_CBCR_CLK_OFF) == 0 {
            ahb_ok = true;
            break;
        }
        core::hint::spin_loop();
    }
    let cur_cfg = io::read32(gcc + GCC_USB_HS_SYSTEM_CFG_RCGR);
    if cur_cfg == 0 {
        io::write32(gcc + GCC_USB_HS_SYSTEM_CFG_RCGR, GCC_USB_HS_SYSTEM_CFG_GPLL0_DIV6);
        io::write32(gcc + GCC_USB_HS_SYSTEM_CMD_RCGR, 1);
        for _ in 0..50_000 {
            if (io::read32(gcc + GCC_USB_HS_SYSTEM_CMD_RCGR) & 1) == 0 {
                break;
            }
            core::hint::spin_loop();
        }
    }
    let sys = io::read32(gcc + GCC_USB_HS_SYSTEM_CBCR);
    io::write32(gcc + GCC_USB_HS_SYSTEM_CBCR, sys | GCC_CBCR_CLK_ENABLE);
    let mut sys_ok = false;
    for _ in 0..50_000 {
        if (io::read32(gcc + GCC_USB_HS_SYSTEM_CBCR) & GCC_CBCR_CLK_OFF) == 0 {
            sys_ok = true;
            break;
        }
        core::hint::spin_loop();
    }
    crate::println!("hoki-clk: usb_ahb={ahb_ok} usb_sys={sys_ok}");
}

/// Re-enable GCC_SDCC1_AHB_CLK and GCC_SDCC1_APPS_CLK (which lk2nd's target_uninit may gate)
/// so userspace `hoki-audiod` can read `/IMAGE/ADSP.MDT` + segments from the eMMC `modem` partition.
fn enable_sdcc1_clocks() {
    let gcc = crate::mem::map_mmio(GCC_BASE, GCC_SIZE);
    let ahb0 = io::read32(gcc + GCC_SDCC1_AHB_CBCR);
    let apps0 = io::read32(gcc + GCC_SDCC1_APPS_CBCR);
    let cfg0 = io::read32(gcc + GCC_SDCC1_APPS_CFG_RCGR);
    io::write32(gcc + GCC_SDCC1_AHB_CBCR, ahb0 | GCC_CBCR_CLK_ENABLE);
    let mut ahb_ok = false;
    for _ in 0..50_000 {
        if (io::read32(gcc + GCC_SDCC1_AHB_CBCR) & GCC_CBCR_CLK_OFF) == 0 {
            ahb_ok = true;
            break;
        }
        core::hint::spin_loop();
    }
    if cfg0 == 0 {
        io::write32(gcc + GCC_SDCC1_APPS_CFG_RCGR, 0);
        io::write32(gcc + GCC_SDCC1_APPS_CMD_RCGR, 1);
        for _ in 0..50_000 {
            if (io::read32(gcc + GCC_SDCC1_APPS_CMD_RCGR) & 1) == 0 {
                break;
            }
            core::hint::spin_loop();
        }
    }
    io::write32(gcc + GCC_SDCC1_APPS_CBCR, apps0 | GCC_CBCR_CLK_ENABLE);
    let mut apps_ok = false;
    for _ in 0..50_000 {
        if (io::read32(gcc + GCC_SDCC1_APPS_CBCR) & GCC_CBCR_CLK_OFF) == 0 {
            apps_ok = true;
            break;
        }
        core::hint::spin_loop();
    }
    crate::println!(
        "hoki-clk: sdcc1 ahb={ahb_ok}({ahb0:#x}) apps={apps_ok}({apps0:#x}) cfg={cfg0:#x}"
    );
}

/// Enable GCC_BLSP1_AHB_CLK plus QUP2 I2C (speaker/NFC), QUP3 SPI (Blackghost), and QUP4 I2C (touch)
/// at 19.2 MHz XO so userspace watch services can access all BLSP1 peripherals cleanly.
fn enable_blsp1_clocks() {
    let gcc = crate::mem::map_mmio(GCC_BASE, GCC_SIZE);
    let vote = io::read32(gcc + GCC_APCS_CLOCK_BRANCH_ENA_VOTE);
    io::write32(gcc + GCC_APCS_CLOCK_BRANCH_ENA_VOTE, vote | GCC_BLSP1_AHB_VOTE_BIT);
    let mut ahb_ok = false;
    for _ in 0..50_000 {
        if (io::read32(gcc + GCC_BLSP1_AHB_HALT) & GCC_CBCR_CLK_OFF) == 0 {
            ahb_ok = true;
            break;
        }
        core::hint::spin_loop();
    }
    let enable_xo_qup = |cmd: u64, cfg: u64, cbcr: u64, cfg_val: u32| -> bool {
        io::write32(gcc + cfg, cfg_val);
        io::write32(gcc + cmd, 1);
        for _ in 0..50_000 {
            if (io::read32(gcc + cmd) & 1) == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        let cur = io::read32(gcc + cbcr);
        io::write32(gcc + cbcr, cur | GCC_CBCR_CLK_ENABLE);
        for _ in 0..50_000 {
            if (io::read32(gcc + cbcr) & GCC_CBCR_CLK_OFF) == 0 {
                return true;
            }
            core::hint::spin_loop();
        }
        false
    };
    let qup2 = enable_xo_qup(GCC_BLSP1_QUP2_I2C_CMD_RCGR, GCC_BLSP1_QUP2_I2C_CFG_RCGR, GCC_BLSP1_QUP2_I2C_CBCR, 0);
    // QUP3 SPI3: 19.2 MHz XO / 4 = 4.8 MHz (hid_div = 7, below QCC1110 16 MHz max).
    let qup3 = enable_xo_qup(GCC_BLSP1_QUP3_SPI_CMD_RCGR, GCC_BLSP1_QUP3_SPI_CFG_RCGR, GCC_BLSP1_QUP3_SPI_CBCR, 7);
    let qup4 = enable_xo_qup(GCC_BLSP1_QUP4_I2C_CMD_RCGR, GCC_BLSP1_QUP4_I2C_CFG_RCGR, GCC_BLSP1_QUP4_I2C_CBCR, 0);
    // BLSP2 AHB + BLSP2 UART2 (WCN3990 Bluetooth) + MSS/BootROM AHB clocks for GNSS.
    let vote2 = io::read32(gcc + GCC_APCS_CLOCK_BRANCH_ENA_VOTE);
    io::write32(
        gcc + GCC_APCS_CLOCK_BRANCH_ENA_VOTE,
        vote2 | GCC_BLSP2_AHB_VOTE_BIT | GCC_BOOT_ROM_AHB_VOTE_BIT,
    );
    let wait_cbcr = |off: u64, set_en: bool| -> bool {
        if set_en {
            let cur = io::read32(gcc + off);
            io::write32(gcc + off, cur | GCC_CBCR_CLK_ENABLE);
        }
        for _ in 0..50_000 {
            if (io::read32(gcc + off) & GCC_CBCR_CLK_OFF) == 0 {
                return true;
            }
            core::hint::spin_loop();
        }
        false
    };
    let blsp2_ahb = wait_cbcr(GCC_BLSP2_AHB_HALT, false);
    let uart6 = enable_xo_qup(GCC_BLSP2_UART2_CMD_RCGR, GCC_BLSP2_UART2_CFG_RCGR, GCC_BLSP2_UART2_CBCR, 0);
    let boot_rom = wait_cbcr(GCC_BOOT_ROM_AHB_HALT, false);
    let mss_cfg = wait_cbcr(GCC_MSS_CFG_AHB_CBCR, true);
    let mss_axi = wait_cbcr(GCC_MSS_Q6_BIMC_AXI_CBCR, true);
    crate::println!(
        "hoki-clk: blsp1_ahb={ahb_ok} qup2_i2c={qup2} qup3_spi={qup3} qup4_i2c={qup4} blsp2_ahb={blsp2_ahb} uart6={uart6} mss=({boot_rom},{mss_cfg},{mss_axi})"
    );
}

/// Write PM660 PON_RESTART_REASON_BOOTLOADER (0x08 in PON_SOFT_RB_SPARE 0x88f) + IMEM cookie.
pub fn restart_bootloader() -> Result<(), Error> {
    if !active() {
        return Err(Error::NotSupported);
    }
    let core = crate::mem::map_mmio(SPMI_CORE, SPMI_CORE_SIZE);
    let mut pon_apid = None;
    for apid in 0..256u64 {
        let reg = io::read32(core + 0x800 + apid * 4);
        if reg != 0 && ((reg >> 8) & 0xfff) == 0x0008 {
            pon_apid = Some(apid);
            break;
        }
    }
    if let Some(apid) = pon_apid {
        let obs = crate::mem::map_mmio(SPMI_OBSRVR + 0x8000 * apid, 4096);
        let chn = crate::mem::map_mmio(SPMI_CHNLS + 0x8000 * apid, 4096);
        io::write32(obs + 0x04, 0);
        io::write32(obs + 0x00, (1 << 27) | (0x8f << 4));
        let mut cur = 0u8;
        let mut ok = false;
        for _ in 0..50_000 {
            let st = io::read32(obs + 0x08);
            if st & 1 != 0 {
                if (st & 0x0e) == 0 {
                    cur = (io::read32(obs + 0x18) & 0xff) as u8;
                    ok = true;
                }
                break;
            }
            core::hint::spin_loop();
        }
        if ok {
            let next = (cur & 0x03) | (2 << 2);
            io::write32(chn + 0x04, 0);
            io::write32(chn + 0x10, next as u32);
            io::write32(chn + 0x00, 0x8f << 4);
            for _ in 0..50_000 {
                if io::read32(chn + 0x08) & 1 != 0 {
                    break;
                }
                core::hint::spin_loop();
            }
        }
    }
    let imem = crate::mem::map_mmio(IMEM_RESTART_REASON & !4095, 4096);
    io::write32(imem + (IMEM_RESTART_REASON & 4095), RESTART_BOOTLOADER_COOKIE);
    Ok(())
}

/// Deassert PS_HOLD if PSCI SYSTEM_RESET ever returns on SDM429W.
pub fn pshold_reset() {
    if !active() {
        return;
    }
    let pshold = crate::mem::map_mmio(PSHOLD_ADDR & !4095, 4096);
    io::write32(pshold + (PSHOLD_ADDR & 4095), 0);
}

fn physical(description: &mut String, grants: &mut Vec<Entry>, name: &str, base: u64, size: u64) {
    super::devices::delegate_mmio_window(base, size);
    description.push_str(&format!("@resource/{name}\n{name}-base {base}\n{name}-size {size}\n"));
    grants.push(Entry::new(Object::Resource(Arc::new(Resource {
        kind: Kind::Physical,
        base,
        size,
    }))));
}

fn irq_grant(description: &mut String, grants: &mut Vec<Entry>, name: &str, spi: u32) {
    let intid = 32 + spi;
    crate::irq::configure(intid, false);
    description.push_str(&format!("@resource/{name}\n{name}-source {intid}\n"));
    grants.push(Entry::new(Object::Resource(Arc::new(Resource {
        kind: Kind::Irq,
        base: intid as u64,
        size: 1,
    }))));
}

fn has_nomap_reservation(fdt: &fdt::Fdt<'_>, base: u64, size: u64) -> bool {
    fdt.find_node("/reserved-memory").is_some_and(|parent| {
        parent.children().any(|node| {
            node.property("no-map").is_some()
                && node.reg().is_some_and(|mut regs| {
                    regs.any(|r| {
                        (r.starting_address as usize as u64) == base && r.size == Some(size as usize)
                    })
                })
        })
    })
}

/// Delegate scoped SDM429W / Fossil Gen 6 hardware capabilities to init.
pub(super) fn resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    if !is_hoki(fdt) {
        return;
    }
    let mut description = String::from("qcom-platform-version 1\n");
    let mut grants = Vec::new();

    // SPMI PMIC Arbiter v2 (PM660 RTC, Fuel Gauge Gen3, Haptics, PON power key, temp alarm).
    physical(&mut description, &mut grants, "hoki-spmi-core", SPMI_CORE, SPMI_CORE_SIZE);
    physical(&mut description, &mut grants, "hoki-spmi-chnls", SPMI_CHNLS, SPMI_CHNLS_SIZE);
    physical(&mut description, &mut grants, "hoki-spmi-obsrvr", SPMI_OBSRVR, SPMI_OBSRVR_SIZE);
    physical(&mut description, &mut grants, "hoki-spmi-cnfg", SPMI_CNFG, SPMI_CNFG_SIZE);

    // TLMM GPIO pages (one 4 KiB page per pin) for buttons, touch, audio, NFC, and Blackghost.
    for pin in WATCH_GPIOS.into_iter().chain(WATCH_GPIOS_EXT) {
        let base = TLMM_BASE + (pin as u64) * 4096;
        let name = format!("hoki-gpio{pin}");
        physical(&mut description, &mut grants, &name, base, 4096);
    }

    // QUPv2 I2C buses for touchscreen (Raydium) and sensors.
    for &(name, base, spi) in &I2C_BUSES {
        physical(&mut description, &mut grants, name, base, 4096);
        let irq_name = format!("{name}-irq");
        irq_grant(&mut description, &mut grants, &irq_name, spi);
    }

    // ChipIdea HS-USB OTG controller, PHY CSR, and Normal-NC DMA pool.
    physical(&mut description, &mut grants, "hoki-usb-core", USB_CORE_BASE, 4096);
    physical(&mut description, &mut grants, "hoki-usb-phy", USB_PHY_BASE, 4096);
    irq_grant(&mut description, &mut grants, "hoki-usb-irq", USB_CORE_SPI);
    if has_nomap_reservation(fdt, USB_DMA_PHYS, USB_DMA_SIZE) {
        // SAFETY: exact range is a live FDT `no-map` reservation (`usb_dma_region@bff70000`),
        // excluded from both the WB direct map and the frame allocator.
        if let Ok(memory) = unsafe { Memory::firmware_noncached_with(USB_DMA_PHYS, USB_DMA_SIZE, true) } {
            description.push_str(&format!(
                "@resource/hoki-usb-dma\nhoki-usb-dma-base {USB_DMA_PHYS}\nhoki-usb-dma-size {USB_DMA_SIZE}\n"
            ));
            grants.push(Entry::with_rights(
                Object::Memory(Arc::new(memory)),
                rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER | rights::DUPLICATE,
            ));
        }
    }

    // DSI0 controller for AMOLED panel brightness control.
    physical(&mut description, &mut grants, "hoki-dsi0", DSI0_BASE, 4096);

    // eMMC SDHC1, SDCC1 clock page, APCS IPC doorbell, RPM MSG RAM, and internal digital codec (DMIC0).
    physical(&mut description, &mut grants, "hoki-sdhc1", SDHC1_BASE, SDHC1_SIZE);
    physical(&mut description, &mut grants, "hoki-sdcc1-clk", SDCC1_CLK_BASE, 4096);
    physical(&mut description, &mut grants, "hoki-apcs-ipc", APCS_IPC_PAGE, 4096);
    physical(&mut description, &mut grants, "hoki-rpm-msg", RPM_MSG_BASE, RPM_MSG_SIZE);
    physical(&mut description, &mut grants, "hoki-lpass-mux", LPASS_MUX_BASE, 4096);
    physical(&mut description, &mut grants, "hoki-dig-codec", DIG_CODEC_BASE, 4096);
    physical(&mut description, &mut grants, "hoki-slimbus", SLIMBUS_BASE, SLIMBUS_SIZE);
    physical(&mut description, &mut grants, "hoki-pronto-pmu", PRONTO_PMU_BASE, PRONTO_PMU_SIZE);
    physical(&mut description, &mut grants, "hoki-wcnss-mmio", WCNSS_MMIO_BASE, WCNSS_MMIO_SIZE);
    irq_grant(&mut description, &mut grants, "hoki-wlan-tx-irq", WLAN_TX_SPI);
    irq_grant(&mut description, &mut grants, "hoki-wlan-rx-irq", WLAN_RX_SPI);
    physical(&mut description, &mut grants, "hoki-uart6", UART6_BASE, 4096);
    physical(&mut description, &mut grants, "hoki-uart6-clk", UART6_CLK_BASE, 4096);
    irq_grant(&mut description, &mut grants, "hoki-uart6-irq", UART6_SPI);
    physical(&mut description, &mut grants, "hoki-mss-q6", MSS_Q6_BASE, 4096);
    physical(&mut description, &mut grants, "hoki-mss-rmb", MSS_RMB_BASE, 4096);
    physical(&mut description, &mut grants, "hoki-mss-halt", MSS_HALT_BASE, MSS_HALT_SIZE);
    physical(&mut description, &mut grants, "hoki-mss-rst", MSS_RST_BASE, 4096);

    // Normal-NC firmware/DMA pools backed by explicit FDT `no-map` reservations.
    for (name, phys, size) in [
        ("hoki-smem", SMEM_PHYS, SMEM_SIZE),
        ("hoki-modem-fw", MODEM_FW_PHYS, MODEM_FW_SIZE),
        ("hoki-adsp-fw", ADSP_FW_PHYS, ADSP_FW_SIZE),
        ("hoki-wcnss-fw", WCNSS_FW_PHYS, WCNSS_FW_SIZE),
        ("hoki-rmtfs-buf", RMTFS_BUF_PHYS, RMTFS_BUF_SIZE),
        ("hoki-mba-fw", MBA_FW_PHYS, MBA_FW_SIZE),
        ("hoki-wlan-dma", WLAN_DMA_PHYS, WLAN_DMA_SIZE),
        ("hoki-dsi-dma", DSI_DMA_PHYS, DSI_DMA_SIZE),
        ("hoki-audio-dma", AUDIO_DMA_PHYS, AUDIO_DMA_SIZE),
    ] {
        if has_nomap_reservation(fdt, phys, size)
            && let Ok(memory) = unsafe { Memory::firmware_noncached_with(phys, size, true) }
        {
            description.push_str(&format!(
                "@resource/{name}\n{name}-base {phys}\n{name}-size {size}\n"
            ));
            grants.push(Entry::with_rights(
                Object::Memory(Arc::new(memory)),
                rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER | rights::DUPLICATE,
            ));
        }
    }
    // Read-only grant for the persistent ramoops console ring (`0xbffc_0000`, 256 KiB inside
    // `ramoops_region@bff80000`) so `hoki-usbd` can stream live console logs over USB without rebooting.
    if has_nomap_reservation(fdt, 0xbff8_0000, 0x0008_0000)
        && let Ok(memory) = unsafe { Memory::firmware_noncached_with(RAMOOPS_PHYS, RAMOOPS_SIZE, true) }
    {
        description.push_str(&format!(
            "@resource/hoki-ramoops\nhoki-ramoops-base {RAMOOPS_PHYS}\nhoki-ramoops-size {RAMOOPS_SIZE}\n"
        ));
        grants.push(Entry::with_rights(
            Object::Memory(Arc::new(memory)),
            rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE,
        ));
    }

    // Forward factory Bluetooth MAC (`androidboot.btmacaddr=XX:XX:XX:XX:XX:XX`) from bootloader FDT
    // so WCN3990 uses the watch's real unique BD_ADDR instead of the static NVM sample address.
    if let Some(raw) = fdt
        .find_node("/chosen")
        .and_then(|c| c.property("bootargs"))
        .map(|p| p.value)
        && let Ok(args) = core::str::from_utf8(raw)
    {
        let args = args.trim_end_matches('\0');
        for tok in args.split_whitespace() {
            let mac = tok
                .strip_prefix("androidboot.btmacaddr=")
                .or_else(|| tok.strip_prefix("androidboot.vendor.btmacaddr="));
            if let Some(mac) = mac
                && mac.len() == 17
            {
                description.push_str(&format!("hoki-bt-mac {mac}\n"));
                break;
            }
        }
    }

    // Scoped ADSP PAS capability (pas_id=1 on fixed FDT-verified regions only).
    description.push_str("@resource/hoki-adsp-pas\n");
    grants.push(Entry::with_rights(
        Object::Resource(Arc::new(Resource {
            kind: Kind::SecureFirmware,
            base: HOKI_ADSP_PAS_SCOPE,
            size: 1,
        })),
        rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE,
    ));

    crate::println!("hoki: qcom-platform collection holds {} grants", grants.len());
    text.push_str("@hardware/qcom-platform\n");
    handles.push(super::devices::collection(description, grants, "Qualcomm Hoki"));
}
