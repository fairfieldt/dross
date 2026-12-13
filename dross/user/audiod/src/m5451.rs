//! The ALi M5451 (PCI 10b9:5451, "ALi Audio Accelerator"), the Sony VAIO PCG-C1MSX's sound, as one more engine of
//! the audio service: its reset, the AC-link handshake to its AC'97 codec (`crate::ac97`), and two of its 32 wave
//! channels used as plain DMA rings, one playing and one recording.
//!
//! What the controller does is as Linux's driver drives it (`sound/pci/ali5451/ali5451.c`; PROVENANCE.md): the
//! registers are I/O ports (BAR 0, 256 of them); each channel loops over a ring of `ESO + 1` frames at `LBA` and
//! interrupts at the ring's middle and end; channel 31 takes the codec's ADC slots (the microphone) once global
//! control's bit 31 is set. Revision 02, the VAIO's, reads the codec through the port it writes it with, and marks a
//! write with bit 8.
//!
//! The rings are 48 kHz S16 stereo, 4096 frames (85 ms) each, and interrupt twice a ring. Playback keeps
//! `AHEAD_FRAMES` (64 ms) written ahead of the controller and turns what it has played into silence, so a service
//! held up for less than a ring is heard as a gap, not a loop (held up longer, the ring plays what it last wrote
//! again); it stops when no stream is open, and starts with the first. Recording runs while a program captures.
//!
//! Everything here reaches the device through a `Bus`, so the engine runs against `model` in host tests and against
//! the machine's ports (`service`) on the VAIO.
use crate::ac97;
use alloc::vec::Vec;
use dross_abi::Error;

pub const VENDOR: u16 = 0x10b9;
pub const DEVICE: u16 = 0x5451;

/// The registers, by port offset (Linux's names, ali5451.c).
pub mod reg {
    pub const MPUR2: u16 = 0x22;
    pub const AC97_WRITE: u16 = 0x40;
    pub const AC97_READ: u16 = 0x44;
    pub const SCTRL: u16 = 0x48;
    pub const START: u16 = 0x80;
    pub const STOP: u16 = 0x84;
    pub const AINT: u16 = 0x98;
    /// Low byte: the channel the per-channel registers (0xe0 to 0xf8) show. Bits 12 and 13: the end- and
    /// middle-of-ring interrupts.
    pub const GC_CIR: u16 = 0xa0;
    pub const AINTEN: u16 = 0xa4;
    pub const VOLUME: u16 = 0xa8;
    pub const MISCINT: u16 = 0xb0;
    pub const STIMER: u16 = 0xc8;
    pub const GLOBAL_CONTROL: u16 = 0xd4;
    pub const CSO_ALPHA_FMS: u16 = 0xe0;
    pub const LBA: u16 = 0xe4;
    pub const ESO_DELTA: u16 = 0xe8;
    pub const GVSEL_PAN_VOL_CTRL_EC: u16 = 0xf0;
    pub const EBUF1: u16 = 0xf4;
    pub const EBUF2: u16 = 0xf8;
}
/// The ports BAR 0 must have.
pub const PORTS: u16 = 0x100;
pub const ENDLP_IE: u32 = 1 << 12;
pub const MIDLP_IE: u32 = 1 << 13;
/// MISCINT: a channel's ring interrupt is pending (AINT says which); the others are cleared by writing them.
pub const ADDRESS_IRQ: u32 = 1 << 5;
pub const MIXER_UNDERFLOW: u32 = 1 << 10;
pub const MIXER_OVERFLOW: u32 = 1 << 11;
pub const TARGET_REACHED: u32 = 1 << 15;
/// SCTRL: the primary codec has answered on the AC-link.
pub const CODEC1_READY: u32 = 1 << 24;
/// Global control's bit for channel 31 taking the ADC slots (Linux sets it, and bit 0, at initialisation).
pub const PCM_IN: u32 = 1 << 31;
/// The AC-link command port's busy bit, and revision 02's write bit.
const BUSY: u32 = 1 << 15;
const WRITE_V02: u32 = 1 << 8;
/// Configuration register 0x44: bits 18 and 19, pulsed to reset the AC-link (Linux's `snd_ali_reset_5451`); the
/// low byte and bit 19 as Linux leaves them after (`snd_ali_chip_init`).
const LINK_CONTROL: u16 = 0x44;
const LINK_RESET: u32 = 0x000c_0000;
const LINK_RESET_HOLD: u32 = 0x0004_0000;
const COMMAND: u16 = 0x04;
const BUS_MASTER: u32 = 1 << 2;
const IO_DECODE: u32 = 1 << 0;

pub const PLAYBACK: u8 = 0;
pub const CAPTURE: u8 = 31;
pub const RING_FRAMES: u32 = 4096;
pub const FRAME_BYTES: u32 = 4;
pub const RING_BYTES: u32 = RING_FRAMES * FRAME_BYTES;
/// The DMA memory: the playback ring, then the capture ring.
pub const PLAYBACK_AT: u32 = 0;
pub const CAPTURE_AT: u32 = RING_BYTES;
pub const MEMORY_BYTES: u32 = 2 * RING_BYTES;
/// How much playback is kept written ahead of the controller: three quarters of the ring, 64 ms. The ring interrupts
/// every half, so a wake may come up to a quarter-ring (21 ms) late before anything is missed.
pub const AHEAD_FRAMES: u32 = RING_FRAMES * 3 / 4;
/// After an underrun, writing starts this far past the controller, not where it is reading.
const RESTART_GAP: u32 = 64;
/// The device's DMA reaches only 31 bits (Linux's `dma_set_mask`).
pub const DMA_LIMIT: u64 = 1 << 31;
/// 16-bit signed stereo, looping (ali5451.c's `snd_ali_control_mode`).
const CONTROL: u32 = 0x1 | 0x2 | 0x4 | 0x8;
/// 48 kHz: the rate's step, 4.12 fixed point of the link's 48 kHz.
const DELTA_48K: u32 = 0x1000;

/// The M5451 as the engine reaches it: its ports, its own configuration space (through pcid), a way to wait, and the
/// DMA memory its rings are in.
pub trait Bus {
    fn read8(&mut self, port: u16) -> u8;
    fn write8(&mut self, port: u16, value: u8);
    fn read16(&mut self, port: u16) -> u16;
    fn read32(&mut self, port: u16) -> u32;
    fn write32(&mut self, port: u16, value: u32);
    fn config_read(&mut self, offset: u16, width: u8) -> Result<u32, Error>;
    fn config_write(&mut self, offset: u16, width: u8, value: u32) -> Result<(), Error>;
    /// Waits about `us` microseconds.
    fn pause(&mut self, us: u32);
    /// The DMA memory's bus address, which `MEMORY_BYTES` follow.
    fn memory_base(&self) -> u32;
    fn memory_write(&mut self, at: u32, bytes: &[u8]);
    fn memory_read(&mut self, at: u32, out: &mut [u8]);
}

/// What the reset found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reset {
    pub sctrl: u32,
    pub link_control: u32,
}
impl Reset {
    pub fn codec_ready(&self) -> bool {
        self.sctrl & CODEC1_READY != 0
    }
}

/// What a wake found the device asking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interrupt {
    /// MISCINT: zero when the interrupt on the shared line was another device's.
    pub misc: u32,
    /// The channels whose ring passed its middle or end.
    pub channels: u32,
}

/// Playback's place in its ring, in frames.
#[derive(Clone, Copy, Debug, Default)]
struct Output {
    write_at: u32,
    played_to: u32,
    /// Frames written ahead of `played_to` at the last fill.
    ahead: u32,
}

pub struct Controller<B: Bus> {
    pub bus: B,
    pub revision: u8,
    /// The channels started, by bit.
    running: u32,
    output: Output,
    capture_at: u32,
    scratch: Vec<u8>,
    pub underruns: u64,
    /// Frames that carried a stream's audio.
    pub played: u64,
    /// Interrupts on the line that were the M5451's, and those that were not.
    pub interrupts: (u64, u64),
}

impl<B: Bus> Controller<B> {
    pub fn new(bus: B, revision: u8) -> Self {
        Self { bus, revision, running: 0, output: Output::default(), capture_at: 0, scratch: Vec::new(), underruns: 0,
               played: 0, interrupts: (0, 0) }
    }

    /// Every channel stopped and every interrupt off and cleared: what a run does first, whatever an earlier run
    /// or the firmware left, and last.
    pub fn halt(&mut self) {
        self.bus.write32(reg::STOP, u32::MAX);
        self.bus.write32(reg::AINTEN, 0);
        let gc = self.bus.read32(reg::GC_CIR);
        self.bus.write32(reg::GC_CIR, gc & !(ENDLP_IE | MIDLP_IE));
        self.bus.write32(reg::AINT, u32::MAX);
        self.bus.write32(reg::MISCINT, TARGET_REACHED | MIXER_OVERFLOW | MIXER_UNDERFLOW);
        self.running = 0;
    }

    /// Bus mastering on or off (I/O decoding stays on), read back: off is the proof the rings can be given back.
    pub fn set_master(&mut self, on: bool) -> Result<(), Error> {
        let command = self.bus.config_read(COMMAND, 2)?;
        let command = if on { command | IO_DECODE | BUS_MASTER } else { (command | IO_DECODE) & !BUS_MASTER };
        self.bus.config_write(COMMAND, 2, command)?;
        if (self.bus.config_read(COMMAND, 2)? & BUS_MASTER != 0) == on { Ok(()) } else { Err(Error::NoResources) }
    }

    /// Halts the controller, resets its AC-link and sets it up as Linux does, with bus mastering off: after this no
    /// channel runs and nothing interrupts until a ring starts. Linux also pulses bit 27 of the ISA bridge's (M1533)
    /// register 0x7c around the reset, and for revision 02 sets bit 7 of the bridge's 0x59 and bit 5 of the power
    /// management function's (M7101) 0xb8: this writes neither function (vaio/HARDWARE.md: no driver here writes
    /// the ISA bridge), so the codec must answer with what the firmware set there.
    pub fn reset(&mut self) -> Result<Reset, Error> {
        self.set_master(false)?;
        self.halt();
        let control = self.bus.config_read(LINK_CONTROL, 4)?;
        self.bus.config_write(LINK_CONTROL, 4, control | LINK_RESET)?;
        self.bus.pause(500);
        let control = self.bus.config_read(LINK_CONTROL, 4)?;
        self.bus.config_write(LINK_CONTROL, 4, control & !LINK_RESET_HOLD)?;
        self.bus.pause(5_000);
        let control = self.bus.config_read(LINK_CONTROL, 4)? & 0xff00_ff00 | 0x0008_00aa;
        self.bus.config_write(LINK_CONTROL, 4, control)?;
        self.bus.write32(reg::GLOBAL_CONTROL, PCM_IN | 1);
        self.bus.write32(reg::AINTEN, 0);
        self.bus.write32(reg::AINT, u32::MAX);
        self.bus.write32(reg::VOLUME, 0);
        self.bus.write8(reg::MPUR2, 0x10);
        let gc = self.bus.read32(reg::GC_CIR);
        self.bus.write32(reg::GC_CIR, gc | ENDLP_IE | MIDLP_IE);
        Ok(Reset { sctrl: self.bus.read32(reg::SCTRL), link_control: control })
    }

    /// CHECK is advisory. PARK must repeat this check because a stream could have opened since.
    /// Refuse even an idling playback ring (its one-second run-on), rather than truncate it.
    pub fn can_park(&self, codec: &ac97::Codec, clients_active: bool) -> bool {
        !clients_active && codec.ready && !codec.capturing && self.running == 0
    }

    /// Only use the retained port grant if pcid still reports this function decoded there, with
    /// bus mastering off. No device register access until this check on wake.
    pub fn idle_mapping(&mut self, ports: u16) -> Result<(), Error> {
        if self.bus.config_read(0, 4)? != (u32::from(DEVICE) << 16 | u32::from(VENDOR))
            || self.bus.config_read(0x10, 4)? != (u32::from(ports) | 1)
            || self.bus.config_read(COMMAND, 2)? & (IO_DECODE | BUS_MASTER) != IO_DECODE {
            return Err(Error::Io);
        }
        Ok(())
    }

    /// Idle-only suspend. Keep the DMA memory owned; attempt the engine stop even if muting failed.
    pub fn park(&mut self, codec: &mut ac97::Codec) -> Result<(), Error> {
        let muted = codec.quiet(&mut self.codec());
        self.shut_down()?;
        if self.bus.read32(reg::AINTEN) != 0 || self.bus.read32(reg::AINT) != 0
            || self.bus.read32(reg::GC_CIR) & (ENDLP_IE | MIDLP_IE) != 0 {
            return Err(Error::Io);
        }
        muted
    }

    /// Cold-start the link against the same codec and restore settings, not the old channel registers.
    /// The next client start rewrites its ring before enabling bus mastering.
    pub fn unpark(&mut self, codec: &mut ac97::Codec, volume: crate::stream::Volume) -> Result<(), Error> {
        let result = (|| {
            if !self.reset()?.codec_ready() {
                return Err(Error::Io);
            }
            let silent = crate::stream::Volume { muted: true, ..volume };
            let mut fresh = ac97::Codec::open(&mut self.codec(), silent)?;
            if !fresh.ready || fresh.vendor != codec.vendor {
                return Err(Error::Io);
            }
            fresh.set_volume(&mut self.codec(), volume)?;
            *codec = fresh;
            Ok(())
        })();
        if result.is_err() {
            // No rings have run; put the channel IRQ masks back into their parked state.
            self.halt();
        }
        result
    }

    /// The primary codec, over the AC-link.
    pub fn codec(&mut self) -> Link<'_, B> {
        Link { controller: self }
    }

    /// One channel's ring: `frames` of 16-bit stereo at bus address `lba`, looping, from its start, at 48 kHz.
    fn program(&mut self, channel: u8, lba: u32, frames: u32, capture: bool) {
        // Playback takes the global volume (GVSEL), as Linux's does; recording doesn't. Pan and volume 0: centred, as
        // it came.
        let gvsel = (!capture) as u32;
        self.bus.write8(reg::GC_CIR, channel);
        self.bus.write32(reg::CSO_ALPHA_FMS, 0);
        self.bus.write32(reg::LBA, lba);
        self.bus.write32(reg::ESO_DELTA, (frames - 1) << 16 | DELTA_48K);
        self.bus.write32(reg::GVSEL_PAN_VOL_CTRL_EC, gvsel << 31 | CONTROL << 12);
        // "Still mode" (ali5451.c).
        self.bus.write32(reg::EBUF1, 0x3000_0000);
        self.bus.write32(reg::EBUF2, 0x3000_0000);
    }

    fn start(&mut self, channel: u8) -> Result<(), Error> {
        if self.running == 0 {
            self.set_master(true)?;
        }
        let bit = 1 << channel;
        let enabled = self.bus.read32(reg::AINTEN);
        self.bus.write32(reg::AINTEN, enabled | bit);
        self.bus.write32(reg::START, bit);
        self.running |= bit;
        Ok(())
    }

    /// Stops `channel`, and bus mastering with the last one.
    fn stop(&mut self, channel: u8) -> Result<(), Error> {
        let bit = 1 << channel;
        self.bus.write32(reg::STOP, bit);
        let enabled = self.bus.read32(reg::AINTEN);
        self.bus.write32(reg::AINTEN, enabled & !bit);
        self.bus.write32(reg::AINT, bit);
        self.running &= !bit;
        if self.running == 0 { self.set_master(false) } else { Ok(()) }
    }

    pub fn running(&self, channel: u8) -> bool {
        self.running & 1 << channel != 0
    }

    /// Where `channel` is in its ring (CSO), in frames.
    pub fn position(&mut self, channel: u8) -> u32 {
        self.bus.write8(reg::GC_CIR, channel);
        self.bus.read16(reg::CSO_ALPHA_FMS + 2) as u32 % RING_FRAMES
    }

    /// Reads and clears what the device asks; a channel that interrupts and isn't one this started is stopped, as
    /// Linux does. Call on every wake of the shared line, before answering it.
    pub fn interrupt(&mut self) -> Interrupt {
        let misc = self.bus.read32(reg::MISCINT);
        if misc == 0 {
            self.interrupts.1 += 1;
            return Interrupt::default();
        }
        self.interrupts.0 += 1;
        let mut channels = 0;
        if misc & ADDRESS_IRQ != 0 {
            channels = self.bus.read32(reg::AINT);
            let stray = channels & !self.running;
            if stray != 0 {
                self.bus.write32(reg::STOP, stray);
                let enabled = self.bus.read32(reg::AINTEN);
                self.bus.write32(reg::AINTEN, enabled & !stray);
            }
            self.bus.write32(reg::AINT, channels);
        }
        self.bus.write32(reg::MISCINT, TARGET_REACHED | MIXER_OVERFLOW | MIXER_UNDERFLOW);
        Interrupt { misc, channels }
    }

    fn ring_write(&mut self, base: u32, at: u32, bytes: &[u8]) {
        let at = at % RING_BYTES;
        let first = ((RING_BYTES - at) as usize).min(bytes.len());
        self.bus.memory_write(base + at, &bytes[..first]);
        if first < bytes.len() {
            self.bus.memory_write(base, &bytes[first..]);
        }
    }

    /// Starts playback: the ring silent but for `AHEAD_FRAMES` from `mix` (which fills S16 stereo bytes and returns
    /// the frames that carried audio).
    pub fn start_playback(&mut self, mix: impl FnMut(&mut [u8]) -> usize) -> Result<(), Error> {
        self.output = Output::default();
        let silence = alloc::vec![0u8; RING_BYTES as usize];
        self.bus.memory_write(PLAYBACK_AT, &silence);
        self.fill(AHEAD_FRAMES, mix);
        let lba = self.bus.memory_base() + PLAYBACK_AT;
        self.program(PLAYBACK, lba, RING_FRAMES, false);
        self.start(PLAYBACK)
    }

    /// `frames` from `mix` at the write position.
    fn fill(&mut self, frames: u32, mut mix: impl FnMut(&mut [u8]) -> usize) {
        let mut scratch = core::mem::take(&mut self.scratch);
        scratch.resize((frames * FRAME_BYTES) as usize, 0);
        self.played += mix(&mut scratch) as u64;
        self.ring_write(PLAYBACK_AT, self.output.write_at * FRAME_BYTES, &scratch);
        self.output.write_at = (self.output.write_at + frames) % RING_FRAMES;
        self.output.ahead = (self.output.write_at + RING_FRAMES - self.output.played_to) % RING_FRAMES;
        self.scratch = scratch;
    }

    /// What the controller has played since the last call becomes silence, and the ring is written up to
    /// `AHEAD_FRAMES` past it again. If it played past what was written (this service was held up longer than the
    /// ring allows), that is an underrun: writing starts again just ahead of it.
    pub fn refill(&mut self, mix: impl FnMut(&mut [u8]) -> usize) {
        let position = self.position(PLAYBACK);
        let consumed = (position + RING_FRAMES - self.output.played_to) % RING_FRAMES;
        if consumed > 0 {
            let silence = alloc::vec![0u8; (consumed * FRAME_BYTES) as usize];
            self.ring_write(PLAYBACK_AT, self.output.played_to * FRAME_BYTES, &silence);
            self.output.played_to = position;
        }
        if consumed > self.output.ahead {
            self.underruns += 1;
            self.output.write_at = (position + RESTART_GAP) % RING_FRAMES;
        }
        let ahead = (self.output.write_at + RING_FRAMES - position) % RING_FRAMES;
        if ahead < AHEAD_FRAMES {
            self.fill(AHEAD_FRAMES - ahead, mix);
        } else {
            self.output.ahead = ahead;
        }
    }

    pub fn stop_playback(&mut self) -> Result<(), Error> {
        self.stop(PLAYBACK)
    }

    /// Starts recording from the codec's ADC slots into the capture ring (the codec's ADCs on first: `ac97`).
    pub fn start_capture(&mut self) -> Result<(), Error> {
        let silence = alloc::vec![0u8; RING_BYTES as usize];
        self.bus.memory_write(CAPTURE_AT, &silence);
        self.capture_at = 0;
        let lba = self.bus.memory_base() + CAPTURE_AT;
        self.program(CAPTURE, lba, RING_FRAMES, true);
        let control = self.bus.read32(reg::GLOBAL_CONTROL);
        self.bus.write32(reg::GLOBAL_CONTROL, control | PCM_IN);
        self.start(CAPTURE)
    }

    /// The frames recorded since the last call, the left channel of each (the codec records its one microphone on
    /// both), appended to `out`.
    pub fn take(&mut self, out: &mut Vec<i16>) {
        let position = self.position(CAPTURE);
        let frames = (position + RING_FRAMES - self.capture_at) % RING_FRAMES;
        let mut bytes = alloc::vec![0u8; (frames * FRAME_BYTES) as usize];
        let at = self.capture_at * FRAME_BYTES;
        let first = ((RING_BYTES - at) as usize).min(bytes.len());
        self.bus.memory_read(CAPTURE_AT + at, &mut bytes[..first]);
        if first < bytes.len() {
            self.bus.memory_read(CAPTURE_AT, &mut bytes[first..]);
        }
        out.extend(bytes.chunks_exact(4).map(|frame| i16::from_le_bytes([frame[0], frame[1]])));
        self.capture_at = position;
    }

    pub fn stop_capture(&mut self) -> Result<(), Error> {
        self.stop(CAPTURE)
    }

    /// Everything stopped, interrupts off and bus mastering off, and the proof: bus mastering reads back off and
    /// neither ring's position moves over 2 ms (96 frames at 48 kHz). Only then may the rings' memory go back.
    pub fn shut_down(&mut self) -> Result<(), Error> {
        self.halt();
        let master = self.set_master(false);
        let before = [self.position(PLAYBACK), self.position(CAPTURE)];
        self.bus.pause(2_000);
        let after = [self.position(PLAYBACK), self.position(CAPTURE)];
        master?;
        if before != after {
            return Err(Error::Busy);
        }
        Ok(())
    }
}

/// The AC-link command port, as `ac97::Link`: Linux's `snd_ali_codec_poke` and `snd_ali_codec_peek`.
pub struct Link<'a, B: Bus> {
    controller: &'a mut Controller<B>,
}

impl<B: Bus> Link<'_, B> {
    /// The port's busy bit clear, within 250 ms; a port that stays busy has the bit cleared and fails.
    fn idle(&mut self, port: u16) -> Result<(), Error> {
        let bus = &mut self.controller.bus;
        for tries in 0..256 {
            let value = bus.read32(port);
            if value & BUSY == 0 {
                return Ok(());
            }
            if tries == 255 {
                bus.write32(port, value & !BUSY);
            } else if tries >= 16 {
                bus.pause(1_000);
            }
        }
        Err(Error::TimedOut)
    }
    /// The link's frame timer moving: the AC-link is clocked (it ticks every frame, 21 us). Within 250 ms.
    fn clocked(&mut self) -> Result<(), Error> {
        let bus = &mut self.controller.bus;
        let first = bus.read32(reg::STIMER);
        for tries in 0..320 {
            if bus.read32(reg::STIMER) != first {
                return Ok(());
            }
            if tries >= 64 {
                bus.pause(1_000);
            }
        }
        Err(Error::TimedOut)
    }
    fn read_port(&self) -> u16 {
        if self.controller.revision == 2 { reg::AC97_WRITE } else { reg::AC97_READ }
    }
}

impl<B: Bus> ac97::Link for Link<'_, B> {
    fn read(&mut self, register: u8) -> Result<u16, Error> {
        if register >= 0x80 {
            return Err(Error::InvalidArgs);
        }
        let port = self.read_port();
        self.idle(port)?;
        self.clocked()?;
        self.controller.bus.write32(port, register as u32 | BUSY);
        self.clocked()?;
        self.idle(port)?;
        Ok((self.controller.bus.read32(port) >> 16) as u16)
    }
    fn write(&mut self, register: u8, value: u16) -> Result<(), Error> {
        if register >= 0x80 {
            return Err(Error::InvalidArgs);
        }
        self.idle(reg::AC97_WRITE)?;
        self.clocked()?;
        let marked = if self.controller.revision == 2 { WRITE_V02 } else { 0 };
        self.controller.bus.write32(reg::AC97_WRITE, register as u32 | BUSY | marked | (value as u32) << 16);
        Ok(())
    }
    fn pause(&mut self, us: u32) {
        self.controller.bus.pause(us);
    }
}

#[cfg(all(feature = "native", target_arch = "x86"))]
pub mod service;

#[cfg(test)]
pub mod model;
#[cfg(test)]
mod tests;
