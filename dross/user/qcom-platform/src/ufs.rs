// SPDX-License-Identifier: GPL-2.0-only
//! OnePlus 6 inherited UFS power ownership. This never initializes its PHY or
//! changes clock rates; it holds source-derived active votes for the boot test.
use crate::{
    Error, Registers, Result,
    cmd_db::{ARC, Database, VRM},
    gcc,
    rpmh::{Command, Rsc},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Prepared,
    Uncertain,
    Held,
}

pub struct UfsPower {
    power: [Command; 21],
    buses: [Command; 8],
    state: State,
}

fn address(db: &Database<'_>, name: &str, kind: u16) -> Result<u32> {
    let address = db.find(name)?.require(kind)?.address;
    if address & 15 != 0 {
        return Err(Error::MalformedDb);
    }
    Ok(address)
}

impl UfsPower {
    /// Resolve and validate every dependency before any hardware mutation.
    /// DB bytes come from stock firmware's runtime pointer, not an upstream
    /// reservation address. No substitute/hardcoded RPMh address is allowed.
    pub fn prepare(db: &Database<'_>) -> Result<Self> {
        let mx = db.find("mx.lvl")?.require(ARC)?;
        let cx = db.find("cx.lvl")?.require(ARC)?;
        let xo = db.find("xo.lvl")?.require(ARC)?;
        if mx.address == cx.address || mx.address == xo.address || cx.address == xo.address {
            return Err(Error::MalformedDb);
        }
        let mut power = [Command::default(); 21];
        // SDM845 CX depends on MX. Until all inherited boot clients are known,
        // retain the highest firmware-mapped corner as Linux does before sync.
        // ARC payload is firmware's corner index, never an abstract level.
        power[0] = Command {
            address: mx.address,
            data: mx.arc_max_corner()?,
        };
        power[1] = Command {
            address: cx.address,
            data: cx.arc_max_corner()?,
        };
        // RPMH_CXO_CLK is bi_tcxo_div2; its ARC on-value is3, address offset0.
        power[2] = Command {
            address: xo.address,
            data: 3,
        };
        // Hold every VIN parent before its LDO. Select board maximum for
        // variable shared parents: replacing firmware's APSS vote must not
        // undervolt another still-running client such as the display.
        let rails = [
            ("smpa7", 1028, 7),
            ("smpa3", 1352, 7),
            ("bobb1", 3600, 2),
            ("ldoa1", 880, 7),
            ("ldoa26", 1200, 7),
            ("ldoa20", 2960, 7),
        ];
        let mut addresses = [0; 6];
        for (index, (name, millivolts, mode)) in rails.into_iter().enumerate() {
            let base = address(db, name, VRM)?;
            if addresses[..index].contains(&base) {
                return Err(Error::MalformedDb);
            }
            addresses[index] = base;
            let at = 3 + index * 3;
            power[at] = Command {
                address: base,
                data: millivolts,
            };
            power[at + 1] = Command {
                address: base + 8,
                data: mode,
            }; // LDO HPM / SMPS PWM / BOB AUTO
            power[at + 2] = Command {
                address: base + 4,
                data: 1,
            };
        }
        // Until inherited clients synchronize, never lower firmware's unknown
        // APSS bandwidth floor. Linux ICC defaults unknown initial bandwidth to
        // INT_MAX and the BCM encoder saturates scalar X/Y to fourteen bits.
        // ACV is instead a one-hot enable mask; never apply scalar arithmetic.
        let names = ["MC0", "SH0", "SN0", "SN9", "ACV", "SN12", "SN3", "CN0"];
        let mut groups = [(0u8, Command::default()); 8];
        for (index, name) in names.into_iter().enumerate() {
            let resource = db.find(name)?;
            let aux = resource.bcm_aux()?;
            let vcd = aux.vcd;
            if groups[..index]
                .iter()
                .any(|(_, command)| command.address == resource.address)
            {
                return Err(Error::MalformedDb);
            }
            let data = if name == "ACV" {
                aux.enable_vote(1 << 3)?
            } else {
                aux.scalar_boot_vote()?
            };
            groups[index] = (
                vcd,
                Command {
                    address: resource.address,
                    data,
                },
            );
        }
        groups.sort_unstable_by_key(|&(vcd, command)| (vcd, command.address));
        let mut buses = [Command::default(); 8];
        for (index, &(vcd, mut command)) in groups.iter().enumerate() {
            // Commit once per VCD, without splitting that VCD across transfers.
            if index + 1 == groups.len() || vcd != groups[index + 1].0 {
                command.data |= 1 << 30;
            }
            buses[index] = command;
        }
        Ok(Self {
            power,
            buses,
            state: State::Prepared,
        })
    }

    pub fn register_boot_policy(
        &self,
        db: &Database<'_>,
        ledger: &mut crate::ledger::Ledger,
    ) -> Result<()> {
        for command in self.power {
            ledger.register_fixed(command)?;
        }
        for name in ["MC0", "SH0", "SN0", "SN9", "ACV", "SN12", "SN3", "CN0"] {
            let encoding = if name == "ACV" {
                crate::ledger::BcmEncoding::EnableMask(8)
            } else {
                crate::ledger::BcmEncoding::Scalar
            };
            ledger.register_bcm(db.find(name)?, encoding)?;
        }
        Ok(())
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn owned(&self) -> bool {
        self.state == State::Held
    }
    pub fn planned_power(&self) -> &[Command] {
        &self.power
    }
    pub fn planned_buses(&self) -> &[Command] {
        &self.buses
    }

    /// No off-vote or rollback occurs on failure. The system owner must retain
    /// its mappings and exclude deep sleep until reset after uncertainty.
    pub fn hold<R: Registers>(&mut self, io: &mut R, rsc: &mut Rsc) -> Result<()> {
        if self.state == State::Held {
            return Ok(());
        }
        if self.state != State::Prepared {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        // Separate acknowledged commands preserve voltage->mode->enable and
        // MX->CX ordering; a batch would allow independent resource execution.
        for command in self.power {
            rsc.send(io, &[command])?;
        }
        rsc.send(io, &self.buses)?;
        gcc::hold_ufs(io)?;
        self.state = State::Held;
        Ok(())
    }
}
