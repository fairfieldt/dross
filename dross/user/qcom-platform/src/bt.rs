// SPDX-License-Identifier: GPL-2.0-only
//! OnePlus 6 Bluetooth power (phone/plans/bluetooth.md): the GENI engine 6
//! controller votes, the three WCN3990 rails and the reference clock Bluetooth
//! shares with Wi-Fi, and the two rates of the engine's clock generator.
//!
//! Rails: L7A, L17A and L25A with the exact words wlan.rs votes for Wi-Fi
//! (voltage, HPM mode, enable; one acknowledged request each), so the ledger
//! holds one value whichever radio starts first. Stock asks the same three
//! LDOs for the bt_wcn3990 node (R11 sdm845-mtp.dtsi:25-41; L25A 3.312 V,
//! where Wi-Fi's 3.104 V is used, plan section 6 "Rails and L25A"). No
//! off-vote is ever sent.
//!
//! Reference clock: rfclka2 with Wi-Fi's exact word (wlan.rs: enable offset
//! 4, 1), one acknowledged request after the rails. Neither tree names it for
//! the Bluetooth node: v6.12 hci_qca.c only enables an optional 32 kHz sleep
//! clock (devm_clk_get_optional :2408, after regulator_bulk_enable :2235-2241),
//! and sdm845-oneplus-common.dtsi:721-735 gives none. But the WCN3990's one XO
//! input is the "cxo_ref_clk_pin" the v6.12 Wi-Fi node takes from
//! RPMH_RF_CLK2 (sdm845.dtsi:5464-5465; clk-rpmh.c:361 "rfclka2", enable
//! offset 4 :19, value 1 :117-119), and bt-stage3-3 found the chip silent
//! after the power-on byte without it (plan section 10, first response).
//!
//! Rate: stage 2 found DFS off on the SE6 RCG (plan section 4), so the kernel
//! programs it with one of two rows of Linux v6.12 gcc-sdm845.c
//! ftbl_gcc_qupv3_wrap0_s0_clk_src (:435 and :445), as
//! clk_rcg2_shared_set_rate does for an enabled clock (clk-rcg2.c:1189-1208):
//! force the root on, write M/N/D and CFG, latch with CMD_UPDATE, release the
//! force. Linux v6.12 adc218676eef; gcc-sdm845.c SHA-256
//! d023a64d51239f15196ed1e307771a5f2447f1cb1f95d683b3515995122766a6,
//! clk-rcg2.c ff1bc46cf2d10b3d31499f2188b3d9793a00ee4f1bc92a62c724c28cd0d8d6a5.
use crate::{
    Block, Error, Registers, Result,
    cmd_db::{Database, VRM},
    geni::{ClockObservation, ControllerPower, Engine, PerformanceBank, State as ControllerState},
    ledger::Ledger,
    rpmh::{Command, Rsc},
    wlan,
};

/// L7A, L17A, L25A: wlan::RAILS without L5A (Wi-Fi only), same millivolts.
pub const RAILS: [(&str, u32); 3] = [wlan::RAILS[1], wlan::RAILS[2], wlan::RAILS[3]];
const RAIL_COMMANDS: usize = RAILS.len() * 3;

/// Acknowledged RPMh requests so far: rail words (of 9) and the clock (of 1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Acks {
    pub rails: u32,
    pub clock: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Prepared,
    Uncertain,
    Held,
}

/// The Bluetooth profile: engine 6 controller votes, the rails, then rfclka2.
pub struct BtPower {
    controller: ControllerPower,
    rails: [Command; RAIL_COMMANDS],
    clock: Command,
    acks: Acks,
    state: State,
}
impl BtPower {
    /// Resolve every resource from the actual command DB before any mutation.
    pub fn prepare(db: &Database<'_>) -> Result<Self> {
        let controller = ControllerPower::prepare(db, Engine::Uart6)?;
        let mut rails = [Command::default(); RAIL_COMMANDS];
        for (i, (name, mv)) in RAILS.into_iter().enumerate() {
            let r = db.find(name)?.require(VRM)?;
            if r.address & 15 != 0 {
                return Err(Error::MalformedDb);
            }
            // wlan.rs order and words: voltage, HPM mode, enable.
            rails[i * 3] = Command { address: r.address, data: mv };
            rails[i * 3 + 1] = Command { address: r.address + 8, data: wlan::LDO_HPM };
            rails[i * 3 + 2] = Command { address: r.address + 4, data: 1 };
        }
        // wlan::WlanPower::prepare's clock word: rfclka2 enable offset, 1.
        let clock = db.find(wlan::CLOCK)?.require(VRM)?;
        if clock.address & 3 != 0 {
            return Err(Error::MalformedDb);
        }
        let clock = Command { address: clock.address + wlan::CLOCK_ENABLE, data: 1 };
        Ok(Self { controller, rails, clock, acks: Acks::default(), state: State::Prepared })
    }
    /// Controller words (equal to touch's and speaker's), the rail words and
    /// the clock word (equal to Wi-Fi's); an identical earlier vote is
    /// accepted, a different one refuses the whole profile.
    pub fn register_boot_policy(&self, db: &Database<'_>, ledger: &mut Ledger) -> Result<()> {
        self.controller.register_boot_policy(db, ledger)?;
        for c in self.rails {
            ledger.register_fixed(c)?;
        }
        ledger.register_fixed(self.clock)
    }
    pub fn rails(&self) -> &[Command; RAIL_COMMANDS] {
        &self.rails
    }
    pub fn clock(&self) -> Command {
        self.clock
    }
    /// Rail and clock requests acknowledged so far, also after a refusal.
    pub fn acks(&self) -> Acks {
        self.acks
    }
    pub fn state(&self) -> State {
        self.state
    }
    /// Sole shared coordinator/RSC only, once: the controller votes and their
    /// running observation (ControllerPower::hold), then one acknowledged
    /// request per rail word, then the clock, as qca_regulator_enable enables
    /// the regulators before its clock (hci_qca.c:2235-2241) and
    /// ath10k_hw_power_on likewise. Any error leaves the plan Uncertain with
    /// every vote sent so far retained; nothing is retried or rolled back.
    pub fn hold(&mut self, io: &mut impl Registers, rsc: &mut Rsc) -> Result<ClockObservation> {
        if self.state != State::Prepared {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        let clock = self.controller.hold(io, rsc)?;
        if self.controller.state() != ControllerState::ControllerHeld {
            return Err(Error::Poisoned);
        }
        for command in self.rails {
            rsc.send(io, &[command])?;
            self.acks.rails += 1;
        }
        rsc.send(io, &[self.clock])?;
        self.acks.clock = 1;
        self.state = State::Held;
        Ok(clock)
    }
}

/// One ftbl_gcc_qupv3_wrap0_s0_clk_src row: F(freq, src, h, m, n), with
/// pre_div = 2h - 1 (clk-rcg.h:10) and the source as gcc_parent_map_0's
/// register value (gcc-sdm845.c:113-117: GPLL0_OUT_EVEN = 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateRow {
    pub hz: u32,
    pub source: u32,
    pub pre_div: u32,
    pub m: u32,
    pub n: u32,
}
/// gcc-sdm845.c:435 F(7372800, P_GPLL0_OUT_EVEN, 1, 384, 15625): 2400 baud
/// (divider 96) and 115200 baud (divider 2) at 32 clocks per bit.
pub const UART_7M3728: RateRow = RateRow { hz: 7_372_800, source: 6, pre_div: 1, m: 384, n: 15625 };
/// gcc-sdm845.c:445 F(102400000, P_GPLL0_OUT_EVEN, 1, 128, 375): 3.2 Mbaud
/// (divider 1) at 32 clocks per bit.
pub const UART_102M4: RateRow = RateRow { hz: 102_400_000, source: 6, pre_div: 1, m: 128, n: 375 };

/// clk-rcg2.c:23-44 and gcc-sdm845.c:556-563 (mnd_width 16, hid_width 5).
const CMD_UPDATE: u32 = 1;
const CMD_ROOT_EN: u32 = 1 << 1;
const CMD_ROOT_OFF: u32 = 1 << 31;
const CFG: u32 = 4;
const M: u32 = 8;
const N: u32 = 12;
const D: u32 = 16;
const MND_MASK: u32 = 0xffff;
const CFG_MASK: u32 = 0x1f | 7 << 8 | 3 << 12 | 1 << 20;
const CFG_MODE_DUAL_EDGE: u32 = 2 << 12;
/// update_config (:124-131) and clk_rcg2_set_force_enable (:1153-1158): 500 polls of 1 us.
pub const RCG_WAIT_US: u64 = 500;

impl RateRow {
    /// __clk_rcg2_configure (clk-rcg2.c:396-446) for this RCG: the M, N, D
    /// fields and the CFG bits it replaces (mask 0x0013371f).
    pub fn fields(&self) -> [u32; 4] {
        let (m, n) = (self.m, self.n);
        let d = n.clamp(m, (n - m) * 2);
        let mode = if n != 0 && m != n { CFG_MODE_DUAL_EDGE } else { 0 };
        [self.pre_div | self.source << 8 | mode, m & MND_MASK, !(n - m) & MND_MASK, !d & MND_MASK]
    }
}

/// The RCG as read back after a write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rcg {
    pub command: u32,
    pub configuration: u32,
    pub m: u32,
    pub n: u32,
    pub d: u32,
}
impl Rcg {
    pub fn read(io: &impl Registers) -> Result<Self> {
        let root = Engine::Uart6.root();
        Ok(Self {
            command: io.read(Block::Gcc, root)?,
            configuration: io.read(Block::Gcc, root + CFG)?,
            m: io.read(Block::Gcc, root + M)?,
            n: io.read(Block::Gcc, root + N)?,
            d: io.read(Block::Gcc, root + D)?,
        })
    }
    /// Decoded as clk_rcg2_recalc_rate would (geni::PerformanceBank::rate_hz).
    pub fn rate_hz(&self) -> Option<u64> {
        PerformanceBank { configuration: self.configuration, m: self.m, n: self.n }.rate_hz()
    }
    pub fn root_on(&self) -> bool {
        self.command & (CMD_ROOT_OFF | CMD_UPDATE) == 0
    }
}

/// clk_rcg2_shared_set_rate on the enabled SE6 RCG (0x17754), with `row`:
/// clk_rcg2_shared_force_enable_clear (:1172-1187): clk_rcg2_set_force_enable
/// (:1141-1162), clk_rcg2_configure (:448-466:
/// M, N, D and CFG by read-modify-write, then update_config :111-135),
/// clk_rcg2_clear_force_enable (:1164-1170). Every wait is bounded to
/// RCG_WAIT_US. Writes only CMD, CFG, M, N and D of this RCG. Afterwards
/// the root must be on and the read-back rate must equal the row's.
pub fn program_rate(io: &mut impl Registers, row: RateRow) -> Result<Rcg> {
    let root = Engine::Uart6.root();
    crate::update(io, Block::Gcc, root, CMD_ROOT_EN, CMD_ROOT_EN)?;
    crate::wait(io, Block::Gcc, root, CMD_ROOT_OFF, 0, RCG_WAIT_US)?;
    let [cfg, m, n, d] = row.fields();
    crate::update(io, Block::Gcc, root + M, MND_MASK, m)?;
    crate::update(io, Block::Gcc, root + N, MND_MASK, n)?;
    crate::update(io, Block::Gcc, root + D, MND_MASK, d)?;
    crate::update(io, Block::Gcc, root + CFG, CFG_MASK, cfg)?;
    crate::update(io, Block::Gcc, root, CMD_UPDATE, CMD_UPDATE)?;
    crate::wait(io, Block::Gcc, root, CMD_UPDATE, 0, RCG_WAIT_US)?;
    crate::update(io, Block::Gcc, root, CMD_ROOT_EN, 0)?;
    let after = Rcg::read(io)?;
    if !after.root_on() || after.rate_hz() != Some(u64::from(row.hz)) {
        return Err(Error::HandoffChanged);
    }
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Bus;
    /// An RCG whose update bit clears once the configuration is latched.
    struct Rcg2(Bus);
    impl Registers for Rcg2 {
        fn read(&self, b: Block, o: u32) -> Result<u32> {
            self.0.read(b, o)
        }
        fn write(&mut self, b: Block, o: u32, v: u32) -> Result<()> {
            self.0.write(b, o, v)?;
            if b == Block::Gcc && o == 0x17754 {
                self.0.registers.insert((0, o), v & !CMD_UPDATE);
            }
            Ok(())
        }
        fn now_us(&self) -> u64 {
            self.0.now_us()
        }
        fn pause(&mut self) {
            self.0.pause()
        }
    }
    fn handoff() -> Rcg2 {
        // Stage 2 on the phone: CMD 0, CFG 0x00100000 (XO, HW_CLK_CTRL), M/N/D 0.
        let mut b = Bus::new();
        b.registers.insert((0, 0x17758), 0x0010_0000);
        Rcg2(b)
    }
    #[test]
    fn rows_are_the_two_table_lines_and_decode_back() {
        assert_eq!(UART_7M3728.fields(), [0x2601, 384, 0xc476, 0xc2f6]);
        assert_eq!(UART_102M4.fields(), [0x2601, 128, 0xff08, 0xfe88]);
        for row in [UART_7M3728, UART_102M4] {
            let [cfg, m, n, _] = row.fields();
            assert_eq!(PerformanceBank { configuration: cfg, m, n }.rate_hz(), Some(u64::from(row.hz)));
        }
        // 32 clocks per bit: the dividers the plan lists (section 11).
        assert_eq!(UART_7M3728.hz / (2400 * 32), 96);
        assert_eq!(UART_7M3728.hz / (115_200 * 32), 2);
        assert_eq!(UART_102M4.hz / (3_200_000 * 32), 1);
    }
    #[test]
    fn program_writes_only_this_rcg_in_the_shared_ops_order() {
        let mut io = handoff();
        let after = program_rate(&mut io, UART_7M3728).unwrap();
        assert_eq!(after, Rcg { command: 0, configuration: 0x2601, m: 384, n: 0xc476, d: 0xc2f6 });
        assert_eq!(after.rate_hz(), Some(7_372_800));
        let writes: std::vec::Vec<(u32, u32)> = io.0.writes.iter().map(|&(b, o, v)| {
            assert_eq!(b, Block::Gcc);
            (o, v)
        }).collect();
        assert_eq!(
            writes,
            [
                (0x17754, 2),
                (0x1775c, 384),
                (0x17760, 0xc476),
                (0x17764, 0xc2f6),
                (0x17758, 0x2601),
                (0x17754, 3),
                (0x17754, 0),
            ]
        );
        // Then 3.2 Mbaud's row over it: CFG keeps only bits outside the mask.
        io.0.registers.insert((0, 0x17758), 0x2601 | 1 << 31);
        let after = program_rate(&mut io, UART_102M4).unwrap();
        assert_eq!(after.configuration, 0x2601 | 1 << 31);
        assert_eq!((after.m, after.n, after.d), (128, 0xff08, 0xfe88));
        assert_eq!(after.rate_hz(), Some(102_400_000));
    }
    #[test]
    fn a_root_that_stays_off_or_an_update_that_never_clears_is_bounded() {
        let mut io = handoff();
        io.0.registers.insert((0, 0x17754), CMD_ROOT_OFF);
        // The write of ROOT_EN keeps ROOT_OFF: the force-enable wait times out.
        struct Off(Rcg2);
        impl Registers for Off {
            fn read(&self, b: Block, o: u32) -> Result<u32> {
                Ok(self.0.read(b, o)? | if o == 0x17754 { CMD_ROOT_OFF } else { 0 })
            }
            fn write(&mut self, b: Block, o: u32, v: u32) -> Result<()> {
                self.0.write(b, o, v)
            }
            fn now_us(&self) -> u64 {
                self.0.now_us()
            }
            fn pause(&mut self) {
                self.0.pause()
            }
        }
        let mut off = Off(io);
        assert_eq!(program_rate(&mut off, UART_7M3728), Err(Error::Timeout(Block::Gcc, 0x17754)));
        assert_eq!(off.0.0.writes.len(), 1, "nothing after the refused force-enable");
        // An update bit that never clears.
        let mut stuck = Bus::new();
        stuck.registers.insert((0, 0x17758), 0x0010_0000);
        assert_eq!(program_rate(&mut stuck, UART_102M4), Err(Error::Timeout(Block::Gcc, 0x17754)));
        assert_eq!(stuck.writes.last(), Some(&(Block::Gcc, 0x17754, 3)));
    }
    #[test]
    fn bt_profile_is_the_controller_then_wifis_exact_rail_and_clock_words() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let wifi = wlan::WlanPower::prepare(&db).unwrap();
        let mut p = BtPower::prepare(&db).unwrap();
        assert_eq!(&p.rails()[..], &wifi.commands()[3..12]);
        assert_eq!(p.clock(), wifi.commands()[12]);
        assert_eq!(p.clock(), Command { address: db.find("rfclka2").unwrap().address + 4, data: 1 });
        assert_eq!(RAILS.map(|r| r.0), ["ldoa7", "ldoa17", "ldoa25"]);
        assert_eq!(RAILS.map(|r| r.1), [1800, 1304, 3104]);
        // Wi-Fi's words first, then Bluetooth's: the identical votes are accepted.
        let mut ledger = Ledger::new();
        ledger.register_profile(|l| wifi.register_boot_policy(l)).unwrap();
        let before = ledger.entries().len();
        ledger.register_profile(|l| p.register_boot_policy(&db, l)).unwrap();
        // Only the controller words are new (MX, CX, XO and five buses); the
        // rail and rfclka2 words are Wi-Fi's.
        assert_eq!(ledger.entries().len(), before + 8);
        let mut b = Bus::new();
        b.registers.insert((0, 0x5200c), 0);
        let mut rsc = Rsc::claim(&b, crate::tests::layout()).unwrap();
        rsc.install_ledger(ledger).unwrap();
        let first = rsc.completed();
        let clock = p.hold(&mut b, &mut rsc).unwrap();
        assert!(clock.controller_running());
        assert_eq!(p.state(), State::Held);
        // 4 controller requests (MX, CX, XO, one bus batch), 9 rail words, rfclka2.
        assert_eq!(rsc.completed() - first, 14);
        assert_eq!(p.acks(), Acks { rails: 9, clock: 1 });
        let gcc: std::vec::Vec<_> = b.writes.iter().filter(|(k, _, _)| *k == Block::Gcc).map(|&(_, o, v)| (o, v)).collect();
        assert_eq!(gcc, [(0x52000, 1), (0x5200c, 1 << 6 | 1 << 7 | 1 << 16)]);
        let writes = b.writes.len();
        assert_eq!(p.hold(&mut b, &mut rsc), Err(Error::Poisoned));
        assert_eq!(b.writes.len(), writes);
    }
    #[test]
    fn rfclka2_is_one_ledger_word_whichever_radio_registers_or_votes_first() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut wifi = wlan::WlanPower::prepare(&db).unwrap();
        let mut p = BtPower::prepare(&db).unwrap();
        // Bluetooth's profile first, then Wi-Fi's: the identical words are accepted.
        let mut ledger = Ledger::new();
        ledger.register_profile(|l| p.register_boot_policy(&db, l)).unwrap();
        let before = ledger.entries().len();
        ledger.register_profile(|l| wifi.register_boot_policy(l)).unwrap();
        // Only L5A's three words are new.
        assert_eq!(ledger.entries().len(), before + 3);
        let mut b = Bus::new();
        b.registers.insert((0, 0x5200c), 0);
        let mut rsc = Rsc::claim(&b, crate::tests::layout()).unwrap();
        rsc.install_ledger(ledger).unwrap();
        // Bluetooth votes rfclka2, then Wi-Fi sends the same word again: accepted.
        p.hold(&mut b, &mut rsc).unwrap();
        let first = rsc.completed();
        wifi.hold(&mut b, &mut rsc).unwrap();
        assert_eq!(rsc.completed() - first, wlan::COMMANDS as u64);
        assert_eq!(p.clock(), wifi.commands()[12]);
    }
    #[test]
    fn a_different_rfclka2_word_refuses_the_whole_profile() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let p = BtPower::prepare(&db).unwrap();
        let mut ledger = Ledger::new();
        ledger.register_fixed(Command { address: db.find("rfclka2").unwrap().address + 4, data: 2 }).unwrap();
        assert_eq!(ledger.register_profile(|l| p.register_boot_policy(&db, l)), Err(Error::BadCommand));
        assert_eq!(ledger.entries().len(), 1);
    }
    #[test]
    fn a_refused_clock_vote_leaves_the_rails_counted() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let mut p = BtPower::prepare(&db).unwrap();
        let mut ledger = Ledger::new();
        // A ledger without the clock word: the rails go, the clock is refused.
        ledger
            .register_profile(|l| {
                p.controller.register_boot_policy(&db, l)?;
                p.rails.iter().try_for_each(|c| l.register_fixed(*c))
            })
            .unwrap();
        let mut b = Bus::new();
        b.registers.insert((0, 0x5200c), 0);
        let mut rsc = Rsc::claim(&b, crate::tests::layout()).unwrap();
        rsc.install_ledger(ledger).unwrap();
        assert!(p.hold(&mut b, &mut rsc).is_err());
        assert_eq!(p.acks(), Acks { rails: 9, clock: 0 });
        assert_eq!(p.state(), State::Uncertain);
    }
    #[test]
    fn a_different_l25a_word_refuses_the_whole_profile() {
        let bytes = crate::tests::database();
        let db = Database::parse(&bytes).unwrap();
        let p = BtPower::prepare(&db).unwrap();
        let mut ledger = Ledger::new();
        ledger.register_fixed(Command { address: db.find("ldoa25").unwrap().address, data: 3312 }).unwrap();
        assert_eq!(ledger.register_profile(|l| p.register_boot_policy(&db, l)), Err(Error::BadCommand));
        assert_eq!(ledger.entries().len(), 1);
    }
}
