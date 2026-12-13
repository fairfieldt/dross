// SPDX-License-Identifier: GPL-2.0-only
//! Fossil Gen 6 (hoki, Qualcomm SDM429W / Snapdragon Wear 4100+) board support:
//! - Early MDP5 continuous-splash handoff (convert active pipe to XRGB8888 + enable command-mode autorefresh).
//! - PM660 SPMI v2 reboot-to-bootloader reason + IMEM cookie + PS_HOLD reset fallback.
//! - Scoped MMIO and IRQ capabilities delegated to userspace watch drivers (PMIC/RTC/FG/haptics, buttons, I2C touch, USB).
use alloc::{format, string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{Error, io};

use crate::{
    object::{Entry, Object},
    resource::{Kind, Resource},
};

static IS_HOKI: AtomicBool = AtomicBool::new(false);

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
// Physical side buttons from sda429-hoki.dts (gpio_keys): top=35, fn1=74, fn2=126;
// touchscreen pins from pmx_ts_*: reset=64, int=65.
const WATCH_GPIOS: [u32; 5] = [35, 64, 65, 74, 126];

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

const DSI0_BASE: u64 = 0x01a9_4000;

pub fn is_hoki(fdt: &fdt::Fdt<'_>) -> bool {
    fdt.find_node("/").and_then(|n| n.compatible()).is_some_and(|c| {
        c.all().any(|s| matches!(s, "qcom,sdm429w" | "qcom,sdm429w-qrd" | "fossil,hoki"))
    })
}

pub fn active() -> bool {
    IS_HOKI.load(Ordering::Acquire)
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
        io::write32(mdp + pipe_off + PIPE_SRC0_ADDR, fb.base as u32);
        io::write32(mdp + MDP_CTL0_FLUSH, flush_bit);
        let pp0 = if rev >= 0x1005_0000 { MDP_PP0_NEW } else { MDP_PP0_OLD };
        let height = fb.height.max(1);
        let vsync_count = 19_200_000u32 / (height * 60);
        io::write32(mdp + pp0 + PP_SYNC_CONFIG_VSYNC, vsync_count | (1 << 19));
        io::write32(mdp + pp0 + PP_AUTOREFRESH_CONFIG, (1 << 31) | 1);
        io::write32(mdp + MDP_CTL0_START, 1);
        crate::println!(
            "hoki-display: mdp rev {rev:#x}, pipe {pipe_off:#x} ({old_addr:#x} -> {:#x}, {}x{} XRGB8888, autorefresh on)",
            fb.base,
            fb.width,
            fb.height
        );
    } else {
        crate::println!("hoki-display: mdp rev {rev:#x}, no active splash pipe found");
    }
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

    // ChipIdea HS-USB OTG controller & PHY CSR.
    physical(&mut description, &mut grants, "hoki-usb-core", USB_CORE_BASE, 4096);
    physical(&mut description, &mut grants, "hoki-usb-phy", USB_PHY_BASE, 4096);
    irq_grant(&mut description, &mut grants, "hoki-usb-irq", USB_CORE_SPI);

    // DSI0 controller for AMOLED panel brightness control.
    physical(&mut description, &mut grants, "hoki-dsi0", DSI0_BASE, 4096);

    crate::println!("hoki: qcom-platform collection holds {} grants", grants.len());
    text.push_str("@hardware/qcom-platform\n");
    handles.push(super::devices::collection(description, grants, "Qualcomm Hoki"));
}
