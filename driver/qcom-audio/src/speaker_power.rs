// SPDX-License-Identifier: GPL-2.0-only
//! Fixed GENI4 controller votes, for the sole kernel APSS coordinator only.
//! No independent RSC, rail, pad/reset, RCG/DFS write or amplifier authority.
use qcom_platform::{
    self as common, Block, Error, Registers, Result,
    cmd_db::{ARC, Database},
    geni::{ClockObservation, Engine, observe_clock, stable_controller},
    ledger::{BcmEncoding, Ledger},
    rpmh::{Command, Rsc},
};
const BUSES: [&str; 5] = ["CN0", "QUP0", "SN3", "SN11", "SN12"];
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Prepared,
    Uncertain,
    Held,
}
pub struct SpeakerPower {
    domains: [Command; 3],
    buses: [Command; 5],
    state: State,
}
impl SpeakerPower {
    pub fn prepare(db: &Database<'_>) -> Result<Self> {
        let mx = db.find("mx.lvl")?.require(ARC)?;
        let cx = db.find("cx.lvl")?.require(ARC)?;
        let xo = db.find("xo.lvl")?.require(ARC)?;
        let domains = [
            Command { address: mx.address, data: mx.arc_max_corner()? },
            Command { address: cx.address, data: cx.arc_max_corner()? },
            Command { address: xo.address, data: 3 },
        ];
        let mut groups = [(0u8, Command::default()); 5];
        for (i, name) in BUSES.into_iter().enumerate() {
            let r = db.find(name)?;
            let a = r.bcm_aux()?;
            groups[i] = (a.vcd, Command { address: r.address, data: a.scalar_boot_vote()? });
        }
        if domains.iter().enumerate().any(|(i, c)| domains[..i].iter().any(|o| o.address == c.address))
            || groups.iter().enumerate().any(|(i, (_, c))| groups[..i].iter().any(|(_, o)| o.address == c.address))
        {
            return Err(Error::MalformedDb);
        }
        groups.sort_unstable_by_key(|&(v, c)| (v, c.address));
        let mut buses = [Command::default(); 5];
        for (i, &(v, mut c)) in groups.iter().enumerate() {
            if i + 1 == groups.len() || groups[i + 1].0 != v {
                c.data |= 1 << 30
            }
            buses[i] = c;
        }
        Ok(Self { domains, buses, state: State::Prepared })
    }
    /// Merge transactionally before the singleton freezes its full ledger; never
    /// install a second ledger or omit already retained UFS/GPU/MSS/ADSP floors.
    pub fn register_boot_policy(&self, db: &Database<'_>, ledger: &mut Ledger) -> Result<()> {
        for c in self.domains {
            ledger.register_fixed(c)?;
        }
        for n in BUSES {
            ledger.register_bcm(db.find(n)?, BcmEncoding::Scalar)?;
        }
        Ok(())
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn hold(&mut self, io: &mut impl Registers, rsc: &mut Rsc) -> Result<ClockObservation> {
        if self.state != State::Prepared {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        for c in self.domains {
            rsc.send(io, &[c])?;
        }
        rsc.send(io, &self.buses)?;
        update(io, Block::Gcc, 0x52000, 1, 1)?;
        wait(io, Block::Gcc, 0x52000, 1, 1, 1000)?;
        let mask = Engine::Speaker4.votes();
        update(io, Block::Gcc, 0x5200c, mask, mask)?;
        wait(io, Block::Gcc, 0x5200c, mask, mask, 1000)?;
        for at in Engine::Speaker4.branches() {
            wait(io, Block::Gcc, at, 1 << 31, 0, 200)?;
        }
        let first = observe_clock(io, Engine::Speaker4)?;
        let second = observe_clock(io, Engine::Speaker4)?;
        stable_controller(&first, &second)?;
        self.state = State::Held;
        Ok(first)
    }
}

// Same bounded source-qualified common helpers; kept private while this isolated
// candidate is unregistered rather than widening the shared platform API.
fn update<R: Registers>(io: &mut R, block: Block, offset: u32, mask: u32, value: u32) -> Result<()> {
    let previous = io.read(block, offset)?;
    io.write(block, offset, (previous & !mask) | (value & mask))
}

fn wait<R: Registers>(io: &mut R, block: Block, offset: u32, mask: u32, value: u32, us: u64) -> Result<()> {
    let deadline = io.now_us().checked_add(us).ok_or(Error::Unsupported)?;
    loop {
        if io.read(block, offset)? & mask == value {
            return Ok(());
        }
        if io.now_us() >= deadline {
            return Err(Error::Timeout(block, offset));
        }
        io.pause();
    }
}
