// SPDX-License-Identifier: GPL-2.0-only
//! Linux v6.12 GENI I2C FIFO protocol; no GPI/DMA or automatic bus reset.
use crate::{Error, I2c, Registers, Result};

pub mod reg {
    pub const STATUS: u32 = 0x40;
    pub const CLOCK: u32 = 0x48;
    pub const IF_DISABLE: u32 = 0x64;
    pub const FW_REVISION: u32 = 0x68;
    pub const CLK_SELECT: u32 = 0x7c;
    pub const DMA_MODE: u32 = 0x258;
    pub const TX_PACK0: u32 = 0x260;
    pub const TX_PACK1: u32 = 0x264;
    pub const TX_LENGTH: u32 = 0x26c;
    pub const RX_LENGTH: u32 = 0x270;
    pub const SCL_COUNTERS: u32 = 0x278;
    pub const RX_PACK0: u32 = 0x284;
    pub const RX_PACK1: u32 = 0x288;
    pub const COMMAND: u32 = 0x600;
    pub const COMMAND_CTRL: u32 = 0x604;
    pub const IRQ_STATUS: u32 = 0x610;
    pub const IRQ_ENABLE: u32 = 0x614;
    pub const IRQ_CLEAR: u32 = 0x618;
    pub const TX_FIFO: u32 = 0x700;
    pub const RX_FIFO: u32 = 0x780;
    pub const TX_STATUS: u32 = 0x800;
    pub const RX_STATUS: u32 = 0x804;
    pub const TX_WATERMARK: u32 = 0x80c;
    pub const RX_WATERMARK: u32 = 0x810;
    pub const RX_RFR: u32 = 0x814;
    pub const GSI_EVENTS: u32 = 0xe18;
    pub const SE_IRQ_ENABLE: u32 = 0xe1c;
    pub const TX_PARAMETERS: u32 = 0xe24;
    pub const RX_PARAMETERS: u32 = 0xe28;
}
const DONE: u32 = 1;
const ABORT: u32 = 1 << 5;
const TX_WM: u32 = 1 << 30;
const RX_READY: u32 = 1 << 26 | 1 << 27;
const ERRORS: u32 = 1 << 1 | 1 << 2 | 1 << 3 | 1 << 10 | 1 << 12 | 1 << 13 | 1 << 24 | 1 << 25 | 1 << 28 | 1 << 29;
const IRQ_MASK: u32 = DONE | ABORT | TX_WM | RX_READY | ERRORS;

#[derive(Clone, Copy, Debug)]
pub struct Inventory {
    pub protocol: u8,
    pub primary_active: bool,
    pub secondary_active: bool,
    pub fifo_disabled: bool,
    pub dma_mode: bool,
    pub gsi_events: u32,
    pub tx_depth: u8,
    pub rx_depth: u8,
}
pub fn inventory<R: Registers>(io: &R) -> Result<Inventory> {
    let status = io.read32(reg::STATUS)?;
    let tx = io.read32(reg::TX_PARAMETERS)?;
    let rx = io.read32(reg::RX_PARAMETERS)?;
    if tx >> 24 & 63 != 32 || rx >> 24 & 63 != 32 {
        return Err(Error::Unsupported);
    }
    Ok(Inventory {
        protocol: (io.read32(reg::FW_REVISION)? >> 8 & 255) as u8,
        primary_active: status & 1 != 0,
        secondary_active: status & (1 << 12) != 0,
        fifo_disabled: io.read32(reg::IF_DISABLE)? & 1 != 0,
        dma_mode: io.read32(reg::DMA_MODE)? & 1 != 0,
        gsi_events: io.read32(reg::GSI_EVENTS)?,
        tx_depth: (tx >> 16 & 63) as u8,
        rx_depth: (rx >> 16 & 63) as u8,
    })
}

/// Linux v6.12 i2c-qcom-geni.c probe refuses only a protocol other than I2C,
/// and a disabled FIFO interface means GPI DMA; otherwise geni_se_init ->
/// geni_se_io_set_mode (qcom-geni-se.c) clears SE_GENI_DMA_MODE_EN bit 0 and
/// writes SE_GSI_EVENT_EN = 0 before FIFO use. This does the same for an
/// engine the caller owns exclusively, refusing (without writes) a wrong
/// protocol, a disabled FIFO interface or a busy engine, and checks both
/// fields read back clear. `attach_powered` keeps refusing leftover DMA/GSI
/// settings, so only a caller that calls this first accepts them.
pub fn select_fifo_mode<R: Registers>(io: &mut R) -> Result<Inventory> {
    let state = inventory(io)?;
    if state.protocol != 3 || state.fifo_disabled {
        return Err(Error::Unsupported);
    }
    if state.primary_active || state.secondary_active {
        return Err(Error::Busy);
    }
    if state.dma_mode {
        let value = io.read32(reg::DMA_MODE)?;
        io.write32(reg::DMA_MODE, value & !1)?;
    }
    if state.gsi_events != 0 {
        io.write32(reg::GSI_EVENTS, 0)?;
    }
    let after = inventory(io)?;
    if after.dma_mode || after.gsi_events != 0 {
        return Err(Error::Busy);
    }
    Ok(after)
}

/// An engine a previous owner left, perhaps mid-transfer (its process died): abort
/// a command still active, then clear the IRQ status and TX watermark and drain
/// RX words left behind, and require it idle with both FIFOs empty. Refuses,
/// without writes, firmware other than I2C or a disabled FIFO interface. An idle
/// engine gets only the clears. Linux's geni_i2c_abort_xfer is the same abort.
pub fn reset_engine<R: Registers>(io: &mut R) -> Result<Inventory> {
    let state = inventory(io)?;
    if state.protocol != 3 || state.fifo_disabled {
        return Err(Error::Unsupported);
    }
    if !(2..=32).contains(&state.rx_depth) {
        return Err(Error::Unsupported);
    }
    if state.primary_active {
        io.write32(reg::TX_WATERMARK, 0)?;
        io.write32(reg::COMMAND_CTRL, 1 << 1)?;
        let end = io.now_us().checked_add(100_000).ok_or(Error::Timeout)?;
        while io.read32(reg::STATUS)? & 1 != 0 {
            if io.now_us() >= end {
                return Err(Error::Timeout);
            }
            io.pause();
        }
    }
    io.write32(reg::IRQ_CLEAR, u32::MAX)?;
    io.write32(reg::TX_WATERMARK, 0)?;
    let words = io.read32(reg::RX_STATUS)? & 0x01ff_ffff;
    if words > state.rx_depth as u32 {
        return Err(Error::Malformed);
    }
    for _ in 0..words {
        io.read32(reg::RX_FIFO)?;
    }
    let after = inventory(io)?;
    if after.primary_active
        || after.secondary_active
        || io.read32(reg::TX_STATUS)? & 0x0fff_ffff != 0
        || io.read32(reg::RX_STATUS)? & 0x01ff_ffff != 0
    {
        return Err(Error::Busy);
    }
    Ok(after)
}

/// Stop the engine raising interrupts: the primary IRQ enables and the SE's
/// route to the GIC, as a stopping owner leaves it for the next one.
pub fn quiesce<R: Registers>(io: &mut R) -> Result<()> {
    io.write32(reg::IRQ_ENABLE, 0)?;
    io.write32(reg::SE_IRQ_ENABLE, 0)?;
    io.write32(reg::IRQ_CLEAR, u32::MAX)
}

/// The actual initialized FIFO protocol state. Only successful attach creates
/// it; moving it into a guarded session does not repeat any hardware setup.
pub struct ControllerState {
    depth: u8,
    rx_depth: u8,
    poisoned: bool,
    held: bool,
}
pub struct Controller<R: Registers> {
    io: R,
    state: ControllerState,
}
pub struct Session<'a, R: Registers> {
    io: R,
    state: &'a mut ControllerState,
}
impl ControllerState {
    pub fn with_io<R: Registers>(&mut self, io: R) -> Session<'_, R> {
        Session { io, state: self }
    }
    pub fn poisoned(&self) -> bool {
        self.poisoned
    }
}
struct Engine<'a, R: Registers> {
    io: &'a mut R,
    state: &'a mut ControllerState,
}
impl<R: Registers> Controller<R> {
    /// Caller owns enabled wrapper/SE clocks, 19.2MHz source, pinmux and device
    /// rails. These facts require the platform owner, not a boolean bootstrap.
    /// Loaded I2C firmware and an idle FIFO engine are checked before writes.
    pub fn attach_powered(io: R, source_hz: u64) -> Result<Self> {
        Self::attach(io, source_hz, false)
    }
    /// SE10, the 6T gauge, is a standard-mode bus (DTBO entry 21, fragment 75). The counters, not just the
    /// divider, differ from those of the touch and amp buses. Linux v6.12 i2c-qcom-geni.c:150-151.
    pub fn attach_standard_mode(io: R, source_hz: u64) -> Result<Self> {
        Self::attach(io, source_hz, true)
    }
    fn attach(mut io: R, source_hz: u64, standard: bool) -> Result<Self> {
        let state = inventory(&io)?;
        if source_hz != 19_200_000
            || state.protocol != 3
            || state.fifo_disabled
            || state.dma_mode
            || state.gsi_events != 0
            || !(2..=32).contains(&state.tx_depth)
            || !(2..=32).contains(&state.rx_depth)
        {
            return Err(Error::Unsupported);
        }
        if state.primary_active
            || state.secondary_active
            || io.read32(reg::TX_STATUS)? & 0x0fff_ffff != 0
            || io.read32(reg::RX_STATUS)? & 0x01ff_ffff != 0
        {
            return Err(Error::Busy);
        }
        // Four 8-bit MSB-first protocol words per little-endian FIFO word.
        let vectors = [0xfeu32, 0x1fe, 0x2fe, 0x3ff];
        let packing = [vectors[0] | vectors[1] << 10, vectors[2] | vectors[3] << 10];
        io.write32(reg::IRQ_CLEAR, u32::MAX)?;
        let gating = io.read32(0x28)?;
        io.write32(0x28, gating | 0x7f)?;
        let dma_gating = io.read32(0xe30)?;
        io.write32(0xe30, dma_gating | 0xf)?;
        io.write32(0x24, 0x7f)?;
        io.write32(0x20, 1)?;
        io.write32(0x254, 0)?;
        let (div, high, low, cycle) = if standard { (7, 10, 11, 26) } else { (2, 5, 12, 24) };
        for (offset, value) in [
            (reg::TX_PACK0, packing[0]),
            (reg::TX_PACK1, packing[1]),
            (reg::RX_PACK0, packing[0]),
            (reg::RX_PACK1, packing[1]),
            (reg::CLK_SELECT, 0),
            (reg::CLOCK, div << 4 | 1),
            (reg::SCL_COUNTERS, high << 20 | low << 10 | cycle),
            (reg::RX_WATERMARK, 1),
            (reg::RX_RFR, state.rx_depth as u32),
            (reg::TX_WATERMARK, 0),
            (reg::IRQ_ENABLE, IRQ_MASK),
        ] {
            io.write32(offset, value)?;
        }
        // Poll primary IRQ status; the platform keeps the GIC source masked.
        // Leave GSI events disabled and enable only the primary SE IRQ route.
        io.write32(reg::SE_IRQ_ENABLE, 1 << 2)?;
        Ok(Self {
            io,
            state: ControllerState { depth: state.tx_depth, rx_depth: state.rx_depth, poisoned: false, held: false },
        })
    }
    pub fn poisoned(&self) -> bool {
        self.state.poisoned
    }
    pub fn into_registers(self) -> R {
        self.io
    }
    pub fn into_parts(self) -> (R, ControllerState) {
        (self.io, self.state)
    }
}
impl<R: Registers> Engine<'_, R> {
    fn command(&mut self, address: u8, tx: Option<&[u8]>, mut rx: Option<&mut [u8]>, hold: bool) -> Result<()> {
        if self.state.poisoned {
            return Err(Error::Poisoned);
        }
        let length = tx.map(|b| b.len()).unwrap_or_else(|| rx.as_ref().map(|b| b.len()).unwrap_or(0));
        if !(8..=0x77).contains(&address) || length == 0 || length > 4096 {
            return Err(Error::BadRequest);
        }
        if !self.state.held && self.io.read32(reg::STATUS)? & 1 != 0 {
            return Err(Error::Busy);
        }
        self.state.poisoned = true;
        let result = self.transfer(address, tx, rx.as_deref_mut(), hold);
        if result.is_ok() {
            self.state.poisoned = false;
            self.state.held = hold;
            return result;
        }
        // Abort once; never retry a partial write or issue a controller reset.
        // Even a successful abort leaves the owner poisoned until requalified.
        let _ = self.abort();
        result
    }
    fn transfer(&mut self, address: u8, tx: Option<&[u8]>, mut rx: Option<&mut [u8]>, hold: bool) -> Result<()> {
        let length = tx.map(|b| b.len()).unwrap_or_else(|| rx.as_ref().unwrap().len());
        self.io.write32(reg::IRQ_CLEAR, u32::MAX)?;
        self.io.write32(if tx.is_some() { reg::TX_LENGTH } else { reg::RX_LENGTH }, length as u32)?;
        self.io.write32(
            reg::COMMAND,
            (if tx.is_some() { 1 } else { 2 }) << 27 | (address as u32) << 9 | if hold { 1 << 2 } else { 0 },
        )?;
        if tx.is_some() {
            self.io.write32(reg::TX_WATERMARK, 1)?;
        }
        let end = self.io.now_us().checked_add(100_000).ok_or(Error::Timeout)?;
        let mut done = 0;
        loop {
            let status = self.io.read32(reg::IRQ_STATUS)?;
            if status & (ERRORS | ABORT) != 0 {
                return Err(if status & (1 << 10) != 0 {
                    Error::Nack
                } else if status & (1 << 13) != 0 {
                    Error::Arbitration
                } else {
                    Error::Bus
                });
            }
            if let Some(buffer) = rx.as_deref_mut() {
                if status & RX_READY != 0 {
                    let words = self.io.read32(reg::RX_STATUS)? & 0x01ff_ffff;
                    if words > self.state.rx_depth as u32 {
                        return Err(Error::Malformed);
                    }
                    for _ in 0..words {
                        let value = self.io.read32(reg::RX_FIFO)?.to_le_bytes();
                        let take = (length - done).min(4);
                        if take == 0 {
                            return Err(Error::Incomplete);
                        }
                        buffer[done..done + take].copy_from_slice(&value[..take]);
                        done += take;
                    }
                }
            } else if let Some(bytes) = tx {
                if status & TX_WM != 0 {
                    let occupied = self.io.read32(reg::TX_STATUS)? & 0x0fff_ffff;
                    if occupied > self.state.depth as u32 {
                        return Err(Error::Malformed);
                    }
                    for _ in occupied..(self.state.depth as u32 - 1) {
                        if done == length {
                            break;
                        }
                        let mut word = [0; 4];
                        let take = (length - done).min(4);
                        word[..take].copy_from_slice(&bytes[done..done + take]);
                        done += take;
                        self.io.write32(reg::TX_FIFO, u32::from_le_bytes(word))?;
                    }
                    if done == length {
                        self.io.write32(reg::TX_WATERMARK, 0)?;
                    }
                }
            }
            if status != 0 {
                self.io.write32(reg::IRQ_CLEAR, status)?;
            }
            if status & DONE != 0 {
                return if done == length { Ok(()) } else { Err(Error::Incomplete) };
            }
            if self.io.now_us() >= end {
                return Err(Error::Timeout);
            }
            self.io.pause();
        }
    }
    /// Linux v6.12 i2c-qcom-geni.c: a NACKed command still ends with
    /// M_CMD_DONE and the next transfer simply starts; only a command that
    /// did not finish is aborted (geni_i2c_abort_xfer, M_GENI_CMD_ABORT).
    /// This lifts the poison after a failed transfer once the engine is
    /// provably idle again: abort a command still active, clear the IRQ
    /// status and TX watermark, drain RX words left behind, then require
    /// command-inactive and both FIFOs empty. Nothing is retried here.
    fn recover(&mut self) -> Result<()> {
        if self.io.read32(reg::STATUS)? & 1 != 0 {
            self.abort()?;
        }
        self.io.write32(reg::IRQ_CLEAR, u32::MAX)?;
        self.io.write32(reg::TX_WATERMARK, 0)?;
        let words = self.io.read32(reg::RX_STATUS)? & 0x01ff_ffff;
        if words > self.state.rx_depth as u32 {
            return Err(Error::Malformed);
        }
        for _ in 0..words {
            self.io.read32(reg::RX_FIFO)?;
        }
        if self.io.read32(reg::STATUS)? & 1 != 0
            || self.io.read32(reg::TX_STATUS)? & 0x0fff_ffff != 0
            || self.io.read32(reg::RX_STATUS)? & 0x01ff_ffff != 0
        {
            return Err(Error::Busy);
        }
        self.state.held = false;
        self.state.poisoned = false;
        Ok(())
    }
    fn abort(&mut self) -> Result<()> {
        self.io.write32(reg::TX_WATERMARK, 0)?;
        self.io.write32(reg::COMMAND_CTRL, 1 << 1)?;
        let end = self.io.now_us().checked_add(100_000).ok_or(Error::Timeout)?;
        loop {
            let status = self.io.read32(reg::IRQ_STATUS)?;
            if status & ABORT != 0 {
                self.io.write32(reg::IRQ_CLEAR, status)?;
                return Ok(());
            }
            if self.io.now_us() >= end {
                return Err(Error::Timeout);
            }
            self.io.pause();
        }
    }
}
impl<R: Registers> I2c for Controller<R> {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<()> {
        Engine { io: &mut self.io, state: &mut self.state }.command(address, Some(bytes), None, false)
    }
    fn write_read(&mut self, address: u8, bytes: &[u8], response: &mut [u8]) -> Result<()> {
        if bytes.is_empty() || response.is_empty() || response.len() > 4096 {
            return Err(Error::BadRequest);
        }
        let mut engine = Engine { io: &mut self.io, state: &mut self.state };
        engine.command(address, Some(bytes), None, true)?;
        engine.command(address, None, Some(response), false)
    }
}
impl<R: Registers> Session<'_, R> {
    /// See `Engine::recover`: lift a failed transfer's poison once the engine
    /// is idle with empty FIFOs. The caller decides whether to retry.
    pub fn recover(&mut self) -> Result<()> {
        Engine { io: &mut self.io, state: self.state }.recover()
    }
}
impl<R: Registers> Controller<R> {
    pub fn recover(&mut self) -> Result<()> {
        Engine { io: &mut self.io, state: &mut self.state }.recover()
    }
}
impl<R: Registers> I2c for Session<'_, R> {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<()> {
        Engine { io: &mut self.io, state: self.state }.command(address, Some(bytes), None, false)
    }
    fn write_read(&mut self, address: u8, bytes: &[u8], response: &mut [u8]) -> Result<()> {
        if bytes.is_empty() || response.is_empty() || response.len() > 4096 {
            return Err(Error::BadRequest);
        }
        let mut engine = Engine { io: &mut self.io, state: self.state };
        engine.command(address, Some(bytes), None, true)?;
        engine.command(address, None, Some(response), false)
    }
}
