// SPDX-License-Identifier: GPL-2.0-only
//! Pure, trait-abstracted Qualcomm BLSP QUPv2 SPI master driver for Fossil Gen 6 (`hoki`).
//!
//! Used for `spi@78b7000` (BLSP1 QUP3, `GPIO 8..11` `func=1`) connected to the
//! Qualcomm Blackghost `QCC1110` low-power co-processor (`qcom,bg-spi`).
//! Register layout matches Linux `drivers/spi/spi-qup.c` (`qcom,spi-qup-v2`).

pub const QUP_CONFIG: u64 = 0x0000;
pub const QUP_STATE: u64 = 0x0004;
pub const QUP_IO_M_MODES: u64 = 0x0008;
pub const QUP_SW_RESET: u64 = 0x000c;
pub const QUP_OPERATIONAL: u64 = 0x0018;
pub const QUP_ERROR_FLAGS: u64 = 0x001c;
pub const QUP_ERROR_FLAGS_EN: u64 = 0x0020;
pub const QUP_OPERATIONAL_MASK: u64 = 0x0028;
pub const QUP_MX_OUTPUT_CNT: u64 = 0x0100;
pub const QUP_OUTPUT_FIFO: u64 = 0x0110;
pub const QUP_MX_INPUT_CNT: u64 = 0x0200;
pub const QUP_INPUT_FIFO: u64 = 0x0218;
pub const SPI_CONFIG: u64 = 0x0300;
pub const SPI_IO_CONTROL: u64 = 0x0304;
pub const SPI_ERROR_FLAGS: u64 = 0x0308;
pub const SPI_ERROR_FLAGS_EN: u64 = 0x030c;

const QUP_STATE_RESET: u32 = 0;
const QUP_STATE_RUN: u32 = 1;
const QUP_STATE_VALID: u32 = 1 << 2;
const QUP_STATE_MASK: u32 = 0x3;

const QUP_IO_M_OUTPUT_BIT_SHIFT_EN: u32 = 1 << 16;

const QUP_CONFIG_MINI_CORE_SPI: u32 = 1 << 8;
const QUP_CONFIG_APP_CLK_ON_EN: u32 = 1 << 12;
const QUP_CONFIG_CORE_CLK_ON_EN: u32 = 1 << 13;

const QUP_OP_OUT_NOT_EMPTY: u32 = 1 << 4;
const QUP_OP_IN_NOT_EMPTY: u32 = 1 << 5;
const QUP_OP_OUT_SERVICE: u32 = 1 << 8;
const QUP_OP_IN_SERVICE: u32 = 1 << 9;

const SPI_CONFIG_LOOPBACK: u32 = 1 << 8;
const SPI_IO_C_NO_TRI: u32 = 1 << 0;
const SPI_IO_C_MX_CS_MODE: u32 = 1 << 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpiError {
    Timeout,
    InvalidLen,
}

pub trait QupSpiRegs {
    fn read32(&mut self, offset: u64) -> u32;
    fn write32(&mut self, offset: u64, value: u32);
    fn pause(&mut self);
}

pub struct QupSpi<R: QupSpiRegs> {
    regs: R,
}

impl<R: QupSpiRegs> QupSpi<R> {
    pub fn new(regs: R) -> Self {
        Self { regs }
    }

    fn set_state(&mut self, state: u32) -> Result<(), SpiError> {
        self.regs.write32(QUP_STATE, state);
        for _ in 0..50_000 {
            let st = self.regs.read32(QUP_STATE);
            if (st & QUP_STATE_VALID) != 0 && (st & QUP_STATE_MASK) == state {
                return Ok(());
            }
            self.regs.pause();
        }
        Err(SpiError::Timeout)
    }

    /// Perform a full-duplex 8-bit Mode 0 (`CPOL=0, CPHA=0`) SPI transfer (`1..=64` bytes).
    /// When `loopback` is true, enables internal `SPI_CONFIG.LOOP_BACK` for controller self-test.
    pub fn transfer(&mut self, tx: &[u8], rx: &mut [u8], loopback: bool) -> Result<(), SpiError> {
        if tx.is_empty() || tx.len() != rx.len() || tx.len() > 64 {
            return Err(SpiError::InvalidLen);
        }
        // Reset QUPv2 core into RESET state.
        self.regs.write32(QUP_SW_RESET, 1);
        for _ in 0..10_000 {
            let st = self.regs.read32(QUP_STATE);
            if (st & QUP_STATE_VALID) != 0 && (st & QUP_STATE_MASK) == QUP_STATE_RESET {
                break;
            }
            self.regs.pause();
        }
        self.set_state(QUP_STATE_RESET)?;

        // Configure 8-bit SPI master in FIFO mode (CS0 active-low, MX_CS_MODE, NO_TRI).
        self.regs.write32(QUP_OPERATIONAL_MASK, 0);
        self.regs.write32(QUP_ERROR_FLAGS_EN, 0x7c);
        self.regs.write32(SPI_ERROR_FLAGS_EN, 0x3);
        self.regs.write32(QUP_ERROR_FLAGS, 0x7c);
        self.regs.write32(SPI_ERROR_FLAGS, 0x3);
        self.regs.write32(
            QUP_CONFIG,
            QUP_CONFIG_CORE_CLK_ON_EN | QUP_CONFIG_APP_CLK_ON_EN | QUP_CONFIG_MINI_CORE_SPI | 7,
        );
        self.regs.write32(QUP_IO_M_MODES, QUP_IO_M_OUTPUT_BIT_SHIFT_EN);
        self.regs.write32(SPI_CONFIG, if loopback { SPI_CONFIG_LOOPBACK } else { 0 });
        self.regs.write32(SPI_IO_CONTROL, SPI_IO_C_MX_CS_MODE | SPI_IO_C_NO_TRI);

        let n = tx.len() as u32;
        self.regs.write32(QUP_MX_OUTPUT_CNT, n);
        self.regs.write32(QUP_MX_INPUT_CNT, n);

        // Transition RESET -> RUN and push TX bytes into QUP_OUTPUT_FIFO
        // (QUPv2 only allows RESET -> RUN, not RESET -> PAUSE).
        self.set_state(QUP_STATE_RUN)?;
        for &b in tx {
            self.regs.write32(QUP_OUTPUT_FIFO, b as u32);
        }

        // Read all RX bytes as they arrive in QUP_INPUT_FIFO.
        let mut got = 0usize;
        for _ in 0..200_000 {
            let op = self.regs.read32(QUP_OPERATIONAL);
            if (op & (QUP_OP_OUT_SERVICE | QUP_OP_IN_SERVICE)) != 0 {
                self.regs.write32(QUP_OPERATIONAL, op & (QUP_OP_OUT_SERVICE | QUP_OP_IN_SERVICE));
            }
            while got < rx.len() && (self.regs.read32(QUP_OPERATIONAL) & QUP_OP_IN_NOT_EMPTY) != 0 {
                rx[got] = (self.regs.read32(QUP_INPUT_FIFO) & 0xff) as u8;
                got += 1;
            }
            if got == rx.len() && (self.regs.read32(QUP_OPERATIONAL) & QUP_OP_OUT_NOT_EMPTY) == 0 {
                let _ = self.set_state(QUP_STATE_RESET);
                return Ok(());
            }
            self.regs.pause();
        }
        let _ = self.set_state(QUP_STATE_RESET);
        Err(SpiError::Timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate alloc;
    use alloc::collections::VecDeque;

    struct FakeSpi {
        state: u32,
        loopback: bool,
        fifo: VecDeque<u8>,
        rx_override: VecDeque<u8>,
    }

    impl FakeSpi {
        fn new(rx: &[u8]) -> Self {
            Self {
                state: QUP_STATE_VALID,
                loopback: false,
                fifo: VecDeque::new(),
                rx_override: rx.iter().copied().collect(),
            }
        }
    }

    impl QupSpiRegs for FakeSpi {
        fn read32(&mut self, offset: u64) -> u32 {
            match offset {
                QUP_STATE => self.state,
                QUP_OPERATIONAL => {
                    let has_in = if self.loopback {
                        !self.fifo.is_empty()
                    } else {
                        !self.rx_override.is_empty()
                    };
                    if has_in { QUP_OP_IN_NOT_EMPTY } else { 0 }
                }
                QUP_INPUT_FIFO => {
                    if self.loopback {
                        self.fifo.pop_front().unwrap_or(0) as u32
                    } else {
                        self.rx_override.pop_front().unwrap_or(0xff) as u32
                    }
                }
                _ => 0,
            }
        }
        fn write32(&mut self, offset: u64, value: u32) {
            match offset {
                QUP_SW_RESET => self.state = QUP_STATE_VALID | QUP_STATE_RESET,
                QUP_STATE => self.state = QUP_STATE_VALID | (value & QUP_STATE_MASK),
                SPI_CONFIG => self.loopback = (value & SPI_CONFIG_LOOPBACK) != 0,
                QUP_OUTPUT_FIFO => self.fifo.push_back((value & 0xff) as u8),
                _ => {}
            }
        }
        fn pause(&mut self) {}
    }

    #[test]
    fn loopback_and_full_duplex_transfer() {
        let mut spi = QupSpi::new(FakeSpi::new(&[]));
        let mut rx = [0u8; 4];
        spi.transfer(&[0xa5, 0x5a, 0x12, 0x34], &mut rx, true).unwrap();
        assert_eq!(rx, [0xa5, 0x5a, 0x12, 0x34]);

        let mut spi2 = QupSpi::new(FakeSpi::new(&[0x00, 0x01, 0x02, 0x03]));
        let mut rx2 = [0u8; 4];
        spi2.transfer(&[0x41, 0x00, 0x01, 0x00], &mut rx2, false).unwrap();
        assert_eq!(rx2, [0x00, 0x01, 0x02, 0x03]);
    }
}
