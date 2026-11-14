// SPDX-License-Identifier: GPL-2.0-only
//! Apple's Type-C PHY for USB 2 and USB 3 hosts. The sequences and register names are those of Linux
//! drivers/phy/apple/atc.c (Sven Peter and the Asahi Linux contributors), which found them by tracing
//! macOS; DisplayPort, Thunderbolt and USB4 are left out.
use crate::cable::Table;
use dross_abi::{io, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};

/// Busy wait: these delays are tens of microseconds, shorter than a sleep.
pub fn udelay(us: u64) {
    let end = sys::clock() + us * 1000;
    while sys::clock() < end { core::hint::spin_loop(); }
}

/// One mapped register window.
pub struct Regs { base: u64, size: u64 }
impl Regs {
    pub fn map(resource: Handle, physical: u64, size: u64) -> Option<Self> {
        let memory = sys::mem_physical(resource, physical, size).ok()?;
        let base = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).ok()?;
        Some(Self { base, size })
    }
    /// A window the caller mapped itself.
    pub fn at(base: u64, size: u64) -> Self { Self { base, size } }
    pub fn read(&self, offset: u32) -> u32 {
        assert!(offset as u64 + 4 <= self.size);
        io::read32(self.base + offset as u64)
    }
    pub fn write(&self, offset: u32, value: u32) {
        assert!(offset as u64 + 4 <= self.size);
        io::write32(self.base + offset as u64, value);
        io::device_fence();
    }
    pub fn mask(&self, offset: u32, clear: u32, set: u32) { self.write(offset, self.read(offset) & !clear | set); }
    pub fn set(&self, offset: u32, bits: u32) { self.mask(offset, 0, bits); }
    pub fn clear(&self, offset: u32, bits: u32) { self.mask(offset, bits, 0); }
    /// Waits until the masked register equals `want`.
    pub fn poll(&self, offset: u32, mask: u32, want: u32, timeout_us: u64) -> bool {
        let end = sys::clock() + timeout_us * 1000;
        loop {
            if self.read(offset) & mask == want { return true; }
            if sys::clock() >= end { return false; }
            udelay(10);
        }
    }
}

const fn field(mask: u32, value: u32) -> u32 { value << mask.trailing_zeros() & mask }

// Core.
const ACIOPHY_CFG0: u32 = 0x08;
const CFG0_COMMON_BIG_OV: u32 = 1 << 1;
const CFG0_COMMON_SMALL_OV: u32 = 1 << 3;
const CFG0_COMMON_CLAMP_OV: u32 = 1 << 5;
const CFG0_RX_SMALL_OV: u32 = 3 << 8;
const CFG0_RX_BIG_OV: u32 = 3 << 12;
const CFG0_RX_CLAMP_OV: u32 = 3 << 16;
const ACIOPHY_LANE_MODE: u32 = 0x48;
const ACIOPHY_CROSSBAR: u32 = 0x4c;
const CROSSBAR_PROTOCOL: u32 = 0x1f;
const CROSSBAR_USB3: u32 = 0xa;
const CROSSBAR_USB3_SWAPPED: u32 = 0xb;
const CROSSBAR_USB3_DP: u32 = 0x10;
const CROSSBAR_USB3_DP_SWAPPED: u32 = 0x11;
const CROSSBAR_DP_SINGLE_PMA: u32 = 0xfff << 5;
const CROSSBAR_DP_BOTH_PMA: u32 = 1 << 17;
const LANE_USB3: u32 = 1;
const LANE_DP: u32 = 2;
const LANE_OFF: u32 = 3;
const BIST_CIOPHY_CFG1: u32 = 0x84;
const BIST_CIOPHY_CFG1_CLK_EN: u32 = 1 << 27;
const BIST_CIOPHY_CFG1_BIST_EN: u32 = 1 << 28;
const BIST_OV_CFG: u32 = 0x8c;
const BIST_OV_CFG_LN0_RESET_N_OV: u32 = 1 << 13;
const BIST_OV_CFG_LN0_PWR_DOWN_OV: u32 = 1 << 25;
const BIST_READ_CTRL: u32 = 0x90;
const BIST_READ_CTRL_LN0_PHY_STATUS_RE: u32 = 1 << 2;
const TOP_PHY_STAT: u32 = 0x9c;
const TOP_PHY_STAT_LN0_UNK0: u32 = 1 << 0;
const TOP_PHY_STAT_LN0_UNK23: u32 = 1 << 23;
const BIST_PHY_CFG0: u32 = 0xa8;
const BIST_PHY_CFG0_LN0_RESET_N: u32 = 1 << 0;
const BIST_PHY_CFG1: u32 = 0xac;
const BIST_PHY_CFG1_LN0_PWR_DOWN: u32 = 0xf << 10;
const ACIOPHY_SLEEP_CTRL: u32 = 0x1b0;
const SLEEP_CTRL_TX_BIG_OV: u32 = 3 << 2;
const SLEEP_CTRL_TX_SMALL_OV: u32 = 3 << 6;
const SLEEP_CTRL_TX_CLAMP_OV: u32 = 3 << 10;
const AUSPLL_FSM_CTRL: u32 = 0x1014;
const AUSPLL_APB_CMD_OVERRIDE: u32 = 0x2000;
const AUSPLL_APB_CMD_OVERRIDE_UNK28: u32 = 1 << 28;
const CIO3PLL_CLK_CTRL: u32 = 0x2a00;
const CIO3PLL_CLK_PCLK_EN: u32 = 1 << 1;
const CIO3PLL_CLK_REFCLK_EN: u32 = 1 << 5;
const LN0_RX_TOP_PMAFSM: u32 = 0x9000 + 0x10;
const LN1_RX_TOP_PMAFSM: u32 = 0x10000 + 0x10;
const PMAFSM_PCS_OV: u32 = 1 << 0;
const PMAFSM_PCS_REQ: u32 = 1 << 9;
const POWER_CTRL: u32 = 0x20000;
const POWER_STAT: u32 = 0x20004;
const POWER_SLEEP_SMALL: u32 = 1 << 0;
const POWER_SLEEP_BIG: u32 = 1 << 1;
const POWER_CLAMP_EN: u32 = 1 << 2;
const POWER_APB_RESET_N: u32 = 1 << 3;
const POWER_PHY_RESET_N: u32 = 1 << 4;
const MISC: u32 = 0x20008;
const MISC_RESET_N: u32 = 1 << 0;
const MISC_LANE_SWAP: u32 = 1 << 2;

// The mux between the controller's USB 3 PIPE interface and the lanes.
const PIPE_OVERRIDE: u32 = 0x00;
const PIPE_OVERRIDE_RXVALID: u32 = 1 << 0;
const PIPE_OVERRIDE_RXDETECT: u32 = 1 << 2;
const PIPE_OVERRIDE_VALUES: u32 = 0x04;
const PIPE_OVERRIDE_VAL_RXDETECT: u32 = 1 << 1 | 1 << 2;
const PIPE_MUX_CTRL: u32 = 0x0c;
const PIPE_MUX_CLK: u32 = 7 << 3;
const PIPE_MUX_DATA: u32 = 7;
const PIPE_MUX_CLK_USB3: u32 = 1;
const PIPE_MUX_CLK_DUMMY: u32 = 4;
const PIPE_MUX_DATA_USB3: u32 = 0;
const PIPE_MUX_DATA_DUMMY: u32 = 2;
const PIPE_LOCK_REQ: u32 = 0x10;
const PIPE_LOCK_ACK: u32 = 0x14;
const PIPE_AON_GEN: u32 = 0x1c;
const PIPE_AON_GEN_DWC3_RESET_N: u32 = 1 << 0;
const PIPE_AON_GEN_DWC3_FORCE_CLAMP_EN: u32 = 1 << 4;
const PIPE_NONSELECTED_OVERRIDE: u32 = 0x20;
const PIPE_NATIVE_POWER_DOWN: u32 = 0xf;
const PIPE_NATIVE_RESET: u32 = 1 << 12;

// USB 2 PHY.
const USB2_USBCTL: u32 = 0x00;
const USB2_USBCTL_RUN: u32 = 2;
const USB2_USBCTL_ISOLATION: u32 = 4;
const USB2_CTL: u32 = 0x04;
const USB2_CTL_RESET: u32 = 1 << 0;
const USB2_CTL_PORT_RESET: u32 = 1 << 1;
const USB2_CTL_APB_RESET_N: u32 = 1 << 2;
const USB2_CTL_SIDDQ: u32 = 1 << 3;
const USB2_SIG: u32 = 0x08;
const USB2_SIG_VBUS_FORCE: u32 = 0xf;
const USB2_SIG_HOST: u32 = 7 << 12;
const USB2_MISCTUNE: u32 = 0x1c;
const USB2_MISCTUNE_APBCLK_GATE_OFF: u32 = 1 << 29;
const USB2_MISCTUNE_REFCLK_GATE_OFF: u32 = 1 << 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Off,
    /// The SuperSpeed lanes off: USB 2 on D+/D- only.
    Usb2,
    /// USB 3 on the lane pair the plug's orientation selects.
    Usb3,
}

/// Calibration from Apple's device tree. USB 3 needs every table.
struct Tunables { axi2af: Table, common: [Table; 2], usb: [Table; 2], dp: [Table; 2] }

fn table(b: &Bootstrap, name: &str, size: u64) -> Option<Table> { crate::cable::table(b.value(name)?, size) }

pub struct Phy {
    core: Regs,
    axi2af: Regs,
    usb2: Regs,
    pipe: Regs,
    tunables: Option<Tunables>,
    mode: Mode,
    swap: bool,
    pipe_up: bool,
}

impl Phy {
    /// From the kernel's `hardware/apple-usb-N-phy` description.
    pub fn new(b: &Bootstrap) -> Option<Self> {
        let window = |name: &str| {
            let size = b.value_u64(&alloc::format!("{name}-size"))?;
            Some((Regs::map(b.handle(name)?, b.value_u64(&alloc::format!("{name}-base"))?, size)?, size))
        };
        let ((core, core_size), (axi2af, axi_size), (usb2, _), (pipe, _)) = (window("core")?, window("axi2af")?, window("usb2phy")?, window("pipehandler")?);
        let tunables = (|| Some(Tunables {
            axi2af: table(b, "tunable-axi2af", axi_size)?,
            common: [table(b, "tunable-common-a", core_size)?, table(b, "tunable-common-b", core_size)?],
            usb: [table(b, "tunable-lane0-usb", core_size)?, table(b, "tunable-lane1-usb", core_size)?],
            dp: [table(b, "tunable-lane0-dp", core_size)?, table(b, "tunable-lane1-dp", core_size)?],
        }))();
        if tunables.is_none() { println!("apple-usbd: no PHY calibration from the loader: USB 2 only"); }
        Some(Self { core, axi2af, usb2, pipe, tunables, mode: Mode::Off, swap: false, pipe_up: false })
    }

    pub fn calibrated(&self) -> bool { self.tunables.is_some() }
    pub fn mode(&self) -> Mode { self.mode }

    /// Puts the controller in reset and the PHY off, whatever the loader left (atcphy_probe_finalize).
    pub fn reset(&mut self) {
        self.controller_reset_assert();
        self.usb2_power_off();
        self.power_off();
        self.set_mux(PIPE_MUX_DATA_DUMMY, PIPE_MUX_CLK_DUMMY);
        self.pipe_up = false;
        self.mode = Mode::Off;
    }

    fn controller_reset_assert(&self) {
        self.pipe.clear(PIPE_AON_GEN, PIPE_AON_GEN_DWC3_RESET_N);
        self.pipe.set(PIPE_AON_GEN, PIPE_AON_GEN_DWC3_FORCE_CLAMP_EN);
    }

    /// Releases the controller's reset. Its registers answer from here.
    pub fn controller_reset_deassert(&self) {
        self.pipe.clear(PIPE_AON_GEN, PIPE_AON_GEN_DWC3_FORCE_CLAMP_EN);
        self.pipe.set(PIPE_AON_GEN, PIPE_AON_GEN_DWC3_RESET_N);
    }

    /// The controller no longer touches the bus: the PIPE mux goes back to the dummy PHY, the lanes and
    /// the USB 2 PHY power off and the controller is held in reset (dwc3_apple_exit).
    pub fn shutdown(&mut self) {
        self.pipe_dummy();
        self.pipe_up = false;
        if self.mode != Mode::Off {
            self.power_off();
            self.mode = Mode::Off;
        }
        self.controller_reset_assert();
        self.usb2_power_off();
    }

    fn usb2_power_off(&self) {
        self.usb2.write(USB2_USBCTL, USB2_USBCTL_ISOLATION);
        udelay(10);
        self.usb2.set(USB2_CTL, USB2_CTL_SIDDQ);
        udelay(10);
        self.usb2.set(USB2_CTL, USB2_CTL_PORT_RESET);
        udelay(10);
        self.usb2.set(USB2_CTL, USB2_CTL_RESET);
        udelay(10);
        self.usb2.clear(USB2_CTL, USB2_CTL_APB_RESET_N);
        udelay(10);
        self.usb2.set(USB2_MISCTUNE, USB2_MISCTUNE_APBCLK_GATE_OFF);
        self.usb2.set(USB2_MISCTUNE, USB2_MISCTUNE_REFCLK_GATE_OFF);
    }

    fn usb2_power_on(&self) {
        self.usb2.set(USB2_SIG, USB2_SIG_VBUS_FORCE);
        udelay(10);
        self.usb2.clear(USB2_CTL, USB2_CTL_SIDDQ);
        udelay(10);
        self.usb2.clear(USB2_CTL, USB2_CTL_RESET);
        udelay(10);
        self.usb2.clear(USB2_CTL, USB2_CTL_PORT_RESET);
        udelay(10);
        self.usb2.set(USB2_CTL, USB2_CTL_APB_RESET_N);
        udelay(10);
        self.usb2.clear(USB2_MISCTUNE, USB2_MISCTUNE_APBCLK_GATE_OFF);
        self.usb2.clear(USB2_MISCTUNE, USB2_MISCTUNE_REFCLK_GATE_OFF);
        self.usb2.write(USB2_USBCTL, USB2_USBCTL_RUN);
    }

    /// Host mode for the USB 2 PHY, set while the controller is still in reset.
    pub fn usb2_host(&self) { self.usb2.set(USB2_SIG, USB2_SIG_HOST); }

    fn power_off(&self) {
        self.core.clear(POWER_CTRL, POWER_PHY_RESET_N);
        self.core.set(POWER_CTRL, POWER_CLAMP_EN);
        self.core.clear(MISC, MISC_RESET_N | MISC_LANE_SWAP);
        self.core.clear(POWER_CTRL, POWER_APB_RESET_N);
        self.core.clear(POWER_CTRL, POWER_SLEEP_BIG);
        if !self.core.poll(POWER_STAT, POWER_SLEEP_BIG, 0, 1000) { println!("apple-usbd: PHY \"big\" power did not sleep"); }
        self.core.clear(POWER_CTRL, POWER_SLEEP_SMALL);
        if !self.core.poll(POWER_STAT, POWER_SLEEP_SMALL, 0, 1000) { println!("apple-usbd: PHY \"small\" power did not sleep"); }
    }

    fn power_on(&self) -> bool {
        self.usb2_power_on();
        self.core.set(MISC, MISC_RESET_N);
        self.core.set(POWER_CTRL, POWER_SLEEP_SMALL);
        if !self.core.poll(POWER_STAT, POWER_SLEEP_SMALL, POWER_SLEEP_SMALL, 100_000) {
            println!("apple-usbd: PHY \"small\" power did not wake");
            return false;
        }
        self.core.set(POWER_CTRL, POWER_SLEEP_BIG);
        if !self.core.poll(POWER_STAT, POWER_SLEEP_BIG, POWER_SLEEP_BIG, 100_000) {
            println!("apple-usbd: PHY \"big\" power did not wake");
            return false;
        }
        self.core.clear(POWER_CTRL, POWER_CLAMP_EN);
        self.core.set(POWER_CTRL, POWER_APB_RESET_N);
        true
    }

    fn apply(regs: &Regs, table: &Table) {
        for &(offset, mask, value) in table { regs.mask(offset, mask, value); }
    }

    /// Powers the PHY for a cable: `swap` when the plug is upside down (atcphy_configure). Without
    /// calibration, or if the lanes will not power, the port stays at USB 2.
    pub fn configure(&mut self, mut mode: Mode, swap: bool) {
        assert!(self.mode == Mode::Off && mode != Mode::Off);
        if self.tunables.is_none() { mode = Mode::Usb2; }
        self.swap = swap;
        if !self.power_on() {
            // The USB 2 PHY is separate and already on.
            self.mode = Mode::Usb2;
            return;
        }
        if let Some(t) = &self.tunables {
            Self::apply(&self.core, &t.common[0]);
            Self::apply(&self.axi2af, &t.axi2af);
            Self::apply(&self.core, &t.common[1]);
            if mode == Mode::Usb3 {
                // The lane pair without USB is set up as DisplayPort: USB 3 on both does not work.
                let (usb, dp) = if swap { (1, 0) } else { (0, 1) };
                Self::apply(&self.core, &t.usb[usb]);
                Self::apply(&self.core, &t.dp[dp]);
            }
        }
        self.core.set(AUSPLL_FSM_CTRL, 0x1fe000);
        self.core.set(AUSPLL_APB_CMD_OVERRIDE, AUSPLL_APB_CMD_OVERRIDE_UNK28);
        for bits in [CFG0_COMMON_SMALL_OV, CFG0_COMMON_BIG_OV, CFG0_COMMON_CLAMP_OV] {
            self.core.set(ACIOPHY_CFG0, bits);
            udelay(10);
        }
        for bits in [SLEEP_CTRL_TX_SMALL_OV, SLEEP_CTRL_TX_BIG_OV, SLEEP_CTRL_TX_CLAMP_OV] {
            self.core.set(ACIOPHY_SLEEP_CTRL, bits);
            udelay(10);
        }
        for bits in [CFG0_RX_BIG_OV, CFG0_RX_SMALL_OV, CFG0_RX_CLAMP_OV] {
            self.core.set(ACIOPHY_CFG0, bits);
            udelay(10);
        }
        self.core.set(CIO3PLL_CLK_CTRL, CIO3PLL_CLK_PCLK_EN);
        self.core.set(CIO3PLL_CLK_CTRL, CIO3PLL_CLK_REFCLK_EN);
        self.configure_lanes(mode);
        self.core.set(POWER_CTRL, POWER_PHY_RESET_N);
        self.mode = mode;
    }

    fn configure_lanes(&self, mode: Mode) {
        // Lane modes, crossbar protocol, its single-PMA field, which lanes carry DisplayPort, lane swap.
        let (lanes, crossbar, single_pma, dp, swap) = match (mode, self.swap) {
            (Mode::Usb3, false) => ([LANE_USB3, LANE_DP], CROSSBAR_USB3_DP, 0x008, [false, true], false),
            (Mode::Usb3, true) => ([LANE_DP, LANE_USB3], CROSSBAR_USB3_DP_SWAPPED, 0x008, [true, false], true),
            (_, false) => ([LANE_OFF, LANE_OFF], CROSSBAR_USB3, 0, [false, false], false),
            (_, true) => ([LANE_OFF, LANE_OFF], CROSSBAR_USB3_SWAPPED, 0, [false, false], false),
        };
        // RX0, TX0, RX1, TX1: three bits each.
        for (shift, lane) in [(0, 0), (3, 0), (6, 1), (9, 1)] {
            self.core.mask(ACIOPHY_LANE_MODE, 7 << shift, lanes[lane] << shift);
        }
        self.core.mask(ACIOPHY_CROSSBAR, CROSSBAR_PROTOCOL, crossbar);
        if swap { self.core.set(MISC, MISC_LANE_SWAP); } else { self.core.clear(MISC, MISC_LANE_SWAP); }
        self.core.mask(ACIOPHY_CROSSBAR, CROSSBAR_DP_SINGLE_PMA, field(CROSSBAR_DP_SINGLE_PMA, single_pma));
        self.core.clear(ACIOPHY_CROSSBAR, CROSSBAR_DP_BOTH_PMA);
        for (register, dp) in [(LN0_RX_TOP_PMAFSM, dp[0]), (LN1_RX_TOP_PMAFSM, dp[1])] {
            if dp {
                self.core.set(register, PMAFSM_PCS_OV);
                udelay(10);
                self.core.clear(register, PMAFSM_PCS_REQ);
            } else {
                self.core.clear(register, PMAFSM_PCS_OV);
                udelay(10);
            }
        }
    }

    fn pipe_lock(&self) -> bool {
        if self.pipe.read(PIPE_LOCK_REQ) & 1 != 0 { return true; }
        self.pipe.set(PIPE_LOCK_REQ, 1);
        let locked = self.pipe.poll(PIPE_LOCK_ACK, 1, 1, 1000);
        if !locked { self.pipe.clear(PIPE_LOCK_REQ, 1); }
        locked
    }

    fn pipe_unlock(&self) -> bool {
        self.pipe.clear(PIPE_LOCK_REQ, 1);
        self.pipe.poll(PIPE_LOCK_ACK, 1, 0, 1000)
    }

    fn set_mux(&self, data: u32, clock: u32) {
        self.pipe.mask(PIPE_MUX_CTRL, PIPE_MUX_CLK, 0);
        udelay(10);
        self.pipe.mask(PIPE_MUX_CTRL, PIPE_MUX_DATA, field(PIPE_MUX_DATA, data));
        udelay(10);
        self.pipe.mask(PIPE_MUX_CTRL, PIPE_MUX_CLK, field(PIPE_MUX_CLK, clock));
        udelay(10);
    }

    fn force_no_link_detection(&self) {
        self.pipe.clear(PIPE_OVERRIDE_VALUES, PIPE_OVERRIDE_VAL_RXDETECT);
        self.pipe.set(PIPE_OVERRIDE, PIPE_OVERRIDE_RXVALID);
        self.pipe.set(PIPE_OVERRIDE, PIPE_OVERRIDE_RXDETECT);
    }

    fn pipe_dummy(&self) {
        if self.pipe.read(PIPE_LOCK_ACK) & 1 != 0 && !self.pipe_unlock() {
            println!("apple-usbd: PIPE mux stayed locked");
            return;
        }
        self.force_no_link_detection();
        if !self.pipe_lock() { println!("apple-usbd: PIPE mux lock not acknowledged"); }
        self.set_mux(PIPE_MUX_DATA_DUMMY, PIPE_MUX_CLK_DUMMY);
        if !self.pipe_unlock() { println!("apple-usbd: PIPE mux unlock not acknowledged"); }
        self.pipe.mask(PIPE_NONSELECTED_OVERRIDE, PIPE_NATIVE_POWER_DOWN, 2);
        self.pipe.set(PIPE_NONSELECTED_OVERRIDE, PIPE_NATIVE_RESET);
    }

    /// With the controller initialized as a host and its PHY suspend enabled: connects its PIPE
    /// interface to the USB 3 lanes, or to the dummy PHY for USB 2 (atcphy_usb3_set_mode).
    /// False if USB 3 was wanted and the mux refused; the port then works at USB 2.
    pub fn connect_pipe(&mut self) -> bool {
        if self.mode != Mode::Usb3 {
            self.pipe_dummy();
            return true;
        }
        if self.pipe.read(PIPE_LOCK_ACK) & 1 != 0 && !self.pipe_unlock() { return false; }
        self.force_no_link_detection();
        if !self.pipe_lock() { return false; }
        // Host mode needs this sequence of unknown purpose, taken from macOS.
        self.core.set(BIST_PHY_CFG0, BIST_PHY_CFG0_LN0_RESET_N);
        self.core.set(BIST_OV_CFG, BIST_OV_CFG_LN0_RESET_N_OV);
        let mut settled = self.core.poll(TOP_PHY_STAT, TOP_PHY_STAT_LN0_UNK23, 0, 10_000);
        self.core.set(BIST_READ_CTRL, BIST_READ_CTRL_LN0_PHY_STATUS_RE);
        self.core.clear(BIST_READ_CTRL, BIST_READ_CTRL_LN0_PHY_STATUS_RE);
        self.core.mask(BIST_PHY_CFG1, BIST_PHY_CFG1_LN0_PWR_DOWN, field(BIST_PHY_CFG1_LN0_PWR_DOWN, 3));
        self.core.set(BIST_OV_CFG, BIST_OV_CFG_LN0_PWR_DOWN_OV);
        self.core.set(BIST_CIOPHY_CFG1, BIST_CIOPHY_CFG1_CLK_EN);
        self.core.set(BIST_CIOPHY_CFG1, BIST_CIOPHY_CFG1_BIST_EN);
        self.core.write(BIST_CIOPHY_CFG1, 0);
        settled &= self.core.poll(TOP_PHY_STAT, TOP_PHY_STAT_LN0_UNK0, TOP_PHY_STAT_LN0_UNK0, 10_000);
        settled &= self.core.poll(TOP_PHY_STAT, TOP_PHY_STAT_LN0_UNK23, 0, 10_000);
        if !settled { println!("apple-usbd: PHY lane status did not settle ({:#x})", self.core.read(TOP_PHY_STAT)); }
        self.pipe.mask(PIPE_NONSELECTED_OVERRIDE, PIPE_NATIVE_POWER_DOWN, 3);
        self.pipe.clear(PIPE_NONSELECTED_OVERRIDE, PIPE_NATIVE_RESET);
        self.core.write(BIST_OV_CFG, 0);
        self.core.set(BIST_CIOPHY_CFG1, BIST_CIOPHY_CFG1_CLK_EN);
        self.core.set(BIST_CIOPHY_CFG1, BIST_CIOPHY_CFG1_BIST_EN);
        self.set_mux(PIPE_MUX_DATA_USB3, PIPE_MUX_CLK_USB3);
        self.pipe.clear(PIPE_OVERRIDE, PIPE_OVERRIDE_RXVALID);
        self.pipe.clear(PIPE_OVERRIDE, PIPE_OVERRIDE_RXDETECT);
        if !self.pipe_unlock() { println!("apple-usbd: PIPE mux unlock not acknowledged"); }
        self.pipe_up = true;
        true
    }
}
