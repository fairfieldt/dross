// SPDX-License-Identifier: GPL-2.0-only
//! USB device-mode power for the OnePlus 6: the DWC3 at 0x0a600000 and its QUSB2 PHY at 0x088e2000, high speed only.
//! What the kernel does before `dwc3d` may touch the controller, the wrapper or the PHY; everything after is the driver's.
//!
//! Sources, Linux v6.12 (adc218676eef): `drivers/clk/qcom/gcc-sdm845.c` (usb30_prim_gdsc 0xf004 POLL_CFG_GDSCR, BCRs 0xf000 and
//! 0x12000, the master and mock UTMI RCGs at 0xf018/0xf030 with clk_rcg2_shared_ops, the six branches), `gdsc.c` (gdsc_init wait
//! values, the CFG_GDSCR POWER_UP_COMPLETE poll), `drivers/usb/dwc3/dwc3-qcom.c` (reset pulse of at least 10 us, then the clocks
//! in DT order) and `drivers/phy/qualcomm/phy-qcom-qusb2.c` (rails, cfg_ahb clock, PHY reset of at least 100 us; no reference
//! clock, single-ended on SDM845). Rails from the stock tree's `qusb@88e2000` (vdd L1, vdda18 L12, vdda33 L24) and mainline
//! `sdm845-oneplus-common.dtsi` (L1 880 mV, L12 1.8 V, L24 3.088 V, all HPM); L1's parent S7A and L24's parent BOB are held at
//! the values the UFS plan holds them. The master clock is 200 MHz (GPLL0 / 3), what Linux's table gives for the tree's 150 MHz
//! request and the stock tree's `qcom,core-clk-rate`.
//! Bus: SN11 is the one BCM of Linux's two USB paths (`interconnect/qcom/sdm845.c`) the UFS plan does not already hold.
//! SMMU: stream 0x740 is in the stock tree's anoc_2_tbu range (0x400-0x7ff), whose `vdd-supply` is
//! hlos1_vote_aggre_noc_mmu_tbu2_gdsc (GCC 0x7d038, VOTABLE; mainline v6.12 sdm845.dtsi gives the TBU the same power domain).
//! The stock SMMU driver votes it while a master behind that TBU is attached; this profile votes it too, as gdsc_enable does a
//! VOTABLE GDSC (clear SW_COLLAPSE, poll PWR_ON in GDSCR, the stock `qcom,gds-timeout` of 500 us).
//! Active-only votes; no off-vote or power-down is ever sent.
use crate::{
    Block, Error, Registers, Result,
    cmd_db::{Database, VRM},
    ledger::{BcmEncoding, Ledger},
    rpmh::{Command, Rsc},
    update, wait,
};

/// (cmd-db name, millivolts, mode): each VIN parent before its LDO, as `ufs.rs` orders them.
pub const RAILS: [(&str, u32, u32); 5] =
    [("smpa7", 1028, 7), ("ldoa1", 880, 7), ("ldoa12", 1800, 7), ("bobb1", 3600, 2), ("ldoa24", 3088, 7)];
pub const BUS: &str = "SN11";
/// VRM offsets (qcom-rpmh-regulator.c RPMH_REGULATOR_REG_VRM_*).
const VOLTAGE: u32 = 0;
const ENABLE: u32 = 4;
const MODE: u32 = 8;
pub const COMMANDS: usize = RAILS.len() * 3;

pub const GPLL0_VOTE: u32 = 0x52000;
/// HLOS1_VOTE_AGGRE_NOC_MMU_TBU2_GDSC: APSS's vote for the TBU in front of the controller's SMMU stream.
pub const TBU2_GDSC: u32 = 0x7d038;
pub const GDSCR: u32 = 0xf004;
pub const CONTROLLER_BCR: u32 = 0xf000;
pub const PHY_BCR: u32 = 0x12000;
pub const MASTER_RCG: u32 = 0xf018;
pub const MOCK_UTMI_RCG: u32 = 0xf030;
/// In `dwc3-qcom` probe order: cfg_noc, core (master), iface (aggre), sleep, mock_utmi.
pub const BRANCHES: [u32; 5] = [0x502c, 0xf00c, 0x8201c, 0xf010, 0xf014];
/// gcc_usb_phy_cfg_ahb2phy_clk: hardware clock gating (hwcg bit 1), so its halt bit means nothing once on.
pub const PHY_AHB: u32 = 0x6a004;
/// Every GCC register this reads or writes, for the before/after report. Pages 0x5000, 0xf000, 0x12000, 0x52000, 0x6a000,
/// 0x7d000 and 0x82000; none is a page Linux's commit says resets the phone when probed (0x47000, 0x4b000).
pub const REPORT: [u32; 14] = [
    GDSCR,
    GDSCR + 4,
    CONTROLLER_BCR,
    MASTER_RCG,
    MASTER_RCG + 4,
    MOCK_UTMI_RCG,
    MOCK_UTMI_RCG + 4,
    0x502c,
    0xf00c,
    0x8201c,
    0xf010,
    0xf014,
    PHY_AHB,
    TBU2_GDSC,
];

const GDSC_WAIT_MASK: u32 = 0xfff << 12;
/// EN_REST_WAIT 2, EN_FEW_WAIT 8, CLK_DIS_WAIT 2.
const GDSC_WAIT: u32 = 2 << 20 | 8 << 16 | 2 << 12;
const GDSC_SW_COLLAPSE: u32 = 1 << 0;
const GDSC_HW_CONTROL: u32 = 1 << 1;
const GDSC_SW_OVERRIDE: u32 = 1 << 2;
const GDSC_POWER_UP_COMPLETE: u32 = 1 << 16;
/// A VOTABLE GDSC reports in GDSCR itself (gdsc.c PWR_ON_MASK).
const GDSC_PWR_ON: u32 = 1 << 31;
const RCG_UPDATE: u32 = 1 << 0;
const RCG_ROOT_EN: u32 = 1 << 1;
const RCG_ROOT_OFF: u32 = 1 << 31;
const RCG_CFG_MASK: u32 = 1 << 20 | 3 << 12 | 7 << 8 | 0x1f;
/// GPLL0 main (source 1), divider 3 (field 2 * 3 - 1), no MND.
pub const MASTER_CFG: u32 = 1 << 8 | 5;
/// CXO (source 0), divider 1.
pub const MOCK_UTMI_CFG: u32 = 1;
const BRANCH_ENABLE: u32 = 1 << 0;
const BRANCH_HW_GATED: u32 = 1 << 1;
const BRANCH_OFF: u32 = 1 << 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Prepared,
    Uncertain,
    Held,
}

pub struct UsbPower {
    commands: [Command; COMMANDS],
    bus: Command,
    state: State,
}

impl UsbPower {
    /// Resolve every resource from the actual command DB before any mutation.
    pub fn prepare(db: &Database<'_>) -> Result<Self> {
        let mut commands = [Command::default(); COMMANDS];
        for (i, (name, mv, mode)) in RAILS.into_iter().enumerate() {
            let r = db.find(name)?.require(VRM)?;
            if r.address & 15 != 0 {
                return Err(Error::MalformedDb);
            }
            commands[i * 3] = Command { address: r.address + VOLTAGE, data: mv };
            commands[i * 3 + 1] = Command { address: r.address + MODE, data: mode };
            commands[i * 3 + 2] = Command { address: r.address + ENABLE, data: 1 };
        }
        if commands.iter().enumerate().any(|(i, c)| commands[..i].iter().any(|old| old.address == c.address)) {
            return Err(Error::MalformedDb);
        }
        let resource = db.find(BUS)?;
        let aux = resource.bcm_aux()?;
        if resource.address & 3 != 0 || commands.iter().any(|c| c.address == resource.address) {
            return Err(Error::MalformedDb);
        }
        // One BCM in its own VCD batch: the commit bit goes on it.
        let bus = Command { address: resource.address, data: aux.scalar_boot_vote()? | 1 << 30 };
        Ok(Self { commands, bus, state: State::Prepared })
    }
    /// Exact votes join the frozen floor policy; a profile holding any of them at another value refuses the whole plan.
    pub fn register_boot_policy(&self, db: &Database<'_>, ledger: &mut Ledger) -> Result<()> {
        for c in self.commands {
            ledger.register_fixed(c)?;
        }
        ledger.register_bcm(db.find(BUS)?, BcmEncoding::Scalar)
    }
    pub fn commands(&self) -> &[Command; COMMANDS] {
        &self.commands
    }
    pub fn bus(&self) -> Command {
        self.bus
    }
    pub fn state(&self) -> State {
        self.state
    }
    /// One acknowledged RPMh request per rail command, then the bus vote, then GCC. Any error leaves the plan Uncertain;
    /// nothing is retried or rolled back. Returns the GCC words before and after, in `REPORT` order.
    pub fn hold<R: Registers>(&mut self, io: &mut R, rsc: &mut Rsc) -> Result<Observed> {
        if self.state != State::Prepared {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        let before = observe(io)?;
        for command in &self.commands {
            rsc.send(io, &[*command])?;
        }
        rsc.send(io, &[self.bus])?;
        hold_gcc(io)?;
        let after = observe(io)?;
        self.state = State::Held;
        Ok(Observed { before, after })
    }
}

/// GCC words in `REPORT` order, before the profile and after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observed {
    pub before: [u32; REPORT.len()],
    pub after: [u32; REPORT.len()],
}

/// GCC is always on, so these reads are safe whatever the bootloader left.
pub fn observe<R: Registers>(io: &R) -> Result<[u32; REPORT.len()]> {
    let mut words = [0; REPORT.len()];
    for (word, offset) in words.iter_mut().zip(REPORT) {
        *word = io.read(Block::Gcc, offset)?;
    }
    Ok(words)
}

fn delay<R: Registers>(io: &mut R, us: u64) -> Result<()> {
    let until = io.now_us().checked_add(us).ok_or(Error::Unsupported)?;
    while io.now_us() < until {
        io.pause();
    }
    Ok(())
}

fn pulse<R: Registers>(io: &mut R, bcr: u32, us: u64) -> Result<()> {
    update(io, Block::Gcc, bcr, 1, 1)?;
    delay(io, us)?;
    update(io, Block::Gcc, bcr, 1, 0)
}

fn branch_on<R: Registers>(io: &mut R, offset: u32) -> Result<()> {
    update(io, Block::Gcc, offset, BRANCH_ENABLE, BRANCH_ENABLE)?;
    // Linux skips the halt poll for a branch in hardware clock gating.
    if io.read(Block::Gcc, offset)? & BRANCH_HW_GATED == 0 {
        wait(io, Block::Gcc, offset, BRANCH_OFF, 0, 200)?;
    }
    Ok(())
}

/// The caller has the rails and bus votes acknowledged. On error the caller keeps every vote and refuses controller access.
pub fn hold_gcc<R: Registers>(io: &mut R) -> Result<()> {
    // GPLL0 source vote, as the UFS plan: the master RCG's parent. Never reconfigure the shared PLL.
    update(io, Block::Gcc, GPLL0_VOTE, 1, 1)?;
    wait(io, Block::Gcc, GPLL0_VOTE, 1, 1, 1000)?;
    // The TBU in front of stream 0x740: APSS's vote on. Others may vote it too; this never takes a vote away.
    update(io, Block::Gcc, TBU2_GDSC, GDSC_SW_COLLAPSE, 0)?;
    wait(io, Block::Gcc, TBU2_GDSC, GDSC_PWR_ON, GDSC_PWR_ON, 500)?;
    // gdsc_init, then gdsc_enable: software collapse control, hardware sequencing with Linux's wait values.
    update(io, Block::Gcc, GDSCR, GDSC_HW_CONTROL | GDSC_SW_OVERRIDE | GDSC_WAIT_MASK, GDSC_WAIT)?;
    update(io, Block::Gcc, GDSCR, GDSC_SW_COLLAPSE, 0)?;
    wait(io, Block::Gcc, GDSCR + 4, GDSC_POWER_UP_COMPLETE, GDSC_POWER_UP_COMPLETE, 1500)?;
    delay(io, 1)?;
    // dwc3-qcom: reset_control_assert, usleep_range(10, 1000), deassert, before any clock.
    pulse(io, CONTROLLER_BCR, 10)?;
    // clk_rcg2_shared_enable: force the root on, write the configuration, update, then release the force.
    for (rcg, config) in [(MASTER_RCG, MASTER_CFG), (MOCK_UTMI_RCG, MOCK_UTMI_CFG)] {
        update(io, Block::Gcc, rcg, RCG_ROOT_EN, RCG_ROOT_EN)?;
        wait(io, Block::Gcc, rcg, RCG_ROOT_OFF, 0, 500)?;
        update(io, Block::Gcc, rcg + 4, RCG_CFG_MASK, config)?;
        update(io, Block::Gcc, rcg, RCG_UPDATE, RCG_UPDATE)?;
        wait(io, Block::Gcc, rcg, RCG_UPDATE, 0, 500)?;
        update(io, Block::Gcc, rcg, RCG_ROOT_EN, 0)?;
    }
    for offset in BRANCHES {
        branch_on(io, offset)?;
    }
    // qusb2_phy_init: cfg_ahb on, then the PHY reset. Its rails are the votes above.
    branch_on(io, PHY_AHB)?;
    pulse(io, PHY_BCR, 100)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rpmh::Layout, tests::Bus};
    use std::vec::Vec;

    fn layout() -> Layout {
        Layout { driver: 2, tcs_offset: 0xd00, active_first: 0, active_count: 2, total_count: 8 }
    }

    /// The bus fake with GCC answering as running hardware would: a GDSC that powers up, roots that run, updates that take
    /// and branches that start.
    fn running() -> Bus {
        let mut bus = Bus::new();
        bus.registers.insert((0, GDSCR + 4), GDSC_POWER_UP_COMPLETE);
        bus.registers.insert((0, PHY_AHB), BRANCH_HW_GATED);
        bus.registers.insert((0, TBU2_GDSC), GDSC_PWR_ON | GDSC_SW_COLLAPSE);
        bus
    }

    #[test]
    fn plan_votes_the_stock_rails_parents_first_then_sn11() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let p = UsbPower::prepare(&db).unwrap();
        let c = p.commands();
        for (i, (name, mv, mode)) in RAILS.into_iter().enumerate() {
            let base = db.find(name).unwrap().address;
            assert_eq!(c[i * 3..i * 3 + 3], [
                Command { address: base, data: mv },
                Command { address: base + 8, data: mode },
                Command { address: base + 4, data: 1 }
            ]);
        }
        assert_eq!(RAILS.map(|r| (r.1, r.2)), [(1028, 7), (880, 7), (1800, 7), (3600, 2), (3088, 7)]);
        assert_eq!(p.bus().address, db.find("SN11").unwrap().address);
        assert_eq!(p.bus().data >> 30 & 1, 1, "its own VCD commit");
    }

    #[test]
    fn the_shared_rails_agree_with_the_ufs_plan_so_both_profiles_join_one_ledger() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut ledger = Ledger::new();
        crate::ufs::UfsPower::prepare(&db).unwrap().register_boot_policy(&db, &mut ledger).unwrap();
        let before = ledger.entries().len();
        let usb = UsbPower::prepare(&db).unwrap();
        ledger.register_profile(|l| usb.register_boot_policy(&db, l)).unwrap();
        // L12, L24 and SN11 are new; S7A, L1 and BOB are the UFS plan's own words.
        assert_eq!(ledger.entries().len(), before + 3 * 2 + 1);
        // Touch votes SN11 the same way, so the three profiles share one ledger.
        let touch = crate::geni::TouchPower::prepare(&db).unwrap();
        ledger.register_profile(|l| touch.register_boot_policy(&db, l)).unwrap();
    }

    #[test]
    fn a_profile_holding_a_shared_rail_differently_refuses_the_whole_plan() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut ledger = Ledger::new();
        ledger.register_fixed(Command { address: db.find("ldoa24").unwrap().address, data: 3300 }).unwrap();
        let usb = UsbPower::prepare(&db).unwrap();
        assert_eq!(ledger.register_profile(|l| usb.register_boot_policy(&db, l)), Err(Error::BadCommand));
        assert_eq!(ledger.entries().len(), 1);
    }

    #[test]
    fn hold_sends_each_vote_once_then_runs_gcc_in_linuxs_order() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut p = UsbPower::prepare(&db).unwrap();
        let mut bus = running();
        let mut rsc = Rsc::claim(&bus, layout()).unwrap();
        let mut ledger = Ledger::new();
        p.register_boot_policy(&db, &mut ledger).unwrap();
        rsc.install_ledger(ledger).unwrap();
        let observed = p.hold(&mut bus, &mut rsc).unwrap();
        assert_eq!(p.state(), State::Held);
        assert_eq!(rsc.completed(), COMMANDS as u64 + 1);
        let sent: Vec<(u32, u32)> =
            bus.writes.windows(2).filter(|w| w[0].1 == 0xd34 && w[1].1 == 0xd38).map(|w| (w[0].2, w[1].2)).collect();
        let mut expected: Vec<(u32, u32)> = p.commands().iter().map(|c| (c.address, c.data)).collect();
        expected.push((p.bus().address, p.bus().data));
        assert_eq!(sent, expected);
        let gcc: Vec<(u32, u32)> = bus.writes.iter().filter(|w| w.0 == Block::Gcc).map(|w| (w.1, w.2)).collect();
        assert_eq!(
            gcc,
            [
                (GPLL0_VOTE, 1),
                (TBU2_GDSC, GDSC_PWR_ON),
                (GDSCR, 0x0028_2000),
                (GDSCR, 0x0028_2000),
                (CONTROLLER_BCR, 1),
                (CONTROLLER_BCR, 0),
                (MASTER_RCG, RCG_ROOT_EN),
                (MASTER_RCG + 4, 0x105),
                (MASTER_RCG, RCG_ROOT_EN | RCG_UPDATE),
                (MASTER_RCG, 0),
                (MOCK_UTMI_RCG, RCG_ROOT_EN),
                (MOCK_UTMI_RCG + 4, 0x001),
                (MOCK_UTMI_RCG, RCG_ROOT_EN | RCG_UPDATE),
                (MOCK_UTMI_RCG, 0),
                (0x502c, 1),
                (0xf00c, 1),
                (0x8201c, 1),
                (0xf010, 1),
                (0xf014, 1),
                (PHY_AHB, BRANCH_HW_GATED | 1),
                (PHY_BCR, 1),
                (PHY_BCR, 0),
            ]
        );
        assert_eq!(observed.before[0], 0);
        assert_eq!(observed.after[0], 0x0028_2000);
        // A second hold sends nothing.
        let writes = bus.writes.len();
        assert_eq!(p.hold(&mut bus, &mut rsc), Err(Error::Poisoned));
        assert_eq!(bus.writes.len(), writes);
    }

    #[test]
    fn a_power_domain_that_never_comes_up_stops_before_any_reset_or_clock() {
        let mut bus = Bus::new();
        bus.registers.insert((0, TBU2_GDSC), GDSC_PWR_ON);
        assert_eq!(hold_gcc(&mut bus), Err(Error::Timeout(Block::Gcc, GDSCR + 4)));
        assert!(bus.writes.iter().all(|w| [GPLL0_VOTE, TBU2_GDSC, GDSCR].contains(&w.1)));
        // A TBU that never powers stops before the controller's domain is touched.
        let mut bus = Bus::new();
        assert_eq!(hold_gcc(&mut bus), Err(Error::Timeout(Block::Gcc, TBU2_GDSC)));
        assert!(!bus.writes.iter().any(|w| w.1 == GDSCR));
    }

    #[test]
    fn a_branch_that_never_starts_is_a_bounded_error() {
        let mut bus = running();
        bus.registers.insert((0, 0xf00c), BRANCH_OFF);
        assert_eq!(hold_gcc(&mut bus), Err(Error::Timeout(Block::Gcc, 0xf00c)));
        assert!(!bus.writes.iter().any(|w| w.1 == PHY_BCR));
    }

    #[test]
    fn unregistered_votes_never_reach_the_rsc() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut p = UsbPower::prepare(&db).unwrap();
        let mut bus = running();
        let mut rsc = Rsc::claim(&bus, layout()).unwrap();
        rsc.install_ledger(Ledger::new()).unwrap();
        assert_eq!(p.hold(&mut bus, &mut rsc), Err(Error::BadCommand));
        assert!(bus.writes.is_empty());
        assert_eq!(p.state(), State::Uncertain);
    }

    #[test]
    fn missing_resources_refuse_the_plan() {
        let bytes = crate::tests::database();
        for name in [b"ldoa12".as_slice(), b"ldoa24", b"SN11"] {
            let mut broken = bytes.clone();
            let at = broken.windows(name.len()).position(|w| w == name).unwrap();
            broken[at] = b'z';
            assert!(UsbPower::prepare(&Database::parse(&broken).unwrap()).is_err(), "{name:?}");
        }
    }
}
