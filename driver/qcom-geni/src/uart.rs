// SPDX-License-Identifier: GPL-2.0-only
//! Linux v6.12 GENI UART (qcom_geni_serial.c, qcom-geni-se.c, geni-se.h) in
//! FIFO mode, polled. Linux runs a non-console port in SE DMA mode and the
//! console in FIFO mode; this follows the FIFO path. Nothing here writes a
//! GCC clock, the rate generator, the DFS bank select (0x7c) or a pin: the
//! platform owner sets those and passes the resulting engine rate in.
use crate::{Error, Registers, Result};

pub mod reg {
    pub use crate::i2c::reg::{
        CLK_SELECT, CLOCK, COMMAND, COMMAND_CTRL, DMA_MODE, FW_REVISION, GSI_EVENTS, IF_DISABLE, IRQ_CLEAR, IRQ_ENABLE,
        IRQ_STATUS, RX_FIFO, RX_PACK0, RX_PACK1, RX_PARAMETERS, RX_RFR, RX_STATUS, RX_WATERMARK, SE_IRQ_ENABLE, STATUS,
        TX_FIFO, TX_PACK0, TX_PACK1, TX_PARAMETERS, TX_STATUS, TX_WATERMARK,
    };
    pub const FORCE_DEFAULT: u32 = 0x20;
    pub const OUTPUT_CTRL: u32 = 0x24;
    pub const CGC_CTRL: u32 = 0x28;
    pub const S_CLOCK: u32 = 0x4c;
    pub const LOOPBACK: u32 = 0x22c;
    pub const BYTE_GRAN: u32 = 0x254;
    pub const TX_TRANS_CFG: u32 = 0x25c;
    pub const TX_WORD_LEN: u32 = 0x268;
    pub const TX_STOP_BIT_LEN: u32 = 0x26c;
    pub const TX_TRANS_LEN: u32 = 0x270;
    pub const RX_TRANS_CFG: u32 = 0x280;
    pub const RX_WORD_LEN: u32 = 0x28c;
    pub const RX_STALE_CNT: u32 = 0x294;
    pub const TX_PARITY_CFG: u32 = 0x2a4;
    pub const RX_PARITY_CFG: u32 = 0x2a8;
    pub const MANUAL_RFR: u32 = 0x2ac;
    pub const S_COMMAND: u32 = 0x630;
    pub const S_COMMAND_CTRL: u32 = 0x634;
    pub const S_IRQ_STATUS: u32 = 0x640;
    pub const S_IRQ_ENABLE: u32 = 0x644;
    pub const S_IRQ_CLEAR: u32 = 0x648;
    pub const IOS: u32 = 0x908;
    pub const DMA_GENERAL_CFG: u32 = 0xe30;
}

/// geni-se.h GENI_SE_UART.
pub const PROTOCOL_UART: u8 = 2;
/// qcom_geni_serial.c DEFAULT_BITS_PER_CHAR * STALE_TIMEOUT, in bit times.
pub const RX_STALE_BIT_TIMES: u32 = 10 * 16;
/// qcom_geni_serial.c DEF_TX_WM and UART_RX_WM, in FIFO words.
pub const TX_WATERMARK_WORDS: u32 = 2;
pub const RX_WATERMARK_WORDS: u32 = 2;
/// Longest single transmit command; Linux queues at most UART_XMIT_SIZE.
pub const MAX_SEND: usize = 4096;
/// geni-se.h CLK_DIV_MSK (bits 15:4).
pub const MAX_DIVIDER: u32 = 0xfff;
/// geni-se.h QUP_SE_VERSION_2_5: wrapper versions from here sample 16x.
pub const QUP_SE_VERSION_2_5: u32 = 0x2005_0000;
/// Accepted FIFO depth in 32-bit words. The RTS watermark is depth - 2 and
/// must stay above the RX watermark; the field is 6 bits on wrappers < 3.10.
pub const FIFO_DEPTHS: core::ops::RangeInclusive<u8> = 4..=63;

const CMD_START: u32 = 1 << 27; // UART_START_TX (main), UART_START_READ (secondary)
/// UART_PARAM_RFR_OPEN, "keep RFR in always ready state" (R11 msm_geni_serial.c:99,
/// :1103-1110; v6.12 qcom_geni_serial.c:73, :843). Without it the engine never
/// drives RFR (our RTS) ready while the read runs: bt-stage3-5 read the RTS pin
/// high (not ready) in all 207383 samples of the version wait, with manual RFR
/// 0 (automatic) and a read started with parameter 0.
pub const PARAM_RFR_OPEN: u32 = 1 << 7;
/// SE_GENI_S_CMD0 for the read: geni_se_setup_s_cmd(UART_START_READ,
/// UART_PARAM_RFR_OPEN), opcode in bits 31:27, parameters in 26:0 (geni-se.h
/// S_OPCODE_SHFT/S_PARAMS_MSK :162-164, :359-367; R11 qcom-geni-se.c:465-473).
pub const START_READ: u32 = CMD_START | PARAM_RFR_OPEN;
const CTRL_ABORT: u32 = 1 << 1;
const CTRL_CANCEL: u32 = 1 << 2;
const DONE: u32 = 1;
const ILLEGAL_CMD: u32 = 1 << 2;
const CANCELLED: u32 = 1 << 4;
const ABORTED: u32 = 1 << 5;
const S_PARITY: u32 = 1 << 9; // S_GP_IRQ_0
const S_GP1: u32 = 1 << 10; // S_GP_IRQ_1: dropped like parity by Linux
const S_BREAK: u32 = 1 << 11 | 1 << 12; // S_GP_IRQ_2 | S_GP_IRQ_3
const S_OVERRUN: u32 = 1 << 25; // S_RX_FIFO_WR_ERR_EN
const RX_WM: u32 = 1 << 26;
const RX_LAST: u32 = 1 << 27;
const TX_WR_ERR: u32 = 1 << 29;
const TX_WM: u32 = 1 << 30;
const M_COMMON: u32 = 0x7e | 1 << 22 | 1 << 23 | 1 << 24 | 1 << 25 | 1 << 28 | 1 << 29;
const S_COMMON: u32 = 0x3e | 0x3e00 | 1 << 24 | 1 << 25;
const CTS_MASK: u32 = 1 << 1;
const TX_PAR_EN: u32 = 1;
const RX_PAR_EN: u32 = 1 << 3;
const PAR_CALC_EN: u32 = 1;
const RFR_MANUAL_NOT_READY: u32 = 1 << 31 | 1 << 1;
const TX_WORDS: u32 = 0x0fff_ffff;
const RX_WORDS: u32 = 0x01ff_ffff;
/// Received bytes a port holds outside the RX FIFO: what a line change found
/// in the FIFO (at most 63 words) plus the rest of a word a small receive
/// buffer could not take.
const HOLD: usize = 256;

/// geni_se_config_packing (qcom-geni-se.c): the CFG0/CFG1 vector pair.
pub const fn packing(bpw: u32, pack_words: u32, msb_to_lsb: bool) -> [u32; 2] {
    let mut cfg = [0u32; 4];
    let start = if msb_to_lsb { bpw - 1 } else { 0 };
    let mut idx = start as i32;
    let delta: i32 = if msb_to_lsb { -8 } else { 8 };
    let iter = (bpw.div_ceil(8) * 8 * pack_words / 8) as usize;
    let mut left = bpw;
    let mut i = 0;
    while i < iter {
        let len = if left < 8 { left } else { 8 } - 1;
        cfg[i] = (idx as u32) << 5 | (msb_to_lsb as u32) << 4 | len << 1;
        if left <= 8 {
            idx = ((i as u32 + 1) * 8 + start) as i32;
            left = bpw;
        } else {
            idx += delta;
            left -= 8;
        }
        i += 1;
    }
    cfg[iter - 1] |= 1;
    [cfg[0] | cfg[1] << 10, cfg[2] | cfg[3] << 10]
}
/// qcom_geni_serial_port_setup: 8-bit bytes, four per word, LSB first.
pub const PACKING: [u32; 2] = packing(8, 4, false);

/// Read-only engine snapshot. Every field is one register read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inventory {
    pub fw_revision: u32,
    pub status: u32,
    pub fifo_disabled: bool,
    pub dma_mode: bool,
    pub gsi_events: u32,
    pub tx_parameters: u32,
    pub rx_parameters: u32,
    pub tx_words: u32,
    pub rx_status: u32,
    pub m_clock: u32,
    pub s_clock: u32,
    pub clock_select: u32,
    pub ios: u32,
}
impl Inventory {
    pub fn protocol(&self) -> u8 {
        (self.fw_revision >> 8) as u8
    }
    pub fn main_active(&self) -> bool {
        self.status & 1 != 0
    }
    pub fn secondary_active(&self) -> bool {
        self.status & 1 << 12 != 0
    }
    pub fn tx_depth(&self) -> u8 {
        (self.tx_parameters >> 16 & 63) as u8
    }
    pub fn tx_width(&self) -> u8 {
        (self.tx_parameters >> 24 & 63) as u8
    }
    pub fn rx_depth(&self) -> u8 {
        (self.rx_parameters >> 16 & 63) as u8
    }
    pub fn rx_width(&self) -> u8 {
        (self.rx_parameters >> 24 & 63) as u8
    }
    /// DFS bank the engine selects (SE_GENI_CLK_SEL bits 2:0).
    pub fn clock_bank(&self) -> u8 {
        (self.clock_select & 7) as u8
    }
    /// (enabled, divider) of SER_M_CLK_CFG.
    pub fn m_divider(&self) -> (bool, u32) {
        (self.m_clock & 1 != 0, self.m_clock >> 4 & MAX_DIVIDER)
    }
    /// SE_GENI_IOS RX_DATA_IN: RX pin level.
    pub fn rx_high(&self) -> bool {
        self.ios & 1 != 0
    }
    /// SE_GENI_IOS IO2_DATA_IN: CTS pin level. Linux get_mctrl reports CTS
    /// asserted when this reads low.
    pub fn cts_high(&self) -> bool {
        self.ios & 2 != 0
    }
}
pub fn inventory<R: Registers>(io: &R) -> Result<Inventory> {
    Ok(Inventory {
        fw_revision: io.read32(reg::FW_REVISION)?,
        status: io.read32(reg::STATUS)?,
        fifo_disabled: io.read32(reg::IF_DISABLE)? & 1 != 0,
        dma_mode: io.read32(reg::DMA_MODE)? & 1 != 0,
        gsi_events: io.read32(reg::GSI_EVENTS)?,
        tx_parameters: io.read32(reg::TX_PARAMETERS)?,
        rx_parameters: io.read32(reg::RX_PARAMETERS)?,
        tx_words: io.read32(reg::TX_STATUS)? & TX_WORDS,
        rx_status: io.read32(reg::RX_STATUS)?,
        m_clock: io.read32(reg::CLOCK)?,
        s_clock: io.read32(reg::S_CLOCK)?,
        clock_select: io.read32(reg::CLK_SELECT)?,
        ios: io.read32(reg::IOS)?,
    })
}

/// Why attach refuses an engine, decided from the inventory alone.
pub fn check_handoff(state: &Inventory) -> Result<()> {
    if state.protocol() != PROTOCOL_UART
        || state.fifo_disabled
        || state.dma_mode
        || state.gsi_events != 0
        || state.tx_width() != 32
        || state.rx_width() != 32
        || !FIFO_DEPTHS.contains(&state.tx_depth())
        || !FIFO_DEPTHS.contains(&state.rx_depth())
    {
        return Err(Error::Unsupported);
    }
    if state.main_active() || state.tx_words != 0 {
        return Err(Error::Busy);
    }
    Ok(())
}

/// The fixed line states used by the Bluetooth HCI transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineState {
    Boot2400NoFlow,
    Init115200NoFlow,
    Init115200Flow,
    Run3200000Flow,
}
impl LineState {
    pub const fn baud(self) -> u32 {
        match self {
            Self::Boot2400NoFlow => 2400,
            Self::Init115200NoFlow | Self::Init115200Flow => 115_200,
            Self::Run3200000Flow => 3_200_000,
        }
    }
    /// Flow on: CTS honoured and RTS automatic (termios CRTSCTS plus
    /// TIOCM_RTS): ready while the read runs, started with RFR_OPEN, and
    /// (presumably; geni_se_init's RFR watermark) while the RX FIFO is below
    /// depth - 2 words. Off: CTS ignored and RTS forced not-ready, as
    /// hci_uart_set_flow_control(hu, true) leaves the port.
    pub const fn flow(self) -> bool {
        matches!(self, Self::Init115200Flow | Self::Run3200000Flow)
    }
}

/// Clocks per bit (qcom_geni_serial.c UART_OVERSAMPLING, halved from wrapper
/// version 2.5 in set_termios).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Oversampling {
    X32,
    X16,
}
impl Oversampling {
    /// From the wrapper's QUP_HW_VER (wrapper base + 4), which is outside the
    /// engine page; the platform owner reads it.
    pub const fn from_wrapper_version(version: u32) -> Self {
        if version >= QUP_SE_VERSION_2_5 { Self::X16 } else { Self::X32 }
    }
    pub const fn clocks(self) -> u32 {
        match self {
            Self::X32 => 32,
            Self::X16 => 16,
        }
    }
}

/// get_clk_div_rate for an engine clock the caller has already fixed: the
/// divider is DIV_ROUND_CLOSEST(clock, baud * oversampling) as in
/// find_clk_rate_in_tol. Linux accepts a result within 2 %, then 5 %, of the
/// desired rate; this accepts only an exact one, so a baud the clock cannot
/// make is an error instead of a silent rate error.
pub fn divider(engine_hz: u32, baud: u32, oversampling: Oversampling) -> Result<u32> {
    let desired = baud as u64 * oversampling.clocks() as u64;
    if desired == 0 {
        return Err(Error::BadRequest);
    }
    let clock = engine_hz as u64;
    let div = (clock + desired / 2) / desired;
    if div == 0 || div > MAX_DIVIDER as u64 || div * desired != clock {
        return Err(Error::Unsupported);
    }
    Ok(div as u32)
}

/// Register values one line state needs; computed without any I/O.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineConfig {
    pub divider: u32,
    /// SER_M_CLK_CFG and SER_S_CLK_CFG: SER_CLK_EN | divider << 4.
    pub clock_cfg: u32,
    /// SE_UART_TX_TRANS_CFG UART_CTS_MASK set: CTS ignored.
    pub ignore_cts: bool,
    /// SE_UART_MANUAL_RFR: 0 automatic, or manual not-ready.
    pub manual_rfr: u32,
}
pub fn line_config(state: LineState, engine_hz: u32, oversampling: Oversampling) -> Result<LineConfig> {
    let divider = divider(engine_hz, state.baud(), oversampling)?;
    Ok(LineConfig {
        divider,
        clock_cfg: divider << 4 | 1,
        ignore_cts: !state.flow(),
        manual_rfr: if state.flow() { 0 } else { RFR_MANUAL_NOT_READY },
    })
}

/// Receive-side events, counted as qcom_geni_serial_isr counts them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// S_RX_FIFO_WR_ERR: the RX FIFO was written while full.
    pub overrun: u32,
    /// S_GP_IRQ_0, Linux icount.parity.
    pub parity: u32,
    /// S_GP_IRQ_1. Linux drops the data with it but counts nothing; named
    /// framing here from its position next to parity (unconfirmed).
    pub framing: u32,
    /// S_GP_IRQ_2 or 3, Linux icount.brk.
    pub brk: u32,
    /// Bytes drained and discarded because parity or GP1 was set in the same
    /// poll, as Linux's drop_rx.
    pub dropped: u32,
    /// Partial last words flushed by the stale timer (RX_LAST).
    pub rx_last: u32,
    pub rx_bytes: u32,
    pub tx_bytes: u32,
    /// Transmit commands cancelled or aborted after an error, a bound or a
    /// flush.
    pub tx_cancelled: u32,
    /// Transmit commands started over words a cancel left in the TX FIFO.
    pub tx_stale: u32,
}

/// After a send: whether the main command finished (every byte left the
/// shifter, unconfirmed beyond M_GENI_CMD_ACTIVE) and whether the FIFO is
/// empty (Linux qcom_geni_serial_tx_empty).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TxState {
    pub idle: bool,
    pub fifo_empty: bool,
}

/// Port state that only attach creates. Moving it does no hardware setup.
pub struct PortState {
    tx_depth: u32,
    rx_depth: u32,
    line: Option<LineState>,
    /// Bytes received and not yet handed out: the rest of a word a receive
    /// could not take, and what a line change took out of the FIFO.
    carry: [u8; HOLD],
    carry_at: u16,
    carry_len: u16,
    poisoned: bool,
    counters: Counters,
}
pub struct Port<R: Registers> {
    io: R,
    state: PortState,
}

impl<R: Registers> Port<R> {
    /// Caller owns the powered wrapper and engine clocks, the engine rate,
    /// pinmux and exclusive use of the page. Refuses, before any write, an
    /// engine without UART firmware (protocol 2), with FIFO disabled, DMA mode
    /// or GSI events on, an unexpected FIFO geometry, an active transmit
    /// command or a non-empty TX FIFO. Then as Linux port_setup + startup:
    /// stop a running read (bounded by `polls`), stale count, packing,
    /// geni_se_init(UART_RX_WM, depth - 2), FIFO mode, start the read with
    /// RFR_OPEN. Manual RFR is left as handed over until the first set_line.
    pub fn attach(mut io: R, polls: u32) -> Result<Self> {
        let found = inventory(&io)?;
        check_handoff(&found)?;
        let mut state = PortState {
            tx_depth: found.tx_depth() as u32,
            rx_depth: found.rx_depth() as u32,
            line: None,
            carry: [0; HOLD],
            carry_at: 0,
            carry_len: 0,
            poisoned: false,
            counters: Counters::default(),
        };
        if found.secondary_active() {
            Engine { io: &mut io, state: &mut state }.stop_rx(polls, false)?;
        }
        let rx_rfr = state.rx_depth - 2;
        io.write32(reg::RX_STALE_CNT, RX_STALE_BIT_TIMES)?;
        for (offset, value) in [
            (reg::TX_PACK0, PACKING[0]),
            (reg::TX_PACK1, PACKING[1]),
            (reg::RX_PACK0, PACKING[0]),
            (reg::RX_PACK1, PACKING[1]),
            (reg::BYTE_GRAN, 0),
        ] {
            io.write32(offset, value)?;
        }
        // geni_se_init: irq clear, io init, io set mode, watermarks, common
        // IRQ enables. The DMA IRQ clears and DMA/GSI routes are left alone
        // (FIFO only, as i2c.rs); attach already refused DMA and GSI owners.
        io.write32(reg::GSI_EVENTS, 0)?;
        io.write32(reg::IRQ_CLEAR, u32::MAX)?;
        io.write32(reg::S_IRQ_CLEAR, u32::MAX)?;
        let cgc = io.read32(reg::CGC_CTRL)?;
        io.write32(reg::CGC_CTRL, cgc | 0x7f)?;
        let dma_cfg = io.read32(reg::DMA_GENERAL_CFG)?;
        io.write32(reg::DMA_GENERAL_CFG, dma_cfg | 0xf)?;
        io.write32(reg::OUTPUT_CTRL, 0x7f)?;
        io.write32(reg::FORCE_DEFAULT, 1)?;
        io.write32(reg::RX_WATERMARK, RX_WATERMARK_WORDS)?;
        io.write32(reg::RX_RFR, rx_rfr)?;
        // geni_se_init's common enables plus what start_tx_fifo and
        // start_rx_fifo add; the status bits are polled, not routed.
        let m = io.read32(reg::IRQ_ENABLE)?;
        io.write32(reg::IRQ_ENABLE, m | M_COMMON | DONE | TX_WM | RX_WM | RX_LAST)?;
        let s = io.read32(reg::S_IRQ_ENABLE)?;
        io.write32(reg::S_IRQ_ENABLE, s | S_COMMON | RX_WM | RX_LAST)?;
        // M and S routes only; the platform keeps the GIC source masked.
        io.write32(reg::SE_IRQ_ENABLE, 1 << 2 | 1 << 3)?;
        // geni_se_setup_s_cmd(UART_START_READ, UART_PARAM_RFR_OPEN), as R11
        // start_rx_sequencer (:1103-1110) and v6.12 start_rx_dma (:843), the
        // path Linux takes for this port; its read-modify-write masks all 32
        // bits (opcode 31:27, params 26:0). The RX IRQ enables are already on.
        io.write32(reg::S_COMMAND, START_READ)?;
        Ok(Self { io, state })
    }
    pub fn into_parts(self) -> (R, PortState) {
        (self.io, self.state)
    }
    pub fn from_parts(io: R, state: PortState) -> Self {
        Self { io, state }
    }
    pub fn counters(&self) -> Counters {
        self.state.counters
    }
    pub fn poisoned(&self) -> bool {
        self.state.poisoned
    }
    pub fn line(&self) -> Option<LineState> {
        self.state.line
    }
    /// qcom_geni_serial_set_termios for 8N1 plus set_mctrl's RTS, inside a
    /// stop and restart of the read as R11 set_termios (msm_geni_serial.c:1969
    /// stop_rx, :2067-2068 start_rx; v6.1 qcom_geni_serial.c:1026, :1122): the
    /// read is stopped (stop_rx_fifo's cancel, else abort, each bounded by
    /// `polls`), the line words and manual RFR written, and the read started
    /// again with RFR_OPEN. Refused while a transmit command runs, so a baud
    /// change never cuts a byte. A read that neither cancel nor abort ends
    /// poisons the port. What the RX FIFO holds when the read stops, a
    /// stale-flushed last word included, is kept for the next receive
    /// (counted as dropped beyond HOLD bytes, or with a parity or GP1 error):
    /// v6.12 runs this port in SE DMA mode (qcom_geni_uart_pops,
    /// qcom_geni_serial.c:1620-1625) and its set_termios never stops the read
    /// (:1270-1394), so no byte is lost there; the FIFO path's stop_rx_fifo
    /// would drop them (:775-779). The error status the stop clears is
    /// counted, so no error goes unseen.
    pub fn set_line(&mut self, state: LineState, engine_hz: u32, oversampling: Oversampling, polls: u32) -> Result<()> {
        let config = line_config(state, engine_hz, oversampling)?;
        self.engine().set_line(state, config, polls)
    }
    /// The first half of a line change on its own: the read stopped as
    /// set_line stops it (cancel, else abort, each bounded by `polls`; the
    /// FIFO kept), RTS not ready with it, so that the caller can change the
    /// engine clock with no read running, as R11 set_termios does (stop_rx at
    /// msm_geni_serial.c:1969 before clk_set_rate at :1979). set_line then
    /// finds the read stopped. A read that does not stop poisons the port.
    pub fn stop_read(&mut self, polls: u32) -> Result<()> {
        let mut e = self.engine();
        e.ready()?;
        if e.stop_rx(polls, true).is_err() {
            e.state.poisoned = true;
            return Err(Error::Poisoned);
        }
        Ok(())
    }
    pub fn tx_state(&self) -> Result<TxState> {
        tx_state(&self.io)
    }
    pub fn line_inputs(&self) -> Result<u32> {
        self.io.read32(reg::IOS)
    }
    /// Polls until the main command is inactive and the TX FIFO empty, with at
    /// most `polls` pauses. The baud switch needs this before set_line.
    pub fn wait_tx_idle(&mut self, polls: u32) -> Result<TxState> {
        self.engine().wait_tx_idle(polls)
    }
    /// One transmit command for all of `bytes` (1..=MAX_SEND). Waits for an
    /// earlier command to finish, then queues words on the TX watermark.
    /// Returns once every byte is in the FIFO, with at most `polls` pauses in
    /// each phase. A bound or an engine error cancels the command (as
    /// qcom_geni_serial_cancel_tx_cmd) and fails; how many bytes left is then
    /// unknown.
    pub fn send(&mut self, bytes: &[u8], polls: u32) -> Result<TxState> {
        self.engine().send(bytes, polls)
    }
    /// v6.12 qcom_geni_serial_flush_buffer (:1134), which serdev_device_
    /// write_flush reaches and hci_qca.c calls before each power byte (:1400):
    /// qcom_geni_serial_cancel_tx_cmd (:714-724) ends an unfinished transmit
    /// command, cancel else abort, each bounded by `polls`. Returns whether one
    /// was running; with none, nothing is written. Words a cancel leaves in the
    /// TX FIFO never leave without a command; the next send starts over them.
    /// An engine that acknowledges neither poisons the port.
    pub fn flush_tx(&mut self, polls: u32) -> Result<bool> {
        self.engine().flush_tx(polls)
    }
    /// Drains received bytes into `out`, polling at most `polls` times until
    /// at least one byte is there. Returns the count (0 when none came).
    pub fn receive(&mut self, out: &mut [u8], polls: u32) -> Result<usize> {
        self.engine().receive(out, polls)
    }
    /// Route the secondary sequencer only. Main FIFO/TX status remains
    /// available to the bounded transmit polling path.
    pub fn route_rx_interrupt(&mut self) -> Result<()> {
        self.io.write32(reg::SE_IRQ_ENABLE, 1 << 3)
    }
    /// Stop both commands and leave the sequencers, FIFOs and IRQs idle for
    /// the next owner. A failed stop cannot be used as a handoff receipt.
    pub fn quiesce(&mut self, polls: u32) -> Result<()> {
        let mut engine = self.engine();
        engine.io.write32(reg::SE_IRQ_ENABLE, 0)?;
        engine.io.write32(reg::MANUAL_RFR, RFR_MANUAL_NOT_READY)?;
        let tx = engine.flush_tx(polls);
        let rx = engine.stop_rx(polls, false);
        engine.io.write32(reg::IRQ_ENABLE, 0)?;
        engine.io.write32(reg::S_IRQ_ENABLE, 0)?;
        engine.io.write32(reg::IRQ_CLEAR, u32::MAX)?;
        engine.io.write32(reg::S_IRQ_CLEAR, u32::MAX)?;
        tx?;
        rx?;
        engine.discard_rx()?;
        let found = inventory(engine.io)?;
        check_handoff(&found)?;
        if found.secondary_active() || found.rx_status & RX_WORDS != 0 {
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn engine(&mut self) -> Engine<'_, R> {
        Engine { io: &mut self.io, state: &mut self.state }
    }
}

fn tx_state<R: Registers>(io: &R) -> Result<TxState> {
    Ok(TxState { idle: io.read32(reg::STATUS)? & 1 == 0, fifo_empty: io.read32(reg::TX_STATUS)? & TX_WORDS == 0 })
}

/// RX_FIFO_STATUS decoded as qcom_geni_serial_handle_rx_fifo does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RxFifo {
    pub words: u32,
    /// Bytes valid in the last word: RX_LAST_BYTE_VALID when RX_LAST is set
    /// and it is non-zero, otherwise 4.
    pub last_bytes: u32,
    pub last: bool,
}
impl RxFifo {
    pub fn decode(status: u32) -> Result<Self> {
        let last = status & 1 << 31 != 0;
        let valid = status >> 28 & 7;
        if valid > 4 {
            return Err(Error::Malformed);
        }
        Ok(Self { words: status & RX_WORDS, last_bytes: if last && valid != 0 { valid } else { 4 }, last })
    }
    pub fn bytes(&self) -> u32 {
        if self.words == 0 { 0 } else { (self.words - 1) * 4 + self.last_bytes }
    }
}

struct Engine<'a, R: Registers> {
    io: &'a mut R,
    state: &'a mut PortState,
}
impl<R: Registers> Engine<'_, R> {
    fn ready(&self) -> Result<()> {
        if self.state.poisoned { Err(Error::Poisoned) } else { Ok(()) }
    }
    fn set_line(&mut self, line: LineState, config: LineConfig, polls: u32) -> Result<()> {
        self.ready()?;
        if self.io.read32(reg::STATUS)? & 1 != 0 {
            return Err(Error::Busy);
        }
        // R11 set_termios: stop_rx first (:1969).
        if self.stop_rx(polls, true).is_err() {
            self.state.poisoned = true;
            return Err(Error::Poisoned);
        }
        let tx_trans = self.io.read32(reg::TX_TRANS_CFG)?;
        let tx_parity = self.io.read32(reg::TX_PARITY_CFG)?;
        let rx_trans = self.io.read32(reg::RX_TRANS_CFG)?;
        let rx_parity = self.io.read32(reg::RX_PARITY_CFG)?;
        let tx_trans = tx_trans & !TX_PAR_EN & !CTS_MASK | if config.ignore_cts { CTS_MASK } else { 0 };
        for (offset, value) in [
            // set_termios writes port->loopback, 0 without TIOCM_LOOP.
            (reg::LOOPBACK, 0),
            (reg::TX_TRANS_CFG, tx_trans),
            (reg::TX_PARITY_CFG, tx_parity & !PAR_CALC_EN),
            (reg::RX_TRANS_CFG, rx_trans & !RX_PAR_EN),
            (reg::RX_PARITY_CFG, rx_parity & !PAR_CALC_EN),
            (reg::TX_WORD_LEN, 8),
            (reg::RX_WORD_LEN, 8),
            (reg::TX_STOP_BIT_LEN, 0),
            (reg::CLOCK, config.clock_cfg),
            (reg::S_CLOCK, config.clock_cfg),
        ] {
            self.io.write32(offset, value)?;
        }
        // Manual RFR after the line words, as hci_qca's serdev path orders
        // them (hci_ldisc.c:316-319: set_flow_control, i.e. set_termios, then
        // set_rts): with flow 0, automatic (R11 set_termios :2054-2056 and
        // set_mctrl :479-486 both write 0); without flow manual not-ready
        // (set_mctrl :479-481). Linux restarts the read inside set_termios
        // and writes manual not-ready just after, so RTS can read ready for
        // a moment between the two; here the read starts last, so RTS never
        // reads ready in a no-flow line state. Manual not-ready overrides
        // RFR_OPEN: RTS stays not ready while the read runs.
        self.io.write32(reg::MANUAL_RFR, config.manual_rfr)?;
        self.start_rx()?;
        self.state.line = Some(line);
        Ok(())
    }
    /// qcom_geni_serial_start_rx_fifo (:785-802) with R11's parameter
    /// (start_rx_sequencer :1103-1123): the read with RFR_OPEN, then the RX
    /// watermark and last-word enables stop_rx cleared.
    fn start_rx(&mut self) -> Result<()> {
        self.io.write32(reg::S_COMMAND, START_READ)?;
        let s = self.io.read32(reg::S_IRQ_ENABLE)?;
        self.io.write32(reg::S_IRQ_ENABLE, s | RX_WM | RX_LAST)?;
        let m = self.io.read32(reg::IRQ_ENABLE)?;
        self.io.write32(reg::IRQ_ENABLE, m | RX_WM | RX_LAST)
    }
    fn wait_tx_idle(&mut self, polls: u32) -> Result<TxState> {
        self.ready()?;
        for left in (0..=polls).rev() {
            let state = tx_state(self.io)?;
            if state.idle && state.fifo_empty {
                return Ok(state);
            }
            if left > 0 {
                self.io.pause();
            }
        }
        Err(Error::Timeout)
    }
    fn send(&mut self, bytes: &[u8], polls: u32) -> Result<TxState> {
        self.ready()?;
        if self.state.line.is_none() || bytes.is_empty() || bytes.len() > MAX_SEND {
            return Err(Error::BadRequest);
        }
        // qcom_geni_serial_poll_put_char: let an earlier command finish.
        let mut left = polls;
        while self.io.read32(reg::STATUS)? & 1 != 0 {
            if left == 0 {
                return Err(Error::Busy);
            }
            left -= 1;
            self.io.pause();
        }
        // Words a cancel left behind: v6.12 start_tx_fifo (:669-683) starts a
        // new command over them and notes that they are discarded. fill()
        // counts the FIFO words after the command starts, so it never writes
        // past the depth either way.
        if self.io.read32(reg::TX_STATUS)? & TX_WORDS != 0 {
            self.state.counters.tx_stale = self.state.counters.tx_stale.wrapping_add(1);
        }
        // start_tx_fifo, then handle_tx_fifo with no command active.
        self.io.write32(reg::IRQ_CLEAR, u32::MAX)?;
        self.io.write32(reg::TX_WATERMARK, TX_WATERMARK_WORDS)?;
        self.io.write32(reg::TX_TRANS_LEN, bytes.len() as u32)?;
        self.io.write32(reg::COMMAND, CMD_START)?;
        let mut queued = 0;
        let mut left = polls;
        loop {
            if let Err(error) = self.fill(bytes, &mut queued) {
                return self.fail(error, polls);
            }
            if queued == bytes.len() {
                break;
            }
            if let Err(error) = self.wait_watermark(&mut left) {
                return self.fail(error, polls);
            }
        }
        // stop_tx_fifo once all bytes are queued.
        self.io.write32(reg::TX_WATERMARK, 0)?;
        self.state.counters.tx_bytes = self.state.counters.tx_bytes.wrapping_add(bytes.len() as u32);
        tx_state(self.io)
    }
    /// Polls the main status for the TX watermark (Linux's interrupt).
    fn wait_watermark(&mut self, left: &mut u32) -> Result<()> {
        loop {
            let status = self.io.read32(reg::IRQ_STATUS)?;
            if status & (ILLEGAL_CMD | TX_WR_ERR) != 0 {
                return Err(Error::Bus);
            }
            if status & DONE != 0 {
                return Err(Error::Incomplete);
            }
            if status & TX_WM != 0 {
                return Ok(());
            }
            if *left == 0 {
                return Err(Error::Timeout);
            }
            *left -= 1;
            self.io.pause();
        }
    }
    /// qcom_geni_serial_handle_tx_fifo with a command active: fill the free
    /// words, then clear the latched watermark after the writes.
    fn fill(&mut self, bytes: &[u8], queued: &mut usize) -> Result<()> {
        let occupied = self.io.read32(reg::TX_STATUS)? & TX_WORDS;
        if occupied > self.state.tx_depth {
            return Err(Error::Malformed);
        }
        for _ in occupied..self.state.tx_depth {
            if *queued == bytes.len() {
                break;
            }
            let take = (bytes.len() - *queued).min(4);
            let mut word = [0; 4];
            word[..take].copy_from_slice(&bytes[*queued..*queued + take]);
            self.io.write32(reg::TX_FIFO, u32::from_le_bytes(word))?;
            *queued += take;
        }
        self.io.write32(reg::IRQ_CLEAR, TX_WM)
    }
    fn fail(&mut self, error: Error, polls: u32) -> Result<TxState> {
        // The send's own error is the one reported; poisoned() tells the rest.
        let _ = self.end_tx(polls);
        Err(error)
    }
    fn flush_tx(&mut self, polls: u32) -> Result<bool> {
        self.ready()?;
        if self.io.read32(reg::STATUS)? & 1 == 0 {
            return Ok(false);
        }
        self.end_tx(polls)?;
        Ok(true)
    }
    /// stop_tx_fifo's watermark, then cancel_tx; poisons when neither cancel
    /// nor abort ends the command.
    fn end_tx(&mut self, polls: u32) -> Result<()> {
        self.state.counters.tx_cancelled = self.state.counters.tx_cancelled.wrapping_add(1);
        let _ = self.io.write32(reg::TX_WATERMARK, 0);
        if !matches!(self.cancel_tx(polls), Ok(true)) {
            self.state.poisoned = true;
            return Err(Error::Poisoned);
        }
        Ok(())
    }
    /// __qcom_geni_serial_cancel_tx_cmd: cancel, else abort; both bounded.
    fn cancel_tx(&mut self, polls: u32) -> Result<bool> {
        self.io.write32(reg::COMMAND_CTRL, CTRL_CANCEL)?;
        let mut acked = self.poll_bit(reg::IRQ_STATUS, CANCELLED, true, polls)?;
        if !acked {
            self.io.write32(reg::COMMAND_CTRL, CTRL_ABORT)?;
            acked = self.poll_bit(reg::IRQ_STATUS, ABORTED, true, polls)?;
            self.io.write32(reg::IRQ_CLEAR, ABORTED)?;
        }
        self.io.write32(reg::IRQ_CLEAR, CANCELLED)?;
        Ok(acked && self.io.read32(reg::STATUS)? & 1 == 0)
    }
    /// qcom_geni_serial_stop_rx_fifo (:751-783): RX enables off, S cancel
    /// (S_CMD_CTRL 4) and its S_CMD_CANCEL status, the status cleared, then
    /// qcom_geni_serial_abort_rx (:332-341: S_CMD_CTRL 2, done/abort cleared,
    /// FORCE_DEFAULT) if the read is still active. Each wait bounded by `polls`.
    /// With `keep`, the FIFO's bytes go to the carry and the status errors are
    /// counted (line changes); without, a stale last word drops the FIFO, as
    /// stop_rx_fifo does (attach, over whatever the hand-off left).
    fn stop_rx(&mut self, polls: u32, keep: bool) -> Result<()> {
        let s = self.io.read32(reg::S_IRQ_ENABLE)?;
        self.io.write32(reg::S_IRQ_ENABLE, s & !(RX_WM | RX_LAST))?;
        let m = self.io.read32(reg::IRQ_ENABLE)?;
        self.io.write32(reg::IRQ_ENABLE, m & !(RX_WM | RX_LAST))?;
        if self.io.read32(reg::STATUS)? & 1 << 12 == 0 {
            return Ok(());
        }
        self.io.write32(reg::S_COMMAND_CTRL, CTRL_CANCEL)?;
        self.poll_bit(reg::S_IRQ_STATUS, CANCELLED, true, polls)?;
        if keep {
            self.hold()?;
        }
        let status = self.io.read32(reg::S_IRQ_STATUS)?;
        if keep {
            self.count(status);
        } else if status & RX_LAST != 0 {
            self.discard_rx()?;
        }
        self.io.write32(reg::S_IRQ_CLEAR, status)?;
        if self.io.read32(reg::STATUS)? & 1 << 12 != 0 {
            self.io.write32(reg::S_COMMAND_CTRL, CTRL_ABORT)?;
            self.poll_bit(reg::S_COMMAND_CTRL, CTRL_ABORT, false, polls)?;
            self.io.write32(reg::S_IRQ_CLEAR, DONE | ABORTED)?;
            self.io.write32(reg::FORCE_DEFAULT, 1)?;
        }
        if self.io.read32(reg::STATUS)? & 1 << 12 != 0 {
            return Err(Error::Busy);
        }
        Ok(())
    }
    /// The RX FIFO's words into the carry, after what it holds, with the
    /// error status counted and cleared as a drain does: bytes beyond HOLD,
    /// or read with a parity or GP1 error, count as dropped.
    fn hold(&mut self) -> Result<()> {
        let status = self.io.read32(reg::S_IRQ_STATUS)?;
        if status != 0 {
            self.io.write32(reg::S_IRQ_CLEAR, status)?;
        }
        let drop = self.count(status);
        let fifo = RxFifo::decode(self.io.read32(reg::RX_STATUS)?)?;
        if fifo.words > self.state.rx_depth {
            self.state.poisoned = true;
            return Err(Error::Malformed);
        }
        let (at, len) = (self.state.carry_at as usize, self.state.carry_len as usize);
        self.state.carry.copy_within(at..at + len, 0);
        self.state.carry_at = 0;
        for index in 0..fifo.words {
            let word = self.io.read32(reg::RX_FIFO)?.to_le_bytes();
            let last = index + 1 == fifo.words;
            let count = if last { fifo.last_bytes as usize } else { 4 };
            let len = self.state.carry_len as usize;
            let keep = if drop { 0 } else { count.min(HOLD - len) };
            self.state.carry[len..len + keep].copy_from_slice(&word[..keep]);
            self.state.carry_len += keep as u16;
            let c = &mut self.state.counters;
            if last && fifo.last {
                c.rx_last = c.rx_last.wrapping_add(1);
            }
            c.rx_bytes = c.rx_bytes.wrapping_add(keep as u32);
            c.dropped = c.dropped.wrapping_add((count - keep) as u32);
        }
        Ok(())
    }
    /// qcom_geni_serial_isr's counts for one read of the secondary status;
    /// true when the data read with it is dropped (parity or GP1), as drop_rx.
    fn count(&mut self, status: u32) -> bool {
        let c = &mut self.state.counters;
        if status & S_OVERRUN != 0 {
            c.overrun = c.overrun.wrapping_add(1);
        }
        let drop = status & (S_PARITY | S_GP1) != 0;
        if drop {
            if status & S_PARITY != 0 {
                c.parity = c.parity.wrapping_add(1);
            }
            if status & S_GP1 != 0 {
                c.framing = c.framing.wrapping_add(1);
            }
        } else if status & S_BREAK != 0 {
            c.brk = c.brk.wrapping_add(1);
        }
        drop
    }
    fn discard_rx(&mut self) -> Result<()> {
        let fifo = RxFifo::decode(self.io.read32(reg::RX_STATUS)?)?;
        if fifo.words > self.state.rx_depth {
            return Err(Error::Malformed);
        }
        for _ in 0..fifo.words {
            self.io.read32(reg::RX_FIFO)?;
        }
        Ok(())
    }
    /// qcom_geni_serial_poll_bitfield with a pause count instead of 10 us steps.
    fn poll_bit(&mut self, offset: u32, bit: u32, set: bool, polls: u32) -> Result<bool> {
        for left in (0..=polls).rev() {
            if (self.io.read32(offset)? & bit != 0) == set {
                return Ok(true);
            }
            if left > 0 {
                self.io.pause();
            }
        }
        Ok(false)
    }
    fn receive(&mut self, out: &mut [u8], polls: u32) -> Result<usize> {
        self.ready()?;
        if out.is_empty() {
            return Err(Error::BadRequest);
        }
        let mut done = self.take_carry(out);
        if done == out.len() {
            return Ok(done);
        }
        for left in (0..=polls).rev() {
            done += self.drain(&mut out[done..])?;
            if done > 0 {
                break;
            }
            if left > 0 {
                self.io.pause();
            }
        }
        Ok(done)
    }
    fn take_carry(&mut self, out: &mut [u8]) -> usize {
        let at = self.state.carry_at as usize;
        let n = (self.state.carry_len as usize).min(out.len());
        out[..n].copy_from_slice(&self.state.carry[at..at + n]);
        self.state.carry_at += n as u16;
        self.state.carry_len -= n as u16;
        n
    }
    /// One pass of qcom_geni_serial_isr's secondary half: count and clear the
    /// status, then qcom_geni_serial_handle_rx_fifo. Words beyond `out` stay
    /// in the FIFO; bytes of a word beyond `out` are carried to the next call.
    fn drain(&mut self, out: &mut [u8]) -> Result<usize> {
        let status = self.io.read32(reg::S_IRQ_STATUS)?;
        if status != 0 {
            self.io.write32(reg::S_IRQ_CLEAR, status)?;
        }
        let drop = self.count(status);
        let fifo = RxFifo::decode(self.io.read32(reg::RX_STATUS)?)?;
        if fifo.words > self.state.rx_depth {
            self.state.poisoned = true;
            return Err(Error::Malformed);
        }
        let mut done = 0;
        for index in 0..fifo.words {
            if done == out.len() {
                break;
            }
            let word = self.io.read32(reg::RX_FIFO)?.to_le_bytes();
            let last = index + 1 == fifo.words;
            let count = if last { fifo.last_bytes as usize } else { 4 };
            let c = &mut self.state.counters;
            if last && fifo.last {
                c.rx_last = c.rx_last.wrapping_add(1);
            }
            if drop {
                c.dropped = c.dropped.wrapping_add(count as u32);
                continue;
            }
            let take = count.min(out.len() - done);
            out[done..done + take].copy_from_slice(&word[..take]);
            done += take;
            if take < count {
                self.state.carry[..4].copy_from_slice(&word);
                self.state.carry_at = take as u16;
                self.state.carry_len = (count - take) as u16;
            }
        }
        let c = &mut self.state.counters;
        c.rx_bytes = c.rx_bytes.wrapping_add(done as u32);
        Ok(done)
    }
}

#[cfg(test)]
#[path = "uart_tests.rs"]
mod tests;
