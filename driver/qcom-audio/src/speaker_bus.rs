// SPDX-License-Identifier: GPL-2.0-only
//! The kernel's GENI4 register fence for the speaker amplifier bus: the
//! controller set-up the qcom-geni engine performs (inventory, Linux FIFO-mode
//! selection, attach), then per amplifier: for the OnePlus 6's MAX98927 at
//! 0x3a, 2-byte register pointers the tone path reads and 3-byte writes from
//! `max98927::tone_write_allowed`; for the 6T's TFA9894 at 0x34, 1-byte
//! register pointers of `tfa9894::read_allowed`, 2-byte reads, and 3-byte
//! writes `tfa9894::Shadow::write_allowed` admits against the values this
//! fence saw read or written. Pure; the
//! kernel's register adapter asks it before every access. `tests/
//! speaker_bus.rs` runs the real qcom-geni engine through it.
use crate::{max98927, tfa9894};

pub const STATUS: u32 = 0x40;
pub const DMA_MODE: u32 = 0x258;
pub const GSI_EVENTS: u32 = 0xe18;

/// Registers the engine reads: status, firmware/interface/clock state, FIFO
/// parameters, IRQ and FIFO status, the RX FIFO, CGC and DMA gating.
pub fn read_allowed(offset: u32) -> bool {
    [0x28, 0x40, 0x48, 0x64, 0x68, 0x7c, 0x258, 0x610, 0x780, 0x800, 0x804, 0xe18, 0xe24, 0xe28, 0xe30]
        .contains(&offset)
}
/// The amplifier on the bus, from the board's admitted tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Amp {
    #[default]
    Max98927,
    Tfa9894,
}
/// GENI M_CMD words: write (opcode 1) with the stop held, and read (opcode 2).
const fn command(opcode: u32, address: u8, hold: bool) -> u32 {
    opcode << 27 | (address as u32) << 9 | if hold { 1 << 2 } else { 0 }
}
fn max98927_word(value: u32, tx: u32) -> bool {
    let [hi, lo, data, top] = value.to_le_bytes();
    let register = u16::from_be_bytes([hi, lo]);
    match tx {
        2 => data == 0 && top == 0 && max98927::tone_read_allowed(register),
        3 => top == 0 && max98927::tone_write_allowed(register, data),
        _ => false,
    }
}
/// Per-session state the write rules depend on: the lengths in flight and
/// the values read back before read-modify-writes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Fence {
    amp: Amp,
    /// TFA9894: the register pointer last sent, and the register values seen.
    pointer: Option<u8>,
    shadow: tfa9894::Shadow,
    tx: u32,
    rx: u32,
    cgc: Option<u32>,
    dma_gating: Option<u32>,
    dma_mode: Option<u32>,
}
impl Fence {
    pub fn new(amp: Amp) -> Self {
        Self { amp, ..Self::default() }
    }
    /// Record a completed read.
    pub fn read(&mut self, offset: u32, value: u32) {
        match offset {
            // A TFA9894 register value, as the engine unpacks it: the first two bytes received, big-endian.
            0x780 if self.amp == Amp::Tfa9894 && self.rx == 2 => {
                if let Some(register) = self.pointer {
                    let [hi, lo, ..] = value.to_le_bytes();
                    self.shadow.seen(register, u16::from_be_bytes([hi, lo]));
                }
            }
            0x28 => self.cgc = Some(value),
            0xe30 => self.dma_gating = Some(value),
            DMA_MODE => self.dma_mode = Some(value),
            _ => {}
        }
    }
    /// Whether this write may happen now; records lengths it accepts.
    pub fn write(&mut self, offset: u32, value: u32) -> bool {
        let (tx, rx) = (self.tx, self.rx);
        let allowed = match offset {
            0x28 => self.cgc.is_some_and(|old| value == old | 0x7f),
            0xe30 => self.dma_gating.is_some_and(|old| value == old | 0xf),
            // Linux geni_se_io_set_mode: DMA_MODE_EN bit 0 cleared, GSI events off.
            DMA_MODE => self.dma_mode.is_some_and(|old| value == old & !1),
            GSI_EVENTS => value == 0,
            0x20 => value == 1,
            0x24 => value == 0x7f,
            0x254 => value == 0,
            0x260 | 0x284 => value == 0xfe | 0x1fe << 10,
            0x264 | 0x288 => value == 0x2fe | 0x3ff << 10,
            0x7c => value == 0,
            0x48 => value == 0x21,
            0x278 => value == 5 << 20 | 12 << 10 | 24,
            0x26c => match self.amp {
                Amp::Max98927 => value == 2 || value == 3,
                Amp::Tfa9894 => value == 1 || value == 3,
            },
            0x270 => value == if self.amp == Amp::Tfa9894 { 2 } else { 1 },
            0x80c => value <= 1,
            0x810 => value == 1,
            0x814 => value == 16,
            0x614 => value == 0x7f00342f,
            0x618 => true,
            0xe1c => value == 4,
            0x604 => value == 2,
            // MAX98927 (0x3a only): write with hold (register pointer), plain write, read.
            // TFA9894 (0x34 only): write with hold (register pointer), 2-byte read.
            0x600 => match self.amp {
                Amp::Max98927 => {
                    value == command(1, max98927::ADDRESS, true) && tx == 2
                        || value == command(1, max98927::ADDRESS, false) && tx == 3
                        || value == command(2, max98927::ADDRESS, false) && rx == 1
                }
                Amp::Tfa9894 => {
                    value == command(1, tfa9894::ADDRESS, true) && tx == 1
                        || value == command(1, tfa9894::ADDRESS, false) && tx == 3
                        || value == command(2, tfa9894::ADDRESS, false) && rx == 2
                }
            },
            0x700 => match self.amp {
                Amp::Max98927 => max98927_word(value, tx),
                Amp::Tfa9894 => {
                    let [register, hi, lo, top] = value.to_le_bytes();
                    let word = u16::from_be_bytes([hi, lo]);
                    match tx {
                        1 if word == 0 && top == 0 && tfa9894::read_allowed(register) => {
                            self.pointer = Some(register);
                            true
                        }
                        3 if top == 0 && self.shadow.write_allowed(register, word) => {
                            self.shadow.wrote(register, word);
                            self.pointer = None;
                            true
                        }
                        _ => false,
                    }
                }
            },
            _ => false,
        };
        if allowed {
            match offset {
                0x26c => self.tx = value,
                0x270 => self.rx = value,
                _ => {}
            }
        }
        allowed
    }
}
