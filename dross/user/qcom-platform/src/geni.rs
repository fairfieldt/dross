// SPDX-License-Identifier: GPL-2.0-only
//! Fixed SDM845 GENI prerequisites; no pin/reset/firmware/RCG-rate changes.
//! Observations describe hardware, never substitute for the kernel's retained
//! process/epoch power lease. Source pins: results/oneplus-6/port-20261111/touch/
//! ownership/{r11-reference,additional-reference}.json. External activation is
//! deliberately absent until fixed-board metadata and native custody review.
use crate::{
    Block, Error, Registers, Result,
    cmd_db::{ARC, Database, VRM},
    ledger::{BcmEncoding, Ledger},
    rpmh::{Command, Rsc},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Touch12,
    /// Gauge SE10: R11 DTBO 21 and Linux v6.12 gcc-sdm845.c:620,2337.
    Gauge10,
    Speaker4,
    /// Bluetooth UART: QUP wrapper 0 serial engine 6 (Linux v6.12
    /// gcc-sdm845.c:556-563 RCG 0x17754; :2265-2281 branch, halt 0x17750,
    /// vote 0x5200c bit 16; :2445-2470 wrapper 0 AHB branches, bits 6 and 7).
    Uart6,
}
impl Engine {
    pub fn controller(self) -> u32 {
        match self {
            Self::Touch12 => 0xa90000,
            Self::Gauge10 => 0xa88000,
            Self::Speaker4 => 0x890000,
            Self::Uart6 => 0x898000,
        }
    }
    pub fn wrapper(self) -> u32 {
        match self {
            Self::Touch12 | Self::Gauge10 => 0xac0000,
            Self::Speaker4 | Self::Uart6 => 0x8c0000,
        }
    }
    pub fn root(self) -> u32 {
        match self {
            Self::Touch12 => 0x184d8,
            Self::Gauge10 => 0x18278,
            Self::Speaker4 => 0x174f4,
            Self::Uart6 => 0x17754,
        }
    }
    pub fn branches(self) -> [u32; 3] {
        match self {
            Self::Gauge10 => [0x1800c, 0x18010, 0x18274],
            Self::Touch12 => [0x1800c, 0x18010, 0x184d4],
            Self::Speaker4 => [0x17004, 0x17008, 0x174f0],
            Self::Uart6 => [0x17004, 0x17008, 0x17750],
        }
    }
    pub fn votes(self) -> u32 {
        match self {
            Self::Gauge10 => (1 << 20) | (1 << 21) | (1 << 24),
            Self::Touch12 => (1 << 20) | (1 << 21) | (1 << 26),
            Self::Speaker4 => (1 << 6) | (1 << 7) | (1 << 14),
            Self::Uart6 => (1 << 6) | (1 << 7) | (1 << 16),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Cxo19200000,
    RetainUnknown,
}
/// Cached data only: no constructor here grants MMIO or peripheral authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockObservation {
    pub engine: Engine,
    pub votes: u32,
    pub branches: [u32; 3],
    pub command: u32,
    pub configuration: u32,
    pub m: u32,
    pub n: u32,
    pub d: u32,
    pub dfs: u32,
    pub command_after: u32,
}
impl ClockObservation {
    pub fn controller_running(&self) -> bool {
        self.votes & self.engine.votes() == self.engine.votes()
            && self.branches.iter().all(|v| v & (1 << 31) == 0)
            && self.command == self.command_after
            && self.command & ((1 << 31) | 1) == 0
    }
    pub fn source(&self) -> Source {
        // R11 RCG2: mode0 ignores M/N/D, SRC_SEL0 is bi_tcxo. HID0
        // disables the divider and HID1 is2/(1+1); both are exactly1x.
        // DFS can select a separate performance bank: never infer its rate
        // from this static CFG or rewrite an already-live unknown source.
        if self.controller_running()
            && self.dfs & 1 == 0
            && self.configuration & ((7 << 8) | (3 << 12)) == 0
            && self.configuration & 31 <= 1
        {
            Source::Cxo19200000
        } else {
            Source::RetainUnknown
        }
    }
}
/// GCC reads only. Caller owns its scoped GCC mapping, never a guessed MMIO
/// address. A stable, powered controller proof still belongs to the kernel owner.
pub fn observe_clock(io: &impl Registers, engine: Engine) -> Result<ClockObservation> {
    let root = engine.root();
    let command = io.read(Block::Gcc, root)?;
    let votes = io.read(Block::Gcc, 0x5200c)?;
    let mut branches = [0; 3];
    for (to, at) in branches.iter_mut().zip(engine.branches()) {
        *to = io.read(Block::Gcc, at)?;
    }
    Ok(ClockObservation {
        engine,
        votes,
        branches,
        command,
        configuration: io.read(Block::Gcc, root + 4)?,
        m: io.read(Block::Gcc, root + 8)?,
        n: io.read(Block::Gcc, root + 12)?,
        d: io.read(Block::Gcc, root + 16)?,
        dfs: io.read(Block::Gcc, root + 20)?,
        command_after: io.read(Block::Gcc, root)?,
    })
}
pub fn stable_controller(first: &ClockObservation, second: &ClockObservation) -> Result<Source> {
    if first != second || !first.controller_running() {
        return Err(Error::Busy);
    }
    Ok(first.source())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Prepared,
    Uncertain,
    ControllerHeld,
    AnalogHeld,
}
pub struct TouchPower {
    power: [Command; 9],
    buses: [Command; 5],
    state: State,
}
const BUSES: [&str; 5] = ["CN0", "QUP0", "SN3", "SN11", "SN12"];
impl TouchPower {
    /// Resolve every resource before mutation. QUP0 is scalar in both pinned
    /// Linux SDM845 ICC and stock BCM topology, unlike ACV's explicit mask8.
    /// Zero scalar unit/width therefore refuses; it never selects a mask path.
    pub fn prepare(db: &Database<'_>) -> Result<Self> {
        let mx = db.find("mx.lvl")?.require(ARC)?;
        let cx = db.find("cx.lvl")?.require(ARC)?;
        let xo = db.find("xo.lvl")?.require(ARC)?;
        let mut power = [Command::default(); 9];
        for (i, (r, data)) in [
            (mx, mx.arc_max_corner()?),
            (cx, cx.arc_max_corner()?),
            (xo, 3),
        ]
        .into_iter()
        .enumerate()
        {
            power[i] = Command {
                address: r.address,
                data,
            };
        }
        // Exact stock touch AVDD is 3.008 V (0x002de600 microvolts). PM8998 LDO28's vdd-l16-l28
        // VIN is BOB, held at the shared board3.6V boot floor, not lowered.
        for (i, (name, mv, mode)) in [("bobb1", 3600, 2), ("ldoa28", 3008, 7)]
            .into_iter()
            .enumerate()
        {
            let r = db.find(name)?.require(VRM)?;
            if r.address & 15 != 0 {
                return Err(Error::MalformedDb);
            }
            let at = 3 + i * 3;
            power[at] = Command {
                address: r.address,
                data: mv,
            };
            power[at + 1] = Command {
                address: r.address + 8,
                data: mode,
            };
            power[at + 2] = Command {
                address: r.address + 4,
                data: 1,
            };
        }
        if power
            .iter()
            .enumerate()
            .any(|(i, c)| power[..i].iter().any(|old| old.address == c.address))
        {
            return Err(Error::MalformedDb);
        }
        let mut groups = [(0u8, Command::default()); 5];
        for (i, name) in BUSES.into_iter().enumerate() {
            let r = db.find(name)?;
            let a = r.bcm_aux()?;
            groups[i] = (
                a.vcd,
                Command {
                    address: r.address,
                    data: a.scalar_boot_vote()?,
                },
            );
        }
        if groups
            .iter()
            .enumerate()
            .any(|(i, (_, c))| groups[..i].iter().any(|(_, old)| old.address == c.address))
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
        Ok(Self {
            power,
            buses,
            state: State::Prepared,
        })
    }
    pub fn register_boot_policy(&self, db: &Database<'_>, ledger: &mut Ledger) -> Result<()> {
        for c in self.power {
            ledger.register_fixed(c)?;
        }
        for name in BUSES {
            ledger.register_bcm(db.find(name)?, BcmEncoding::Scalar)?;
        }
        Ok(())
    }
    pub fn power(&self) -> &[Command] {
        &self.power
    }
    pub fn buses(&self) -> &[Command] {
        &self.buses
    }
    pub fn state(&self) -> State {
        self.state
    }
    /// Sole shared coordinator/RSC only. Caller retains votes and mappings on
    /// ANY error, including an interrupted transition. No Drop rollback exists.
    /// ControllerHeld is NOT touch readiness: GPIO88/reset99/pinmux and stable
    /// source must separately qualify; this function never toggles those lines.
    pub fn hold_controller(
        &mut self,
        io: &mut impl Registers,
        rsc: &mut Rsc,
    ) -> Result<ClockObservation> {
        if self.state != State::Prepared {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        for command in &self.power[..3] {
            rsc.send(io, &[*command])?;
        }
        rsc.send(io, &self.buses)?;
        crate::update(io, Block::Gcc, 0x52000, 1, 1)?;
        crate::wait(io, Block::Gcc, 0x52000, 1, 1, 1000)?;
        let mask = Engine::Touch12.votes();
        crate::update(io, Block::Gcc, 0x5200c, mask, mask)?;
        crate::wait(io, Block::Gcc, 0x5200c, mask, mask, 1000)?;
        for at in Engine::Touch12.branches() {
            crate::wait(io, Block::Gcc, at, 1 << 31, 0, 200)?;
        }
        // No RCG root force-enable/rate update/DFS changes. Fresh or unknown
        // source is retained; if demand did not start it, controller is refused.
        let first = observe_clock(io, Engine::Touch12)?;
        let second = observe_clock(io, Engine::Touch12)?;
        stable_controller(&first, &second)?;
        self.state = State::ControllerHeld;
        Ok(first)
    }
    /// Separate analog-supply stage, not part of controller-only inventory.
    /// The kernel must first qualify inherited pin/reset/rail GPIO state and
    /// the known clock source. This never toggles GPIO88 or reset99 itself.
    pub fn hold_analog_supply(&mut self, io: &mut impl Registers, rsc: &mut Rsc) -> Result<()> {
        if self.state != State::ControllerHeld {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        for command in &self.power[3..] {
            rsc.send(io, &[*command])?;
        }
        self.state = State::AnalogHeld;
        Ok(())
    }
}
/// Controller-only votes for one GENI engine, the same words and order as
/// TouchPower::hold_controller and qcom_audio::speaker_power: MX and CX at their
/// maximum corner, XO, the five QUP buses, GPLL0, then the engine's three GCC
/// branch votes and their halt bits, then two identical running observations.
/// No rail, pin, RCG/DFS, rate or engine register is written; on any error the
/// votes are retained and the plan stays Uncertain.
pub struct ControllerPower {
    engine: Engine,
    domains: [Command; 3],
    buses: [Command; 5],
    state: State,
}
impl ControllerPower {
    pub fn prepare(db: &Database<'_>, engine: Engine) -> Result<Self> {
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
        Ok(Self { engine, domains, buses, state: State::Prepared })
    }
    /// Merge into the singleton's ledger before it freezes. The words equal the
    /// touch and speaker controller words, so the ledger accepts either order.
    pub fn register_boot_policy(&self, db: &Database<'_>, ledger: &mut Ledger) -> Result<()> {
        for c in self.domains {
            ledger.register_fixed(c)?;
        }
        for name in BUSES {
            ledger.register_bcm(db.find(name)?, BcmEncoding::Scalar)?;
        }
        Ok(())
    }
    pub fn engine(&self) -> Engine {
        self.engine
    }
    pub fn state(&self) -> State {
        self.state
    }
    /// Sole shared coordinator/RSC only, once. ControllerHeld means the votes
    /// were acknowledged and the branches run; it says nothing about the engine.
    pub fn hold(&mut self, io: &mut impl Registers, rsc: &mut Rsc) -> Result<ClockObservation> {
        if self.state != State::Prepared {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        for command in self.domains {
            rsc.send(io, &[command])?;
        }
        rsc.send(io, &self.buses)?;
        crate::update(io, Block::Gcc, 0x52000, 1, 1)?;
        crate::wait(io, Block::Gcc, 0x52000, 1, 1, 1000)?;
        let mask = self.engine.votes();
        crate::update(io, Block::Gcc, 0x5200c, mask, mask)?;
        crate::wait(io, Block::Gcc, 0x5200c, mask, mask, 1000)?;
        for at in self.engine.branches() {
            crate::wait(io, Block::Gcc, at, 1 << 31, 0, 200)?;
        }
        let first = observe_clock(io, self.engine)?;
        let second = observe_clock(io, self.engine)?;
        stable_controller(&first, &second)?;
        self.state = State::ControllerHeld;
        Ok(first)
    }
}
#[cfg(test)]
mod controller_tests {
    use super::*;
    fn bus() -> crate::tests::Bus {
        let mut b = crate::tests::Bus::new();
        b.registers.insert((0, 0x5200c), 0xa5000100);
        b
    }
    #[test]
    fn gauge10_preserves_touch_and_never_touches_a_root_or_analog_rail() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut p = ControllerPower::prepare(&db, Engine::Gauge10).unwrap();
        let mut b = bus();
        let touch = Engine::Touch12.votes();
        b.registers.insert((0, 0x5200c), touch);
        let mut r = Rsc::claim(&b, crate::tests::layout()).unwrap();
        let mut ledger = Ledger::new();
        p.register_boot_policy(&db, &mut ledger).unwrap();
        r.install_ledger(ledger).unwrap();
        let obs = p.hold(&mut b, &mut r).unwrap();
        assert_eq!(obs.engine, Engine::Gauge10);
        assert_eq!(obs.engine.root(), 0x18278);
        assert_eq!(obs.engine.branches(), [0x1800c, 0x18010, 0x18274]);
        let gcc: std::vec::Vec<_> = b.writes.iter().filter(|(k, _, _)| *k == Block::Gcc).map(|&(_, at, v)| (at, v)).collect();
        assert_eq!(gcc, [(0x52000, 1), (0x5200c, touch | (1 << 24))]);
    }
    #[test]
    fn uart6_votes_only_gpll0_and_its_three_branch_bits() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut p = ControllerPower::prepare(&db, Engine::Uart6).unwrap();
        let mut b = bus();
        let mut r = Rsc::claim(&b, crate::tests::layout()).unwrap();
        let mut ledger = Ledger::new();
        p.register_boot_policy(&db, &mut ledger).unwrap();
        r.install_ledger(ledger).unwrap();
        let before = r.completed();
        let o = p.hold(&mut b, &mut r).unwrap();
        assert_eq!(p.state(), State::ControllerHeld);
        assert_eq!(r.completed() - before, 4);
        assert_eq!(o.engine, Engine::Uart6);
        assert!(o.controller_running());
        let gcc: std::vec::Vec<_> = b.writes.iter().filter(|(k, _, _)| *k == Block::Gcc).map(|&(_, at, v)| (at, v)).collect();
        assert_eq!(gcc, [(0x52000, 1), (0x5200c, 0xa5000100 | 1 << 6 | 1 << 7 | 1 << 16)]);
        let writes = b.writes.len();
        assert_eq!(p.hold(&mut b, &mut r), Err(Error::Poisoned));
        assert_eq!(b.writes.len(), writes);
    }
    #[test]
    fn stopped_branch_or_root_refuses_and_stays_uncertain() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        for (at, value) in [(0x17750, 1u32 << 31), (0x17754, 1 << 31)] {
            let mut p = ControllerPower::prepare(&db, Engine::Uart6).unwrap();
            let mut b = bus();
            b.registers.insert((0, at), value);
            let mut r = Rsc::claim(&b, crate::tests::layout()).unwrap();
            let mut ledger = Ledger::new();
            p.register_boot_policy(&db, &mut ledger).unwrap();
            r.install_ledger(ledger).unwrap();
            assert!(p.hold(&mut b, &mut r).is_err());
            assert_eq!(p.state(), State::Uncertain);
        }
    }
    #[test]
    fn touch_and_uart6_controller_words_share_one_ledger() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut ledger = Ledger::new();
        TouchPower::prepare(&db).unwrap().register_boot_policy(&db, &mut ledger).unwrap();
        let count = ledger.entries().len();
        let uart = ControllerPower::prepare(&db, Engine::Uart6).unwrap();
        ledger.register_profile(|candidate| uart.register_boot_policy(&db, candidate)).unwrap();
        assert_eq!(ledger.entries().len(), count);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn bus() -> crate::tests::Bus {
        let mut b = crate::tests::Bus::new();
        b.registers
            .insert((0, 0x5200c), 0xa5000100 | Engine::Touch12.votes());
        b.registers.insert((0, Engine::Touch12.root() + 4), 1);
        b
    }
    fn plan() -> (std::vec::Vec<u8>, TouchPower) {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let p = TouchPower::prepare(&db).unwrap();
        (bytes, p)
    }
    #[test]
    fn exact_source_clock_fields_allow_only_cxo_static_divide_by_one() {
        let b = bus();
        let mut a = observe_clock(&b, Engine::Touch12).unwrap();
        assert_eq!(a.source(), Source::Cxo19200000);
        a.configuration = 0;
        assert_eq!(a.source(), Source::Cxo19200000);
        for config in [2, 1 << 8, 6 << 8, 7 << 8, 1 << 12, 2 << 12] {
            a.configuration = config;
            assert_eq!(a.source(), Source::RetainUnknown);
        }
        a.configuration = 1;
        a.dfs = 1;
        assert!(a.controller_running());
        assert_eq!(a.source(), Source::RetainUnknown);
        a.dfs = 0;
        a.command = 1;
        assert!(!a.controller_running());
    }
    #[test]
    fn stable_clock_observation_is_readonly_and_does_not_imply_peripheral_power() {
        let b = bus();
        let a = observe_clock(&b, Engine::Touch12).unwrap();
        assert!(b.writes.is_empty());
        assert_eq!(stable_controller(&a, &a), Ok(Source::Cxo19200000));
        let mut other = a;
        other.d ^= 1;
        assert_eq!(stable_controller(&a, &other), Err(Error::Busy));
        for i in 0..3 {
            let mut off = a;
            off.branches[i] |= 1 << 31;
            assert!(!off.controller_running());
        }
        let mut off = a;
        off.votes &= !(1 << 26);
        assert!(!off.controller_running());
    }
    #[test]
    fn scalar_qup0_requires_scalar_auxiliary_not_acv_mask_inference() {
        let (mut bytes, p) = plan();
        let db = Database::parse(&bytes).unwrap();
        assert_eq!(p.power().len(), 9);
        assert_eq!(p.buses().len(), 5);
        let qup = db.find("QUP0").unwrap();
        let pos = qup.auxiliary.as_ptr() as usize - bytes.as_ptr() as usize;
        assert!(
            p.buses()
                .iter()
                .any(|c| c.address == qup.address && c.data & !(1 << 30) == 0x2fffffff)
        );
        bytes[pos + 4..pos + 6].fill(0);
        assert!(matches!(
            TouchPower::prepare(&Database::parse(&bytes).unwrap()),
            Err(Error::MalformedDb)
        ));
    }
    #[test]
    fn controller_stage_preserves_rcg_dfs_and_all_shared_votes_without_touch_rails() {
        let (bytes, mut p) = plan();
        let db = Database::parse(&bytes).unwrap();
        let mut b = bus();
        let old = b.registers.clone();
        let mut r = Rsc::claim(&b, crate::tests::layout()).unwrap();
        let mut ledger = Ledger::new();
        p.register_boot_policy(&db, &mut ledger).unwrap();
        r.install_ledger(ledger).unwrap();
        let before = r.completed();
        let o = p.hold_controller(&mut b, &mut r).unwrap();
        assert_eq!(p.state(), State::ControllerHeld);
        assert_eq!(r.completed() - before, 4);
        assert_eq!(o.source(), Source::Cxo19200000);
        assert!(
            b.writes
                .iter()
                .filter(|(k, _, _)| *k == Block::Gcc)
                .all(|(_, at, _)| [0x52000, 0x5200c].contains(at))
        );
        assert_eq!(b.registers[&(0, 0x5200c)], old[&(0, 0x5200c)]);
        p.hold_analog_supply(&mut b, &mut r).unwrap();
        assert_eq!(p.state(), State::AnalogHeld);
        assert_eq!(r.completed() - before, 10);
        assert_eq!(p.power()[3].data, 3600);
        assert_eq!(p.power()[6].data, 3008);
        let writes = b.writes.len();
        assert_eq!(p.hold_controller(&mut b, &mut r), Err(Error::Poisoned));
        assert_eq!(p.hold_analog_supply(&mut b, &mut r), Err(Error::Poisoned));
        assert_eq!(b.writes.len(), writes);
    }
    #[test]
    fn failed_transition_retains_uncertainty_and_never_issues_a_fresh_retry() {
        let (_, mut p) = plan();
        let mut b = bus();
        let mut r = Rsc::claim(&b, crate::tests::layout()).unwrap();
        b.fail = 0;
        assert!(p.hold_controller(&mut b, &mut r).is_err());
        assert_eq!(p.state(), State::Uncertain);
        let writes = b.writes.len();
        assert_eq!(p.hold_controller(&mut b, &mut r), Err(Error::Poisoned));
        assert_eq!(b.writes.len(), writes);
    }
}

/// R11 SE_PERF_DFSR/M/N_DFSR register bank, relative to the engine's RCG.
/// GENI_CLK_SEL bits2:0 select one of the first eight banks; other bits have
/// no sourced meaning here. Static RCG CFG is never used to guess a DFS rate.
pub fn performance_offsets(selector: u32) -> Result<[u32; 3]> {
    if selector & !7 != 0 {
        return Err(Error::Unsupported);
    }
    Ok([
        0x1c + selector * 4,
        0x5c + selector * 4,
        0x9c + selector * 4,
    ])
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerformanceBank {
    pub configuration: u32,
    pub m: u32,
    pub n: u32,
}
impl PerformanceBank {
    /// Deliberately only the known CXO/nonfractional divide-by-one cases.
    /// The actual R11 helper substitutes HID0 with1; both encode1x. Other
    /// parents/fractional modes require separate proof, never a nominal PLL rate.
    pub fn cxo_19m2(&self) -> bool {
        self.configuration & ((7 << 8) | (3 << 12)) == 0 && self.configuration & 31 <= 1
    }
    /// The bank's rate as Linux v6.12 clk_rcg2_dfs_populate_freq decodes it
    /// (clk-rcg2.c:1382-1428, calc_rate :159-168): source select bits 10:8,
    /// half-integer divider bits 4:0 (0 counts as 1), mode bits 13:12 with
    /// 16-bit M and N = ~N + M. Parents are QUP gcc_parent_map_0
    /// (gcc-sdm845.c:113-117) at their nominal rates: XO 19.2 MHz, GPLL0
    /// 600 MHz, GPLL0 out-even 300 MHz (the rates ftbl_gcc_qupv3_wrap0_s0
    /// rows :435-449 assume). None for another source or a zero N.
    pub fn rate_hz(&self) -> Option<u64> {
        let parent: u64 = match self.configuration >> 8 & 7 {
            0 => 19_200_000,
            1 => 600_000_000,
            6 => 300_000_000,
            _ => return None,
        };
        let hid = match self.configuration & 31 {
            0 => 1,
            h => u64::from(h),
        };
        let mut rate = parent * 2 / (hid + 1);
        if self.configuration >> 12 & 3 != 0 {
            let m = u64::from(self.m & 0xffff);
            let n = u64::from(!self.n & 0xffff) + m;
            if n == 0 {
                return None;
            }
            rate = rate * m / n;
        }
        Some(rate)
    }
}
#[cfg(test)]
mod dfs_tests {
    use super::*;
    #[test]
    fn bank_addresses_follow_real_selector_mask_and_never_escape_the_gcc_page() {
        for selector in 0..8 {
            assert_eq!(
                performance_offsets(selector),
                Ok([
                    0x1c + selector * 4,
                    0x5c + selector * 4,
                    0x9c + selector * 4
                ])
            );
        }
        for selector in [8, 0x21, 0x100, u32::MAX] {
            assert_eq!(performance_offsets(selector), Err(Error::Unsupported));
        }
    }
    /// Every ftbl_gcc_qupv3_wrap0_s0_clk_src row (gcc-sdm845.c:435-449),
    /// encoded as clk-rcg2 programs a bank: CFG = (2h - 1) | source << 8 |
    /// dual-edge mode when M/N is used, M = m, N = ~(n - m).
    #[test]
    fn bank_rates_decode_every_qup_frequency_table_row() {
        let rows: [(u64, u32, u32, u32, u32); 15] = [
            (7_372_800, 6, 1, 384, 15625),
            (14_745_600, 6, 1, 768, 15625),
            (19_200_000, 0, 1, 0, 0),
            (29_491_200, 6, 1, 1536, 15625),
            (32_000_000, 6, 1, 8, 75),
            (48_000_000, 6, 1, 4, 25),
            (64_000_000, 6, 1, 16, 75),
            (80_000_000, 6, 1, 4, 15),
            (96_000_000, 6, 1, 8, 25),
            (100_000_000, 6, 5, 0, 0),
            (102_400_000, 6, 1, 128, 375),
            (112_000_000, 6, 1, 28, 75),
            (117_964_800, 6, 1, 6144, 15625),
            (120_000_000, 6, 4, 0, 0),
            (128_000_000, 1, 1, 16, 75),
        ];
        for (hz, source, hid, m, n) in rows {
            let mode = if n != 0 { 2 << 12 } else { 0 };
            let bank = PerformanceBank { configuration: hid | source << 8 | mode, m, n: !(n.wrapping_sub(m)) };
            assert_eq!(bank.rate_hz(), Some(hz), "{hz}");
        }
        let unknown = PerformanceBank { configuration: 5 << 8, m: 0, n: 0 };
        assert_eq!(unknown.rate_hz(), None);
        let zero_n = PerformanceBank { configuration: 6 << 8 | 2 << 12, m: 0, n: 0xffff };
        assert_eq!(zero_n.rate_hz(), None);
        assert_eq!(PerformanceBank { configuration: 0, m: 0, n: 0 }.rate_hz(), Some(19_200_000));
    }
    #[test]
    fn dfs_target_requires_known_actual_bank_not_static_root_cfg_or_nominal_pll() {
        for hid in 0..32 {
            let b = PerformanceBank {
                configuration: hid,
                m: 0xdead,
                n: 0xbeef,
            };
            assert_eq!(b.cxo_19m2(), hid <= 1);
        }
        for cfg in [1 << 8, 6 << 8, 7 << 8, 1 << 12, 2 << 12, 3 << 12] {
            assert!(
                !PerformanceBank {
                    configuration: cfg,
                    m: 1,
                    n: 1
                }
                .cxo_19m2()
            );
        }
        assert!(
            PerformanceBank {
                configuration: (1 << 20) | 1,
                m: 0xffff,
                n: 0xffff
            }
            .cxo_19m2()
        );
    }
}
