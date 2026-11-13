// SPDX-License-Identifier: GPL-2.0-only
//! The kernel's GENI4 register fence for the speaker amplifier bus: the
//! controller set-up the qcom-geni engine performs (inventory, Linux FIFO-mode
//! selection, attach), 2-byte MAX98927 register pointers the tone path reads
//! and 3-byte writes from `max98927::tone_write_allowed`, nothing else. Pure;
//! the kernel's register adapter asks it before every access. `tests/
//! speaker_bus.rs` runs the real qcom-geni engine and the tone set-up through it.
use crate::max98927;

pub const STATUS: u32 = 0x40;
pub const DMA_MODE: u32 = 0x258;
pub const GSI_EVENTS: u32 = 0xe18;

/// Registers the engine reads: status, firmware/interface/clock state, FIFO
/// parameters, IRQ and FIFO status, the RX FIFO, CGC and DMA gating.
pub fn read_allowed(offset: u32) -> bool {
    [0x28, 0x40, 0x48, 0x64, 0x68, 0x7c, 0x258, 0x610, 0x780, 0x800, 0x804, 0xe18, 0xe24, 0xe28, 0xe30]
        .contains(&offset)
}
fn fifo_word(value: u32, tx: u32) -> bool {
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
    tx: u32,
    rx: u32,
    cgc: Option<u32>,
    dma_gating: Option<u32>,
    dma_mode: Option<u32>,
}
impl Fence {
    /// Record a completed read.
    pub fn read(&mut self, offset: u32, value: u32) {
        match offset {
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
            0x26c => value == 2 || value == 3,
            0x270 => value == 1,
            0x80c => value <= 1,
            0x810 => value == 1,
            0x814 => value == 16,
            0x614 => value == 0x7f00342f,
            0x618 => true,
            0xe1c => value == 4,
            0x604 => value == 2,
            // write with hold (register pointer), plain write, read; slave 0x3a only
            0x600 => value == 0x08007404 && tx == 2 || value == 0x08007400 && tx == 3 || value == 0x10007400 && rx == 1,
            0x700 => fifo_word(value, tx),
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
