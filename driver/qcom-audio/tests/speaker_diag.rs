//! The speaker diagnostic's pad statistics and verdict: each link of the chain
//! named in order, from the SoC pads to an enabled amplifier.
use qcom_audio::{
    max98927,
    speaker_diag::{Amp, Pad, Pads, Snapshot, Verdict, verdict},
};

/// qua_mi2s CTL values the kernel writes (Linux quat_mi2s_active, sd1_active).
const CLOCK_CTL: u32 = 0x2c4;
const DATA_CTL: u32 = 0xc4;

fn square(n: usize, half: usize) -> impl Iterator<Item = bool> {
    (0..n).map(move |i| i / half % 2 == 1)
}
fn pads(bclk: bool, ws: bool, sd1: bool) -> [Pad; 3] {
    let p = |ctl, on: bool, half| {
        if on { Pad::sample(ctl, 0, square(2048, half)) } else { Pad::sample(ctl, 2, [true; 2048]) }
    };
    [p(CLOCK_CTL, bclk, 1), p(CLOCK_CTL, ws, 64), p(DATA_CTL, sd1, 3)]
}
/// Amplifier on, no interrupt bits.
fn amp_on() -> Amp {
    let mut r = [0; 13];
    r[11] = 1;
    r[12] = 1;
    Amp(r)
}
fn snap(bclk: bool, ws: bool, sd1: bool, amp: Option<Amp>) -> Snapshot {
    Snapshot { pads: pads(bclk, ws, sd1), amp }
}

#[test]
fn pad_statistics_count_levels_and_changes() {
    let p = Pad::sample(CLOCK_CTL, 3, square(2048, 1));
    assert_eq!((p.samples, p.high, p.edges), (2048, 1024, 2047));
    assert!(p.toggling() && p.muxed());
    let idle = Pad::sample(1, 0, [false; 2048]);
    assert_eq!((idle.high, idle.edges), (0, 0));
    assert!(!idle.toggling() && !idle.muxed());
    // One change is a level that moved once, not a clock.
    let once = Pad::sample(CLOCK_CTL, 0, (0..2048).map(|i| i > 1000));
    assert_eq!(once.edges, 1);
    assert!(!once.toggling());
    let text = format!("{}", Pads(&pads(true, true, false)));
    assert_eq!(text, "58 ctl 2c4 hi 1024/2048 e 2047 59 ctl 2c4 hi 1024/2048 e 31 61 ctl c4 hi 2048/2048 e 0");
}
#[test]
fn the_diagnostic_reads_are_inside_the_bus_fence_and_print_compactly() {
    assert!(max98927::DIAGNOSTIC.iter().all(|&r| max98927::tone_read_allowed(r)));
    let mut a = amp_on();
    a.0[1] = 0x90; // raw 2: power-up done, clock start
    a.0[7] = 0x10;
    assert_eq!(format!("{a}"), "raw 009000 state 000000 flag 001000 cmon 00 bo 00 en 1/1");
    assert!(a.power_up_done() && a.clock_start() && a.enabled());
    assert_eq!(a.faults().count(), 0);
}
#[test]
fn the_verdict_names_the_first_link_that_did_not_work() {
    let good = snap(true, true, true, Some(amp_on()));
    assert_eq!(verdict(false, false, Some(&good), Some(&good)), Verdict::NotPlayed);
    assert_eq!(verdict(true, true, Some(&good), Some(&good)), Verdict::SmmuFault);
    assert_eq!(verdict(true, false, None, Some(&good)), Verdict::NoSnapshot);
    let mut unmuxed = good;
    unmuxed.pads[2].ctl = 1;
    assert_eq!(verdict(true, false, Some(&unmuxed), None), Verdict::PadsNotMuxed);
    assert_eq!(
        verdict(true, false, Some(&snap(false, true, true, Some(amp_on()))), None),
        Verdict::NoClockOnPads { bclk: false, ws: true }
    );
    assert_eq!(
        verdict(true, false, Some(&snap(false, false, false, Some(amp_on()))), None),
        Verdict::NoClockOnPads { bclk: false, ws: false }
    );
    assert_eq!(verdict(true, false, Some(&snap(true, true, false, Some(amp_on()))), None), Verdict::NoDataOnPad);
    assert_eq!(verdict(true, false, Some(&snap(true, true, true, None)), None), Verdict::AmpUnread);
    let mut off = amp_on();
    off.0[12] = 0;
    assert_eq!(verdict(true, false, Some(&snap(true, true, true, Some(off))), None), Verdict::AmpNotOn);
    // A fault flag latched by the end of the tone counts too.
    let mut uvlo = amp_on();
    uvlo.0[8] = 0x08; // flag 3: boost UVLO
    assert_eq!(
        verdict(true, false, Some(&good), Some(&snap(true, true, true, Some(uvlo)))),
        Verdict::AmpFault("boost-uvlo")
    );
    let mut thermal = amp_on();
    thermal.0[3] = 0x80; // state 1: thermal shutdown
    assert_eq!(
        verdict(true, false, Some(&snap(true, true, true, Some(thermal))), None),
        Verdict::AmpFault("thermal-shutdown")
    );
    let mut started = amp_on();
    started.0[7] = 0x90;
    assert_eq!(
        verdict(true, false, Some(&good), Some(&snap(true, true, true, Some(started)))),
        Verdict::SignalAtAmp { power_up: true, clock_start: true }
    );
    assert_eq!(verdict(true, false, Some(&good), None), Verdict::SignalAtAmp { power_up: false, clock_start: false });
}
#[test]
fn verdict_lines_fit_the_console() {
    let all = [
        Verdict::NotPlayed,
        Verdict::SmmuFault,
        Verdict::NoSnapshot,
        Verdict::PadsNotMuxed,
        Verdict::NoClockOnPads { bclk: false, ws: false },
        Verdict::NoDataOnPad,
        Verdict::AmpUnread,
        Verdict::AmpNotOn,
        Verdict::AmpFault("boost-current-limit"),
        Verdict::SignalAtAmp { power_up: true, clock_start: false },
    ];
    for v in all {
        let line = format!("audio-verdict: {v}");
        assert!(line.len() <= 100, "{line}");
    }
    assert_eq!(
        format!("{}", Verdict::SignalAtAmp { power_up: true, clock_start: false }),
        "SIGNAL-AT-AMP: BCLK/WS/SD1 toggle, amp on, no fault flag (pwrup 1 clkstart 0)"
    );
}
