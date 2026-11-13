// SPDX-License-Identifier: GPL-2.0-only
//! What the speaker diagnostic image reports: the QUAT MI2S RX pads (GPIO58
//! bit clock, 59 word select, 61 SD1) and the MAX98927 status registers, and
//! one verdict naming the first link of the chain that did not work.
//!
//! A pad is sampled by reading its TLMM IO register's input bit (bit 0) many
//! times in a row: Linux pinctrl-msm.c msm_gpio_get reads the same bit for
//! any pin function. A 1.536 MHz bit clock or a 48 kHz word select read that
//! way shows both levels and many changes; a pad nobody drives shows one level.
//! Pure: the kernel reads the registers and the amplifier and passes them in.
use core::fmt;

/// CTL function field (bits 5:2) of qua_mi2s on GPIO58/59/61 (Linux and R11
/// pinctrl-sdm845: function 1).
pub const QUA_MI2S: u32 = 1;
pub const PAD_NAMES: [&str; 3] = ["BCLK", "WS", "SD1"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pad {
    pub ctl: u32,
    pub io: u32,
    pub samples: u16,
    pub high: u16,
    pub edges: u16,
}
impl Pad {
    /// CTL and IO as read before sampling, then the input bit of each sample.
    pub fn sample(ctl: u32, io: u32, levels: impl IntoIterator<Item = bool>) -> Self {
        let (mut samples, mut high, mut edges, mut last) = (0u16, 0u16, 0u16, None);
        for level in levels {
            samples = samples.saturating_add(1);
            high = high.saturating_add(u16::from(level));
            if last.is_some_and(|l| l != level) {
                edges = edges.saturating_add(1);
            }
            last = Some(level);
        }
        Self { ctl, io, samples, high, edges }
    }
    pub fn muxed(&self) -> bool {
        self.ctl >> 2 & 0xf == QUA_MI2S
    }
    /// Both levels seen and at least two changes.
    pub fn toggling(&self) -> bool {
        self.high > 0 && self.high < self.samples && self.edges >= 2
    }
}

/// MAX98927 DIAGNOSTIC registers (max98927::DIAGNOSTIC order): raw 1..3,
/// state 1..3, flag 1..3, clock monitor, brownout status, AMP_enables,
/// Global_Enable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Amp(pub [u8; 13]);
/// Interrupt bits that mean the amplifier stopped or limited its output
/// (R11 max98927.h): register group 1..3, bit, name.
const FAULTS: [(usize, u8, &str); 7] = [
    (0, 7, "thermal-shutdown"),
    (1, 1, "watchdog-fail"),
    (1, 2, "boost-current-limit"),
    (1, 3, "clock-stop"),
    (2, 0, "power-up-fail"),
    (2, 2, "speaker-overcurrent"),
    (2, 3, "boost-uvlo"),
];
impl Amp {
    /// Raw, state or flag of group `g` (0..3) has `bit` set.
    fn any(&self, g: usize, bit: u8) -> bool {
        (self.0[g] | self.0[3 + g] | self.0[6 + g]) & 1 << bit != 0
    }
    pub fn enabled(&self) -> bool {
        self.0[11] & 1 == 1 && self.0[12] & 1 == 1
    }
    pub fn power_up_done(&self) -> bool {
        self.any(1, 7)
    }
    pub fn clock_start(&self) -> bool {
        self.any(1, 4)
    }
    pub fn faults(&self) -> impl Iterator<Item = &'static str> + '_ {
        FAULTS.iter().filter(|&&(g, bit, _)| self.any(g, bit)).map(|&(_, _, n)| n)
    }
}
impl fmt::Display for Amp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let r = &self.0;
        write!(f, "raw {:02x}{:02x}{:02x}", r[0], r[1], r[2])?;
        write!(f, " state {:02x}{:02x}{:02x}", r[3], r[4], r[5])?;
        write!(f, " flag {:02x}{:02x}{:02x}", r[6], r[7], r[8])?;
        write!(f, " cmon {:02x} bo {:02x} en {}/{}", r[9], r[10], r[11] & 1, r[12] & 1)
    }
}
/// The pads, one line: CTL, high samples/samples, edges.
pub struct Pads<'a>(pub &'a [Pad; 3]);
impl fmt::Display for Pads<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, (p, gpio)) in self.0.iter().zip([58, 59, 61]).enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{gpio} ctl {:x} hi {}/{} e {}", p.ctl, p.high, p.samples, p.edges)?;
        }
        Ok(())
    }
}

/// One diagnostic point: the pads and, if the bus answered, the amplifier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub pads: [Pad; 3],
    pub amp: Option<Amp>,
}

/// The first link of SoC pads -> amplifier -> output that did not work, from
/// the snapshot about 1 s into the tone (`play`) and the one at its end
/// (`end`, after RENDERED_EOS with the amplifier still on).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The APR sequence did not play the whole tone.
    NotPlayed,
    /// The ADSP's PCM reads faulted in the SMMU.
    SmmuFault,
    /// No snapshot was taken while playing.
    NoSnapshot,
    /// A pad was not on qua_mi2s while playing.
    PadsNotMuxed,
    /// BCLK or WS did not change level at the SoC pad while playing.
    NoClockOnPads { bclk: bool, ws: bool },
    /// Clocks toggled but SD1 stayed at one level: no samples left the SoC.
    NoDataOnPad,
    /// The amplifier did not answer the status reads.
    AmpUnread,
    /// The amplifier's enables did not read back as on while playing.
    AmpNotOn,
    /// The amplifier flagged a fault (first one named).
    AmpFault(&'static str),
    /// Clock, word select and data toggled at the SoC pads and the amplifier
    /// was on with no fault flag: the signal reached the I2S pins of an
    /// enabled amplifier.
    SignalAtAmp { power_up: bool, clock_start: bool },
}
pub fn verdict(played: bool, smmu_fault: bool, play: Option<&Snapshot>, end: Option<&Snapshot>) -> Verdict {
    if smmu_fault {
        return Verdict::SmmuFault;
    }
    if !played {
        return Verdict::NotPlayed;
    }
    let Some(play) = play else { return Verdict::NoSnapshot };
    if !play.pads.iter().all(Pad::muxed) {
        return Verdict::PadsNotMuxed;
    }
    let [bclk, ws, sd1] = play.pads.map(|p| p.toggling());
    if !bclk || !ws {
        return Verdict::NoClockOnPads { bclk, ws };
    }
    if !sd1 {
        return Verdict::NoDataOnPad;
    }
    let Some(amp) = play.amp else { return Verdict::AmpUnread };
    if !amp.enabled() {
        return Verdict::AmpNotOn;
    }
    let after = end.and_then(|e| e.amp);
    if let Some(fault) = amp.faults().chain(after.iter().flat_map(|a| a.faults())).next() {
        return Verdict::AmpFault(fault);
    }
    let either = |f: fn(&Amp) -> bool| f(&amp) || after.as_ref().is_some_and(f);
    Verdict::SignalAtAmp { power_up: either(Amp::power_up_done), clock_start: either(Amp::clock_start) }
}
impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Verdict::NotPlayed => f.write_str("NOT-PLAYED: the tone sequence failed, see qcom-tone FAIL"),
            Verdict::SmmuFault => f.write_str("SMMU-FAULT: the ADSP's PCM reads faulted"),
            Verdict::NoSnapshot => f.write_str("NO-SNAPSHOT: nothing sampled while playing"),
            Verdict::PadsNotMuxed => f.write_str("PADS-NOT-MUXED: GPIO58/59/61 not qua_mi2s while playing"),
            Verdict::NoClockOnPads { bclk, ws } => {
                write!(f, "NO-CLOCK-ON-PADS: BCLK {} WS {} toggling at the SoC", *bclk as u8, *ws as u8)
            }
            Verdict::NoDataOnPad => f.write_str("NO-DATA-ON-SD1: clocks toggle, GPIO61 static"),
            Verdict::AmpUnread => f.write_str("AMP-UNREAD: pads toggle, amplifier status unreadable"),
            Verdict::AmpNotOn => f.write_str("AMP-NOT-ON: pads toggle, amplifier enables not 1/1"),
            Verdict::AmpFault(name) => write!(f, "AMP-FAULT {name}: pads toggle, amplifier flagged a fault"),
            Verdict::SignalAtAmp { power_up, clock_start } => write!(
                f,
                "SIGNAL-AT-AMP: BCLK/WS/SD1 toggle, amp on, no fault flag (pwrup {} clkstart {})",
                *power_up as u8, *clock_start as u8
            ),
        }
    }
}
