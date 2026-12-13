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
// Physical side buttons + touchscreen pins from Fossil Gen 6 stock DTBO (`dtbobak`):
// I2C4 SDA=14, SCL=15; Top button=35 (STEM_1); Touch reset=64, irq=65; Aux=74, 126.
const WATCH_GPIOS: [u32; 7] = [14, 15, 35, 64, 65, 74, 126];

// GCC (`qcom,gcc-sdm429w`) at 0x0180_0000 for BLSP1 QUP4 I2C (Raydium touchscreen on i2c@78b8000).
const GCC_BASE: u64 = 0x0180_0000;
const GCC_SIZE: u64 = 0x0008_0000;
const GCC_BLSP1_AHB_HALT: u64 = 0x01008;
const GCC_BLSP1_QUP4_I2C_CMD_RCGR: u64 = 0x05000;
const GCC_BLSP1_QUP4_I2C_CFG_RCGR: u64 = 0x05004;
const GCC_BLSP1_QUP4_I2C_CBCR: u64 = 0x05020;
const GCC_APCS_CLOCK_BRANCH_ENA_VOTE: u64 = 0x45004;
const GCC_BLSP1_AHB_VOTE_BIT: u32 = 1 << 10;
const GCC_USB_HS_SYSTEM_CBCR: u64 = 0x41004;
const GCC_USB_HS_AHB_CBCR: u64 = 0x41008;
const GCC_USB_HS_SYSTEM_CMD_RCGR: u64 = 0x41010;
const GCC_USB_HS_SYSTEM_CFG_RCGR: u64 = 0x41014;
// gpll0 (src=1) / 6 -> 133.33 MHz, matching lk2nd msm8952-clock.c F(133330000, gpll0, 6, 0, 0).
const GCC_USB_HS_SYSTEM_CFG_GPLL0_DIV6: u32 = (1 << 8) | 11;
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
    if idx >= RAMOOPS_CAP {
        return;
    }
    unsafe {
        ((base + RAMOOPS_HEADER as u64) as *mut u8).add(idx).write_volatile(b);
        let hdr = base as *mut u32;
        hdr.add(1).write_volatile((idx + 1) as u32);
        hdr.add(2).write_volatile((idx + 1) as u32);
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
    enable_touch_i2c4_clocks();
    enable_usb_hs_clocks();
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

/// Enable GCC_BLSP1_AHB_CLK and GCC_BLSP1_QUP4_I2C_APPS_CLK (19.2 MHz XO) so userspace
/// `hoki-inputd` can safely access the Raydium UB128BLX01 touchscreen on `i2c@78b8000` (QUP4).
fn enable_touch_i2c4_clocks() {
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
    // Select 19.2 MHz XO (src=0, div=0) on blsp1_qup4_i2c_apps_clk_src and trigger RCG update.
    io::write32(gcc + GCC_BLSP1_QUP4_I2C_CFG_RCGR, 0);
    io::write32(gcc + GCC_BLSP1_QUP4_I2C_CMD_RCGR, 1);
    for _ in 0..50_000 {
        if (io::read32(gcc + GCC_BLSP1_QUP4_I2C_CMD_RCGR) & 1) == 0 {
            break;
        }
        core::hint::spin_loop();
    }
    let cbcr = io::read32(gcc + GCC_BLSP1_QUP4_I2C_CBCR);
    io::write32(gcc + GCC_BLSP1_QUP4_I2C_CBCR, cbcr | GCC_CBCR_CLK_ENABLE);
    let mut qup4_ok = false;
    for _ in 0..50_000 {
        if (io::read32(gcc + GCC_BLSP1_QUP4_I2C_CBCR) & GCC_CBCR_CLK_OFF) == 0 {
            qup4_ok = true;
            break;
        }
        core::hint::spin_loop();
    }
    crate::println!("hoki-clk: blsp1_ahb={ahb_ok} qup4_i2c={qup4_ok}");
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

    // TLMM physical button + touchscreen GPIO pages (one 4 KiB page per pin).
    for pin in WATCH_GPIOS {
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

    crate::println!("hoki: qcom-platform collection holds {} grants", grants.len());
    text.push_str("@hardware/qcom-platform\n");
    handles.push(super::devices::collection(description, grants, "Qualcomm Hoki"));
}
