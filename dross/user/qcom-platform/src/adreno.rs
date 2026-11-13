// SPDX-License-Identifier: GPL-2.0-only
//! Source-qualified A630 GMU power/clock startup. One exclusive APSS RSC owner
//! per boot; no concurrent independent UFS/GMU owners. Shared PLL rates and
//! parent voltage votes are never lowered or reprogrammed here.
#[path = "adreno_addresses.rs"]
pub mod addresses;
use crate::{
    Block, Registers as Common,
    cmd_db::{ARC, Database, Resource},
    rpmh::{Command, Rsc},
};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Platform(crate::Error),
    Poisoned,
    UnsupportedPll,
    Clock,
    Busy,
    Timeout(u32),
}
impl From<crate::Error> for Error {
    fn from(e: crate::Error) -> Self {
        Self::Platform(e)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Prepared,
    Uncertain,
    Held,
}
pub trait Registers: Common {
    fn gpucc_read(&self, offset: u32) -> Result<u32, Error>;
    fn gpucc_write(&mut self, offset: u32, value: u32) -> Result<(), Error>;
    /// Only called after CX and both GMU clock branches have been qualified.
    fn gmu_reset(&self) -> Result<u32, Error>;
    fn halt_fresh_gmu(&mut self) -> Result<(), Error>;
}
#[derive(Clone, Copy, Debug)]
pub struct Level {
    pub vote: u32,
    pub khz: u32,
}
#[derive(Clone)]
pub struct Plan {
    power: [Command; 3],
    buses: [Command; 5],
    gpu: [Level; 2],
    gmu: [Level; 2],
    state: State,
}
#[derive(Clone)]
pub struct Settings {
    gpu: [Level; 2],
    gmu: [Level; 2],
}
impl Settings {
    pub fn gpu_levels(&self) -> &[Level] {
        &self.gpu
    }
    pub fn gmu_levels(&self) -> &[Level] {
        &self.gmu
    }
}

fn vote(primary: Resource<'_>, secondary: Resource<'_>, level: u16) -> Result<u32, Error> {
    let p = primary.arc_corner(level)?;
    let s = match secondary.arc_corner(level) {
        Ok(v) => v,
        Err(crate::Error::Unsupported) => secondary.arc_max_corner()?,
        Err(e) => return Err(e.into()),
    };
    let at = p as usize * 2;
    let actual = u16::from_le_bytes(
        primary
            .auxiliary
            .get(at..at + 2)
            .ok_or(crate::Error::MalformedDb)?
            .try_into()
            .unwrap(),
    );
    Ok((actual as u32) << 16 | s << 8 | p)
}
impl Plan {
    pub fn prepare(db: &Database<'_>) -> Result<Self, Error> {
        let mx = db.find("mx.lvl")?.require(ARC)?;
        let cx = db.find("cx.lvl")?.require(ARC)?;
        let xo = db.find("xo.lvl")?.require(ARC)?;
        let gfx = db.find("gfx.lvl")?.require(ARC)?;
        let secondary = match db.find("gmxc.lvl") {
            Ok(r) => r.require(ARC)?,
            Err(crate::Error::MissingResource) => mx,
            Err(e) => return Err(e.into()),
        };
        let power = [
            Command {
                address: mx.address,
                data: mx.arc_max_corner()?,
            },
            Command {
                address: cx.address,
                data: cx.arc_max_corner()?,
            },
            Command {
                address: xo.address,
                data: 3,
            },
        ];
        if power
            .iter()
            .enumerate()
            .any(|(i, a)| power[..i].iter().any(|b| a.address == b.address))
        {
            return Err(crate::Error::MalformedDb.into());
        }
        // First finite GMU boot exposes only off and the lowest mainline
        // SDM845 GPU/GMU OPPs. These are voltage levels, translated through
        // this phone's cmd-db; the numeric level is never sent as an ARC index.
        let gpu = [
            Level {
                vote: vote(gfx, secondary, 0)?,
                khz: 0,
            },
            Level {
                vote: vote(gfx, secondary, 64)?,
                khz: 257000,
            },
        ];
        let gmu = [
            Level {
                vote: vote(cx, secondary, 0)?,
                khz: 0,
            },
            Level {
                vote: vote(cx, secondary, 48)?,
                khz: 200000,
            },
        ];
        // SDM845 paths: GPU->LLCC/EBI (SH0/MC0/ACV), TCU(SH3), config(CN0).
        // Preserve an unknown inherited APSS scalar floor with the full14-bit
        // X/Y encoded maximum, matching Linux ICC's initial INT_MAX floor
        // through BCM clamping. ACV is an enable mask, not a scalar bandwidth.
        // See qcom-platform/PROVENANCE.md; this is not a throughput claim.
        let mut ordered = [(0u8, Command::default()); 5];
        for (i, name) in ["MC0", "SH0", "ACV", "SH3", "CN0"].into_iter().enumerate() {
            let r = db.find(name)?;
            let aux = r.bcm_aux()?;
            let vcd = aux.vcd;
            let data = if name == "ACV" {
                aux.enable_vote(8)?
            } else {
                aux.scalar_boot_vote()?
            };
            if ordered[..i].iter().any(|(_, c)| c.address == r.address) {
                return Err(crate::Error::MalformedDb.into());
            }
            ordered[i] = (
                vcd,
                Command {
                    address: r.address,
                    data,
                },
            );
        }
        ordered.sort_unstable_by_key(|(vcd, c)| (*vcd, c.address));
        let mut buses = [Command::default(); 5];
        for (i, (vcd, mut c)) in ordered.into_iter().enumerate() {
            if i + 1 == 5 || vcd != ordered[i + 1].0 {
                c.data |= 1 << 30;
            }
            buses[i] = c;
        }
        Ok(Self {
            power,
            buses,
            gpu,
            gmu,
            state: State::Prepared,
        })
    }
    pub fn settings(&self) -> Settings {
        Settings {
            gpu: self.gpu,
            gmu: self.gmu,
        }
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn register_boot_policy(
        &self,
        db: &Database<'_>,
        ledger: &mut crate::ledger::Ledger,
    ) -> crate::Result<()> {
        for command in self.power {
            ledger.register_fixed(command)?;
        }
        for name in ["MC0", "SH0", "ACV", "SH3", "CN0"] {
            let encoding = if name == "ACV" {
                crate::ledger::BcmEncoding::EnableMask(8)
            } else {
                crate::ledger::BcmEncoding::Scalar
            };
            ledger.register_bcm(db.find(name)?, encoding)?;
        }
        Ok(())
    }
    pub fn hold<R: Registers>(&mut self, io: &mut R, rsc: &mut Rsc) -> Result<(), Error> {
        if self.state == State::Held {
            return Ok(());
        }
        if self.state != State::Prepared {
            return Err(Error::Poisoned);
        }
        self.state = State::Uncertain;
        for c in self.power {
            rsc.send(io, &[c])?;
        }
        rsc.send(io, &self.buses)?;
        enable_clocks(io)?;
        self.state = State::Held;
        Ok(())
    }
}
fn update<R: Common>(io: &mut R, offset: u32, mask: u32, value: u32) -> Result<(), Error> {
    let old = io.read(Block::Gcc, offset)?;
    io.write(Block::Gcc, offset, (old & !mask) | (value & mask))?;
    Ok(())
}
fn wait<R: Common>(io: &mut R, offset: u32, mask: u32, want: u32, us: u64) -> Result<(), Error> {
    let start = io.now_us();
    loop {
        if io.read(Block::Gcc, offset)? & mask == want {
            return Ok(());
        }
        if io.now_us().wrapping_sub(start) >= us {
            return Err(Error::Timeout(offset));
        }
        io.pause();
    }
}
fn cc_update<R: Registers>(io: &mut R, offset: u32, mask: u32, value: u32) -> Result<(), Error> {
    let old = io.gpucc_read(offset)?;
    io.gpucc_write(offset, (old & !mask) | (value & mask))
}
fn cc_wait<R: Registers>(
    io: &mut R,
    offset: u32,
    mask: u32,
    want: u32,
    us: u64,
) -> Result<(), Error> {
    let start = io.now_us();
    loop {
        if io.gpucc_read(offset)? & mask == want {
            return Ok(());
        }
        if io.now_us().wrapping_sub(start) >= us {
            return Err(Error::Timeout(offset));
        }
        io.pause();
    }
}
fn branch<R: Registers>(io: &mut R, offset: u32) -> Result<(), Error> {
    update(io, offset, 1, 1)?;
    wait(io, offset, 1, 1, 1000)?;
    // Only CFG_AHB has a source-declared HWCG bit1. Reserved/other bits
    // on MEMNOC/DDR branches must never suppress their enabled-status poll.
    if offset != 0x71004 || io.read(Block::Gcc, offset)? & 2 == 0 {
        wait(io, offset, 1 << 31, 0, 1000)?;
    }
    Ok(())
}
/// Decode the exact shared FABIA parent without touching its configuration.
/// Linux gcc-sdm845.c uses L@4, FRAC@0x38 (16 bits), USER_CTL@0xc postdiv.
pub fn gpll0_even_rate(mode: u32, l: u32, frac: u32, user: u32) -> Result<u64, Error> {
    if mode & (1 << 31) == 0 || frac > 0xffff {
        return Err(Error::UnsupportedPll);
    }
    let rate = 19_200_000u64
        .checked_mul(l as u64)
        .and_then(|r| r.checked_add((19_200_000u64 * frac as u64) >> 16))
        .ok_or(Error::UnsupportedPll)?;
    let divider = match (user >> 8) & 15 {
        0 => 1,
        1 => 2,
        3 => 4,
        7 => 8,
        _ => return Err(Error::UnsupportedPll),
    };
    Ok(rate / divider)
}
fn enable_clocks<R: Registers>(io: &mut R) -> Result<(), Error> {
    // Retain the existing shared600MHz GPLL0; never change L/FRAC/postdiv.
    update(io, 0x52000, 1, 1)?;
    wait(io, 0, 1 << 31, 1 << 31, 1000)?;
    if gpll0_even_rate(
        io.read(Block::Gcc, 0)?,
        io.read(Block::Gcc, 4)?,
        io.read(Block::Gcc, 0x38)?,
        io.read(Block::Gcc, 0xc)?,
    )? != 300_000_000
    {
        return Err(Error::UnsupportedPll);
    }
    update(io, 0x52004, (1 << 15) | (1 << 16), (1 << 15) | (1 << 16))?;
    // These source/parent branches use BRANCH_HALT_DELAY; no fabricated
    // status register is polled. Linux delay is10us after vote publication.
    let start = io.now_us();
    while io.now_us().wrapping_sub(start) < 10 {
        io.pause();
    }
    // CFG_AHB is the register-access clock. Both R11 gmu_boot and mainline
    // a6xx_gmu_resume power CX before enabling the bulk GMU/CXO/AXI/MEMNOC
    // clocks. Polling MEMNOC before CX left real7100c at80004221 (FSM0):
    // results/oneplus-6/port-20261111/gpu-lease-2/timeout-crop.png.
    branch(io, 0x71004)?;
    let was_on = io.gpucc_read(0x1540)? & (1 << 31) != 0;
    // Matching R11 gdsc probe clears HW_CONTROL/SW_OVERRIDE and configures
    // stock qcom,clk-dis-wait-val8; enable clears SW_COLLAPSE. Preserve all
    // other timing fields. The stock hw-ctrl-addr is GPUCC+1540.
    if !was_on {
        cc_update(io, 0x106c, 7 | (0xf << 12), 8 << 12)?;
        let start = io.now_us();
        while io.now_us().wrapping_sub(start) < 1 {
            io.pause();
        }
    }
    cc_wait(io, 0x1540, 1 << 31, 1 << 31, 1500)?;
    if was_on {
        // An inherited actor must already have its GMU clocks running. Do not
        // enable/reprogram an unknown actor to inspect its CM3 state.
        for offset in [0x1098, 0x109c] {
            let branch = io.gpucc_read(offset)?;
            if branch & 1 == 0 || branch & (1 << 31) != 0 {
                return Err(Error::Busy);
            }
        }
        if io.gpucc_read(0x1120)? & (1 << 31) != 0 {
            return Err(Error::Busy);
        }
    } else {
        cc_update(io, 0x1120, 1 << 1, 1 << 1)?;
        cc_wait(io, 0x1120, 1 << 31, 0, 500)?;
        for offset in [0x1098, 0x109c] {
            cc_update(io, offset, 1, 1)?;
            cc_wait(io, offset, 1 << 31, 0, 1000)?;
        }
    }
    // Exact stock clock-names order: GMU, CXO, DDRSS_GPU_AXI, MEMNOC_GFX.
    // These are genuine HALT0 acknowledgements, never an assumed FSM2 skip.
    for offset in [0x44038, 0x7100c] {
        branch(io, offset)?;
    }
    // Only now is the source GMU access path complete. An inherited live GMU
    // is refused before changing its root/rate or writing its reset register.
    if was_on && io.gmu_reset()? & 1 == 0 {
        return Err(Error::Busy);
    }
    if !was_on {
        io.halt_fresh_gmu()?;
    }
    if io.gmu_reset()? & 1 == 0 {
        return Err(Error::Busy);
    }
    cc_update(io, 0x1120, 1 << 1, 1 << 1)?;
    cc_wait(io, 0x1120, 1 << 31, 0, 500)?;
    // source6=GPLL0even300MHz; HID2 meansdivide1.5 =>200MHz.
    // No alpha, shared PLL, GPU GX clock or unrelated GPUCC reset is changed.
    cc_update(io, 0x1124, (7 << 8) | 31, (6 << 8) | 2)?;
    cc_update(io, 0x1120, 1, 1)?;
    cc_wait(io, 0x1120, 1, 0, 500)?;
    if io.gpucc_read(0x1124)? & ((7 << 8) | 31) != (6 << 8) | 2 {
        return Err(Error::Clock);
    }
    // Recommended wake/sleep clock hysteresis in gpucc-sdm845.c.
    cc_update(io, 0x1098, 0xff0, 0xff0)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_parent_is_measured_not_assumed() {
        assert_eq!(
            gpll0_even_rate(1 << 31, 31, 0x4000, 1 << 8),
            Ok(300_000_000)
        );
        assert_eq!(
            gpll0_even_rate(0, 31, 0x4000, 1 << 8),
            Err(Error::UnsupportedPll)
        );
        assert_eq!(
            gpll0_even_rate(1 << 31, 31, 0x4000, 2 << 8),
            Err(Error::UnsupportedPll)
        );
    }
    #[test]
    fn physical_width_zero_acv_passes_full_gpu_power_plan() {
        // Only ACV's8-byte payload is a physical capture (cohort1 frame016).
        // Other records form a synthetic bounded command DB for this plan.
        let mut b = [0u8; 512];
        b[..4].copy_from_slice(&1u32.to_le_bytes());
        b[4..8].copy_from_slice(&[0xdb, 0x30, 3, 12]);
        for (h, kind, offset, aux) in [(8, 3u16, 0u16, 240u16), (24, 5, 120, 280)] {
            b[h..h + 2].copy_from_slice(&kind.to_le_bytes());
            b[h + 2..h + 4].copy_from_slice(&offset.to_le_bytes());
            b[h + 4..h + 6].copy_from_slice(&aux.to_le_bytes());
            b[h + 6..h + 8].copy_from_slice(&5u16.to_le_bytes());
        }
        for (i, name) in ["mx.lvl", "cx.lvl", "xo.lvl", "gfx.lvl", "gmxc.lvl"]
            .iter()
            .enumerate()
        {
            let e = 144 + i * 24;
            b[e..e + name.len()].copy_from_slice(name.as_bytes());
            b[e + 16..e + 20].copy_from_slice(&(0x30000u32 + i as u32 * 4).to_le_bytes());
            b[e + 20..e + 22].copy_from_slice(&8u16.to_le_bytes());
            b[e + 22..e + 24].copy_from_slice(&(i as u16 * 8).to_le_bytes());
            for (j, level) in [0u16, 48, 64, 128].iter().enumerate() {
                let at = 384 + i * 8 + j * 2;
                b[at..at + 2].copy_from_slice(&level.to_le_bytes());
            }
        }
        for (i, (name, address)) in [
            ("MC0", 0x50000u32),
            ("SH0", 0x5003c),
            ("ACV", 0x5000c),
            ("SH3", 0x5004c),
            ("CN0", 0x500a8),
        ]
        .iter()
        .enumerate()
        {
            let e = 264 + i * 24;
            b[e..e + name.len()].copy_from_slice(name.as_bytes());
            b[e + 16..e + 20].copy_from_slice(&address.to_le_bytes());
            b[e + 20..e + 22].copy_from_slice(&8u16.to_le_bytes());
            b[e + 22..e + 24].copy_from_slice(&(i as u16 * 8).to_le_bytes());
            let aux = if *name == "ACV" {
                [0x40, 0x42, 0x0f, 0, 0, 0, 11, 0]
            } else {
                [0, 0x80, 0, 0, 4, 0, 5, 0]
            };
            b[424 + i * 8..432 + i * 8].copy_from_slice(&aux);
        }
        let db = Database::parse(&b).unwrap();
        let plan = Plan::prepare(&db).unwrap();
        assert_eq!(plan.buses[4].address, 0x5000c);
        assert_eq!(plan.buses[4].data, 0x60000008);
        for command in &plan.buses[..4] {
            assert_eq!(command.data & !(1 << 30), 0x2fffffff);
        }
        assert_eq!(
            plan.buses
                .iter()
                .filter(|command| command.data & (1 << 30) != 0)
                .count(),
            2
        );
    }
    #[test]
    fn arc_vote_contains_actual_level_and_firmware_indices() {
        let p = Resource {
            address: 0x30000,
            kind: ARC,
            auxiliary: &[0, 0, 48, 0, 64, 0, 128, 0],
        };
        let s = Resource {
            address: 0x30010,
            kind: ARC,
            auxiliary: &[0, 0, 48, 0, 64, 0, 128, 0],
        };
        assert_eq!(vote(p, s, 64), Ok((64 << 16) | (2 << 8) | 2));
        assert_eq!(vote(p, s, 48), Ok((48 << 16) | (1 << 8) | 1));
    }
}

#[cfg(test)]
mod clock_tests {
    extern crate std;
    use super::*;
    use std::{collections::BTreeMap, vec::Vec};
    struct Fake {
        gcc: BTreeMap<u32, u32>,
        cc: BTreeMap<u32, u32>,
        writes: Vec<(bool, u32, u32)>,
        us: u64,
        reset: u32,
        reset_writes: usize,
        clear_branch_halt: bool,
        cx_power_ack: bool,
    }
    impl Fake {
        fn new() -> Self {
            Self {
                gcc: BTreeMap::from([(0, 1 << 31), (4, 31), (0x38, 0x4000), (0xc, 1 << 8)]),
                cc: BTreeMap::new(),
                writes: Vec::new(),
                us: 0,
                reset: 0,
                reset_writes: 0,
                clear_branch_halt: true,
                cx_power_ack: true,
            }
        }
    }
    impl Common for Fake {
        fn read(&self, b: Block, o: u32) -> crate::Result<u32> {
            assert_eq!(b, Block::Gcc);
            Ok(*self.gcc.get(&o).unwrap_or(&0))
        }
        fn write(&mut self, b: Block, o: u32, v: u32) -> crate::Result<()> {
            assert_eq!(b, Block::Gcc);
            assert_ne!(o, 0);
            assert_ne!(o, 4);
            assert_ne!(o, 0x38);
            assert_ne!(o, 0xc);
            // Model readonly HALT acknowledgement only for enabled branches;
            // record the actual RMW write separately from later hardware state.
            let observed =
                if self.clear_branch_halt && [0x7100c, 0x44038].contains(&o) && v & 1 != 0 {
                    assert_ne!(
                        self.cc.get(&0x1540).copied().unwrap_or(0) & (1 << 31),
                        0,
                        "bus clock before CX"
                    );
                    for offset in [0x1098, 0x109c] {
                        assert_eq!(
                            self.cc.get(&offset).copied().unwrap_or(0) & 0x80000001,
                            1,
                            "bus clock before GMU/CXO"
                        );
                    }
                    v & !(1 << 31)
                } else {
                    v
                };
            self.gcc.insert(o, observed);
            self.writes.push((false, o, v));
            Ok(())
        }
        fn now_us(&self) -> u64 {
            self.us
        }
        fn pause(&mut self) {
            self.us += 1;
        }
    }
    impl Registers for Fake {
        fn gpucc_read(&self, o: u32) -> Result<u32, Error> {
            assert_eq!(
                self.gcc.get(&0x71004).copied().unwrap_or(0) & 0x80000001,
                1,
                "GPUCC before CFG access clock"
            );
            Ok(*self.cc.get(&o).unwrap_or(&0))
        }
        fn gpucc_write(&mut self, o: u32, v: u32) -> Result<(), Error> {
            self.cc.insert(o, if o == 0x1120 { v & !1 } else { v });
            self.writes.push((true, o, v));
            if o == 0x106c && self.cx_power_ack {
                self.cc.insert(0x1540, 1 << 31);
            }
            Ok(())
        }
        fn gmu_reset(&self) -> Result<u32, Error> {
            for offset in [0x44038, 0x7100c] {
                assert_eq!(
                    self.gcc.get(&offset).copied().unwrap_or(0) & 0x80000001,
                    1,
                    "CM3 before AXI/MEMNOC"
                );
            }
            for offset in [0x1098, 0x109c] {
                assert_eq!(
                    self.cc.get(&offset).copied().unwrap_or(0) & 0x80000001,
                    1,
                    "CM3 before GMU/CXO clocks"
                );
            }
            assert_ne!(self.cc.get(&0x1540).copied().unwrap_or(0) & (1 << 31), 0);
            Ok(self.reset)
        }
        fn halt_fresh_gmu(&mut self) -> Result<(), Error> {
            self.reset = 1;
            self.reset_writes += 1;
            Ok(())
        }
    }
    #[test]
    fn fresh_cx_clock_setup_preserves_pll_and_halts_gmu_before_rate_change() {
        let mut io = Fake::new();
        enable_clocks(&mut io).unwrap();
        assert_eq!(io.reset_writes, 1);
        assert_eq!(io.cc[&0x1124] & 0x71f, 0x602);
        assert_eq!(io.cc[&0x1098] & 0xff1, 0xff1);
        assert_eq!(io.gcc[&4], 31);
        assert_eq!(io.gcc[&0x38], 0x4000);
    }
    #[test]
    fn source_order_is_cfg_cx_gmu_cxo_axi_memnoc_before_reset_and_rate() {
        let mut io = Fake::new();
        enable_clocks(&mut io).unwrap();
        let at = |cc, offset| {
            io.writes
                .iter()
                .position(|(c, o, _)| *c == cc && *o == offset)
                .unwrap()
        };
        let steps = [
            at(false, 0x71004),
            at(true, 0x106c),
            at(true, 0x1098),
            at(true, 0x109c),
            at(false, 0x44038),
            at(false, 0x7100c),
            at(true, 0x1124),
        ];
        assert!(steps.windows(2).all(|p| p[0] < p[1]));
        assert_eq!(io.cc[&0x106c] & (7 | 0xf000), 0x8000);
    }
    #[test]
    fn failed_cx_ack_never_reaches_gmu_axi_or_memnoc() {
        let mut io = Fake::new();
        io.cx_power_ack = false;
        assert_eq!(enable_clocks(&mut io), Err(Error::Timeout(0x1540)));
        assert!(
            !io.writes
                .iter()
                .any(|(cc, o, _)| (!cc && [0x44038, 0x7100c].contains(o))
                    || (*cc && [0x1098, 0x109c, 0x1120, 0x1124].contains(o)))
        );
        assert_eq!(io.reset_writes, 0);
    }
    #[test]
    fn observed_handset_access_clock_votes_preserve_inherited_fields() {
        let mut io = Fake::new();
        for (offset, value) in [
            (0, 0xd0100005),
            (4, 31),
            (0xc, 0x103),
            (0x38, 0x4000),
            (0x52000, 0x11),
            (0x52004, 0x01601d7b),
            (0x44038, 0x80000000),
            (0x71004, 1),
            (0x7100c, 0x80004220),
        ] {
            io.gcc.insert(offset, value);
        }
        enable_clocks(&mut io).unwrap();
        assert!(io.writes.contains(&(false, 0x7100c, 0x80004221)));
        assert!(io.writes.contains(&(false, 0x44038, 0x80000001)));
        assert_eq!(io.gcc[&0x7100c], 0x4221); // after modeled HALT clear
        assert_eq!(io.gcc[&0x44038], 1);
        assert_eq!(io.gcc[&0x52004], 0x01619d7b);
        assert_eq!(io.gcc[&0x52000], 0x11);
        assert_eq!(io.gcc[&0xc], 0x103);
        assert!(io.us >= 10);
    }
    #[test]
    fn memnoc_reserved_bit1_cannot_skip_halted_status() {
        let mut io = Fake::new();
        io.clear_branch_halt = false;
        io.gcc.insert(0x7100c, (1 << 31) | 2);
        assert_eq!(branch(&mut io, 0x7100c), Err(Error::Timeout(0x7100c)));
    }
    #[test]
    fn live_inherited_gmu_is_not_reclocked_or_reset() {
        let mut io = Fake::new();
        io.cc.insert(0x1540, 1 << 31);
        io.cc.insert(0x1098, 1);
        io.cc.insert(0x109c, 1);
        assert_eq!(enable_clocks(&mut io), Err(Error::Busy));
        assert_eq!(io.reset_writes, 0);
        assert!(
            !io.writes
                .iter()
                .any(|(cc, o, _)| *cc && (*o == 0x106c || *o == 0x1120 || *o == 0x1124))
        );
    }
    #[test]
    fn unsupported_shared_parent_refuses_before_gpucc_mutation() {
        let mut io = Fake::new();
        io.gcc.insert(4, 32);
        assert_eq!(enable_clocks(&mut io), Err(Error::UnsupportedPll));
        assert!(!io.writes.iter().any(|(cc, _, _)| *cc));
    }
}
