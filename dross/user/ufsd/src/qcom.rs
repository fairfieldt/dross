//! Qualcomm's host on SDM845, for the OnePlus 6T: vendor registers, the QMP PHY, and the clocks, rails and resets around them.
//!
//! **Unproven. Nothing here has run on silicon, and only its order is tested, against a recording fake.** QEMU's model has
//! neither PHY nor vendor registers, so no emulator can check a value. The sequence and tables follow Linux 7.0-rc6
//! (`ufs-qcom.c`, `phy-qcom-qmp-ufs.c`, `sdm845.dtsi`) and U-Boot's smaller driver, which is reported working on this SoC.
//! Left out, as neither needed to reach a device nor safe to write unproven: hardware clock gating, interrupt aggregation
//! timers, ICE, and Linux's per-vendor device quirks (PA_TACTIVATE and friends), which a real device may turn out to need.
//!
//! Whether ABL's state can be inherited is an open question, so both are possible. Reading a register with its clock off can
//! hang the bus or reset the phone, so `vote` comes first. Then `Handoff` is what to read to choose: either `Ufs::inherit`,
//! which touches no reset, PHY register or attribute, or `prepare_full` and `Ufs::bring_up` with this as its `Platform`. The
//! SMMU stream (`0x100`, mask `0xf`) belongs to the DMA backend, not to this.
use crate::hci::{Hardware, Hci, PowerMode, State, attr};
use crate::ufs::Platform;
use crate::{Error, Result};

/// Mainline SDM845 standard host window; ICE is a separate region and is never
/// delegated to this driver. Source: Linux v6.12 arch/arm64/boot/dts/qcom/sdm845.dtsi.
pub const HOST_BASE: u64 = 0x01d84000;
pub const HOST_BYTES: u64 = 0x2500;
pub const HOST_MAP_BYTES: u64 = 0x3000;
pub const PHY_BASE: u64 = 0x01d87000;
pub const PHY_BYTES: u64 = 0x1000;
pub const SMMU_STREAM: u32 = 0x100;
pub const SMMU_STREAM_MASK: u32 = 0xf;

/// Vendor registers in the controller's register space.
pub mod vendor {
    pub const CFG1: usize = 0xdc;
    pub const HW_VERSION: usize = 0xe4;
    pub const QUNIPRO_SEL: u32 = 1 << 0;
    pub const PHY_SOFT_RESET: u32 = 1 << 1;
    pub const DEVICE_REF_CLOCK: u32 = 1 << 26;
}

const SERDES_AT: usize = 0x000;
const TX_AT: [usize; 2] = [0x400, 0x800];
const RX_AT: [usize; 2] = [0x600, 0xa00];
const PCS_AT: usize = 0xc00;
const PHY_START: usize = PCS_AT;
const PHY_POWER_DOWN: usize = PCS_AT + 0x004;
const PHY_READY_STATUS: usize = PCS_AT + 0x160;
const START_SERDES: u32 = 1;
const POWER_UP: u32 = 1;
const PCS_READY: u32 = 1;

const MPHY_TX_FSM_STATE: u16 = 0x41;
const TX_FSM_HIBERN8: u32 = 1;
const DME_VS_CORE_CLK_CTRL: u16 = 0xd002;
const CORE_CLK_CYCLES_MASK: u32 = 0xff;
const CORE_CLK_DIV_EN: u32 = 1 << 8;

const PHY_READY_MS: u64 = 10;
const HIBERN8_MS: u64 = 100;
const RESET_ASSERT_US: u32 = 210;
const RESET_SETTLE_US: u32 = 1100;
const DEVICE_RESET_US: u32 = 15;
const REF_CLOCK_SETTLE_US: u32 = 2;

const CORE_CLOCK_HZ: u64 = 200_000_000;
const UNIPRO_CLOCK_HZ: u64 = 150_000_000;
const ICE_CLOCK_HZ: u64 = 300_000_000;
const UNIPRO_CYCLES_PER_US: u32 = (UNIPRO_CLOCK_HZ / 1_000_000) as u32;

/// `sdm845_ufsphy_serdes`, as (offset, value).
pub const SERDES: &[(u16, u8)] = &[
    (0x03c, 0x02), // SYS_CLK_CTRL
    (0x034, 0x04), // BIAS_EN_CLKBUFLR_EN
    (0x00c, 0x0a), // BG_TIMER
    (0x048, 0x07), // PLL_IVCO
    (0x15c, 0x06), // CMN_CONFIG
    (0x080, 0xd5), // SYSCLK_EN_SEL
    (0x088, 0x20), // RESETSM_CNTRL
    (0x138, 0x30), // CLK_SELECT
    (0x13c, 0x00), // HSCLK_SEL
    (0x090, 0x01), // LOCK_CMP_EN
    (0x0ec, 0x00), // VCO_TUNE_CTRL
    (0x154, 0x00), // CORE_CLK_EN
    (0x0f0, 0x04), // VCO_TUNE_MAP
    (0x164, 0x05), // SVS_MODE_CLK_SEL
    (0x104, 0xff), // VCO_TUNE_INITVAL1
    (0x108, 0x00), // VCO_TUNE_INITVAL2
    (0x0b0, 0x82), // DEC_START_MODE0
    (0x060, 0x06), // CP_CTRL_MODE0
    (0x068, 0x16), // PLL_RCTRL_MODE0
    (0x070, 0x36), // PLL_CCTRL_MODE0
    (0x0d8, 0x3f), // INTEGLOOP_GAIN0_MODE0
    (0x0dc, 0x00), // INTEGLOOP_GAIN1_MODE0
    (0x0f4, 0xda), // VCO_TUNE1_MODE0
    (0x0f8, 0x01), // VCO_TUNE2_MODE0
    (0x098, 0xff), // LOCK_CMP1_MODE0
    (0x09c, 0x0c), // LOCK_CMP2_MODE0
    (0x0b4, 0x98), // DEC_START_MODE1
    (0x064, 0x06), // CP_CTRL_MODE1
    (0x06c, 0x16), // PLL_RCTRL_MODE1
    (0x074, 0x36), // PLL_CCTRL_MODE1
    (0x0e0, 0x3f), // INTEGLOOP_GAIN0_MODE1
    (0x0e4, 0x00), // INTEGLOOP_GAIN1_MODE1
    (0x0fc, 0xc1), // VCO_TUNE1_MODE1
    (0x100, 0x00), // VCO_TUNE2_MODE1
    (0x0a4, 0x32), // LOCK_CMP1_MODE1
    (0x0a8, 0x0f), // LOCK_CMP2_MODE1
];

/// `sdm845_ufsphy_hs_b_serdes`, on top of `SERDES`: Linux and U-Boot both run this SoC at rate B.
pub const SERDES_RATE_B: &[(u16, u8)] = &[
    (0x0f0, 0x44), // VCO_TUNE_MAP
];

/// `sdm845_ufsphy_tx`, for each of the two lanes.
pub const TX: &[(u16, u8)] = &[
    (0x08c, 0x06), // LANE_MODE_1
    (0x044, 0x04), // RES_CODE_LANE_OFFSET_TX
    (0x048, 0x07), // RES_CODE_LANE_OFFSET_RX
];

/// `sdm845_ufsphy_rx`, for each of the two lanes.
pub const RX: &[(u16, u8)] = &[
    (0x108, 0x24), // SIGDET_LVL
    (0x104, 0x0f), // SIGDET_CNTRL
    (0x10c, 0x1e), // SIGDET_DEGLITCH_CNTRL
    (0x11c, 0x40), // RX_INTERFACE_MODE
    (0x030, 0x0b), // UCDR_FASTLOCK_FO_GAIN
    (0x07c, 0x5b), // RX_TERM_BW
    (0x0d4, 0x06), // RX_EQU_ADAPTOR_CNTRL2
    (0x0d8, 0x04), // RX_EQU_ADAPTOR_CNTRL3
    (0x0dc, 0x1b), // RX_EQU_ADAPTOR_CNTRL4
    (0x024, 0x04), // UCDR_SVS_SO_GAIN_HALF
    (0x028, 0x04), // UCDR_SVS_SO_GAIN_QUARTER
    (0x02c, 0x04), // UCDR_SVS_SO_GAIN
    (0x034, 0x4b), // UCDR_SO_SATURATION_AND_ENABLE
    (0x044, 0x81), // UCDR_PI_CONTROLS
    (0x03c, 0x80), // UCDR_FASTLOCK_COUNT_LOW
    (0x164, 0x59), // RX_MODE_00
];

/// `sdm845_ufsphy_pcs`.
pub const PCS: &[(u16, u8)] = &[
    (0x140, 0x6e), // RX_SIGDET_CTRL2
    (0x02c, 0x0a), // TX_LARGE_AMP_DRV_LVL
    (0x034, 0x02), // TX_SMALL_AMP_DRV_LVL
    (0x134, 0x03), // RX_SYM_RESYNC_CTRL
    (0x1bc, 0x43), // TX_MID_TERM_CTRL1
    (0x13c, 0x0f), // RX_SIGDET_CTRL1
    (0x138, 0x9a), // RX_MIN_HIBERN8_TIME
    (0x1c4, 0x02), // MULTI_LANE_CTRL1
];

/// Rails, power domain and bus votes: L20 is the device's VCC (2.96 V, up to 600 mA on fajita), L1 (0.88 V, 51 mA) and L26
/// (1.2 V, 15 mA) the PHY's. All but the GDSC go through RPMh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Supply {
    Gdsc,
    L20Vcc,
    L1PhyCore,
    L26PhyPll,
    UfsToDdrVote,
    CpuToUfsVote,
}

/// What the device tree lists for the controller and its PHY.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    Axi,
    AggreAxi,
    Ahb,
    Unipro,
    Cxo,
    PhyAux,
    ClkRef,
    Ice,
    TxSymbol0,
    RxSymbol0,
    RxSymbol1,
}

/// What this driver needs of the rest of the SoC, which it can't reach itself: GCC, TLMM and RPMh belong to another process,
/// and the PHY is in its own page. A step that's already done must succeed: these are votes.
pub trait Soc {
    fn supply_on(&mut self, supply: Supply) -> Result<()>;
    fn clock_on(&mut self, clock: Clock) -> Result<()>;
    fn clock_rate(&mut self, clock: Clock, hz: u64) -> Result<()>;
    /// `GCC_UFS_PHY_BCR`.
    fn core_reset(&mut self, asserted: bool) -> Result<()>;
    /// The device's reset line, GPIO 150, active low.
    fn device_reset(&mut self, asserted: bool) -> Result<()>;
    fn phy_read(&self, offset: usize) -> u32;
    fn phy_write(&mut self, offset: usize, value: u32);
    fn delay_us(&mut self, us: u32);
}

/// What firmware left, read without changing anything. Only after `vote`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handoff {
    pub state: State,
    pub hardware_version: u32,
    pub config: u32,
}

impl Handoff {
    pub fn read<H: Hardware>(hci: &Hci<H>) -> Handoff {
        Handoff { state: hci.state(), hardware_version: hci.read(vendor::HW_VERSION), config: hci.read(vendor::CFG1) }
    }
    /// The link is up and idle, on Qualcomm's UniPro: what `Ufs::inherit` could take.
    pub fn inheritable(&self) -> bool {
        self.state.running() && self.config & vendor::QUNIPRO_SEL != 0
    }
}

pub struct Sdm845<S: Soc> {
    soc: S,
}

impl<S: Soc> Sdm845<S> {
    pub fn new(soc: S) -> Sdm845<S> {
        Sdm845 { soc }
    }

    /// What every path needs before any controller register is touched. Only votes: nothing here should disturb a
    /// controller that's already running. The symbol clocks stay out, since they come from the PHY's PLL.
    pub fn vote(&mut self) -> Result<()> {
        for supply in [Supply::Gdsc, Supply::L20Vcc, Supply::L1PhyCore, Supply::L26PhyPll, Supply::UfsToDdrVote, Supply::CpuToUfsVote] {
            self.soc.supply_on(supply)?;
        }
        for clock in [Clock::Cxo, Clock::Ahb, Clock::Axi, Clock::AggreAxi, Clock::Unipro, Clock::Ice, Clock::PhyAux, Clock::ClkRef] {
            self.soc.clock_on(clock)?;
        }
        Ok(())
    }

    /// Before a full init: the rates of the device tree's fast operating point, which Linux sets before enabling anything,
    /// the votes, and a pulse on the device's reset line.
    pub fn prepare_full(&mut self) -> Result<()> {
        self.soc.clock_rate(Clock::Axi, CORE_CLOCK_HZ)?;
        self.soc.clock_rate(Clock::Unipro, UNIPRO_CLOCK_HZ)?;
        self.soc.clock_rate(Clock::Ice, ICE_CLOCK_HZ)?;
        self.vote()?;
        self.soc.device_reset(true)?;
        self.soc.delay_us(DEVICE_RESET_US);
        self.soc.device_reset(false)?;
        self.soc.delay_us(DEVICE_RESET_US);
        Ok(())
    }

    fn phy_table(&mut self, base: usize, table: &[(u16, u8)]) {
        for &(offset, value) in table {
            self.soc.phy_write(base + offset as usize, value as u32);
        }
    }
}

fn set_bits<H: Hardware>(hci: &mut Hci<H>, offset: usize, bits: u32) {
    let value = hci.read(offset);
    hci.write(offset, value | bits);
}

fn clear_bits<H: Hardware>(hci: &mut Hci<H>, offset: usize, bits: u32) {
    let value = hci.read(offset);
    hci.write(offset, value & !bits);
}

impl<S: Soc, H: Hardware> Platform<H> for Sdm845<S> {
    /// Controller reset, then the PHY's tables under its soft reset, then the lane clocks it now drives.
    fn before_enable(&mut self, hci: &mut Hci<H>) -> Result<()> {
        self.soc.core_reset(true)?;
        self.soc.delay_us(RESET_ASSERT_US);
        self.soc.core_reset(false)?;
        self.soc.delay_us(RESET_SETTLE_US);

        let power = self.soc.phy_read(PHY_POWER_DOWN);
        self.soc.phy_write(PHY_POWER_DOWN, power | POWER_UP);
        set_bits(hci, vendor::CFG1, vendor::PHY_SOFT_RESET);
        self.phy_table(SERDES_AT, SERDES);
        for lane in 0..2 {
            self.phy_table(TX_AT[lane], TX);
            self.phy_table(RX_AT[lane], RX);
        }
        self.phy_table(PCS_AT, PCS);
        self.phy_table(SERDES_AT, SERDES_RATE_B);
        clear_bits(hci, vendor::CFG1, vendor::PHY_SOFT_RESET);

        let start = self.soc.phy_read(PHY_START);
        self.soc.phy_write(PHY_START, start | START_SERDES);
        let end = hci.deadline(PHY_READY_MS);
        while self.soc.phy_read(PHY_READY_STATUS) & PCS_READY == 0 {
            if hci.expired(end) {
                return Err(Error::Timeout);
            }
            hci.pause();
        }
        set_bits(hci, vendor::CFG1, vendor::QUNIPRO_SEL);
        for clock in [Clock::TxSymbol0, Clock::RxSymbol0, Clock::RxSymbol1] {
            self.soc.clock_on(clock)?;
        }
        Ok(())
    }

    /// The PHY should have moved from disabled to hibernate.
    fn after_enable(&mut self, hci: &mut Hci<H>) -> Result<()> {
        let end = hci.deadline(HIBERN8_MS);
        while hci.dme_get(MPHY_TX_FSM_STATE, 0)? != TX_FSM_HIBERN8 {
            if hci.expired(end) {
                return Err(Error::Timeout);
            }
            hci.pause();
        }
        Ok(())
    }

    /// Tells UniPro its core clock, and turns off line control commands, which some devices have trouble with.
    fn before_link_startup(&mut self, hci: &mut Hci<H>) -> Result<()> {
        let control = hci.dme_get(DME_VS_CORE_CLK_CTRL, 0)?;
        let control = control & !(CORE_CLK_CYCLES_MASK | CORE_CLK_DIV_EN) | UNIPRO_CYCLES_PER_US;
        hci.dme_set(DME_VS_CORE_CLK_CTRL, 0, control)?;
        hci.dme_set(attr::PA_LOCAL_TX_LCC_ENABLE, 0, 0)
    }

    /// HS-G3 at most, as both Linux and U-Boot limit controllers older than v5, at rate B. The device needs its reference
    /// clock for high speed.
    fn device_ready(&mut self, hci: &mut Hci<H>) -> Result<()> {
        const GEAR_LIMIT: u32 = 3;
        const RATE_B: u32 = 2;
        let mode: PowerMode = hci.negotiate(GEAR_LIMIT, RATE_B)?;
        set_bits(hci, vendor::CFG1, vendor::DEVICE_REF_CLOCK);
        let _ = hci.read(vendor::CFG1);
        hci.delay_us(REF_CLOCK_SETTLE_US);
        hci.change_power_mode(mode)
    }
}
