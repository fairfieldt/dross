// SPDX-License-Identifier: GPL-2.0-only
//! WCN3990 WLAN rails and reference clock, as ath10k_hw_power_on enables them
//! (Linux v6.12 drivers/net/wireless/ath/ath10k/snoc.c, adc218676eef) after FW_READY.
//!
//! Supplies are the stock OnePlus 6 qcom,icnss node's (R11): vdd-0.8-cx-mx L5A,
//! vdd-1.8-xo L7A, vdd-1.3-rfa L17A, vdd-3.3-ch0 L25A. Stock R11 icnss requests
//! 0.8/1.8/1.304 V and 3.104-3.312 V for ch0 (qcom,vdd-3.3-ch0-config), so its
//! rpmh-regulator votes the 3.104 V minimum. The mainline enchilada DT agrees on
//! L5/L7/L17 but asks 3.3 V for L25 and adds vdd-3.3-ch1 on L23A, which stock
//! never enables. Every LDO is voted in HPM, mainline's regulator-initial-mode
//! (pmic4 LDO HPM is 7 in qcom-rpmh-regulator.c). The reference clock is mainline's
//! cxo_ref_clk_pin, RPMH_RF_CLK2 = "rfclka2", enabled at offset 4 with 1 (clk-rpmh.c).
//! Active-only votes, as rpmh-regulator sends them; no off-vote is ever sent.
use crate::{
    Error, Registers, Result,
    cmd_db::{Database, VRM},
    ledger::Ledger,
    rpmh::{Command, Rsc},
};

/// (cmd-db name, millivolts) for vdd-0.8-cx-mx, vdd-1.8-xo, vdd-1.3-rfa, vdd-3.3-ch0.
pub const RAILS: [(&str, u32); 4] = [("ldoa5", 800), ("ldoa7", 1800), ("ldoa17", 1304), ("ldoa25", 3104)];
pub const CLOCK: &str = "rfclka2";
/// qcom-rpmh-regulator.c pmic_mode_map_pmic4_ldo[REGULATOR_MODE_FAST] (HPM).
pub const LDO_HPM: u32 = 7;
/// VRM register offsets (qcom-rpmh-regulator.c RPMH_REGULATOR_REG_VRM_*).
const VOLTAGE: u32 = 0;
const ENABLE: u32 = 4;
const MODE: u32 = 8;
/// clk-rpmh.c CLK_RPMH_VRM_EN_OFFSET. Bluetooth (bt.rs) votes the same word.
pub(crate) const CLOCK_ENABLE: u32 = 4;
pub const COMMANDS: usize = RAILS.len() * 3 + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Prepared,
    Uncertain,
    Held,
}
pub struct WlanPower {
    commands: [Command; COMMANDS],
    state: State,
}
impl WlanPower {
    /// Resolve every resource from the actual command DB before any mutation.
    pub fn prepare(db: &Database<'_>) -> Result<Self> {
        let mut commands = [Command::default(); COMMANDS];
        for (i, (name, mv)) in RAILS.into_iter().enumerate() {
            let r = db.find(name)?.require(VRM)?;
            if r.address & 15 != 0 {
                return Err(Error::MalformedDb);
            }
            // Same order as the touch analog plan: voltage, mode, then enable.
            commands[i * 3] = Command { address: r.address + VOLTAGE, data: mv };
            commands[i * 3 + 1] = Command { address: r.address + MODE, data: LDO_HPM };
            commands[i * 3 + 2] = Command { address: r.address + ENABLE, data: 1 };
        }
        let clock = db.find(CLOCK)?.require(VRM)?;
        if clock.address & 3 != 0 {
            return Err(Error::MalformedDb);
        }
        commands[COMMANDS - 1] = Command { address: clock.address + CLOCK_ENABLE, data: 1 };
        if commands.iter().enumerate().any(|(i, c)| commands[..i].iter().any(|old| old.address == c.address)) {
            return Err(Error::MalformedDb);
        }
        Ok(Self { commands, state: State::Prepared })
    }
    /// Exact votes join the frozen floor policy; a conflicting profile refuses them.
    pub fn register_boot_policy(&self, ledger: &mut Ledger) -> Result<()> {
        for c in self.commands {
            ledger.register_fixed(c)?;
        }
        Ok(())
    }
    pub fn commands(&self) -> &[Command; COMMANDS] {
        &self.commands
    }
    pub fn state(&self) -> State {
        self.state
    }
    /// One acknowledged RPMh request per command, rails first, then the clock,
    /// as regulator_bulk_enable precedes clk_bulk_prepare_enable. Any error
    /// leaves the plan Uncertain; nothing is retried or rolled back.
    pub fn hold<R: Registers>(&mut self, io: &mut R, rsc: &mut Rsc) -> Result<()> {
        if self.state != State::Prepared {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        for command in &self.commands {
            rsc.send(io, &[*command])?;
        }
        self.state = State::Held;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rpmh::Layout, tests::Bus};
    fn layout() -> Layout {
        Layout { driver: 2, tcs_offset: 0xd00, active_first: 0, active_count: 2, total_count: 8 }
    }
    #[test]
    fn plan_votes_exact_stock_rails_in_hpm_then_the_reference_clock() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let p = WlanPower::prepare(&db).unwrap();
        let c = p.commands();
        for (i, (name, mv)) in RAILS.into_iter().enumerate() {
            let base = db.find(name).unwrap().address;
            assert_eq!(c[i * 3], Command { address: base, data: mv });
            assert_eq!(c[i * 3 + 1], Command { address: base + 8, data: 7 });
            assert_eq!(c[i * 3 + 2], Command { address: base + 4, data: 1 });
        }
        assert_eq!(c[12], Command { address: db.find("rfclka2").unwrap().address + 4, data: 1 });
        assert_eq!(RAILS.map(|r| r.1), [800, 1800, 1304, 3104]);
    }
    #[test]
    fn hold_sends_each_vote_once_through_the_frozen_ledger() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut p = WlanPower::prepare(&db).unwrap();
        let mut bus = Bus::new();
        let mut rsc = Rsc::claim(&bus, layout()).unwrap();
        let mut ledger = Ledger::new();
        p.register_boot_policy(&mut ledger).unwrap();
        rsc.install_ledger(ledger).unwrap();
        p.hold(&mut bus, &mut rsc).unwrap();
        assert_eq!(p.state(), State::Held);
        assert_eq!(rsc.completed(), COMMANDS as u64);
        // Command words written to TCS0 slot 0, in plan order.
        let sent: std::vec::Vec<(u32, u32)> = bus
            .writes
            .windows(2)
            .filter(|w| w[0].1 == 0xd34 && w[1].1 == 0xd38)
            .map(|w| (w[0].2, w[1].2))
            .collect();
        assert_eq!(sent, p.commands().iter().map(|c| (c.address, c.data)).collect::<std::vec::Vec<_>>());
        let writes = bus.writes.len();
        assert_eq!(p.hold(&mut bus, &mut rsc), Err(Error::Poisoned));
        assert_eq!(bus.writes.len(), writes);
    }
    #[test]
    fn unregistered_or_conflicting_votes_never_reach_the_rsc() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut p = WlanPower::prepare(&db).unwrap();
        let mut bus = Bus::new();
        let mut rsc = Rsc::claim(&bus, layout()).unwrap();
        // A frozen policy without the WLAN plan refuses the first vote before MMIO.
        rsc.install_ledger(Ledger::new()).unwrap();
        assert_eq!(p.hold(&mut bus, &mut rsc), Err(Error::BadCommand));
        assert!(bus.writes.is_empty());
        assert_eq!(p.state(), State::Uncertain);
        // Another profile holding L25 at a different voltage refuses the whole plan.
        let mut ledger = Ledger::new();
        ledger.register_fixed(Command { address: db.find("ldoa25").unwrap().address, data: 3300 }).unwrap();
        let fresh = WlanPower::prepare(&db).unwrap();
        assert_eq!(ledger.register_profile(|l| fresh.register_boot_policy(l)), Err(Error::BadCommand));
        assert_eq!(ledger.entries().len(), 1);
    }
    #[test]
    fn missing_or_wrong_resource_refuses_the_plan() {
        let bytes = crate::tests::database();
        let mut broken = bytes.clone();
        let at = broken.windows(7).position(|w| w == b"rfclka2").unwrap();
        broken[at..at + 7].copy_from_slice(b"rfclkz9");
        assert!(WlanPower::prepare(&Database::parse(&broken).unwrap()).is_err());
        let mut broken = bytes;
        let at = broken.windows(6).position(|w| w == b"ldoa17").unwrap();
        broken[at..at + 6].copy_from_slice(b"mx.lv9");
        assert!(WlanPower::prepare(&Database::parse(&broken).unwrap()).is_err());
    }
}
