//! What SDM845 puts around the core and this driver owns: the `dwc3-qcom` wrapper ("QSCRATCH") and the QUSB2 PHY's own
//! registers. GCC (power domain, resets, rates, branches) and RPMh (rails, bus votes) belong to the kernel's USB power profile
//! (`qcom_platform::usb`), which has run when this starts: the core is clocked and out of reset, the PHY just reset.
//!
//! **This can only be checked for sequence and order.** The tests compare the steps with Linux v6.12 `dwc3-qcom.c` and the
//! OnePlus kernel's `phy-msm-qusb-v2.c`; no test can show that the PHY's analog tuning is right.
use crate::{Bus, Error};

pub const CORE_BASE: u64 = 0x0a60_0000;
pub const CORE_BYTES: u64 = 0xcd00;
pub const QSCRATCH_BASE: u64 = 0x0a6f_8800;
pub const QSCRATCH_BYTES: u64 = 0x400;
pub const QUSB2_BASE: u64 = 0x088e_2000;
pub const QUSB2_BYTES: u64 = 0x400;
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

/// PWR_CTRL1 (stock `qcom,qusb-phy-reg-offset` entry 2) and its POWER_DOWN bit.
const PORT_POWERDOWN: u32 = 0x210;
const POWER_DOWN: u32 = 1 << 0;
/// PLL_COMMON_STATUS_ONE (entry 1) and CORE_READY_STATUS.
pub const PLL_STATUS: u32 = 0x1a0;
const CORE_READY_STATUS: u32 = 1 << 0;
/// The longest init sequence taken from the tree: the stock one has 18 writes.
pub const MAX_WRITES: usize = 32;

/// `qcom,qusb-phy-init-seq` of the handed tree, as (offset, value) writes in order. The kernel admits only the sequences
/// read in the stock trees (base, enchilada and fajita overlays) and publishes the one this boot's tree holds (`qcom-usb-phy-seq`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhyTable {
    writes: [(u32, u32); MAX_WRITES],
    count: usize,
}

impl PhyTable {
    /// `VALUE@OFFSET` pairs in hex, separated by commas: `23@210,03@4,...`.
    pub fn parse(text: &str) -> Option<PhyTable> {
        let mut table = PhyTable { writes: [(0, 0); MAX_WRITES], count: 0 };
        for pair in text.split(',') {
            let (value, offset) = pair.split_once('@')?;
            let value = u32::from_str_radix(value, 16).ok().filter(|&v| v <= 0xff)?;
            let offset = u32::from_str_radix(offset, 16).ok().filter(|&o| o % 4 == 0 && (o as u64) < QUSB2_BYTES)?;
            if table.count == MAX_WRITES {
                return None;
            }
            table.writes[table.count] = (offset, value);
            table.count += 1;
        }
        (table.count != 0).then_some(table)
    }
    pub fn writes(&self) -> &[(u32, u32)] {
        &self.writes[..self.count]
    }
    /// The PORT_TUNE1 value it writes, for the report.
    pub fn tune1(&self) -> Option<u32> {
        self.writes().iter().rev().find(|(offset, _)| *offset == 0x240).map(|(_, value)| *value)
    }
}

/// Linux `dwc3_qcom_select_utmi_clk` (`qcom,select-utmi-as-pipe-clk`: USB 2 only, so no PIPE clock), then
/// `dwc3_qcom_vbus_override_enable(true)`, for this tree's peripheral-only port with no VBUS sense. Core registers can be read
/// when this returns.
pub fn wrapper_up<Q: Bus>(qscratch: &mut Q) {
    qscratch.update(QSCRATCH_GENERAL_CFG, 0, PIPE_UTMI_CLK_DIS);
    qscratch.delay_us(100);
    qscratch.update(QSCRATCH_GENERAL_CFG, 0, PIPE_UTMI_CLK_SEL | PIPE3_PHYSTATUS_SW);
    qscratch.delay_us(100);
    qscratch.update(QSCRATCH_GENERAL_CFG, PIPE_UTMI_CLK_DIS, 0);
    // An unplug then raises no disconnect event: it looks like a suspend.
    qscratch.update(QSCRATCH_SS_PHY_CTRL, 0, LANE0_PWR_PRESENT);
    qscratch.update(QSCRATCH_HS_PHY_CTRL, 0, UTMI_OTG_VBUS_VALID | SW_SESSVLD_SEL);
}

/// The stock `qusb_phy_init` after its reset (which the kernel profile did): power down, the tree's sequence, power up, then
/// 150 us for the PLL. The trim fuse is not read: the table's TUNE1 stands, as mainline does when the fuse reads zero. Call it
/// between `Driver::attach` and `Driver::start`, as Linux's `dwc3_core_init` calls `phy_init` before its soft reset.
pub fn phy_up<P: Bus>(phy: &mut P, table: &PhyTable) -> Result<u32, Error> {
    phy.update(PORT_POWERDOWN, 0, POWER_DOWN);
    for &(offset, value) in table.writes() {
        phy.write(offset, value);
    }
    phy.update(PORT_POWERDOWN, POWER_DOWN, 0);
    phy.delay_us(160);
    let status = phy.read(PLL_STATUS) & 0xff;
    if status & CORE_READY_STATUS == 0 {
        return Err(Error::Power("QUSB2 PLL lock"));
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Debug, PartialEq, Eq, Clone)]
    enum Step {
        Delay(u32),
        Write(u32, u32),
    }

    #[derive(Default)]
    struct Regs {
        values: BTreeMap<u32, u32>,
        log: Vec<Step>,
    }
    impl Bus for Regs {
        fn read(&mut self, offset: u32) -> u32 {
            self.values.get(&offset).copied().unwrap_or(0)
        }
        fn write(&mut self, offset: u32, value: u32) {
            self.log.push(Step::Write(offset, value));
            self.values.insert(offset, value);
        }
        fn now_us(&mut self) -> u64 {
            0
        }
        fn delay_us(&mut self, us: u32) {
            self.log.push(Step::Delay(us));
        }
    }

    /// The OnePlus enchilada overlay's `qcom,qusb-phy-init-seq` (results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/
    /// entry-09.dts:5189), as the kernel publishes it.
    const OVERLAY: &str = "23@210,03@4,7c@18c,80@2c,0a@184,19@b4,40@194,19@198,21@214,07@220,58@224,46@240,2b@244,ca@248,04@24c,03@250,00@23c,22@210";

    #[test]
    fn the_wrapper_selects_utmi_and_forces_vbus_as_linux_does() {
        let mut q = Regs::default();
        wrapper_up(&mut q);
        use Step::*;
        assert_eq!(
            q.log,
            [
                Write(0x08, 0x100),
                Delay(100),
                Write(0x08, 0x109),
                Delay(100),
                Write(0x08, 0x009),
                Write(0x30, 1 << 24),
                Write(0x10, 1 << 20 | 1 << 28),
            ]
        );
    }

    #[test]
    fn the_phy_gets_the_trees_sequence_between_power_down_and_up() {
        let table = PhyTable::parse(OVERLAY).unwrap();
        assert_eq!(table.writes().len(), 18);
        assert_eq!(table.tune1(), Some(0x46));
        let mut phy = Regs::default();
        phy.values.insert(PLL_STATUS, 1);
        assert_eq!(phy_up(&mut phy, &table), Ok(1));
        let mut expected = vec![Step::Write(0x210, 1)];
        expected.extend(table.writes().iter().map(|&(o, v)| Step::Write(o, v)));
        expected.extend([Step::Write(0x210, 0x22), Step::Delay(160)]);
        assert_eq!(phy.log, expected);
        assert_eq!(phy.values[&0x198], 0x19, "OnePlus bias control 2, kept (qcom,overwrite-bias2-disable)");
    }

    /// The OnePlus fajita overlay's (results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-21.dts:5302).
    const FAJITA: &str = "23@210,03@4,7c@18c,80@2c,0a@184,19@b4,40@194,12@198,21@214,07@220,58@224,47@240,2b@244,ca@248,04@24c,03@250,00@23c,22@210";

    #[test]
    fn the_fajita_sequence_differs_only_in_bias_and_tune1() {
        let (fajita, enchilada) = (PhyTable::parse(FAJITA).unwrap(), PhyTable::parse(OVERLAY).unwrap());
        assert_eq!(fajita.tune1(), Some(0x47));
        let differ: Vec<_> = fajita.writes().iter().zip(enchilada.writes()).filter(|(a, b)| a != b).map(|(a, _)| *a).collect();
        assert_eq!(differ, [(0x198, 0x12), (0x240, 0x47)]);
    }

    #[test]
    fn a_pll_that_does_not_lock_is_an_error() {
        let table = PhyTable::parse(OVERLAY).unwrap();
        assert_eq!(phy_up(&mut Regs::default(), &table), Err(Error::Power("QUSB2 PLL lock")));
    }

    #[test]
    fn a_sequence_outside_the_phy_or_malformed_is_refused() {
        for bad in ["", "23", "23@211", "123@210", "23@400", "zz@210", "23@210,"] {
            assert_eq!(PhyTable::parse(bad), None, "{bad}");
        }
        let long = vec!["00@0"; MAX_WRITES + 1].join(",");
        assert_eq!(PhyTable::parse(&long), None);
    }
}
