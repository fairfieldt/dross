// SPDX-License-Identifier: GPL-2.0-only
//! IPA v3.5.1 core clock and interconnect floor for the OnePlus 6 and 6T (SDM845). What the kernel votes
//! before the IPA service may touch an IPA, GSI or ipa-shared register, and what it never changes afterwards.
//!
//! Sources, Linux v6.12 (adc218676eef): `drivers/net/ipa/data/ipa_data-v3.5.1.c` (the power data: core clock
//! 75 MHz and three interconnects, memory peak 600 MB/s average 80 MB/s, imem peak 350 MB/s, config peak
//! 40 MB/s), `drivers/clk/qcom/clk-rpmh.c` (`DEFINE_CLK_RPMH_BCM(ipa, "IP0")`: active-only, on value 1 at the
//! VRM enable offset), `arch/arm64/boot/dts/qcom/sdm845.dtsi` (the `ipa` node's `interconnects`: MASTER_IPA to
//! SLAVE_EBI1 "memory", MASTER_IPA to SLAVE_IMEM "imem", MASTER_APPSS_PROC to SLAVE_IPA_CFG "config") and
//! `drivers/interconnect/qcom/sdm845.c` (which BCM each of those paths' nodes belongs to).
//!
//! Those three paths resolve, in the graph sdm845.c builds, to exactly these BCMs: the memory path's
//! aggre2 NoC master and snoc/mem NoC nodes (SN11, SN0), its LLCC and EBI1 ends (SH0, MC0) and the EBI1
//! enable mask (ACV); the imem path's IMEM slave (SN1); the config path's config NoC rows for qhs_ipa and
//! the snoc master (CN0) and the gladiator row (SN12, SN3). Nine resources, not a superset and no guess.
//!
//! All nine votes are the boot floor, exactly as `ufs.rs` votes its own paths: Linux starts an unknown client
//! at INT_MAX and its BCM encoder saturates each 14-bit component, and no Dross profile may lower a floor that
//! an inherited client (display, ADSP, the modem's own paths on the same NoC) may still be running on. The
//! bandwidth numbers above are the hardware's upper bound for a fully used IPA, not a vote this profile can
//! make while other clients' inherited votes are unknown; AGENTS.md keeps those two apart. The one vote that
//! is genuinely IPA's own is the IP0 clock: nothing else in Dross enables it, and the IPA cannot be reached
//! without it.
//!
//! Active-only votes; no off-vote, no rate change and no rollback is ever sent.
use crate::{
    Error, Registers, Result,
    cmd_db::{BCM, Database},
    ledger::{BcmEncoding, Ledger},
    rpmh::{Command, Rsc},
};

/// The cmd-db resource of `RPMH_IPA_CLK`: clk-rpmh.c's `DEFINE_CLK_RPMH_BCM(ipa, "IP0")`.
pub const CLOCK: &str = "IP0";
/// clk-rpmh.c CLK_RPMH_VRM_EN_OFFSET: the clock's on value is word 1 at the enable offset.
pub(crate) const CLOCK_ENABLE: u32 = 4;
/// The nine BCMs the IPA's three interconnect paths touch, in `sdm845.c` order of their nodes' ids.
pub const BCM_NAMES: [&str; 9] = ["ACV", "CN0", "MC0", "SH0", "SN0", "SN1", "SN3", "SN11", "SN12"];
/// ACV is a one-hot enable resource, not a scalar bandwidth: EBI1's APSS vote is bit 3, as `ufs.rs` sends it.
const ACV: &str = "ACV";
const ACV_EBI1: u16 = 1 << 3;
/// Clocks join last, after the nine bus words.
pub const COMMANDS: usize = BCM_NAMES.len() + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Prepared,
    Uncertain,
    Held,
}

pub struct IpaPower {
    buses: [Command; BCM_NAMES.len()],
    clock: Command,
    state: State,
}

impl IpaPower {
    /// Resolve every resource from the actual command DB before any mutation. A missing or malformed resource,
    /// or two BCMs sharing one address, refuses the whole plan: no partial IPA bring-up.
    pub fn prepare(db: &Database<'_>) -> Result<Self> {
        let mut groups = [(0u8, Command::default(), false); BCM_NAMES.len()];
        for (index, name) in BCM_NAMES.into_iter().enumerate() {
            let resource = db.find(name)?.require(BCM)?;
            let aux = resource.bcm_aux()?;
            if groups[..index].iter().any(|&(_, command, _)| command.address == resource.address) {
                return Err(Error::MalformedDb);
            }
            let data = if name == ACV { aux.enable_vote(ACV_EBI1)? } else { aux.scalar_boot_vote()? };
            groups[index] = (aux.vcd, Command { address: resource.address, data }, name == ACV);
        }
        // One commit bit per VCD, and never split a VCD across two transfers.
        groups.sort_unstable_by_key(|&(vcd, command, _)| (vcd, command.address));
        let mut buses = [Command::default(); BCM_NAMES.len()];
        for (index, &(vcd, mut command, _)) in groups.iter().enumerate() {
            if index + 1 == groups.len() || vcd != groups[index + 1].0 {
                command.data |= 1 << 30;
            }
            buses[index] = command;
        }
        // The IPA core clock: the one resource this profile enables rather than preserves. On the phone's own
        // command DB the `IP0` resource reports itself as a BCM (the kind clk-rpmh's `DEFINE_CLK_RPMH_BCM` votes
        // through); the WCN3990 reference clock rfclka2 is the VRM-typed one.
        let clock = db.find(CLOCK)?.require(BCM)?;
        if clock.address & 3 != 0 || buses.iter().any(|bus| bus.address == clock.address) {
            return Err(Error::MalformedDb);
        }
        let clock = Command { address: clock.address + CLOCK_ENABLE, data: 1 };
        Ok(Self { buses, clock, state: State::Prepared })
    }

    /// Exact floor words join the frozen boot policy; another profile holding one of them at a different value,
    /// or holding a BCM with another encoding, refuses this whole plan and changes nothing.
    pub fn register_boot_policy(&self, db: &Database<'_>, ledger: &mut Ledger) -> Result<()> {
        // A BCM word is admitted through its resource's encoding, not as a plain VRM/ARC word: the ledger keeps
        // each one typed, so another profile's scalar or mask vote on the same BCM is a conflict.
        for name in BCM_NAMES {
            let encoding = if name == ACV { BcmEncoding::EnableMask(8) } else { BcmEncoding::Scalar };
            ledger.register_bcm(db.find(name)?, encoding)?;
        }
        // The clock is one exact BCM word: value 1 at its enable offset, and no bandwidth encoding behind it.
        ledger.register_bcm_word(self.clock.address, self.clock.data)?;
        Ok(())
    }

    pub fn buses(&self) -> &[Command; BCM_NAMES.len()] {
        &self.buses
    }

    pub fn clock(&self) -> Command {
        self.clock
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// The nine bus words as one VCD-ordered batch, then the clock as its own acknowledged request, as Linux
    /// enables interconnects before the core clock. Any error leaves the plan Uncertain; nothing is retried,
    /// rolled back or lowered.
    pub fn hold<R: Registers>(&mut self, io: &mut R, rsc: &mut Rsc) -> Result<()> {
        if self.state != State::Prepared {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        rsc.send(io, &self.buses)?;
        rsc.send(io, &[self.clock])?;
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
    fn plan_votes_the_nine_path_bcms_and_then_the_ipa_clock() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let plan = IpaPower::prepare(&db).unwrap();
        // Every named BCM appears once, carrying its boot-floor word, ordered by VCD with one commit bit per VCD.
        let mut expected: std::vec::Vec<(u8, Command)> = BCM_NAMES
            .iter()
            .map(|name| {
                let resource = db.find(name).unwrap();
                let aux = resource.bcm_aux().unwrap();
                let data = if *name == ACV {
                    aux.enable_vote(ACV_EBI1).unwrap()
                } else {
                    aux.scalar_boot_vote().unwrap()
                };
                (aux.vcd, Command { address: resource.address, data })
            })
            .collect();
        expected.sort_unstable_by_key(|&(vcd, command)| (vcd, command.address));
        for (index, (vcd, command)) in expected.iter().enumerate() {
            assert_eq!(plan.buses()[index].address, command.address);
            assert_eq!(plan.buses()[index].data & !(1 << 30), command.data);
            let closes = index + 1 == expected.len() || *vcd != expected[index + 1].0;
            assert_eq!(plan.buses()[index].data & (1 << 30) != 0, closes);
        }
        assert_eq!(plan.clock(), Command { address: db.find(CLOCK).unwrap().address + 4, data: 1 });
    }

    #[test]
    fn hold_sends_each_vote_once_and_never_twice() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut plan = IpaPower::prepare(&db).unwrap();
        let mut bus = Bus::new();
        let mut rsc = Rsc::claim(&bus, layout()).unwrap();
        let mut ledger = Ledger::new();
        plan.register_boot_policy(&db, &mut ledger).unwrap();
        rsc.install_ledger(ledger).unwrap();
        plan.hold(&mut bus, &mut rsc).unwrap();
        assert_eq!(plan.state(), State::Held);
        assert_eq!(rsc.completed(), 2);
        let writes = bus.writes.len();
        assert_eq!(plan.hold(&mut bus, &mut rsc), Err(Error::Poisoned));
        assert_eq!(bus.writes.len(), writes);
    }

    #[test]
    fn unregistered_or_conflicting_votes_never_reach_the_rsc() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut plan = IpaPower::prepare(&db).unwrap();
        let mut bus = Bus::new();
        let mut rsc = Rsc::claim(&bus, layout()).unwrap();
        rsc.install_ledger(Ledger::new()).unwrap();
        assert_eq!(plan.hold(&mut bus, &mut rsc), Err(Error::BadCommand));
        assert!(bus.writes.is_empty());
        assert_eq!(plan.state(), State::Uncertain);
        let mut ledger = Ledger::new();
        ledger.register_bcm_word(db.find(CLOCK).unwrap().address + 4, 2).unwrap();
        let fresh = IpaPower::prepare(&db).unwrap();
        assert_eq!(ledger.register_profile(|l| fresh.register_boot_policy(&db, l)), Err(Error::BadCommand));
    }

    #[test]
    fn a_missing_clock_or_bus_refuses_the_whole_plan() {
        let bytes = crate::tests::database();
        let mut broken = bytes.clone();
        let at = broken.windows(3).position(|w| w == b"IP0").unwrap();
        broken[at..at + 3].copy_from_slice(b"IP9");
        assert!(IpaPower::prepare(&Database::parse(&broken).unwrap()).is_err());
        let mut broken = bytes;
        let at = broken.windows(3).position(|w| w == b"SN1").unwrap();
        broken[at..at + 3].copy_from_slice(b"SN8");
        assert!(IpaPower::prepare(&Database::parse(&broken).unwrap()).is_err());
    }
}
