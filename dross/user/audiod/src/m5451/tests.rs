//! The engine against the model (model.rs): reset and the codec handshake, the playback and capture rings with
//! their interrupts, underruns, and the stop a restart relies on.
extern crate std;
use super::model::{Model, Rig};
use super::*;
use crate::ac97::{self, Codec};
use crate::stream::Volume;
use std::vec::Vec;

/// A controller after its reset, with the codec set up.
fn ready(revision: u8) -> (Controller<Rig>, Rig, Codec) {
    let rig = Rig::new(revision);
    let mut controller = Controller::new(rig.clone(), revision);
    let reset = controller.reset().unwrap();
    assert!(reset.codec_ready());
    let codec = Codec::open(&mut controller.codec(), Volume::DEFAULT).unwrap();
    (controller, rig, codec)
}

/// A mix that writes a ramp, frame n being (n, n + 1), and says every frame carried audio.
fn ramp(next: &mut i16) -> impl FnMut(&mut [u8]) -> usize + '_ {
    move |out: &mut [u8]| {
        for frame in out.chunks_exact_mut(4) {
            frame[..2].copy_from_slice(&next.to_le_bytes());
            frame[2..].copy_from_slice(&next.wrapping_add(1).to_le_bytes());
            *next = next.wrapping_add(1);
        }
        out.len() / 4
    }
}

/// Lets time pass until the line is asserted (at most `limit_us`), as a wake on the interrupt would.
fn until_interrupt(rig: &Rig, limit_us: u64) -> bool {
    for _ in 0..limit_us / 100 {
        rig.model().elapse(100);
        if rig.model().line() {
            return true;
        }
    }
    false
}

#[test]
fn reset_brings_the_link_up_and_the_codec_answers_through_the_handshake() {
    for revision in [2, 1] {
        let (controller, rig, codec) = ready(revision);
        assert_eq!((codec.vendor, ac97::name(codec.vendor)), (0x594d_4803, "Yamaha YMF753"));
        let model = rig.model();
        // As Linux leaves it: link control's low byte and bit 19, both ring interrupts on, channel 31 on the ADCs.
        assert_eq!(model.config_read(0x44, 4) & 0x00ff_00ff, 0x0008_00aa);
        assert_eq!(model.port(reg::GLOBAL_CONTROL), PCM_IN | 1);
        assert_eq!(model.port(reg::GC_CIR) & (ENDLP_IE | MIDLP_IE), ENDLP_IE | MIDLP_IE);
        assert_eq!(model.port(reg::AINTEN), 0);
        // Bus mastering waits for a ring.
        assert!(!model.master());
        assert_eq!(model.codec.get(ac97::MASTER), 0x0c0c);
        assert!(model.faults.is_empty(), "{:?}", model.faults);
        assert_eq!(controller.revision, revision);
    }
}

#[test]
fn a_link_that_never_comes_up_fails_within_its_bound() {
    let rig = Rig::new(2);
    let mut controller = Controller::new(rig.clone(), 2);
    // No reset: the link isn't clocked, and the codec never answers.
    assert_eq!(Codec::open(&mut controller.codec(), Volume::DEFAULT), Err(Error::TimedOut));
    assert!(rig.model().time_ns < 1_000_000_000);
    // A command port stuck busy is given up on, and its busy bit cleared, as Linux does.
    rig.model().link_up = true;
    rig.model().write32(reg::AC97_WRITE, 0x8000 | 0x26);
    rig.model().link_up = false;
    let mut link = controller.codec();
    assert_eq!(ac97::Link::read(&mut link, 0x26), Err(Error::TimedOut));
    assert_eq!(ac97::Link::read(&mut link, 0x80), Err(Error::InvalidArgs));
}

#[test]
fn playback_plays_every_frame_in_order_on_the_ring_interrupts() {
    let (mut controller, rig, _) = ready(2);
    let mut next = 0i16;
    controller.start_playback(ramp(&mut next)).unwrap();
    assert!(rig.model().master());
    let mut wakes = 0;
    // Eight rings, waking only on the device's interrupt.
    while rig.model().played.len() < 8 * RING_FRAMES as usize {
        assert!(until_interrupt(&rig, 50_000), "no interrupt");
        let found = controller.interrupt();
        assert_eq!(found.misc & ADDRESS_IRQ, ADDRESS_IRQ);
        assert_eq!(found.channels, 1 << PLAYBACK);
        assert!(!rig.model().line(), "the interrupt was not cleared");
        controller.refill(ramp(&mut next));
        wakes += 1;
    }
    // Two interrupts a ring.
    assert_eq!(wakes, 16);
    let played = rig.model().played.clone();
    for (n, frame) in played.iter().enumerate() {
        assert_eq!(*frame, [n as i16, (n as i16).wrapping_add(1)], "frame {n}");
    }
    assert_eq!(controller.underruns, 0);
    assert!(rig.model().faults.is_empty(), "{:?}", rig.model().faults);
}

#[test]
fn a_late_wake_is_an_underrun_heard_as_silence_not_a_loop() {
    let (mut controller, rig, _) = ready(2);
    let mut next = 1i16;
    controller.start_playback(ramp(&mut next)).unwrap();
    // Held up past everything written, but for less than a ring.
    rig.model().elapse((AHEAD_FRAMES + 300) as u64 * 1_000_000 / 48_000);
    controller.interrupt();
    controller.refill(ramp(&mut next));
    assert_eq!(controller.underruns, 1);
    for _ in 0..4 {
        assert!(until_interrupt(&rig, 50_000));
        controller.interrupt();
        controller.refill(ramp(&mut next));
    }
    assert_eq!(controller.underruns, 1);
    // What was written plays once, then silence, then the ramp again where it left off: no sample twice.
    let played = rig.model().played.clone();
    let sounding: Vec<i16> = played.iter().map(|f| f[0]).filter(|&v| v != 0).collect();
    assert!(sounding.windows(2).all(|w| w[1] == w[0] + 1), "a frame repeated or went missing");
    let silent = played.iter().position(|f| f[0] == 0).unwrap();
    assert_eq!(silent, AHEAD_FRAMES as usize);
    assert!(played[silent..].iter().any(|f| f[0] != 0));
}

#[test]
fn capture_takes_every_frame_in_order_across_the_ring() {
    let (mut controller, rig, mut codec) = ready(2);
    codec.capture(&mut controller.codec(), true).unwrap();
    controller.start_capture().unwrap();
    let mut taken = Vec::new();
    for _ in 0..6 {
        assert!(until_interrupt(&rig, 50_000));
        assert_eq!(controller.interrupt().channels, 1 << CAPTURE);
        controller.take(&mut taken);
    }
    assert!(taken.len() >= 3 * RING_FRAMES as usize - 64, "{} frames", taken.len());
    for (n, sample) in taken.iter().enumerate() {
        assert_eq!(*sample, Model::mic_frame(n as u32)[0], "frame {n}");
    }
    // Playback alongside: both rings run, each on its own interrupt bit; stopping one keeps bus mastering.
    let mut next = 0i16;
    controller.start_playback(ramp(&mut next)).unwrap();
    controller.stop_capture().unwrap();
    assert!(rig.model().master());
    assert!(!rig.model().channels[CAPTURE as usize].running);
    controller.stop_playback().unwrap();
    assert!(!rig.model().master());
    assert!(rig.model().faults.is_empty(), "{:?}", rig.model().faults);
}

#[test]
fn the_shared_line_and_strays() {
    let (mut controller, rig, _) = ready(2);
    // Another device's interrupt on line 9: nothing here.
    assert_eq!(controller.interrupt(), Interrupt::default());
    assert_eq!(controller.interrupts, (0, 1));
    // A channel this run never started (an earlier run's) interrupts: it is stopped and its interrupt turned off.
    {
        let mut model = rig.model();
        model.write32(reg::AINTEN, 1 << 5);
        model.write8(reg::GC_CIR, 5);
        model.write32(reg::ESO_DELTA, 0x00ff_1000);
        model.write32(reg::GVSEL_PAN_VOL_CTRL_EC, CONTROL << 12);
        model.write32(reg::START, 1 << 5);
    }
    assert!(until_interrupt(&rig, 20_000));
    assert_eq!(controller.interrupt().channels, 1 << 5);
    assert!(!rig.model().channels[5].running);
    assert_eq!(rig.model().port(reg::AINTEN), 0);
    assert!(!rig.model().line());
}

#[test]
fn shut_down_proves_the_device_stopped_and_a_new_run_starts_clean() {
    let (mut controller, rig, mut codec) = ready(2);
    let mut next = 0i16;
    controller.start_playback(ramp(&mut next)).unwrap();
    codec.capture(&mut controller.codec(), true).unwrap();
    controller.start_capture().unwrap();
    rig.model().elapse(30_000);
    codec.quiet(&mut controller.codec()).unwrap();
    controller.shut_down().unwrap();
    {
        let model = rig.model();
        assert!(!model.master());
        assert!(model.channels.iter().all(|c| !c.running));
        assert_eq!(model.port(reg::AINTEN), 0);
        assert_eq!(model.port(reg::GC_CIR) & (ENDLP_IE | MIDLP_IE), 0);
        assert_eq!(model.codec.get(ac97::MASTER) & ac97::MUTE, ac97::MUTE);
    }
    // A crash leaves a channel running: the next run's reset stops it before bus mastering goes on again.
    let mut crashed = Controller::new(rig.clone(), 2);
    crashed.start_playback(ramp(&mut next)).unwrap();
    rig.model().elapse(10_000);
    let mut next_run = Controller::new(rig.clone(), 2);
    next_run.reset().unwrap();
    assert!(rig.model().channels.iter().all(|c| !c.running));
    assert!(!rig.model().master());
    let played = rig.model().played.len();
    rig.model().elapse(10_000);
    assert_eq!(rig.model().played.len(), played);
    Codec::open(&mut next_run.codec(), Volume::DEFAULT).unwrap();
    next_run.start_playback(ramp(&mut next)).unwrap();
    assert!(until_interrupt(&rig, 50_000));
    assert!(rig.model().faults.is_empty(), "{:?}", rig.model().faults);
}

#[test]
fn a_channel_that_will_not_stop_is_not_called_stopped() {
    let (mut controller, rig, _) = ready(2);
    let mut next = 0i16;
    controller.start_playback(ramp(&mut next)).unwrap();
    rig.model().stuck = Some(PLAYBACK);
    assert_eq!(controller.shut_down(), Err(Error::Busy));
}

#[test]
fn suspend_is_idle_only_and_rebuilds_the_codec_before_any_new_ring() {
    let (mut c, rig, mut codec) = ready(2);
    let volume = Volume { level: 26, muted: false };
    codec.set_volume(&mut c.codec(), volume).unwrap();
    let levels = || [ac97::MASTER, ac97::PCM_OUT].map(|reg| rig.model().codec.get(reg));
    let expected = levels();
    assert!(!c.can_park(&codec, true)); // open but not yet started
    let mut next = 0;
    c.start_playback(ramp(&mut next)).unwrap();
    assert!(!c.can_park(&codec, false)); // no clients left but playback still running
    assert!(c.idle_mapping(0x1800).is_err()); // BME on
    c.stop_playback().unwrap();
    c.start_capture().unwrap();
    assert!(!c.can_park(&codec, false));
    c.stop_capture().unwrap();
    assert!(c.can_park(&codec, false));
    assert!(c.idle_mapping(0x1800).is_ok());
    assert!(c.idle_mapping(0x2800).is_err());
    c.park(&mut codec).unwrap();
    assert_eq!(rig.model().port(reg::AINTEN), 0);
    assert_ne!(levels(), expected); // quiet until restoration

    // Device state lost; same lease, BAR and pinned ring addresses. The codec has to cold-start.
    *rig.model() = Model::new(2);
    assert!(!rig.model().link_up);
    c.idle_mapping(0x1800).unwrap();
    c.unpark(&mut codec, volume).unwrap();
    assert_eq!(levels(), expected);
    assert!(!codec.capturing && !rig.model().master());
    assert!(rig.model().channels.iter().all(|ch| !ch.running));
    c.start_playback(ramp(&mut next)).unwrap();
    assert!(until_interrupt(&rig, 50_000));
    assert!(rig.model().faults.is_empty());

    c.stop_playback().unwrap();
    c.park(&mut codec).unwrap();
    rig.model().codec.vendor ^= 0x1000;
    assert!(c.unpark(&mut codec, volume).is_err()); // no ready reply for the wrong codec
    assert_ne!(rig.model().codec.get(ac97::MASTER) & ac97::MUTE, 0);
    assert_eq!(rig.model().port(reg::GC_CIR) & (ENDLP_IE | MIDLP_IE), 0);
    assert!(!rig.model().master());
}
