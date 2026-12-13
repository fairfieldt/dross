//! A register-level model of the M5451 and its AC'97 codec, for host tests, built from what Linux's driver
//! (ali5451.c) relies on: the AC-link only answers after configuration register 0x44's reset pulse; the command port
//! shows busy for a little after each command and its frame timer (STIMER) ticks only while the link runs; revision
//! 02 reads through the write port and marks writes with bit 8; a started channel moves through its ring by one frame
//! per 48 kHz tick, reading (or, channel 31 with global control's bit 31, writing) memory at `LBA + 4 x CSO`, and
//! sets its AINT bit at the ring's middle and end when AINTEN and GC_CIR enable it; MISCINT's bit 5 shows a pending
//! AINT. A started channel with bus mastering off moves but transfers nothing. What the engine does that the device
//! would not allow is a fault.
extern crate std;
use super::*;
use crate::ac97::model::Model as Codec;
use std::{cell::RefCell, format, rc::Rc, string::String, vec::Vec};

#[derive(Clone, Copy, Debug, Default)]
pub struct Channel {
    pub cso: u32,
    pub lba: u32,
    pub eso: u32,
    pub delta: u32,
    pub control: u32,
    pub running: bool,
}

pub struct Model {
    pub revision: u8,
    ports: [u32; 64],
    pub channels: [Channel; 32],
    selected: u8,
    pub codec: Codec,
    config: [u32; 64],
    pulse: bool,
    pub link_up: bool,
    stimer: u32,
    /// The AC-link command ports (0x40, 0x44): their values, and reads left showing busy.
    command: [u32; 2],
    busy: [u32; 2],
    aint: u32,
    misc: u32,
    pub memory: Vec<u8>,
    pub base: u32,
    pub time_ns: u64,
    frames: u64,
    /// What channel 0 played, frame by frame, while it could reach memory.
    pub played: Vec<[i16; 2]>,
    /// Frames a started channel spent with bus mastering off: nothing moved to or from memory.
    pub blocked: u64,
    /// The microphone's next frame: frame n is (n, -n), wrapping at 30000.
    mic: u32,
    /// STOP leaves this channel running (a device that won't stop).
    pub stuck: Option<u8>,
    pub faults: Vec<String>,
}

impl Model {
    pub fn new(revision: u8) -> Self {
        let mut config = [0u32; 64];
        config[0] = (DEVICE as u32) << 16 | VENDOR as u32;
        config[1] = 0x0000_0001;
        config[0x10 / 4] = 0x1801;
        config[2] = 0x0401_0000 | revision as u32;
        // What a firmware might leave: the link control register's reset bits clear.
        config[0x44 / 4] = 0x0000_0000;
        let mut codec = Codec::new(0x594d_4803, 0x1f, true);
        codec.waking = u32::MAX;
        Self { revision, ports: [0; 64], channels: [Channel::default(); 32], selected: 0, codec, config, pulse: false,
               link_up: false, stimer: 0, command: [0; 2], busy: [0; 2], aint: 0, misc: 0,
               memory: alloc::vec![0; MEMORY_BYTES as usize], base: 0x0123_0000, time_ns: 0, frames: 0,
               played: Vec::new(), blocked: 0, mic: 0, stuck: None, faults: Vec::new() }
    }

    pub fn master(&self) -> bool {
        self.config[1] & BUS_MASTER != 0
    }
    pub fn port(&self, port: u16) -> u32 {
        self.ports[port as usize / 4]
    }
    /// The interrupt line: asserted while a channel's ring interrupt is pending.
    pub fn line(&self) -> bool {
        self.aint != 0
    }
    /// The microphone's frame `n`, as the codec sends it.
    pub fn mic_frame(n: u32) -> [i16; 2] {
        let v = (n % 30_000) as i16;
        [v, -v]
    }

    fn command_index(port: u16) -> usize {
        (port == reg::AC97_READ) as usize
    }

    pub fn read32(&mut self, port: u16) -> u32 {
        match port {
            reg::AC97_WRITE | reg::AC97_READ => {
                let i = Self::command_index(port);
                if self.busy[i] > 0 {
                    self.busy[i] = self.busy[i].saturating_sub(1);
                    self.command[i] | BUSY
                } else {
                    self.command[i] & !BUSY
                }
            }
            reg::SCTRL => if self.link_up { CODEC1_READY } else { 0 },
            reg::AINT => self.aint,
            reg::MISCINT => self.misc | if self.aint != 0 { ADDRESS_IRQ } else { 0 },
            reg::STIMER => {
                if self.link_up {
                    self.stimer = self.stimer.wrapping_add(1);
                }
                self.stimer
            }
            reg::GC_CIR => self.port(port) & !0xff | self.selected as u32,
            0xe0..=0xfc => {
                let c = self.channels[self.selected as usize];
                match port & !3 {
                    reg::CSO_ALPHA_FMS => c.cso << 16,
                    reg::LBA => c.lba,
                    reg::ESO_DELTA => c.eso << 16 | c.delta,
                    reg::GVSEL_PAN_VOL_CTRL_EC => c.control,
                    _ => 0x3000_0000,
                }
            }
            _ => self.port(port),
        }
    }

    pub fn write32(&mut self, port: u16, value: u32) {
        match port {
            reg::AC97_WRITE | reg::AC97_READ => {
                let i = Self::command_index(port);
                if value & BUSY == 0 {
                    // Linux's way out of a command that never finished.
                    self.command[i] = value;
                    self.busy[i] = 0;
                    return;
                }
                if self.busy[i] > 0 {
                    self.faults.push(format!("AC-link command {value:#x} while the last was busy"));
                }
                if !self.link_up {
                    self.command[i] = value;
                    self.busy[i] = u32::MAX;
                    return;
                }
                let register = (value & 0x7f) as u8;
                let write = match (self.revision, port) {
                    (2, reg::AC97_READ) => {
                        self.faults.push(String::from("revision 02 has no separate read port"));
                        false
                    }
                    (2, _) => value & WRITE_V02 != 0,
                    (_, reg::AC97_WRITE) => true,
                    _ => false,
                };
                if write {
                    self.codec.write(register, (value >> 16) as u16);
                    self.command[i] = value;
                } else {
                    self.command[i] = (self.codec.read(register) as u32) << 16 | value & 0xffff;
                }
                self.busy[i] = 2;
            }
            reg::START => {
                for channel in 0..32 {
                    if value & 1 << channel != 0 {
                        self.channels[channel].running = true;
                    }
                }
            }
            reg::STOP => {
                for channel in 0..32u8 {
                    if value & 1 << channel != 0 && self.stuck != Some(channel) {
                        self.channels[channel as usize].running = false;
                    }
                }
            }
            reg::AINT => self.aint &= !value,
            reg::MISCINT => self.misc &= !value,
            reg::GC_CIR => {
                self.selected = (value & 0x1f) as u8;
                self.ports[port as usize / 4] = value;
            }
            0xe0..=0xfc => {
                let c = &mut self.channels[self.selected as usize];
                match port & !3 {
                    reg::CSO_ALPHA_FMS => c.cso = value >> 16,
                    reg::LBA => c.lba = value,
                    reg::ESO_DELTA => (c.eso, c.delta) = (value >> 16, value & 0xffff),
                    reg::GVSEL_PAN_VOL_CTRL_EC => c.control = value,
                    _ => {}
                }
            }
            _ => self.ports[port as usize / 4] = value,
        }
    }

    pub fn write8(&mut self, port: u16, value: u8) {
        if port == reg::GC_CIR {
            self.selected = value & 0x1f;
            return;
        }
        let shift = (port & 3) * 8;
        let word = self.port(port & !3) & !(0xff << shift) | (value as u32) << shift;
        self.ports[port as usize / 4] = word;
    }

    pub fn config_read(&self, offset: u16, width: u8) -> u32 {
        let word = self.config[offset as usize / 4] >> ((offset & 3) * 8);
        if width == 4 { word } else { word & ((1 << (width * 8)) - 1) }
    }

    pub fn config_write(&mut self, offset: u16, width: u8, value: u32) {
        match (offset, width) {
            (COMMAND, 2) => self.config[1] = self.config[1] & !0xffff | value & 0xffff,
            (LINK_CONTROL, 4) => {
                if value & LINK_RESET == LINK_RESET {
                    self.pulse = true;
                    self.link_up = false;
                } else if self.pulse && value & LINK_RESET == LINK_RESET & !LINK_RESET_HOLD {
                    // The link out of reset: the codec cold-starts and takes a few reads to answer.
                    self.pulse = false;
                    self.link_up = true;
                    self.codec = Codec::new(self.codec.vendor, self.codec.master_bits, self.codec.headphone);
                    self.codec.waking = 5;
                }
                self.config[offset as usize / 4] = value;
            }
            _ => self.faults.push(format!("configuration write {value:#x} at {offset:#x} ({width} bytes)")),
        }
    }

    /// Time passes: every started channel moves a frame per 48 kHz tick.
    pub fn elapse(&mut self, us: u64) {
        self.time_ns += us * 1_000;
        let frames = self.time_ns * 48 / 1_000_000;
        while self.frames < frames {
            self.frames += 1;
            self.tick();
        }
    }

    fn tick(&mut self) {
        let enabled = self.port(reg::AINTEN);
        let gc = self.port(reg::GC_CIR);
        let capture_on = self.port(reg::GLOBAL_CONTROL) & PCM_IN != 0;
        for n in 0..32 {
            let c = self.channels[n];
            if !c.running {
                continue;
            }
            if c.delta != DELTA_48K || c.control >> 12 & 0xf != CONTROL || c.eso == 0 {
                self.faults.push(format!("channel {n} runs with ESO {:#x}, delta {:#x}, control {:#x}", c.eso, c.delta, c.control));
            }
            let address = c.lba.wrapping_add(c.cso * FRAME_BYTES);
            let at = address.wrapping_sub(self.base) as usize;
            if !self.master() {
                self.blocked += 1;
            } else if at + 4 > self.memory.len() {
                self.faults.push(format!("channel {n} DMA at {address:#x}, outside its memory"));
            } else if n == CAPTURE as usize {
                if capture_on {
                    let [l, r] = Self::mic_frame(self.mic);
                    self.mic += 1;
                    self.memory[at..at + 2].copy_from_slice(&l.to_le_bytes());
                    self.memory[at + 2..at + 4].copy_from_slice(&r.to_le_bytes());
                }
            } else if n == PLAYBACK as usize {
                let m = &self.memory[at..at + 4];
                self.played.push([i16::from_le_bytes([m[0], m[1]]), i16::from_le_bytes([m[2], m[3]])]);
            }
            let c = &mut self.channels[n];
            c.cso += 1;
            let mut fired = false;
            if c.cso == (c.eso + 1) / 2 && gc & MIDLP_IE != 0 {
                fired = true;
            }
            if c.cso > c.eso {
                c.cso = 0;
                fired |= gc & ENDLP_IE != 0;
            }
            if fired && enabled & 1 << n != 0 {
                self.aint |= 1 << n;
            }
        }
    }
}

/// The model as the engine's `Bus`; the test keeps another `Rc` to drive time and look inside.
#[derive(Clone)]
pub struct Rig(pub Rc<RefCell<Model>>);

impl Rig {
    pub fn new(revision: u8) -> Self {
        Self(Rc::new(RefCell::new(Model::new(revision))))
    }
    pub fn model(&self) -> std::cell::RefMut<'_, Model> {
        self.0.borrow_mut()
    }
}

impl Bus for Rig {
    fn read8(&mut self, port: u16) -> u8 {
        (self.model().read32(port & !3) >> ((port & 3) * 8)) as u8
    }
    fn write8(&mut self, port: u16, value: u8) {
        self.model().write8(port, value)
    }
    fn read16(&mut self, port: u16) -> u16 {
        (self.model().read32(port & !3) >> ((port & 3) * 8)) as u16
    }
    fn read32(&mut self, port: u16) -> u32 {
        self.model().read32(port)
    }
    fn write32(&mut self, port: u16, value: u32) {
        self.model().write32(port, value)
    }
    fn config_read(&mut self, offset: u16, width: u8) -> Result<u32, Error> {
        Ok(self.model().config_read(offset, width))
    }
    fn config_write(&mut self, offset: u16, width: u8, value: u32) -> Result<(), Error> {
        self.model().config_write(offset, width, value);
        Ok(())
    }
    fn pause(&mut self, us: u32) {
        self.model().elapse(us as u64)
    }
    fn memory_base(&self) -> u32 {
        self.0.borrow().base
    }
    fn memory_write(&mut self, at: u32, bytes: &[u8]) {
        self.model().memory[at as usize..at as usize + bytes.len()].copy_from_slice(bytes)
    }
    fn memory_read(&mut self, at: u32, out: &mut [u8]) {
        out.copy_from_slice(&self.model().memory[at as usize..at as usize + out.len()])
    }
}
