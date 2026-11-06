//! What SDM845 puts around the core: the `dwc3-qcom` wrapper, the QUSB2 PHY, the GDSC, the clocks and the rails. Values and order
//! come from Linux's `dwc3-qcom.c`, `phy-qcom-qusb2.c`, `gcc-sdm845.c` and the fajita device tree.
//!
//! **This can only be checked for sequence and order.** The tests compare the steps with those sources; no test can show that
//! the PHY's analog tuning is right, that a clock runs or that these registers are reachable from EL1 under QHEE. Nor is it known
//! what ABL leaves on. `power_up` and `phy_up` are separate from `Driver::attach`, which only needs a clocked core, so a controller
//! inherited from the bootloader and a full init both work: the first skips these two calls. Which to use awaits a phone.
//! A full init resets the PHY, which would end an EUD debug session started from U-Boot.
use crate::{Bus, Error};

pub const CORE_BASE: u64 = 0x0a60_0000;
pub const CORE_BYTES: u64 = 0xcd00;
pub const QSCRATCH_BASE: u64 = 0x0a6f_8800;
pub const QSCRATCH_BYTES: u64 = 0x400;
pub const QUSB2_BASE: u64 = 0x088e_2000;
pub const QUSB2_BYTES: u64 = 0x400;
pub const GCC_BASE: u64 = 0x0010_0000;
pub const GCC_BYTES: u64 = 0x1f_0000;
/// The fuse holding the PHY's HS TX trim: QFPROM 0x784000 + 0x1eb, bits 1..5.
pub const HSTX_TRIM_FUSE: u64 = 0x0078_41eb;
/// `iommus = <&apps_smmu 0x740 0>`. Nothing reaches memory until this stream has a mapping.
pub const SMMU_STREAM: u32 = 0x740;
/// GIC_SPI 133. The driver polls for now, as rv-net does.
pub const CORE_INTID: u32 = 165;

const QSCRATCH_GENERAL_CFG: u32 = 0x08;
const PIPE_UTMI_CLK_SEL: u32 = 1 << 0;
const PIPE3_PHYSTATUS_SW: u32 = 1 << 3;
const PIPE_UTMI_CLK_DIS: u32 = 1 << 8;
const QSCRATCH_HS_PHY_CTRL: u32 = 0x10;
const UTMI_OTG_VBUS_VALID: u32 = 1 << 20;
const SW_SESSVLD_SEL: u32 = 1 << 28;
const QSCRATCH_SS_PHY_CTRL: u32 = 0x30;
const LANE0_PWR_PRESENT: u32 = 1 << 24;

const PORT_POWERDOWN: u32 = 0x210;
const POWER_DOWN: u32 = 1 << 0;
const PWR_CTRL1_CLAMP_N_EN: u32 = 1 << 1;
const PWR_CTRL1_VREF_SUPPLY_TRIM: u32 = 1 << 5;
const PLL_STATUS: u32 = 0x1a0;
const CORE_READY_STATUS: u32 = 1 << 0;
const IMP_CTRL1: u32 = 0x220;
const PORT_TUNE1: u32 = 0x240;
/// Linux's `qusb2_v2_init_tbl`, in its order.
const QUSB2_INIT: [(u32, u32); 16] = [
    (0x04, 0x03),  // PLL_ANALOG_CONTROLS_TWO
    (0x18c, 0x7c), // PLL_CLOCK_INVERTERS
    (0x2c, 0x80),  // PLL_CMODE
    (0x184, 0x0a), // PLL_LOCK_DELAY
    (0xb4, 0x19),  // PLL_DIGITAL_TIMERS_TWO
    (0x194, 0x40), // PLL_BIAS_CONTROL_1
    (0x198, 0x20), // PLL_BIAS_CONTROL_2
    (0x214, 0x21), // PWR_CTRL2
    (IMP_CTRL1, 0x00),
    (0x224, 0x58), // IMP_CTRL2
    (PORT_TUNE1, 0x30),
    (0x244, 0x29), // PORT_TUNE2
    (0x248, 0xca), // PORT_TUNE3
    (0x24c, 0x04), // PORT_TUNE4
    (0x250, 0x03), // PORT_TUNE5
    (0x23c, 0x00), // CHG_CTRL2
];
/// sdm845-oneplus-common.dtsi: `qcom,imp-res-offset-value`.
const IMP_RES_OFFSET: u32 = 8;
/// `QUSB2_V2_HSTX_TRIM_21_6_MA`, unless the fuse has a value for this unit.
const HSTX_TRIM_DEFAULT: u32 = 0x4;
/// `QUSB2_V2_PREEMPHASIS_5_PERCENT`.
const PREEMPHASIS: u32 = 1;
const PREEMPHASIS_WIDTH_HALF_BIT: u32 = 1 << 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rail {
    /// `vdd`, L1 at 0.88 V.
    L1,
    /// `vdda-pll`, L12 at 1.8 V.
    L12,
    /// `vdda-phy-dpdm`, L24 at 3.088 V.
    L24,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    CfgNocAxi,
    Master,
    AggreAxi,
    Sleep,
    MockUtmi,
    PhyCfgAhb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reset {
    Controller,
    Phy,
}

/// What other parts of the SoC must do for USB. The proposal puts GCC and RPMh in a trusted `socd`, so this is the seam. `Gcc`
/// below is the GCC half, for whichever process ends up holding those registers.
pub trait Soc {
    /// Through RPMh, unless the rail turns out to be on already.
    fn rail_on(&mut self, rail: Rail) -> Result<(), Error>;
    /// `usb-ddr` and `apps-usb`: 240 and 700 MBps to memory for high speed, 40 MBps peak for register access.
    fn vote_interconnect(&mut self) -> Result<(), Error>;
    fn set_clock_rates(&mut self) -> Result<(), Error>;
    fn gdsc_on(&mut self) -> Result<(), Error>;
    fn reset(&mut self, which: Reset, asserted: bool) -> Result<(), Error>;
    fn clock_on(&mut self, clock: Clock) -> Result<(), Error>;
    /// The unit's trim fuse, if it has been read: the byte at `HSTX_TRIM_FUSE`, shifted down, four bits.
    fn hstx_trim(&mut self) -> Option<u8>;
    fn delay_us(&mut self, us: u32);
}

/// The wrapper's half of power-up. Linux votes the interconnect after probing the core; here it comes first, since the register
/// path to the core is one of the two votes. Core registers can be read when this returns.
pub fn power_up<S: Soc, Q: Bus>(soc: &mut S, qscratch: &mut Q) -> Result<(), Error> {
    soc.vote_interconnect()?;
    soc.gdsc_on()?;
    soc.reset(Reset::Controller, true)?;
    soc.delay_us(10);
    soc.reset(Reset::Controller, false)?;
    // These RCGs are "shared": Linux records assigned-clock-rates early but writes them when the clocks first turn on.
    soc.set_clock_rates()?;
    for clock in [Clock::CfgNocAxi, Clock::Master, Clock::AggreAxi, Clock::Sleep, Clock::MockUtmi] {
        soc.clock_on(clock)?;
    }
    // `qcom,select-utmi-as-pipe-clk`: USB 2 only, so there is no PIPE clock to wait for.
    qscratch.update(QSCRATCH_GENERAL_CFG, 0, PIPE_UTMI_CLK_DIS);
    qscratch.delay_us(100);
    qscratch.update(QSCRATCH_GENERAL_CFG, 0, PIPE_UTMI_CLK_SEL | PIPE3_PHYSTATUS_SW);
    qscratch.delay_us(100);
    qscratch.update(QSCRATCH_GENERAL_CFG, PIPE_UTMI_CLK_DIS, 0);
    // No Type-C driver reports VBUS on PMI8998, so the wrapper says it's there. An unplug then raises no disconnect event.
    qscratch.update(QSCRATCH_SS_PHY_CTRL, 0, LANE0_PWR_PRESENT);
    qscratch.update(QSCRATCH_HS_PHY_CTRL, 0, UTMI_OTG_VBUS_VALID | SW_SESSVLD_SEL);
    Ok(())
}

/// Linux's `qusb2_phy_init`. Call it between `Driver::attach` and `Driver::start`. The reference clock is single-ended on this
/// PHY, so it doesn't turn on RPMH_CXO.
pub fn phy_up<S: Soc, P: Bus>(soc: &mut S, phy: &mut P) -> Result<(), Error> {
    for rail in [Rail::L1, Rail::L12, Rail::L24] {
        soc.rail_on(rail)?;
    }
    soc.clock_on(Clock::PhyCfgAhb)?;
    soc.reset(Reset::Phy, true)?;
    soc.delay_us(100);
    soc.reset(Reset::Phy, false)?;
    phy.update(PORT_POWERDOWN, 0, PWR_CTRL1_VREF_SUPPLY_TRIM | PWR_CTRL1_CLAMP_N_EN | POWER_DOWN);
    for (offset, value) in QUSB2_INIT {
        phy.write(offset, value);
    }
    phy.update(IMP_CTRL1, 0x3f, IMP_RES_OFFSET);
    phy.update(PORT_TUNE1, 0xf0, HSTX_TRIM_DEFAULT << 4);
    phy.update(PORT_TUNE1, 0x03, PREEMPHASIS);
    phy.update(PORT_TUNE1, 0, PREEMPHASIS_WIDTH_HALF_BIT);
    // A fused value replaces the board's default. Zero means this unit wasn't fused.
    if let Some(trim) = soc.hstx_trim().filter(|&trim| trim != 0) {
        phy.update(PORT_TUNE1, 0xf0, (trim as u32 & 0xf) << 4);
    }
    phy.update(PORT_POWERDOWN, POWER_DOWN, 0);
    soc.delay_us(150);
    soc.delay_us(100);
    if phy.read(PLL_STATUS) & 0xff & CORE_READY_STATUS == 0 {
        return Err(Error::Power("QUSB2 PLL lock"));
    }
    Ok(())
}

/// Offsets from `GCC_BASE`, from Linux's `gcc-sdm845.c`. None is on the pages Linux's commit says reset the phone when probed
/// (`0x147000`, `0x14b000`), but that scan covered branch and RCG clocks only, so the proposal's advice to check GDSC and reset
/// registers on a phone first still applies.
const GDSC_USB30_PRIM: u32 = 0xf004;
const BCR_USB30_PRIM: u32 = 0xf000;
const BCR_QUSB2PHY_PRIM: u32 = 0x12000;
const CBCR_CFG_NOC_USB3_PRIM_AXI: u32 = 0x502c;
const CBCR_USB30_PRIM_MASTER: u32 = 0xf00c;
const CBCR_AGGRE_USB3_PRIM_AXI: u32 = 0x8201c;
const CBCR_USB30_PRIM_SLEEP: u32 = 0xf010;
const CBCR_USB30_PRIM_MOCK_UTMI: u32 = 0xf014;
const CBCR_USB_PHY_CFG_AHB2PHY: u32 = 0x6a004;
const RCG_USB30_PRIM_MASTER: u32 = 0xf018;
const RCG_USB30_PRIM_MOCK_UTMI: u32 = 0xf030;

const GDSC_SW_COLLAPSE: u32 = 1 << 0;
const GDSC_HW_CONTROL: u32 = 1 << 1;
const GDSC_SW_OVERRIDE: u32 = 1 << 2;
const GDSC_WAIT_MASK: u32 = 0xfff << 12;
const GDSC_WAIT: u32 = 2 << 20 | 8 << 16 | 2 << 12;
/// The POLL_CFG_GDSCR flag: this GDSC reports through the register after GDSCR.
const GDSC_CFG_OFFSET: u32 = 4;
const GDSC_POWER_UP_COMPLETE: u32 = 1 << 16;
const GDSC_TIMEOUT_US: u64 = 2000;
const CBCR_ENABLE: u32 = 1 << 0;
const CBCR_HW_GATED: u32 = 1 << 1;
const CBCR_OFF: u32 = 1 << 31;
const CBCR_TIMEOUT_US: u64 = 200;
const RCG_CMD_UPDATE: u32 = 1 << 0;
const RCG_CMD_ROOT_EN: u32 = 1 << 1;
const RCG_CMD_ROOT_OFF: u32 = 1 << 31;
const RCG_CFG_OFFSET: u32 = 4;
const RCG_CFG_MASK: u32 = 1 << 20 | 3 << 12 | 7 << 8 | 0x1f;
const RCG_TIMEOUT_US: u64 = 500;
/// The tree asks for 150 MHz, which isn't in Linux's table, so `qcom_find_freq` rounds up to GPLL0 / 3: 200 MHz. U-Boot picks
/// 133.33 MHz instead, and both are reported to work at high speed.
const MASTER_CFG: u32 = 1 << 8 | (2 * 3 - 1);
/// 19.2 MHz from CXO, not divided.
const MOCK_UTMI_CFG: u32 = 1;

pub struct Gcc<B: Bus> {
    pub bus: B,
}

impl<B: Bus> Gcc<B> {
    pub fn gdsc_on(&mut self) -> Result<(), Error> {
        self.bus.update(GDSC_USB30_PRIM, GDSC_HW_CONTROL | GDSC_SW_OVERRIDE | GDSC_WAIT_MASK, GDSC_WAIT);
        self.bus.update(GDSC_USB30_PRIM, GDSC_SW_COLLAPSE, 0);
        if self.bus.poll(GDSC_USB30_PRIM + GDSC_CFG_OFFSET, GDSC_TIMEOUT_US, |value| value & GDSC_POWER_UP_COMPLETE != 0) {
            Ok(())
        } else {
            Err(Error::Power("USB30_PRIM_GDSC"))
        }
    }

    pub fn reset(&mut self, which: Reset, asserted: bool) {
        let register = match which {
            Reset::Controller => BCR_USB30_PRIM,
            Reset::Phy => BCR_QUSB2PHY_PRIM,
        };
        self.bus.update(register, 1, asserted as u32);
    }

    pub fn clock_on(&mut self, clock: Clock) -> Result<(), Error> {
        let register = match clock {
            Clock::CfgNocAxi => CBCR_CFG_NOC_USB3_PRIM_AXI,
            Clock::Master => CBCR_USB30_PRIM_MASTER,
            Clock::AggreAxi => CBCR_AGGRE_USB3_PRIM_AXI,
            Clock::Sleep => CBCR_USB30_PRIM_SLEEP,
            Clock::MockUtmi => CBCR_USB30_PRIM_MOCK_UTMI,
            Clock::PhyCfgAhb => CBCR_USB_PHY_CFG_AHB2PHY,
        };
        self.bus.update(register, 0, CBCR_ENABLE);
        // The status bit means nothing in hardware-gated mode, which only this clock has.
        if register == CBCR_USB_PHY_CFG_AHB2PHY && self.bus.read(register) & CBCR_HW_GATED != 0 {
            return Ok(());
        }
        if self.bus.poll(register, CBCR_TIMEOUT_US, |value| value & CBCR_OFF == 0) {
            Ok(())
        } else {
            Err(Error::Power("USB clock"))
        }
    }

    pub fn set_clock_rates(&mut self) -> Result<(), Error> {
        // An update only takes effect on a running root, so Linux forces each one on around it.
        for (register, config) in [(RCG_USB30_PRIM_MASTER, MASTER_CFG), (RCG_USB30_PRIM_MOCK_UTMI, MOCK_UTMI_CFG)] {
            self.bus.update(register, 0, RCG_CMD_ROOT_EN);
            let on = self.bus.poll(register, RCG_TIMEOUT_US, |value| value & RCG_CMD_ROOT_OFF == 0);
            self.bus.update(register + RCG_CFG_OFFSET, RCG_CFG_MASK, config);
            self.bus.update(register, 0, RCG_CMD_UPDATE);
            let updated = self.bus.poll(register, RCG_TIMEOUT_US, |value| value & RCG_CMD_UPDATE == 0);
            self.bus.update(register, RCG_CMD_ROOT_EN, 0);
            if !on || !updated {
                return Err(Error::Power("USB clock rate"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    #[derive(Debug, PartialEq, Eq, Clone)]
    enum Step {
        Rail(Rail),
        Vote,
        Rates,
        Gdsc,
        Reset(Reset, bool),
        Clock(Clock),
        Delay(u32),
        Write(&'static str, u32, u32),
    }

    type Log = Rc<RefCell<Vec<Step>>>;

    struct Regs {
        name: &'static str,
        values: BTreeMap<u32, u32>,
        log: Log,
        now: u64,
    }
    impl Regs {
        fn new(name: &'static str, log: &Log) -> Regs {
            Regs { name, values: BTreeMap::new(), log: log.clone(), now: 0 }
        }
    }
    impl Bus for Regs {
        fn read(&mut self, offset: u32) -> u32 {
            self.now += 1;
            self.values.get(&offset).copied().unwrap_or(0)
        }
        fn write(&mut self, offset: u32, value: u32) {
            self.log.borrow_mut().push(Step::Write(self.name, offset, value));
            // An RCG's update bit clears once the update has taken.
            let settled = if self.name == "gcc" && (offset == RCG_USB30_PRIM_MASTER || offset == RCG_USB30_PRIM_MOCK_UTMI) {
                value & !RCG_CMD_UPDATE
            } else {
                value
            };
            self.values.insert(offset, settled);
        }
        fn now_us(&mut self) -> u64 {
            self.now += 1;
            self.now
        }
        fn delay_us(&mut self, us: u32) {
            self.log.borrow_mut().push(Step::Delay(us));
        }
    }

    struct Recorder {
        log: Log,
        trim: Option<u8>,
    }
    impl Soc for Recorder {
        fn rail_on(&mut self, rail: Rail) -> Result<(), Error> {
            self.log.borrow_mut().push(Step::Rail(rail));
            Ok(())
        }
        fn vote_interconnect(&mut self) -> Result<(), Error> {
            self.log.borrow_mut().push(Step::Vote);
            Ok(())
        }
        fn set_clock_rates(&mut self) -> Result<(), Error> {
            self.log.borrow_mut().push(Step::Rates);
            Ok(())
        }
        fn gdsc_on(&mut self) -> Result<(), Error> {
            self.log.borrow_mut().push(Step::Gdsc);
            Ok(())
        }
        fn reset(&mut self, which: Reset, asserted: bool) -> Result<(), Error> {
            self.log.borrow_mut().push(Step::Reset(which, asserted));
            Ok(())
        }
        fn clock_on(&mut self, clock: Clock) -> Result<(), Error> {
            self.log.borrow_mut().push(Step::Clock(clock));
            Ok(())
        }
        fn hstx_trim(&mut self) -> Option<u8> {
            self.trim
        }
        fn delay_us(&mut self, us: u32) {
            self.log.borrow_mut().push(Step::Delay(us));
        }
    }

    #[test]
    fn power_up_runs_in_the_order_linux_does() {
        let log = Log::default();
        let mut soc = Recorder { log: log.clone(), trim: None };
        let mut qscratch = Regs::new("qscratch", &log);
        power_up(&mut soc, &mut qscratch).unwrap();
        let steps = log.borrow().clone();
        use Step::*;
        assert_eq!(
            steps,
            [
                Vote,
                Gdsc,
                Reset(super::Reset::Controller, true),
                Delay(10),
                Reset(super::Reset::Controller, false),
                Rates,
                Clock(super::Clock::CfgNocAxi),
                Clock(super::Clock::Master),
                Clock(super::Clock::AggreAxi),
                Clock(super::Clock::Sleep),
                Clock(super::Clock::MockUtmi),
                Write("qscratch", 0x08, 0x100),
                Delay(100),
                Write("qscratch", 0x08, 0x109),
                Delay(100),
                Write("qscratch", 0x08, 0x009),
                Write("qscratch", 0x30, 1 << 24),
                Write("qscratch", 0x10, 1 << 20 | 1 << 28),
            ]
        );
    }

    fn phy_run(trim: Option<u8>, locked: bool) -> (Result<(), Error>, Vec<Step>, Regs) {
        let log = Log::default();
        let mut soc = Recorder { log: log.clone(), trim };
        let mut phy = Regs::new("phy", &log);
        phy.values.insert(PLL_STATUS, locked as u32);
        let result = phy_up(&mut soc, &mut phy);
        let steps = log.borrow().clone();
        (result, steps, phy)
    }

    #[test]
    fn phy_up_writes_linuxs_table_between_power_down_and_power_up() {
        let (result, steps, phy) = phy_run(None, true);
        result.unwrap();
        use Step::*;
        assert_eq!(
            steps[..7],
            [
                Rail(super::Rail::L1),
                Rail(super::Rail::L12),
                Rail(super::Rail::L24),
                Clock(super::Clock::PhyCfgAhb),
                Reset(super::Reset::Phy, true),
                Delay(100),
                Reset(super::Reset::Phy, false),
            ]
        );
        assert_eq!(steps[7], Write("phy", 0x210, 0x23));
        let table: Vec<_> = steps[8..24].iter().cloned().collect();
        let expected: Vec<_> = [
            (0x004, 0x03),
            (0x18c, 0x7c),
            (0x02c, 0x80),
            (0x184, 0x0a),
            (0x0b4, 0x19),
            (0x194, 0x40),
            (0x198, 0x20),
            (0x214, 0x21),
            (0x220, 0x00),
            (0x224, 0x58),
            (0x240, 0x30),
            (0x244, 0x29),
            (0x248, 0xca),
            (0x24c, 0x04),
            (0x250, 0x03),
            (0x23c, 0x00),
        ]
        .into_iter()
        .map(|(offset, value)| Write("phy", offset, value))
        .collect();
        assert_eq!(table, expected);
        // Impedance offset 8; TUNE1 0x30 becomes trim 4, preemphasis 1, half-bit width.
        assert_eq!(phy.values[&0x220], 8);
        assert_eq!(phy.values[&0x240], 0x45);
        assert_eq!(steps[steps.len() - 3], Write("phy", 0x210, 0x22));
        assert_eq!(steps[steps.len() - 2..], [Delay(150), Delay(100)]);
    }

    #[test]
    fn the_fuse_replaces_the_boards_trim_unless_it_reads_zero() {
        assert_eq!(phy_run(Some(0x9), true).2.values[&0x240], 0x95);
        assert_eq!(phy_run(Some(0), true).2.values[&0x240], 0x45);
    }

    #[test]
    fn a_pll_that_does_not_lock_is_an_error() {
        assert_eq!(phy_run(None, false).0, Err(Error::Power("QUSB2 PLL lock")));
    }

    #[test]
    fn gcc_registers_match_linux() {
        let log = Log::default();
        let mut gcc = Gcc { bus: Regs::new("gcc", &log) };
        gcc.bus.values.insert(0xf008, GDSC_POWER_UP_COMPLETE);
        gcc.gdsc_on().unwrap();
        assert_eq!(gcc.bus.values[&0xf004], 0x282000);
        gcc.reset(Reset::Controller, true);
        assert_eq!(gcc.bus.values[&0xf000], 1);
        gcc.reset(Reset::Controller, false);
        assert_eq!(gcc.bus.values[&0xf000], 0);
        gcc.reset(Reset::Phy, true);
        assert_eq!(gcc.bus.values[&0x12000], 1);
        gcc.clock_on(Clock::Master).unwrap();
        assert_eq!(gcc.bus.values[&0xf00c], 1);
        gcc.clock_on(Clock::AggreAxi).unwrap();
        assert_eq!(gcc.bus.values[&0x8201c], 1);
        gcc.set_clock_rates().unwrap();
        assert_eq!(gcc.bus.values[&(0xf018 + 4)], 0x105);
        assert_eq!(gcc.bus.values[&(0xf030 + 4)], 0x001);
    }

    #[test]
    fn stuck_gcc_status_is_bounded() {
        let log = Log::default();
        let mut gcc = Gcc { bus: Regs::new("gcc", &log) };
        assert_eq!(gcc.gdsc_on(), Err(Error::Power("USB30_PRIM_GDSC")));
        gcc.bus.values.insert(0xf00c, CBCR_OFF);
        // Writing the enable leaves CLK_OFF set, as a clock that never starts would.
        assert_eq!(gcc.clock_on(Clock::Master), Err(Error::Power("USB clock")));
    }

    #[test]
    fn no_gcc_register_here_is_on_a_page_known_to_reset_the_phone() {
        for offset in [
            GDSC_USB30_PRIM,
            BCR_USB30_PRIM,
            BCR_QUSB2PHY_PRIM,
            CBCR_CFG_NOC_USB3_PRIM_AXI,
            CBCR_USB30_PRIM_MASTER,
            CBCR_AGGRE_USB3_PRIM_AXI,
            CBCR_USB30_PRIM_SLEEP,
            CBCR_USB30_PRIM_MOCK_UTMI,
            CBCR_USB_PHY_CFG_AHB2PHY,
            RCG_USB30_PRIM_MASTER,
            RCG_USB30_PRIM_MOCK_UTMI,
        ] {
            let page = (GCC_BASE + offset as u64) & !0xfff;
            assert!(page != 0x147000 && page != 0x14b000, "{offset:#x}");
        }
    }
}
