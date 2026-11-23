// SPDX-License-Identifier: GPL-2.0-only
//! Real broker and owner process with simulated GLINK, APR, I2C and cutoff.
use crate::{broker, peer::*};
use dross_rt::{Error, bootstrap::Bootstrap, println, sys};
use qcom_audio::{
    Error as AudioError,
    adsp_glink::Edge,
    codec::{Codec, Cutoff},
    playback::Playback,
    playback_fence,
    speaker_bus::Amp,
    tfa9894, tone,
};
use qcom_geni::{I2c, Result as BusResult};

const RUN: u32 = 0x10daa;
const WRITE: u32 = 0x10dab;
const EOS: u32 = 0x10bdb;
const END_US: u64 = 6_500_000;

pub fn run(boot: &Bootstrap) -> sys::Result<()> {
    let resumed = boot.value_u64("resumed") == Some(1);
    let amp = if resumed { Amp::Tfa9894 } else { Amp::Max98927 };
    let admin = boot.handle("audio-admin").ok_or(Error::BadHandle)?;
    let (_provider, pcm) = broker::collect(admin, resumed)?;
    let peak = pcm
        .chunks_exact(2)
        .map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs())
        .max();
    assert_eq!(peak, Some(if resumed { 64 } else { 129 }));
    assert!(playback_fence::allows_pcm(&pcm));
    simulate(&pcm, amp, Trial::Complete);
    simulate(&pcm, amp, Trial::WriteTimeout);
    simulate(&pcm, amp, Trial::NotReady);
    simulate(&pcm, amp, Trial::EnableNack);
    simulate(&pcm, amp, Trial::OwnerLoss);
    println!(
        "qcom-audiod: PASS {amp:?} APR/codec order, timeout, NACK and modeled independent cutoff"
    );

    if boot.value_u64("owner-loss") == Some(1) {
        // Client gets the episode marker from init only after this owner dies.
        sys::exit(23);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trial {
    Complete,
    WriteTimeout,
    NotReady,
    EnableNack,
    OwnerLoss,
}

fn simulate(pcm: &[u8], amp: Amp, trial: Trial) {
    let script = Script {
        foreign: true,
        others: 5,
        reply: Reply::State(u32::from(trial != Trial::NotReady), 0),
        ..Script::default()
    };
    let mut dsp = Peer::new(script);
    let mut audio = AudioDsp {
        write_us: 100_000,
        eos_us: 100_000,
        ..AudioDsp::default()
    };
    if trial == Trial::WriteTimeout {
        audio.silent.push(WRITE);
    }
    dsp.audio = Some(audio);
    let mut world = world(&script);
    let mut edge = Edge::new(DESC, TX).unwrap();
    edge.activate(&mut world).unwrap();
    edge.attach_rx(RX, script.rx_bytes).unwrap();
    let mut owner = Playback::with_amp(edge, 0, END_US).unwrap();
    let mut bus = Amps::new(amp);
    let mut cutoff = Watchdog {
        now: 0,
        asserted: false,
    };
    let mut codec = Codec::new(amp);
    let revision = codec.prepare(&mut bus, &mut cutoff).unwrap();
    assert_eq!(revision, if amp == Amp::Max98927 { 0x42 } else { 0x1a94 });
    assert!(!bus.enabled());
    let mut result = Err(AudioError::Timeout);
    for now in (0..END_US).step_by(STEP_US as usize) {
        cutoff.advance(now);
        for frame in pending_host_frames(&mut dsp, &mut world) {
            assert!(
                playback_fence::allows(&frame),
                "outbound fence rejected {frame:02x?}"
            );
        }
        dsp.run(&mut world, now);
        let last = dsp
            .audio
            .as_ref()
            .unwrap()
            .requests
            .last()
            .map(|p| word(p, 16));
        match owner.step_with_amp(&mut world, now, |active| {
            if active {
                assert_eq!(last, Some(RUN));
                bus.nack = trial == Trial::EnableNack;
                codec.enable(&mut bus, &mut cutoff)?;
                assert!(bus.enabled());
                Ok(())
            } else {
                assert_eq!(
                    last,
                    Some(if trial == Trial::WriteTimeout {
                        WRITE
                    } else {
                        EOS
                    })
                );
                codec.stop(&mut bus, &mut cutoff)?;
                assert!(!bus.enabled());
                Ok(())
            }
        }) {
            Ok(false) => {}
            Ok(true) => {
                result = Ok(());
                break;
            }
            Err(e) => {
                result = Err(e);
                break;
            }
        }
        if trial == Trial::OwnerLoss && owner.writes_done() == 1 {
            assert!(bus.enabled() && !cutoff.asserted);
            // The DAC can still have enable latched when the application dies.
            // Only the independent deadline acts here, without any I2C/owner call.
            cutoff.advance(END_US);
            assert!(bus.enabled() && cutoff.asserted);
            return;
        }
    }
    if trial == Trial::NotReady {
        assert_eq!(result, Err(AudioError::Active));
        codec.stop(&mut bus, &mut cutoff).unwrap();
        assert!(dsp.audio.as_ref().unwrap().requests.is_empty() && cutoff.asserted);
        return;
    }
    assert_eq!(
        result,
        match trial {
            Trial::Complete => Ok(()),
            Trial::WriteTimeout => Err(AudioError::Timeout),
            Trial::EnableNack => Err(AudioError::Transport(qcom_geni::Error::Nack)),
            _ => unreachable!(),
        }
    );
    assert!(cutoff.asserted && !bus.enabled());
    let head = [
        0x100f3, 0x100ef, 0x100e5, 0x10d92, 0x10db3, 0x10326, 0x10325, 0x10d98, RUN,
    ];
    let tail = [0x10bcd, 0x10d94, 0x10327, 0x100e6, 0x100f3];
    let mut order = alloc::vec::Vec::from(head);
    let writes = match trial {
        Trial::Complete => tone::PERIODS,
        Trial::WriteTimeout => 1,
        _ => 0,
    };
    order.extend(core::iter::repeat_n(WRITE, writes));
    if trial == Trial::Complete {
        order.push(EOS);
    }
    order.extend(tail);
    let audio = dsp.audio.unwrap();
    assert!(audio.requests.iter().map(|r| word(r, 16)).eq(order));
    let periods: &[u8] = &pcm[..writes * tone::PERIOD_BYTES];
    let mut transferred = 0;
    for request in audio.requests.iter().filter(|r| word(r, 16) == WRITE) {
        let offset = word(request, 20).checked_sub(tone::IOVA).unwrap() as usize;
        let size = word(request, 32) as usize;
        assert_eq!(offset, transferred);
        assert_eq!(word(request, 24), tone::ADDRESS_UPPER);
        assert_eq!(size, tone::PERIOD_BYTES);
        assert!(playback_fence::allows_pcm(&periods[offset..offset + size]));
        transferred += size;
    }
    assert_eq!(transferred, periods.len());
}

fn pending_host_frames(dsp: &mut Peer, world: &mut World) -> alloc::vec::Vec<alloc::vec::Vec<u8>> {
    let tail = world.words[DESC / 4];
    let frames = dsp.host_frames(world);
    world.words[DESC / 4] = tail;
    frames
}

struct Watchdog {
    now: u64,
    asserted: bool,
}

impl Watchdog {
    fn advance(&mut self, now: u64) {
        self.now = now;
        if self.now >= END_US {
            self.asserted = true;
        }
    }
}

impl Cutoff for Watchdog {
    fn armed(&self) -> qcom_audio::Result<()> {
        if self.asserted {
            Err(AudioError::Timeout)
        } else {
            Ok(())
        }
    }
    fn reset(&mut self) -> qcom_audio::Result<()> {
        self.asserted = true;
        Ok(())
    }
    fn settle(&mut self, wait_us: u64) -> qcom_audio::Result<()> {
        assert_eq!(wait_us, 10_000);
        if self.now.saturating_add(wait_us) >= END_US {
            Err(AudioError::Timeout)
        } else {
            self.armed()
        }
    }
}

struct Amps {
    amp: Amp,
    regs: [u16; 512],
    nack: bool,
}

impl Amps {
    fn new(amp: Amp) -> Self {
        let mut regs = [0; 512];
        match amp {
            Amp::Max98927 => regs[0x1ff] = 0x42,
            Amp::Tfa9894 => {
                // POR values shared with driver/qcom-audio/tests/speaker_bus.rs.
                for (reg, value) in [
                    (0x00, 0x8245),
                    (0x01, 0x11ca),
                    (0x02, 0x55c8),
                    (0x03, 0x1a94),
                    (0x10, tfa9894::CLKS.with(0, 1)),
                    (0x57, 0x0366),
                    (0x72, 0x44e8),
                    (0xfb, 0x1234),
                ] {
                    regs[reg] = value;
                }
            }
        }
        Self {
            amp,
            regs,
            nack: false,
        }
    }
    fn enabled(&self) -> bool {
        match self.amp {
            Amp::Max98927 => self.regs[0xff] & self.regs[0x3a] & 1 != 0,
            Amp::Tfa9894 => tfa9894::AMPE.get(self.regs[0]) == 1,
        }
    }
}

impl I2c for Amps {
    fn write(&mut self, address: u8, bytes: &[u8]) -> BusResult<()> {
        if self.nack {
            return Err(qcom_geni::Error::Nack);
        }
        let [a, b, c] = bytes else {
            return Err(qcom_geni::Error::BadRequest);
        };
        let (reg, value) = match self.amp {
            Amp::Max98927 => {
                assert_eq!(address, 0x3a);
                (u16::from_be_bytes([*a, *b]), u16::from(*c))
            }
            Amp::Tfa9894 => {
                assert_eq!(address, 0x34);
                (u16::from(*a), u16::from_be_bytes([*b, *c]))
            }
        };
        self.regs[reg as usize] = value;
        Ok(())
    }

    fn write_read(&mut self, address: u8, input: &[u8], output: &mut [u8]) -> BusResult<()> {
        if self.nack {
            return Err(qcom_geni::Error::Nack);
        }
        match (self.amp, input, output) {
            (Amp::Max98927, [a, b], [value]) => {
                assert_eq!(address, 0x3a);
                *value = self.regs[u16::from_be_bytes([*a, *b]) as usize] as u8;
            }
            (Amp::Tfa9894, [reg], output @ [_, _]) => {
                assert_eq!(address, 0x34);
                output.copy_from_slice(&self.regs[*reg as usize].to_be_bytes());
            }
            _ => return Err(qcom_geni::Error::BadRequest),
        }
        Ok(())
    }
}
