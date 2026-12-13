// SPDX-License-Identifier: GPL-2.0-only
//! Qualcomm BLSP QUPv2 I2C Master PIO driver (`qcom,i2c-msm-v2`) for SDM429W (`hoki`).
//!
//! Register map and v2 tag encoding from `include/linux/i2c/i2c-msm-v2.h` and Linux `i2c-qup.c`.
//! Uses packed 32-bit FIFO words with QUP v2 tags (`START`, `DATA_WRITE`, `DATA_READ_N_STOP`)
//! in FIFO mode so it requires no BAM/DMA descriptors and cleanly quiesces on stop.

pub const QUP_CONFIG: u64 = 0x000;
pub const QUP_STATE: u64 = 0x004;
pub const QUP_IO_MODES: u64 = 0x008;
pub const QUP_SW_RESET: u64 = 0x00c;
pub const QUP_OPERATIONAL: u64 = 0x018;
pub const QUP_ERROR_FLAGS: u64 = 0x01c;
pub const QUP_ERROR_FLAGS_EN: u64 = 0x020;
pub const QUP_OPERATIONAL_MASK: u64 = 0x028;
pub const QUP_MX_OUTPUT_COUNT: u64 = 0x100;
pub const QUP_OUT_FIFO_BASE: u64 = 0x110;
pub const QUP_MX_WRITE_COUNT: u64 = 0x150;
pub const QUP_MX_INPUT_COUNT: u64 = 0x200;
pub const QUP_MX_READ_COUNT: u64 = 0x208;
pub const QUP_IN_FIFO_BASE: u64 = 0x218;
pub const QUP_I2C_MASTER_CLK_CTL: u64 = 0x400;
pub const QUP_I2C_STATUS: u64 = 0x404;
pub const QUP_I2C_MASTER_CONFIG: u64 = 0x408;

pub const QUP_STATE_RESET: u32 = 0;
pub const QUP_STATE_RUN: u32 = 1;
pub const QUP_STATE_PAUSE: u32 = 3;
pub const QUP_STATE_VALID: u32 = 1 << 2;
pub const QUP_I2C_FLUSH: u32 = 1 << 6;

pub const QUP_CONFIG_I2C_V2: u32 = 0x200 | 0x07; // MINI_CORE_I2C | N=8 bits
pub const QUP_NO_OUTPUT: u32 = 1 << 6;
pub const QUP_NO_INPUT: u32 = 1 << 7;
pub const QUP_IO_UNPACK_PACK: u32 = (1 << 14) | (1 << 15);
pub const QUP_I2C_MASTER_CFG_V2: u32 = 1 << 0; // EN_VERSION_TWO_TAG

pub const QUP_OP_OUT_FULL: u32 = 1 << 6;
pub const QUP_OP_IN_NOT_EMPTY: u32 = 1 << 5;
pub const QUP_OP_MAX_OUT_DONE: u32 = 1 << 10;
pub const QUP_OP_MAX_IN_DONE: u32 = 1 << 11;

pub const QUP_I2C_NACK: u32 = 1 << 3;
pub const QUP_I2C_ARB_LOST: u32 = 1 << 4;
pub const QUP_I2C_BUS_ERROR: u32 = 1 << 2;
pub const QUP_I2C_ERR_MASK: u32 = QUP_I2C_NACK | QUP_I2C_ARB_LOST | QUP_I2C_BUS_ERROR;

// QUP v2 tags (`i2c-msm-v2.h`)
pub const TAG2_START: u8 = 0x81;
pub const TAG2_DATA_WRITE: u8 = 0x82;
pub const TAG2_DATA_WRITE_STOP: u8 = 0x83;
pub const TAG2_DATA_READ: u8 = 0x85;
pub const TAG2_DATA_READ_STOP: u8 = 0x87;

pub const MAX_XFER: usize = 64;
const POLL_LIMIT: u32 = 50_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum I2cError {
    Invalid,
    StateTimeout,
    Nack,
    BusError(u32),
    Timeout,
}

pub trait QupRegs {
    fn read32(&mut self, offset: u64) -> u32;
    fn write32(&mut self, offset: u64, value: u32);
    fn pause(&mut self);
}

/// Compute `QUP_I2C_MASTER_CLK_CTL` per Qualcomm `i2c-msm-v2.c` hardware divider table for 19.2 MHz XO:
/// `(ht_div << 16) | fs_div` (100 kHz: fs=124, ht=62; 400 kHz: fs=28, ht=14).
pub fn clk_ctl_value(_src_hz: u32, bus_hz: u32) -> u32 {
    let (fs_div, ht_div) = if bus_hz >= 400_000 {
        (28u32, 14u32)
    } else {
        (124u32, 62u32)
    };
    (ht_div << 16) | fs_div
}

pub struct QupI2c<R: QupRegs> {
    regs: R,
    clk_ctl: u32,
}

impl<R: QupRegs> QupI2c<R> {
    pub fn new(regs: R, src_hz: u32, bus_hz: u32) -> Self {
        Self { regs, clk_ctl: clk_ctl_value(src_hz, bus_hz) }
    }

    pub fn quiesce(&mut self) {
        self.regs.write32(QUP_SW_RESET, 1);
        let _ = self.set_state(QUP_STATE_RESET);
        self.regs.write32(QUP_OPERATIONAL_MASK, 0xffff_ffff);
        self.regs.write32(QUP_ERROR_FLAGS_EN, 0);
    }

    fn wait_state_valid(&mut self) -> Result<(), I2cError> {
        for _ in 0..POLL_LIMIT {
            if self.regs.read32(QUP_STATE) & QUP_STATE_VALID != 0 {
                return Ok(());
            }
            self.regs.pause();
        }
        Err(I2cError::StateTimeout)
    }

    fn set_state(&mut self, state: u32) -> Result<(), I2cError> {
        self.wait_state_valid()?;
        self.regs.write32(QUP_STATE, state);
        self.wait_state_valid()
    }

    fn prepare_and_load(&mut self, stream: &[u8], in_bytes: usize) -> Result<(), I2cError> {
        let out_bytes = stream.len();
        self.regs.write32(QUP_SW_RESET, 1);
        self.set_state(QUP_STATE_RESET)?;
        // Per Qualcomm i2c-msm-v2.c FIFO mode rules:
        // 1. QUP_MX_INPUT_COUNT and QUP_MX_OUTPUT_COUNT must be 0.
        // 2. QUP_MX_READ_COUNT and QUP_MX_WRITE_COUNT hold the transfer byte counts.
        // 3. QUP_NO_INPUT must be set when in_bytes == 0.
        self.regs.write32(QUP_MX_INPUT_COUNT, 0);
        self.regs.write32(QUP_MX_OUTPUT_COUNT, 0);
        self.regs.write32(QUP_MX_READ_COUNT, in_bytes as u32);
        self.regs.write32(QUP_MX_WRITE_COUNT, out_bytes as u32);
        let cfg = QUP_CONFIG_I2C_V2 | if in_bytes == 0 { QUP_NO_INPUT } else { 0 };
        self.regs.write32(QUP_CONFIG, cfg);
        self.regs.write32(QUP_IO_MODES, QUP_IO_UNPACK_PACK);
        self.regs.write32(QUP_I2C_MASTER_CONFIG, QUP_I2C_MASTER_CFG_V2);
        self.regs.write32(QUP_OPERATIONAL_MASK, 0);
        self.regs.write32(QUP_ERROR_FLAGS, 0x7f);
        self.regs.write32(QUP_I2C_STATUS, 0xffff_ffff);
        self.regs.write32(QUP_OPERATIONAL, 0x3ff0);

        // Transition RESET -> RUN -> program CLK_CTL -> PAUSE -> fill FIFO -> RUN.
        self.set_state(QUP_STATE_RUN)?;
        self.regs.write32(QUP_I2C_MASTER_CLK_CTL, self.clk_ctl);
        self.set_state(QUP_STATE_PAUSE)?;
        self.write_out_stream(stream)?;
        self.set_state(QUP_STATE_RUN)?;
        Ok(())
    }

    fn check_errors(&mut self) -> Result<(), I2cError> {
        let st = self.regs.read32(QUP_I2C_STATUS);
        if st & QUP_I2C_NACK != 0 {
            self.regs.write32(QUP_STATE, QUP_I2C_FLUSH);
            return Err(I2cError::Nack);
        }
        if st & QUP_I2C_ERR_MASK != 0 {
            self.regs.write32(QUP_STATE, QUP_I2C_FLUSH);
            return Err(I2cError::BusError(st));
        }
        Ok(())
    }

    fn write_out_stream(&mut self, stream: &[u8]) -> Result<(), I2cError> {
        let mut i = 0;
        while i < stream.len() {
            let mut word = 0u32;
            for b in 0..4 {
                if i + b < stream.len() {
                    word |= (stream[i + b] as u32) << (b * 8);
                }
            }
            let mut waited = 0;
            while self.regs.read32(QUP_OPERATIONAL) & QUP_OP_OUT_FULL != 0 {
                self.check_errors()?;
                waited += 1;
                if waited >= POLL_LIMIT {
                    return Err(I2cError::Timeout);
                }
                self.regs.pause();
            }
            self.regs.write32(QUP_OUT_FIFO_BASE, word);
            i += 4;
        }
        Ok(())
    }

    /// I2C write of `data` (`1..=MAX_XFER` bytes) to 7-bit `addr`.
    pub fn write(&mut self, addr: u8, data: &[u8]) -> Result<(), I2cError> {
        if data.is_empty() || data.len() > MAX_XFER || addr > 0x7f {
            return Err(I2cError::Invalid);
        }
        let mut stream = [0u8; MAX_XFER + 4];
        stream[0] = TAG2_START;
        stream[1] = addr << 1;
        stream[2] = TAG2_DATA_WRITE_STOP;
        stream[3] = data.len() as u8;
        stream[4..4 + data.len()].copy_from_slice(data);
        let out_len = 4 + data.len();

        self.prepare_and_load(&stream[..out_len], 0)?;

        for _ in 0..POLL_LIMIT {
            self.check_errors()?;
            if self.regs.read32(QUP_OPERATIONAL) & QUP_OP_MAX_OUT_DONE != 0 {
                let _ = self.set_state(QUP_STATE_RESET);
                return Ok(());
            }
            self.regs.pause();
        }
        let _ = self.set_state(QUP_STATE_RESET);
        Err(I2cError::Timeout)
    }

    /// Combined I2C write-then-repeated-start-read (standard register read).
    pub fn write_read(&mut self, addr: u8, tx: &[u8], rx: &mut [u8]) -> Result<(), I2cError> {
        if tx.is_empty() || tx.len() > 16 || rx.is_empty() || rx.len() > MAX_XFER || addr > 0x7f {
            return Err(I2cError::Invalid);
        }
        let mut stream = [0u8; 32];
        let mut n = 0;
        stream[n] = TAG2_START;
        n += 1;
        stream[n] = addr << 1;
        n += 1;
        stream[n] = TAG2_DATA_WRITE;
        n += 1;
        stream[n] = tx.len() as u8;
        n += 1;
        stream[n..n + tx.len()].copy_from_slice(tx);
        n += tx.len();
        stream[n] = TAG2_START;
        n += 1;
        stream[n] = (addr << 1) | 1;
        n += 1;
        stream[n] = TAG2_DATA_READ_STOP;
        n += 1;
        stream[n] = rx.len() as u8;
        n += 1;

        // Each received payload in QUP v2 has a 2-byte response tag prefix (TAG2_DATA_READ, len)
        // followed by rx.len() data bytes and a 2-byte EOT/FLUSH_STOP trailer.
        let in_total = 2 + rx.len() + 2;
        self.prepare_and_load(&stream[..n], in_total)?;

        let mut raw = [0u8; MAX_XFER + 8];
        let mut got = 0usize;
        for _ in 0..POLL_LIMIT {
            self.check_errors()?;
            let op = self.regs.read32(QUP_OPERATIONAL);
            if op & QUP_OP_IN_NOT_EMPTY != 0 {
                let word = self.regs.read32(QUP_IN_FIFO_BASE);
                for b in word.to_le_bytes() {
                    if got < raw.len() {
                        raw[got] = b;
                        got += 1;
                    }
                }
                if got >= 2 + rx.len() {
                    break;
                }
            } else if op & QUP_OP_MAX_IN_DONE != 0 && got >= 2 + rx.len() {
                break;
            } else {
                self.regs.pause();
            }
        }
        let _ = self.set_state(QUP_STATE_RESET);
        if got < 2 + rx.len() {
            return Err(I2cError::Timeout);
        }
        // Skip the 2-byte QUP v2 RX tag header when present (`0x85`/`0x87`, len).
        let start = if raw[0] == TAG2_DATA_READ || raw[0] == TAG2_DATA_READ_STOP { 2 } else { 0 };
        rx.copy_from_slice(&raw[start..start + rx.len()]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    struct FakeQup {
        out_words: Vec<u32>,
        in_words: Vec<u32>,
        in_idx: usize,
        nack: bool,
    }

    impl QupRegs for FakeQup {
        fn read32(&mut self, offset: u64) -> u32 {
            match offset {
                QUP_STATE => QUP_STATE_VALID | QUP_STATE_RUN,
                QUP_I2C_STATUS => if self.nack { QUP_I2C_NACK } else { 0 },
                QUP_OPERATIONAL => {
                    let mut v = QUP_OP_MAX_OUT_DONE;
                    if self.in_idx < self.in_words.len() {
                        v |= QUP_OP_IN_NOT_EMPTY;
                    } else {
                        v |= QUP_OP_MAX_IN_DONE;
                    }
                    v
                }
                QUP_IN_FIFO_BASE => {
                    let w = self.in_words[self.in_idx];
                    self.in_idx += 1;
                    w
                }
                _ => 0,
            }
        }
        fn write32(&mut self, offset: u64, value: u32) {
            if offset == QUP_OUT_FIFO_BASE {
                self.out_words.push(value);
            }
        }
        fn pause(&mut self) {}
    }

    #[test]
    fn qup_write_and_write_read_framing() {
        let mut qup = QupI2c::new(FakeQup { out_words: Vec::new(), in_words: Vec::new(), in_idx: 0, nack: false }, 19_200_000, 400_000);
        qup.write(0x39, &[0x0a, 0x00]).unwrap();
        // Expect TAG2_START (0x81), addr<<1 (0x72), TAG2_DATA_WRITE_STOP (0x83), len=2 -> 0x0283_7281
        assert_eq!(qup.regs.out_words[0], 0x0283_7281);
        assert_eq!(qup.regs.out_words[1] & 0xffff, 0x000a);

        // Now test write_read with v2 RX header [0x85, 0x04, 0x01, 0x01] [0x00, 0x1a, 0x93, 0x00]
        qup.regs.in_words = std::vec![u32::from_le_bytes([0x85, 0x04, 0x07, 0x01]), u32::from_le_bytes([0x00, 0x1a, 0x93, 0x00])];
        qup.regs.in_idx = 0;
        let mut rx = [0u8; 4];
        qup.write_read(0x39, &[0x00], &mut rx).unwrap();
        assert_eq!(rx, [0x07, 0x01, 0x00, 0x1a]);
    }

    #[test]
    fn qup_nack_reported() {
        let mut qup = QupI2c::new(FakeQup { out_words: Vec::new(), in_words: Vec::new(), in_idx: 0, nack: true }, 19_200_000, 400_000);
        assert_eq!(qup.write(0x39, &[0x0a, 0x00]), Err(I2cError::Nack));
    }
}
