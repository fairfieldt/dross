// SPDX-License-Identifier: GPL-2.0-only
//! Scoped SDM845 MSS GCC + RPMh holds. Unwired; no reset or automatic off-vote.
//! Source hashes: driver/qcom-mss/UPSTREAM.json (Linux v6.12 gcc-sdm845,
//! clk-branch, clk-rpmh, rpmhpd). Actual DB resource addresses are mandatory.
use crate::{
    Block, Error, Registers, Result,
    cmd_db::{ARC, Database},
    rpmh::{Command, Rsc},
};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Prepared,
    Domains,
    Proxy,
    ResetClocks,
    Active,
    Uncertain,
}
pub struct MssPower {
    votes: [Command; 4],
    state: State,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Branch {
    pub vote: u32,
    pub mask: u32,
    pub halt: u32,
    pub hwcg: bool,
    pub delay: bool,
}
pub const PRNG: Branch = Branch {
    vote: 0x52004,
    mask: 1 << 13,
    halt: 0x34004,
    hwcg: true,
    delay: false,
};
pub const RESET: [Branch; 2] = [
    Branch {
        vote: 0x8a000,
        mask: 1,
        halt: 0x8a000,
        hwcg: true,
        delay: false,
    },
    Branch {
        vote: 0x8a150,
        mask: 1,
        halt: 0x8a150,
        hwcg: false,
        delay: false,
    },
];
pub const ACTIVE: [Branch; 4] = [
    Branch {
        vote: 0x8a154,
        mask: 1,
        halt: 0x8a154,
        hwcg: false,
        delay: false,
    },
    Branch {
        vote: 0x52004,
        mask: 1 << 10,
        halt: 0x38004,
        hwcg: true,
        delay: false,
    },
    Branch {
        vote: 0x52004,
        mask: 1 << 17,
        halt: 0,
        hwcg: false,
        delay: true,
    },
    Branch {
        vote: 0x8a004,
        mask: 1,
        halt: 0x8a004,
        hwcg: true,
        delay: false,
    },
];
fn delay<R: Registers>(io: &mut R, us: u64) -> Result<()> {
    let end = io.now_us().checked_add(us).ok_or(Error::Unsupported)?;
    for _ in 0..100000 {
        if io.now_us() >= end {
            return Ok(());
        }
        io.pause();
    }
    Err(Error::Timeout(Block::Gcc, 0))
}
fn hold_branch<R: Registers>(io: &mut R, b: Branch) -> Result<()> {
    let previous = io.read(Block::Gcc, b.vote)?;
    io.write(Block::Gcc, b.vote, previous | b.mask)?;
    if io.read(Block::Gcc, b.vote)? & b.mask != b.mask {
        return Err(Error::Timeout(Block::Gcc, b.vote));
    }
    if b.hwcg && io.read(Block::Gcc, b.halt)? & 2 != 0 {
        return Ok(());
    }
    if b.delay {
        return delay(io, 10);
    }
    // Actual clk_branch2_check_halt: CLK_OFF clear OR NoC FSM says ON(2).
    // An individual bounded read every1us, at most200, matches Linux branch wait.
    for _ in 0..200 {
        let value = io.read(Block::Gcc, b.halt)?;
        if value & (1 << 31) == 0 || (value >> 28) & 7 == 2 {
            return Ok(());
        }
        delay(io, 1)?;
    }
    Err(Error::Timeout(Block::Gcc, b.halt))
}
impl MssPower {
    /// Decode all resource addresses/corners before mutation. The caller retains
    /// source-qualified maximum ICC and AOP image/modem load_state=on ownership;
    /// this helper neither invents BCM resources nor substitutes an AOP address.
    pub fn prepare(db: &Database<'_>) -> Result<Self> {
        let mut votes = [Command::default(); 4];
        for (index, name) in ["mx.lvl", "cx.lvl", "mss.lvl", "xo.lvl"].iter().enumerate() {
            let r = db.find(name)?.require(ARC)?;
            if r.address & 3 != 0 || votes[..index].iter().any(|v| v.address == r.address) {
                return Err(Error::MalformedDb);
            }
            votes[index] = Command {
                address: r.address,
                data: if *name == "xo.lvl" {
                    3
                } else {
                    r.arc_max_corner()?
                },
            };
        }
        Ok(Self {
            votes,
            state: State::Prepared,
        })
    }
    /// Matching R11 MSS/PIL and SDM845 MSS DT declare no ICC path or BCM vote.
    /// Register only the four real command-DB ARC requirements. Other profiles
    /// still contribute their own NoC/BCM floors to the singleton policy union.
    pub fn register_boot_policy(
        &self,
        _db: &Database<'_>,
        ledger: &mut crate::ledger::Ledger,
    ) -> Result<()> {
        for command in self.votes { ledger.register_fixed(command)?; }
        Ok(())
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn votes(&self) -> &[Command; 4] {
        &self.votes
    }
    pub fn hold_domains<R: Registers>(&mut self, io: &mut R, rsc: &mut Rsc) -> Result<()> {
        if self.state != State::Prepared {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        rsc.send(io, &self.votes)?;
        self.state = State::Domains;
        Ok(())
    }
    pub fn hold_proxy<R: Registers>(&mut self, io: &mut R) -> Result<()> {
        if self.state != State::Domains {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        hold_branch(io, PRNG)?;
        self.state = State::Proxy;
        Ok(())
    }
    pub fn hold_reset_clocks<R: Registers>(&mut self, io: &mut R) -> Result<()> {
        if self.state != State::Proxy {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        for b in RESET {
            hold_branch(io, b)?;
        }
        self.state = State::ResetClocks;
        Ok(())
    }
    /// # Safety
    /// The fixed MSS reset capability completed the actual stock PDC/ALT/restart
    /// operation for this owner's fresh epoch. Register observation is not proof.
    /// Keep the actual reset/power authority alongside this owner until reset.
    pub unsafe fn hold_active_after_reset<R: Registers>(&mut self, io: &mut R) -> Result<()> {
        if self.state != State::ResetClocks {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        for b in ACTIVE {
            hold_branch(io, b)?;
        }
        self.state = State::Active;
        Ok(())
    }
}
// No Drop implementation: no clock disables, rail lowering, automatic reset or
// ownership transfer. Proxy handover requires authenticated startup + live IRQ.
#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, collections::BTreeMap, vec::Vec};
    struct Bus {
        words: BTreeMap<u32, u32>,
        writes: Vec<(u32, u32)>,
        time: Cell<u64>,
        stopped: bool,
    }
    impl Registers for Bus {
        fn read(&self, b: Block, o: u32) -> Result<u32> {
            assert_eq!(b, Block::Gcc);
            Ok(*self.words.get(&o).unwrap_or(&0))
        }
        fn write(&mut self, b: Block, o: u32, v: u32) -> Result<()> {
            assert_eq!(b, Block::Gcc);
            self.writes.push((o, v));
            self.words.insert(o, v);
            Ok(())
        }
        fn now_us(&self) -> u64 {
            self.time.get()
        }
        fn pause(&mut self) {
            if !self.stopped {
                self.time.set(self.time.get() + 1)
            }
        }
    }
    fn bus() -> Bus {
        Bus {
            words: BTreeMap::new(),
            writes: Vec::new(),
            time: Cell::new(0),
            stopped: false,
        }
    }
    #[test]
    fn branch_votes_preserve_shared_bits_and_match_groups() {
        let mut b = bus();
        b.words.insert(0x52004, 0x40);
        let mut p = MssPower {
            votes: [Command::default(); 4],
            state: State::Domains,
        };
        p.hold_proxy(&mut b).unwrap();
        p.hold_reset_clocks(&mut b).unwrap();
        unsafe { p.hold_active_after_reset(&mut b) }.unwrap();
        assert_eq!(p.state(), State::Active);
        assert_eq!(b.words[&0x52004], 0x40 | 1 << 13 | 1 << 10 | 1 << 17);
        assert_eq!(
            b.writes.iter().map(|v| v.0).collect::<Vec<_>>(),
            [
                0x52004, 0x8a000, 0x8a150, 0x8a154, 0x52004, 0x52004, 0x8a004
            ]
        );
        assert!(b.time.get() >= 10);
    }
    #[test]
    fn clock_failure_poisoned_without_rollback() {
        let mut b = bus();
        b.words.insert(0x34004, 1 << 31);
        let mut p = MssPower {
            votes: [Command::default(); 4],
            state: State::Domains,
        };
        assert_eq!(
            p.hold_proxy(&mut b),
            Err(Error::Timeout(Block::Gcc, 0x34004))
        );
        assert_eq!(p.state(), State::Uncertain);
        assert_eq!(b.writes.len(), 1);
        assert_eq!(p.hold_proxy(&mut b), Err(Error::Poisoned));
        assert_eq!(b.writes.len(), 1);
    }
    #[test]
    fn noc_fsm_and_hardware_gating_follow_source() {
        let mut b = bus();
        b.words.insert(0x34004, 1 << 31 | 2);
        hold_branch(&mut b, PRNG).unwrap();
        b.words.insert(0x8a154, 1 << 31 | 2 << 28);
        hold_branch(&mut b, ACTIVE[0]).unwrap();
    }
    #[test]
    fn stopped_timer_is_finite() {
        let mut b = bus();
        b.stopped = true;
        assert_eq!(
            hold_branch(&mut b, ACTIVE[2]),
            Err(Error::Timeout(Block::Gcc, 0))
        );
    }
}
