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
pub const QUP_I2C_MAST_GEN: u32 = 1 << 4;
pub const QUP_I2C_FLUSH: u32 = 1 << 6;
pub const QUP_I2C_MX_CONFIG_DURING_RUN: u32 = 1 << 31;

pub const QUP_CONFIG_I2C_V2: u32 = 0x200 | 0x07; // MINI_CORE_I2C | N=8 bits
pub const QUP_NO_OUTPUT: u32 = 1 << 6;
pub const QUP_NO_INPUT: u32 = 1 << 7;
pub const QUP_IO_UNPACK_PACK: u32 = (1 << 14) | (1 << 15);
pub const QUP_I2C_MASTER_CFG_V2: u32 = 1 << 0; // EN_VERSION_TWO_TAG

pub const QUP_OP_OUT_FULL: u32 = 1 << 6;
pub const QUP_OP_IN_NOT_EMPTY: u32 = 1 << 5;
pub const QUP_OP_MAX_OUT_DONE: u32 = 1 << 10;
pub const QUP_OP_MAX_IN_DONE: u32 = 1 << 11;

pub const QUP_I2C_BUS_ERROR: u32 = 1 << 2;
pub const QUP_I2C_NACK: u32 = 1 << 3;
pub const QUP_I2C_ARB_LOST: u32 = 1 << 4;
pub const QUP_I2C_BUS_ACTIVE: u32 = 1 << 8;
pub const QUP_I2C_ERR_MASK: u32 = 0x0380_00fc; // Linux I2C_STATUS_ERROR_MASK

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

/// Compute `QUP_I2C_MASTER_CLK_CTL` per Linux `i2c-qup.c` for 19.2 MHz XO:
/// `(ht_div << 16) | (hs_div << 8) | fs_div` (hs_div=3; 100 kHz: fs=124, ht=62; 400 kHz: fs=28, ht=14).
pub fn clk_ctl_value(_src_hz: u32, bus_hz: u32) -> u32 {
    let (fs_div, ht_div) = if bus_hz >= 400_000 {
        (28u32, 14u32)
    } else {
        (124u32, 62u32)
    };
    (ht_div << 16) | (3u32 << 8) | fs_div
}

pub struct QupI2c<R: QupRegs> {
    regs: R,
    clk_ctl: u32,
}

impl<R: QupRegs> QupI2c<R> {
    pub fn new(regs: R, src_hz: u32, bus_hz: u32) -> Self {
        Self { regs, clk_ctl: clk_ctl_value(src_hz, bus_hz) }
    }

    pub fn bus_status(&mut self) -> u32 {
        self.regs.read32(QUP_I2C_STATUS)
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

    fn wait_i2c_master_ready(&mut self) -> Result<(), I2cError> {
        for _ in 0..POLL_LIMIT {
            let st = self.regs.read32(QUP_STATE);
            if (st & QUP_STATE_VALID) != 0 && (st & QUP_I2C_MAST_GEN) != 0 {
                return Ok(());
            }
            self.regs.pause();
        }
        Err(I2cError::StateTimeout)
    }

    fn wait_bus_idle(&mut self) -> Result<(), I2cError> {
        for _ in 0..POLL_LIMIT {
            if (self.regs.read32(QUP_I2C_STATUS) & QUP_I2C_BUS_ACTIVE) == 0 {
                return Ok(());
            }
            self.regs.pause();
        }
        Err(I2cError::Timeout)
    }

    fn set_state(&mut self, state: u32) -> Result<(), I2cError> {
        self.wait_state_valid()?;
        self.regs.write32(QUP_STATE, state);
        for _ in 0..POLL_LIMIT {
            let cur = self.regs.read32(QUP_STATE);
            if (cur & QUP_STATE_VALID) != 0 && (cur & 3) == (state & 3) {
                return Ok(());
            }
            self.regs.pause();
        }
        Err(I2cError::StateTimeout)
    }

    fn reset_i2c_core(&mut self) -> Result<(), I2cError> {
        self.regs.write32(QUP_SW_RESET, 1);
        self.set_state(QUP_STATE_RESET)?;
        self.regs.write32(QUP_CONFIG, QUP_CONFIG_I2C_V2);
        self.regs.write32(QUP_I2C_MASTER_CONFIG, QUP_I2C_MASTER_CFG_V2);
        self.wait_i2c_master_ready()?;
        // FIFO mode: MX_INPUT_COUNT and MX_OUTPUT_COUNT stay 0; IO_MODES enables pack/unpack.
        self.regs.write32(QUP_MX_INPUT_COUNT, 0);
        self.regs.write32(QUP_MX_OUTPUT_COUNT, 0);
        self.regs.write32(QUP_IO_MODES, QUP_IO_UNPACK_PACK);
        self.regs.write32(QUP_OPERATIONAL_MASK, 0);
        self.regs.write32(QUP_ERROR_FLAGS, 0x7c);
        self.regs.write32(QUP_I2C_STATUS, 0x00ff_fffc);
        self.regs.write32(QUP_OPERATIONAL, 0x0ff0);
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

    fn wait_out_done(&mut self) -> Result<(), I2cError> {
        for _ in 0..POLL_LIMIT {
            self.check_errors()?;
            if self.regs.read32(QUP_OPERATIONAL) & QUP_OP_MAX_OUT_DONE != 0 {
                return Ok(());
            }
            self.regs.pause();
        }
        Err(I2cError::Timeout)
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

        self.reset_i2c_core()?;
        self.regs.write32(QUP_MX_WRITE_COUNT, out_len as u32);
        self.regs.write32(QUP_CONFIG, QUP_CONFIG_I2C_V2 | QUP_NO_INPUT);
        self.set_state(QUP_STATE_RUN)?;
        self.regs.write32(QUP_I2C_MASTER_CLK_CTL, self.clk_ctl);
        self.set_state(QUP_STATE_PAUSE)?;
        self.write_out_stream(&stream[..out_len])?;
        self.set_state(QUP_STATE_RUN)?;

        let res = self.wait_out_done().and_then(|()| self.wait_bus_idle());
        let _ = self.set_state(QUP_STATE_RESET);
        res
    }

    /// Standalone I2C read transaction (used for NCI/NFC packet reads).
    pub fn read(&mut self, addr: u8, rx: &mut [u8]) -> Result<(), I2cError> {
        if rx.is_empty() || rx.len() > MAX_XFER || addr > 0x7f {
            return Err(I2cError::Invalid);
        }
        let rx_tags = [TAG2_START, (addr << 1) | 1, TAG2_DATA_READ_STOP, rx.len() as u8];
        let in_total = 2 + rx.len();

        self.reset_i2c_core()?;
        self.regs.write32(QUP_MX_WRITE_COUNT, 4);
        self.regs.write32(QUP_MX_READ_COUNT, in_total as u32);
        self.regs.write32(QUP_CONFIG, QUP_CONFIG_I2C_V2);
        self.set_state(QUP_STATE_RUN)?;
        self.regs.write32(QUP_I2C_MASTER_CLK_CTL, self.clk_ctl);
        self.set_state(QUP_STATE_PAUSE)?;
        self.write_out_stream(&rx_tags)?;
        self.set_state(QUP_STATE_RUN)?;

        let mut raw = [0u8; MAX_XFER + 8];
        let mut got = 0usize;
        let mut rx_err = None;
        for _ in 0..POLL_LIMIT {
            if let Err(e) = self.check_errors() {
                rx_err = Some(e);
                break;
            }
            let op = self.regs.read32(QUP_OPERATIONAL);
            if op & QUP_OP_IN_NOT_EMPTY != 0 {
                let word = self.regs.read32(QUP_IN_FIFO_BASE);
                for b in word.to_le_bytes() {
                    if got < raw.len() {
                        raw[got] = b;
                        got += 1;
                    }
                }
                if got >= in_total {
                    break;
                }
            } else if op & QUP_OP_MAX_IN_DONE != 0 && got >= in_total {
                break;
            } else {
                self.regs.pause();
            }
        }
        if let Some(e) = rx_err {
            let _ = self.set_state(QUP_STATE_RESET);
            return Err(e);
        }
        let _ = self.wait_bus_idle();
        let _ = self.set_state(QUP_STATE_RESET);
        if got < in_total {
            return Err(I2cError::Timeout);
        }
        rx.copy_from_slice(&raw[2..2 + rx.len()]);
        Ok(())
    }

    /// Combined I2C write-then-repeated-start-read using Linux `i2c-qup.c` v2 FIFO sub-transfers.
    pub fn write_read(&mut self, addr: u8, tx: &[u8], rx: &mut [u8]) -> Result<(), I2cError> {
        if tx.is_empty() || tx.len() > 16 || rx.is_empty() || rx.len() > MAX_XFER || addr > 0x7f {
            return Err(I2cError::Invalid);
        }
        // Sub-transfer 0: TX without STOP (leaves bus active across PAUSE for Repeated START).
        let mut tx_stream = [0u8; 24];
        tx_stream[0] = TAG2_START;
        tx_stream[1] = addr << 1;
        tx_stream[2] = TAG2_DATA_WRITE;
        tx_stream[3] = tx.len() as u8;
        tx_stream[4..4 + tx.len()].copy_from_slice(tx);
        let tx_len = 4 + tx.len();

        self.reset_i2c_core()?;
        self.regs.write32(QUP_MX_WRITE_COUNT, tx_len as u32);
        self.regs.write32(QUP_CONFIG, QUP_CONFIG_I2C_V2 | QUP_NO_INPUT);
        self.set_state(QUP_STATE_RUN)?;
        self.regs.write32(QUP_I2C_MASTER_CLK_CTL, self.clk_ctl);
        self.set_state(QUP_STATE_PAUSE)?;
        self.write_out_stream(&tx_stream[..tx_len])?;
        self.set_state(QUP_STATE_RUN)?;
        if let Err(e) = self.wait_out_done() {
            let _ = self.set_state(QUP_STATE_RESET);
            return Err(e);
        }
        self.set_state(QUP_STATE_PAUSE)?;

        // Sub-transfer 1: Repeated START + RX with STOP (`CONFIG_DURING_RUN` in PAUSE state).
        let rx_tags = [TAG2_START, (addr << 1) | 1, TAG2_DATA_READ_STOP, rx.len() as u8];
        let in_total = 2 + rx.len();
        self.regs.write32(QUP_MX_WRITE_COUNT, QUP_I2C_MX_CONFIG_DURING_RUN | 4);
        self.regs
            .write32(QUP_MX_READ_COUNT, QUP_I2C_MX_CONFIG_DURING_RUN | (in_total as u32));
        self.regs.write32(QUP_CONFIG, QUP_CONFIG_I2C_V2);
        self.write_out_stream(&rx_tags)?;
        self.set_state(QUP_STATE_RUN)?;

        let mut raw = [0u8; MAX_XFER + 8];
        let mut got = 0usize;
        let mut rx_err = None;
        for _ in 0..POLL_LIMIT {
            if let Err(e) = self.check_errors() {
                rx_err = Some(e);
                break;
            }
            let op = self.regs.read32(QUP_OPERATIONAL);
            if op & QUP_OP_IN_NOT_EMPTY != 0 {
                let word = self.regs.read32(QUP_IN_FIFO_BASE);
                for b in word.to_le_bytes() {
                    if got < raw.len() {
                        raw[got] = b;
                        got += 1;
                    }
                }
                if got >= in_total {
                    break;
                }
            } else if op & QUP_OP_MAX_IN_DONE != 0 && got >= in_total {
                break;
            } else {
                self.regs.pause();
            }
        }
        if let Some(e) = rx_err {
            let _ = self.set_state(QUP_STATE_RESET);
            return Err(e);
        }
        let idle = self.wait_bus_idle();
        let _ = self.set_state(QUP_STATE_RESET);
        idle?;
        if got < in_total {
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
        state: u32,
        out_words: Vec<u32>,
        in_words: Vec<u32>,
        in_idx: usize,
        nack: bool,
    }

    impl QupRegs for FakeQup {
        fn read32(&mut self, offset: u64) -> u32 {
            match offset {
                QUP_STATE => QUP_STATE_VALID | QUP_I2C_MAST_GEN | (self.state & 3),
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
            if offset == QUP_STATE {
                self.state = value & 3;
            } else if offset == QUP_SW_RESET {
                self.state = QUP_STATE_RESET;
            } else if offset == QUP_OUT_FIFO_BASE {
                self.out_words.push(value);
            }
        }
        fn pause(&mut self) {}
    }

    #[test]
    fn qup_write_and_write_read_framing() {
        let mut qup = QupI2c::new(FakeQup { state: 0, out_words: Vec::new(), in_words: Vec::new(), in_idx: 0, nack: false }, 19_200_000, 400_000);
        qup.write(0x39, &[0x0a, 0x00]).unwrap();
        // Expect TAG2_START (0x81), addr<<1 (0x72), TAG2_DATA_WRITE_STOP (0x83), len=2 -> 0x0283_7281
        assert_eq!(qup.regs.out_words[0], 0x0283_7281);
        assert_eq!(qup.regs.out_words[1] & 0xffff, 0x000a);

        // Now test write_read with v2 RX header [0x85, 0x04, 0x07, 0x01] [0x00, 0x1a, ...]
        qup.regs.in_words = std::vec![u32::from_le_bytes([0x85, 0x04, 0x07, 0x01]), u32::from_le_bytes([0x00, 0x1a, 0x00, 0x00])];
        qup.regs.in_idx = 0;
        let mut rx = [0u8; 4];
        qup.write_read(0x39, &[0x00], &mut rx).unwrap();
        assert_eq!(rx, [0x07, 0x01, 0x00, 0x1a]);
    }

    #[test]
    fn qup_nack_reported() {
        let mut qup = QupI2c::new(FakeQup { state: 0, out_words: Vec::new(), in_words: Vec::new(), in_idx: 0, nack: true }, 19_200_000, 400_000);
        assert_eq!(qup.write(0x39, &[0x0a, 0x00]), Err(I2cError::Nack));
    }
}
