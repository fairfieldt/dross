// SPDX-License-Identifier: GPL-2.0-only
//! Qualcomm MSM UARTDM v1.4 (`qcom,msm-hsuart-v14` / `qcom,msm-uartdm-v1.4`) PIO driver
//! for Fossil Gen 6 (SDM429W / `hoki`) BLSP2 UART2 (`uart@7af0000`) connected to the
//! discrete QCA WCN3990 ("Cherokee") Bluetooth controller over 4-wire UART (TX/RX/CTS/RFR).
//!
//! Register map, command encodings, baud table, stale-RX flush, `DMRX`/`RX_TOTAL_SNAP`
//! accounting, and `AUTO_RFR`/`AUTO_CTS` flow control follow Linux `drivers/tty/serial/msm_serial.c`
//! for `UARTDM_1P4`. Operates in PIO 32-bit packed-FIFO mode (`UART_DM_DMEN = 0`) so it
//! requires no BAM/DMA descriptors and quiesces cleanly on restart.

use qca_bt::port::{Line, Port};

// ---------------------------------------------------------------------------
// UARTDM v1.4 Register Offsets (`msm_serial.c`)
// ---------------------------------------------------------------------------

/// Mode Register 1: hardware flow control (`CTS_CTL`, `RX_RDY_CTL`) and auto-RFR watermark.
pub const UART_MR1: u64 = 0x0000;
/// Mode Register 2: bits per char, stop bits, parity, error mode (8N1 = `0x34`).
pub const UART_MR2: u64 = 0x0004;
/// Clock Selection Register (write-only; shares offset with `UART_SR`).
pub const UART_CSR: u64 = 0x0008;
/// Status Register (read-only; shares offset with `UART_CSR`).
pub const UART_SR: u64 = 0x0008;
/// Command Register (write-only; shares offset with `UART_MISR`).
pub const UART_CR: u64 = 0x0010;
/// Masked Interrupt Status Register (read-only; shares offset with `UART_CR`).
pub const UART_MISR: u64 = 0x0010;
/// Interrupt Mask Register (write-only; shares offset with `UART_ISR`).
pub const UART_IMR: u64 = 0x0014;
/// Interrupt Status Register (read-only; shares offset with `UART_IMR`).
pub const UART_ISR: u64 = 0x0014;
/// Interrupt Programming Register: RX stale timeout.
pub const UART_IPR: u64 = 0x0018;
/// TX FIFO Watermark Register (in 32-bit words).
pub const UART_TFWR: u64 = 0x001C;
/// RX FIFO Watermark Register (in 32-bit words).
pub const UART_RFWR: u64 = 0x0020;
/// Hunt Character Register.
pub const UART_HCR: u64 = 0x0024;
/// Data Mover RX Transfer Size (`UARTDM_DMRX`): max bytes before RX stops.
pub const UART_DM_DMRX: u64 = 0x0034;
/// Snapshot of total RX bytes received when stale event or `DMRX` completes.
pub const UART_DM_RX_TOTAL_SNAP: u64 = 0x0038;
/// Data Mover Enable Register (0 = PIO 32-bit packed mode).
pub const UART_DM_DMEN: u64 = 0x003C;
/// Number of Characters for Transmission (`UARTDM_NCF_TX`).
pub const UART_DM_N0_CHARS_FOR_TX: u64 = 0x0040;
/// RX FIFO State Register: bits [9:7] = bytes waiting in 4-byte packing buffer.
pub const UART_DM_RXFS: u64 = 0x0050;
/// TX FIFO (write-only, 32-bit little-endian packed words; shares offset with `UART_DM_RF`).
pub const UART_DM_TF: u64 = 0x0070;
/// RX FIFO (read-only, 32-bit little-endian packed words; shares offset with `UART_DM_TF`).
pub const UART_DM_RF: u64 = 0x0070;

// ---------------------------------------------------------------------------
// Register Bits & Commands (`msm_serial.c`)
// ---------------------------------------------------------------------------

pub const UART_MR1_AUTO_RFR_LEVEL0: u32 = 0x0000_003F;
pub const UART_DM_MR1_AUTO_RFR_LEVEL1: u32 = 0xFFFF_FF00;
pub const UART_MR1_CTS_CTL: u32 = 1 << 6;
pub const UART_MR1_RX_RDY_CTL: u32 = 1 << 7;

pub const UART_MR2_PARITY_MODE_NONE: u32 = 0x0;
pub const UART_MR2_STOP_BIT_LEN_ONE: u32 = 0x1 << 2;
pub const UART_MR2_BITS_PER_CHAR_8: u32 = 0x3 << 4;
pub const UART_MR2_8N1: u32 =
    UART_MR2_BITS_PER_CHAR_8 | UART_MR2_STOP_BIT_LEN_ONE | UART_MR2_PARITY_MODE_NONE;

pub const UART_SR_RX_READY: u32 = 1 << 0;
pub const UART_SR_RX_FULL: u32 = 1 << 1;
pub const UART_SR_TX_READY: u32 = 1 << 2;
pub const UART_SR_TX_EMPTY: u32 = 1 << 3;
pub const UART_SR_OVERRUN: u32 = 1 << 4;
pub const UART_SR_PAR_FRAME_ERR: u32 = 1 << 5;
pub const UART_SR_RX_BREAK: u32 = 1 << 6;
pub const UART_SR_HUNT_CHAR: u32 = 1 << 7;

pub const UART_CR_RX_ENABLE: u32 = 1 << 0;
pub const UART_CR_RX_DISABLE: u32 = 1 << 1;
pub const UART_CR_TX_ENABLE: u32 = 1 << 2;
pub const UART_CR_TX_DISABLE: u32 = 1 << 3;
pub const UART_CR_CMD_RESET_RX: u32 = 1 << 4;
pub const UART_CR_CMD_RESET_TX: u32 = 2 << 4;
pub const UART_CR_CMD_RESET_ERR: u32 = 3 << 4;
pub const UART_CR_CMD_RESET_BREAK_INT: u32 = 4 << 4;
pub const UART_CR_CMD_START_BREAK: u32 = 5 << 4;
pub const UART_CR_CMD_STOP_BREAK: u32 = 6 << 4;
pub const UART_CR_CMD_RESET_CTS: u32 = 7 << 4;
pub const UART_CR_CMD_RESET_STALE_INT: u32 = 8 << 4;
pub const UART_CR_CMD_MODE_RESET: u32 = 12 << 4;
pub const UART_CR_CMD_SET_RFR: u32 = 13 << 4;
pub const UART_CR_CMD_RESET_RFR: u32 = 14 << 4;
pub const UART_CR_CMD_PROTECTION_EN: u32 = 16 << 4;
pub const UART_CR_CMD_RESET_TX_READY: u32 = 3 << 8;
pub const UART_CR_CMD_FORCE_STALE: u32 = 4 << 8;
pub const UART_CR_CMD_STALE_EVENT_ENABLE: u32 = 80 << 4;
pub const UART_CR_CMD_STALE_EVENT_DISABLE: u32 = 6 << 8;

pub const UART_IMR_TXLEV: u32 = 1 << 0;
pub const UART_IMR_RXSTALE: u32 = 1 << 3;
pub const UART_IMR_RXLEV: u32 = 1 << 4;
pub const UART_IMR_DELTA_CTS: u32 = 1 << 5;
pub const UART_IMR_CURRENT_CTS: u32 = 1 << 6;
pub const UART_IMR_RXBREAK_START: u32 = 1 << 10;

pub const UART_ISR_RXSTALE: u32 = 1 << 3;
pub const UART_ISR_RXLEV: u32 = 1 << 4;
pub const UART_ISR_TX_READY: u32 = 1 << 7;

pub const UART_IPR_STALE_LSB: u32 = 0x1F;
pub const UART_DM_IPR_STALE_TIMEOUT_MSB: u32 = 0xFFFF_FF80;

pub const UART_DM_DMEN_TX_BAM_ENABLE: u32 = 1 << 2;
pub const UART_DM_DMEN_RX_BAM_ENABLE: u32 = 1 << 3;
pub const UART_DM_DMEN_TX_SC_ENABLE: u32 = 1 << 4;
pub const UART_DM_DMEN_RX_SC_ENABLE: u32 = 1 << 5;

pub const UART_DM_RXFS_FIFO_MASK: u32 = 0x7F;
pub const UART_DM_RXFS_BUF_SHIFT: u32 = 7;
pub const UART_DM_RXFS_BUF_MASK: u32 = 0x7;

/// Maximum `DMRX` window in SW/FIFO mode (`msm_serial.c`).
pub const UART_DM_DMRX_MAX: u32 = 0x00FF_FFFF;

/// Hardware FIFO depth in bytes on BLSP2 UARTDM v1.4 (`msm_serial.c` `fifosize = 64`).
pub const UART_DM_FIFO_BYTES: usize = 64;

/// Core clock for 2400 baud (`CSR = 0x33`, div 192) and 115200 baud (`CSR = 0xCC`, div 4).
pub const CLK_HZ_LOW: u32 = 7_372_800;
/// Core clock for 3.2 Mbaud (`CSR = 0xFF`, div 1, 16x oversampling).
pub const CLK_HZ_3M2: u32 = 51_200_000;

/// Hardware CSR codes from `msm_serial.c` `msm_find_best_baud`.
pub const CSR_DIV_1: u32 = 0xFF;
pub const CSR_DIV_4: u32 = 0xCC;
pub const CSR_DIV_192: u32 = 0x33;

// ---------------------------------------------------------------------------
// SDM429W / MSM8953 GCC BLSP2 UART2 Clock Constants (`gcc-msm8953.c`)
// ---------------------------------------------------------------------------

/// SDM429W Global Clock Controller physical base.
pub const SDM429W_GCC_BASE: u64 = 0x0180_0000;
/// BLSP2 UART2 (`uart@7af0000`) physical base.
pub const SDM429W_BLSP2_UART2_BASE: u64 = 0x07AF_0000;
/// `APCS_CLOCK_BRANCH_ENA_VOTE` offset; bit 20 enables `gcc_blsp2_ahb_clk`.
pub const GCC_APCS_CLOCK_BRANCH_ENA_VOTE: u64 = 0x45004;
pub const GCC_BLSP2_AHB_VOTE_BIT: u32 = 1 << 20;
/// `GCC_BLSP2_AHB_CBCR` halt status register (bit 31 = `CLK_OFF`).
pub const GCC_BLSP2_AHB_CBCR: u64 = 0x0B008;
/// `GCC_BLSP2_UART2_APPS_CBCR` branch enable (bit 0) and halt status (bit 31).
pub const GCC_BLSP2_UART2_APPS_CBCR: u64 = 0x0D02C;
/// `blsp2_uart2_apps_clk_src` RCG2 registers (`mnd_width = 16`, `hid_width = 5`).
pub const GCC_BLSP2_UART2_CMD_RCGR: u64 = 0x0D034;
pub const GCC_BLSP2_UART2_CFG_RCGR: u64 = 0x0D038;
pub const GCC_BLSP2_UART2_M: u64 = 0x0D03C;
pub const GCC_BLSP2_UART2_N: u64 = 0x0D040;
pub const GCC_BLSP2_UART2_D: u64 = 0x0D044;

/// Pre-computed SDM429W GCC RCG2 M/N/D register values for `blsp2_uart2_apps_clk_src`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rcg2Config {
    pub cfg_rcgr: u32,
    pub m: u32,
    pub n: u32,
    pub d: u32,
}

/// Exact RCG2 configuration for `blsp2_uart2_apps_clk_src` on SDM429W / MSM8917
/// (`gcc-msm8917.c` `ftbl_blsp_uart_apps_clk_src` with `gcc_xo_gpll0_map`:
/// `P_XO = 0`, `P_GPLL0 (800 MHz) = 1`).
pub const fn blsp2_uart2_rcg2(hz: u32) -> Option<Rcg2Config> {
    match hz {
        // 800 MHz * 72 / 15625 = 3,686,400 Hz
        3_686_400 => Some(Rcg2Config {
            cfg_rcgr: (2 << 12) | (1 << 8) | 1,
            m: 72,
            n: (!(15_625u32 - 72)) & 0xFFFF,
            d: (!15_625u32) & 0xFFFF,
        }),
        // 800 MHz * 144 / 15625 = 7,372,800 Hz (2400 @ div192, 115200 @ div4)
        7_372_800 => Some(Rcg2Config {
            cfg_rcgr: (2 << 12) | (1 << 8) | 1,
            m: 144,
            n: (!(15_625u32 - 144)) & 0xFFFF,
            d: (!15_625u32) & 0xFFFF,
        }),
        // 800 MHz * 8 / 125 = 51,200,000 Hz (3.2 Mbaud @ div1)
        51_200_000 => Some(Rcg2Config {
            cfg_rcgr: (2 << 12) | (1 << 8) | 1,
            m: 8,
            n: (!(125u32 - 8)) & 0xFFFF,
            d: (!125u32) & 0xFFFF,
        }),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Hardware Register Trait
// ---------------------------------------------------------------------------

/// MMIO + clock + monotonic timer interface for a Qualcomm UARTDM v1.4 block.
pub trait UartDmRegs {
    fn read32(&mut self, off: u64) -> u32;
    fn write32(&mut self, off: u64, val: u32);
    fn set_baud_clock(&mut self, hz: u32);
    fn now_ms(&self) -> u64;
    fn now_us(&self) -> u64;
}

/// Errors returned by [`UartDm`] (infallible in normal PIO operation except TX FIFO spin timeout).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UartDmError {
    /// TX FIFO remained not-ready while loading a started `NCF_TX` transfer.
    TxFifoTimeout,
}

/// Diagnostic counters for [`UartDm`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UartDmStats {
    pub tx_bytes: u64,
    pub rx_bytes: u64,
    pub rx_overruns: u32,
    pub stale_events: u32,
    pub forced_stales: u32,
    pub line_changes: u32,
}

/// Internal RX ring buffer capacity (bytes). Must be >= `UART_DM_FIFO_BYTES`.
const RX_RING_CAP: usize = 512;
/// Bounded spin waiting for `TX_READY` within a chunk that already fits in the 64-byte FIFO.
const TX_WORD_SPIN_LIMIT: u32 = 10_000;

/// Baud clock, CSR divisor code, and RX stale timeout from `msm_serial.c`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BaudTiming {
    pub clk_hz: u32,
    pub csr: u32,
    pub rxstale: u32,
}

/// Exact clock + CSR + RX stale timeout for each [`Line`] mode.
pub const fn line_timing(line: Line) -> BaudTiming {
    match line {
        // 7,372,800 / (16 * 192) = 2,400 baud exact
        Line::Boot2400NoFlow => BaudTiming { clk_hz: CLK_HZ_LOW, csr: CSR_DIV_192, rxstale: 1 },
        // 7,372,800 / (16 * 4) = 115,200 baud exact
        Line::Init115200NoFlow | Line::Init115200Flow => {
            BaudTiming { clk_hz: CLK_HZ_LOW, csr: CSR_DIV_4, rxstale: 6 }
        }
        // 51,200,000 / (16 * 1) = 3,200,000 baud exact
        Line::Run3200000Flow => BaudTiming { clk_hz: CLK_HZ_3M2, csr: CSR_DIV_1, rxstale: 31 },
    }
}

/// Encode `UART_IPR` stale timeout for UARTDM (`msm_serial.c` lines 1150-1161).
pub const fn encode_dm_ipr(rxstale: u32) -> u32 {
    (UART_IPR_STALE_LSB & rxstale) | (UART_DM_IPR_STALE_TIMEOUT_MSB & (rxstale << 2))
}

/// Encode `UART_MR1` auto-RFR watermark and flow-control bits (`msm_serial.c` lines 1220-1229, 1331-1337).
pub const fn encode_dm_mr1(fifo_bytes: usize, flow: bool) -> u32 {
    let rfr_level = if fifo_bytes > 12 {
        (fifo_bytes - 12) as u32
    } else {
        fifo_bytes as u32
    };
    let mut mr1 = (UART_MR1_AUTO_RFR_LEVEL0 & rfr_level)
        | (UART_DM_MR1_AUTO_RFR_LEVEL1 & (rfr_level << 2));
    if flow {
        mr1 |= UART_MR1_CTS_CTL | UART_MR1_RX_RDY_CTL;
    }
    mr1
}

/// Qualcomm UARTDM v1.4 PIO controller implementing [`qca_bt::port::Port`].
pub struct UartDm<R: UartDmRegs> {
    regs: R,
    line: Option<Line>,
    rx_ring: [u8; RX_RING_CAP],
    rx_head: usize,
    rx_len: usize,
    /// Bytes already read as full 4-byte words since the last stale/DMRX reset
    /// (matches `msm_port->old_snap_state` in `msm_serial.c`).
    rx_snap_consumed: u32,
    /// Remaining valid bytes to drain from a latched stale snapshot before re-arming `DMRX`.
    rx_stale_pending: u32,
    /// True once at least one `NCF_TX` transfer has been started since TX reset.
    tx_started: bool,
    stats: UartDmStats,
}

impl<R: UartDmRegs> UartDm<R> {
    /// Creates a new driver instance without touching hardware yet.
    /// Call [`UartDm::set_line`] (or let `qca_bt::startup::Startup` call it) before I/O.
    pub fn new(regs: R) -> Self {
        Self {
            regs,
            line: None,
            rx_ring: [0; RX_RING_CAP],
            rx_head: 0,
            rx_len: 0,
            rx_snap_consumed: 0,
            rx_stale_pending: 0,
            tx_started: false,
            stats: UartDmStats::default(),
        }
    }

    pub fn regs(&self) -> &R {
        &self.regs
    }

    pub fn regs_mut(&mut self) -> &mut R {
        &mut self.regs
    }

    pub fn into_inner(self) -> R {
        self.regs
    }

    pub fn current_line(&self) -> Option<Line> {
        self.line
    }

    pub fn stats(&self) -> UartDmStats {
        self.stats
    }

    /// Quiesce the UART cleanly before daemon shutdown or handoff: mask interrupts,
    /// disable BAM/DMA, deassert RFR/RTS, disable TX/RX, and reset FIFOs.
    pub fn quiesce(&mut self) {
        self.regs.write32(UART_IMR, 0);
        self.regs.write32(UART_DM_DMEN, 0);
        let mr1 = encode_dm_mr1(UART_DM_FIFO_BYTES, false);
        self.regs.write32(UART_MR1, mr1);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_RFR);
        self.regs.write32(UART_CR, UART_CR_TX_DISABLE | UART_CR_RX_DISABLE);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_RX);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_TX);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_ERR);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_STALE_INT);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_TX_READY);
        self.clear_rx_buf();
        self.tx_started = false;
        self.line = None;
    }

    fn clear_rx_buf(&mut self) {
        self.rx_head = 0;
        self.rx_len = 0;
        self.rx_snap_consumed = 0;
        self.rx_stale_pending = 0;
    }

    fn rx_room(&self) -> usize {
        RX_RING_CAP - self.rx_len
    }

    fn rx_push_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.rx_len < RX_RING_CAP {
                let idx = (self.rx_head + self.rx_len) % RX_RING_CAP;
                self.rx_ring[idx] = b;
                self.rx_len += 1;
            }
        }
    }

    fn rx_pop_into(&mut self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.rx_len);
        for dst in out.iter_mut().take(n) {
            *dst = self.rx_ring[self.rx_head];
            self.rx_head = (self.rx_head + 1) % RX_RING_CAP;
        }
        self.rx_len -= n;
        if self.rx_len == 0 {
            self.rx_head = 0;
        }
        n
    }

    fn rearm_rx_dmrx(&mut self) {
        self.rx_snap_consumed = 0;
        self.rx_stale_pending = 0;
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_STALE_INT);
        self.regs.write32(UART_DM_DMRX, UART_DM_DMRX_MAX);
        self.regs.write32(UART_CR, UART_CR_CMD_STALE_EVENT_ENABLE);
    }

    /// Apply only flow-control (`MR1` + `CMD_RESET_RFR`) without disturbing FIFOs or baud clock.
    fn apply_flow(&mut self, flow: bool) {
        let mr1 = encode_dm_mr1(UART_DM_FIFO_BYTES, flow);
        self.regs.write32(UART_MR1, mr1);
        if !flow {
            self.regs.write32(UART_CR, UART_CR_CMD_RESET_RFR);
        }
    }

    /// Full UARTDM v1.4 reconfiguration on initial setup or baud rate change (`msm_set_baud_rate`
    /// + `msm_set_termios` + `msm_reset` in `msm_serial.c`).
    fn configure_line(&mut self, line: Line) {
        let same_baud = self.line.is_some_and(|prev| prev.baud() == line.baud());
        self.stats.line_changes = self.stats.line_changes.saturating_add(1);
        if same_baud {
            self.apply_flow(line.flow());
            self.line = Some(line);
            return;
        }

        let timing = line_timing(line);
        self.regs.write32(UART_IMR, 0);
        self.regs.set_baud_clock(timing.clk_hz);
        self.regs.write32(UART_CSR, timing.csr);
        self.regs.write32(UART_IPR, encode_dm_ipr(timing.rxstale));

        // Watermarks: RX at 3/4 of FIFO (in 32-bit words or bytes per msm_serial.c), TX = 10.
        self.regs.write32(UART_RFWR, ((UART_DM_FIFO_BYTES * 3) / 4) as u32);
        self.regs.write32(UART_TFWR, 10);

        self.regs.write32(UART_CR, UART_CR_CMD_PROTECTION_EN);

        // Reset RX, TX, errors, break, CTS, RFR and disable DMA/single-char modes.
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_RX);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_TX);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_ERR);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_BREAK_INT);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_CTS);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_RFR);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_TX_READY);
        self.regs.write32(UART_DM_DMEN, 0);

        // 8N1 framing and flow control.
        self.regs.write32(UART_MR2, UART_MR2_8N1);
        self.apply_flow(line.flow());

        // Enable TX and RX and arm RX DMRX + stale detection.
        self.regs.write32(UART_CR, UART_CR_TX_ENABLE | UART_CR_RX_ENABLE);
        self.clear_rx_buf();
        self.rearm_rx_dmrx();
        self.tx_started = false;
        self.line = Some(line);
    }

    /// True if the TX engine is ready to accept a new `UART_DM_N0_CHARS_FOR_TX` transfer.
    fn tx_ready_for_new_transfer(&mut self) -> bool {
        if !self.tx_started {
            return true;
        }
        let sr = self.regs.read32(UART_SR);
        if (sr & UART_SR_TX_EMPTY) != 0 {
            return true;
        }
        let isr = self.regs.read32(UART_ISR);
        (isr & UART_ISR_TX_READY) != 0
    }

    /// Pull available bytes from UARTDM v1.4 RX FIFO into `self.rx_ring`.
    ///
    /// Never issues `CMD_FORCE_STALE` during normal streaming RX: at 3.2 Mbps a forced stale
    /// races with incoming bytes completing a 4-byte packing word and corrupts `RX_TOTAL_SNAP`,
    /// silently dropping bytes mid-packet. Instead we follow Linux `msm_serial.c`
    /// (`msm_handle_rx_dm`):
    /// - When hardware `UART_ISR_RXSTALE` is latched, `UART_DM_RX_TOTAL_SNAP` is exact to the
    ///   byte; drain all `snap - rx_snap_consumed` bytes (including any partial final word) and
    ///   re-arm `DMRX`.
    /// - While `UART_ISR_RXSTALE` is NOT set, read at most `fifo_words - 1` complete 4-byte words
    ///   so a partial stale word arriving at the FIFO tail can never be misread as 4 bytes.
    fn drain_rx_hw(&mut self) {
        // Clear overrun if hardware flagged one (out-of-band on MSM UARTDM).
        if (self.regs.read32(UART_SR) & UART_SR_OVERRUN) != 0 {
            self.stats.rx_overruns = self.stats.rx_overruns.saturating_add(1);
            self.regs.write32(UART_CR, UART_CR_CMD_RESET_ERR);
        }

        // 1. Continue draining an already-latched stale snapshot if one is pending.
        if self.rx_stale_pending > 0 {
            self.drain_stale_pending();
            return;
        }

        // 2. Check if a hardware stale event has already fired (`ISR & RXSTALE`).
        if (self.regs.read32(UART_ISR) & UART_ISR_RXSTALE) != 0 {
            let snap = self.regs.read32(UART_DM_RX_TOTAL_SNAP);
            self.rx_stale_pending = snap.saturating_sub(self.rx_snap_consumed);
            self.rx_snap_consumed = 0;
            self.stats.stale_events = self.stats.stale_events.saturating_add(1);
            self.drain_stale_pending();
            return;
        }

        // 3. No stale event yet: drain only guaranteed-complete 4-byte words (`fifo_words - 1`).
        //    The trailing word (or 1..3 bytes in the packing buffer) is flushed atomically by
        //    the hardware RXSTALE timer (~10 us at 3.2 Mbps, ~52 us at 115200 baud).
        let rxfs = self.regs.read32(UART_DM_RXFS);
        let fifo_words = (rxfs & UART_DM_RXFS_FIFO_MASK) as usize;
        let safe_words = fifo_words.saturating_sub(1);
        for _ in 0..safe_words {
            if self.rx_room() < 4 {
                break;
            }
            if (self.regs.read32(UART_SR) & UART_SR_RX_READY) == 0 {
                break;
            }
            let word = self.regs.read32(UART_DM_RF);
            let bytes = word.to_le_bytes();
            self.rx_push_bytes(&bytes);
            self.rx_snap_consumed = self.rx_snap_consumed.saturating_add(4);
            self.stats.rx_bytes = self.stats.rx_bytes.saturating_add(4);
        }
    }

    fn drain_stale_pending(&mut self) {
        while self.rx_stale_pending > 0 {
            let want = (self.rx_stale_pending as usize).min(4);
            if self.rx_room() < want {
                return;
            }
            if (self.regs.read32(UART_SR) & UART_SR_RX_READY) == 0 {
                // Hardware FIFO empty even though snap said more: re-arm to avoid wedging RX.
                self.rx_stale_pending = 0;
                break;
            }
            let word = self.regs.read32(UART_DM_RF);
            let bytes = word.to_le_bytes();
            self.rx_push_bytes(&bytes[..want]);
            self.rx_stale_pending -= want as u32;
            self.stats.rx_bytes = self.stats.rx_bytes.saturating_add(want as u64);
        }
        if self.rx_stale_pending == 0 {
            self.rearm_rx_dmrx();
        }
    }
}

impl<R: UartDmRegs> Port for UartDm<R> {
    type Error = UartDmError;

    fn send(&mut self, bytes: &[u8]) -> Result<usize, Self::Error> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if !self.tx_ready_for_new_transfer() {
            return Ok(0);
        }

        let count = bytes.len().min(UART_DM_FIFO_BYTES);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_TX_READY);
        self.regs.write32(UART_DM_N0_CHARS_FOR_TX, count as u32);
        // Read-back barrier matching `msm_reset_dm_count` (`msm_serial.c` line 448).
        let _ = self.regs.read32(UART_DM_N0_CHARS_FOR_TX);
        self.tx_started = true;

        let mut sent = 0usize;
        while sent < count {
            let mut ready = false;
            for _ in 0..TX_WORD_SPIN_LIMIT {
                if (self.regs.read32(UART_SR) & UART_SR_TX_READY) != 0 {
                    ready = true;
                    break;
                }
                core::hint::spin_loop();
            }
            if !ready {
                return Err(UartDmError::TxFifoTimeout);
            }
            let n = (count - sent).min(4);
            let mut buf = [0u8; 4];
            buf[..n].copy_from_slice(&bytes[sent..sent + n]);
            self.regs.write32(UART_DM_TF, u32::from_le_bytes(buf));
            sent += n;
        }
        self.stats.tx_bytes = self.stats.tx_bytes.saturating_add(count as u64);
        Ok(count)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.drain_rx_hw();
        Ok(self.rx_pop_into(buf))
    }

    fn set_line(&mut self, line: Line) -> Result<(), Self::Error> {
        self.configure_line(line);
        Ok(())
    }

    fn tx_empty(&mut self) -> Result<bool, Self::Error> {
        Ok((self.regs.read32(UART_SR) & UART_SR_TX_EMPTY) != 0)
    }

    fn flush_tx(&mut self) -> Result<(), Self::Error> {
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_TX);
        self.regs.write32(UART_CR, UART_CR_TX_ENABLE);
        self.regs.write32(UART_CR, UART_CR_CMD_RESET_TX_READY);
        self.tx_started = false;
        Ok(())
    }

    fn now_ms(&mut self) -> u64 {
        self.regs.now_ms()
    }

    fn now_us(&mut self) -> u64 {
        self.regs.now_us()
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;

    use super::*;
    use alloc::collections::VecDeque;
    use alloc::vec;
    use alloc::vec::Vec;
    use qca_bt::h4::PacketType;
    use qca_bt::link::Link;

    /// High-fidelity UARTDM v1.4 hardware model for host unit tests:
    /// models 32-bit packed TX/RX FIFOs, 4-byte RX packing buffer (`RXFS[9:7]`),
    /// `NCF_TX`, `DMRX`, `RX_TOTAL_SNAP`, `FORCE_STALE` & natural `RXSTALE`,
    /// `TX_EMPTY`/`TX_READY`, `MR1` flow control, `CSR` and clock switches.
    struct FakeUartDm {
        mr1: u32,
        mr2: u32,
        csr: u32,
        imr: u32,
        ipr: u32,
        tfwr: u32,
        rfwr: u32,
        dmen: u32,
        dmrx: u32,
        ncf_tx: u32,
        ncf_tx_rem: usize,
        clk_hz: u32,
        clock_history: Vec<u32>,
        rfr_reset_count: u32,
        tx_busy_polls: u32,
        tx_wire: Vec<u8>,
        tx_ready_flag: bool,
        rx_fifo: VecDeque<u32>,
        rx_packing: Vec<u8>,
        rx_total_since_dmrx: u32,
        rx_total_snap: u32,
        rx_stale: bool,
        rx_overrun: bool,
        now_us: u64,
    }

    impl FakeUartDm {
        fn new() -> Self {
            Self {
                mr1: 0,
                mr2: 0,
                csr: 0,
                imr: 0,
                ipr: 0,
                tfwr: 0,
                rfwr: 0,
                dmen: 0,
                dmrx: 0,
                ncf_tx: 0,
                ncf_tx_rem: 0,
                clk_hz: 0,
                clock_history: Vec::new(),
                rfr_reset_count: 0,
                tx_busy_polls: 0,
                tx_wire: Vec::new(),
                tx_ready_flag: false,
                rx_fifo: VecDeque::new(),
                rx_packing: Vec::new(),
                rx_total_since_dmrx: 0,
                rx_total_snap: 0,
                rx_stale: false,
                rx_overrun: false,
                now_us: 0,
            }
        }

        /// Feed bytes arriving from the WCN3990 over the wire.
        /// Complete 4-byte groups move into `rx_fifo`; trailing 1..3 bytes stay in `rx_packing`.
        fn feed_rx(&mut self, bytes: &[u8]) {
            for &b in bytes {
                self.rx_packing.push(b);
                self.rx_total_since_dmrx += 1;
                if self.rx_packing.len() == 4 {
                    let w = u32::from_le_bytes([
                        self.rx_packing[0],
                        self.rx_packing[1],
                        self.rx_packing[2],
                        self.rx_packing[3],
                    ]);
                    self.rx_fifo.push_back(w);
                    self.rx_packing.clear();
                }
            }
        }

        /// Simulate a hardware RX stale timeout flushing the packing buffer and latching `RX_TOTAL_SNAP`.
        fn trigger_stale(&mut self) {
            if !self.rx_packing.is_empty() {
                let mut buf = [0xAAu8; 4]; // non-zero padding to verify driver ignores padding bytes
                buf[..self.rx_packing.len()].copy_from_slice(&self.rx_packing);
                self.rx_fifo.push_back(u32::from_le_bytes(buf));
                self.rx_packing.clear();
            }
            self.rx_total_snap = self.rx_total_since_dmrx;
            self.rx_stale = true;
        }
    }

    impl UartDmRegs for FakeUartDm {
        fn read32(&mut self, off: u64) -> u32 {
            match off {
                UART_MR1 => self.mr1,
                UART_MR2 => self.mr2,
                UART_SR => {
                    let mut sr = 0u32;
                    if !self.rx_fifo.is_empty() {
                        sr |= UART_SR_RX_READY;
                    }
                    if self.rx_overrun {
                        sr |= UART_SR_OVERRUN;
                    }
                    if self.tx_busy_polls > 0 {
                        self.tx_busy_polls -= 1;
                    } else {
                        sr |= UART_SR_TX_READY;
                        if self.ncf_tx_rem == 0 {
                            sr |= UART_SR_TX_EMPTY;
                        }
                    }
                    sr
                }
                UART_ISR => {
                    let mut isr = 0u32;
                    if self.rx_stale {
                        isr |= UART_ISR_RXSTALE;
                    }
                    if self.tx_ready_flag && self.tx_busy_polls == 0 {
                        isr |= UART_ISR_TX_READY;
                    }
                    isr
                }
                UART_DM_RX_TOTAL_SNAP => self.rx_total_snap,
                UART_DM_N0_CHARS_FOR_TX => self.ncf_tx,
                UART_DM_RXFS => {
                    ((self.rx_packing.len() as u32 & UART_DM_RXFS_BUF_MASK)
                        << UART_DM_RXFS_BUF_SHIFT)
                        | (self.rx_fifo.len() as u32 & 0x7F)
                }
                UART_DM_RF => self.rx_fifo.pop_front().unwrap_or(0),
                _ => 0,
            }
        }

        fn write32(&mut self, off: u64, val: u32) {
            match off {
                UART_MR1 => self.mr1 = val,
                UART_MR2 => self.mr2 = val,
                UART_CSR => self.csr = val,
                UART_IMR => self.imr = val,
                UART_IPR => self.ipr = val,
                UART_TFWR => self.tfwr = val,
                UART_RFWR => self.rfwr = val,
                UART_DM_DMEN => self.dmen = val,
                UART_DM_DMRX => {
                    self.dmrx = val;
                    self.rx_total_since_dmrx = 0;
                    self.rx_total_snap = 0;
                }
                UART_DM_N0_CHARS_FOR_TX => {
                    self.ncf_tx = val;
                    self.ncf_tx_rem = val as usize;
                    self.tx_ready_flag = false;
                }
                UART_DM_TF => {
                    let n = self.ncf_tx_rem.min(4);
                    let bytes = val.to_le_bytes();
                    self.tx_wire.extend_from_slice(&bytes[..n]);
                    self.ncf_tx_rem -= n;
                    if self.ncf_tx_rem == 0 {
                        self.tx_ready_flag = true;
                    }
                }
                UART_CR => {
                    if val == UART_CR_CMD_RESET_RX {
                        self.rx_fifo.clear();
                        self.rx_packing.clear();
                        self.rx_total_since_dmrx = 0;
                        self.rx_total_snap = 0;
                        self.rx_stale = false;
                    } else if val == UART_CR_CMD_RESET_TX {
                        self.ncf_tx = 0;
                        self.ncf_tx_rem = 0;
                    } else if val == UART_CR_CMD_RESET_ERR {
                        self.rx_overrun = false;
                    } else if val == UART_CR_CMD_RESET_RFR {
                        self.rfr_reset_count += 1;
                    } else if val == UART_CR_CMD_RESET_TX_READY {
                        self.tx_ready_flag = false;
                    } else if val == UART_CR_CMD_RESET_STALE_INT {
                        self.rx_stale = false;
                    } else if val == UART_CR_CMD_FORCE_STALE {
                        self.trigger_stale();
                    }
                }
                _ => {}
            }
        }

        fn set_baud_clock(&mut self, hz: u32) {
            self.clk_hz = hz;
            self.clock_history.push(hz);
        }

        fn now_ms(&self) -> u64 {
            self.now_us / 1_000
        }

        fn now_us(&self) -> u64 {
            self.now_us
        }
    }

    #[test]
    fn tx_and_rx_packing_for_lengths_1_to_16() {
        let mut uart = UartDm::new(FakeUartDm::new());
        uart.set_line(Line::Run3200000Flow).unwrap();

        for len in 1..=16usize {
            let payload: Vec<u8> = (0..len).map(|i| (0x10 + len as u8).wrapping_add(i as u8)).collect();

            // TX packing
            uart.regs_mut().tx_wire.clear();
            let sent = uart.send(&payload).unwrap();
            assert_eq!(sent, len, "TX len {len}");
            assert_eq!(uart.regs().tx_wire, payload, "TX wire mismatch for len {len}");
            assert_eq!(uart.regs().ncf_tx, len as u32);
            assert!(uart.tx_empty().unwrap());

            // RX unpacking via hardware RXSTALE interrupt flag (bulk read)
            uart.regs_mut().feed_rx(&payload);
            uart.regs_mut().trigger_stale();
            let mut got = vec![0u8; 32];
            let n = uart.recv(&mut got).unwrap();
            assert_eq!(n, len, "RX hw-stale len {len}");
            assert_eq!(&got[..n], &payload[..], "RX mismatch for len {len}");
            assert_eq!(uart.recv(&mut got).unwrap(), 0);

            // RX unpacking via hardware RXSTALE interrupt flag (3-byte chunked reads)
            uart.regs_mut().feed_rx(&payload);
            uart.regs_mut().trigger_stale();
            let mut got2 = Vec::new();
            // Read with small 3-byte chunks to verify internal ring preserves leftover bytes
            let mut tmp = [0u8; 3];
            loop {
                let k = uart.recv(&mut tmp).unwrap();
                if k == 0 {
                    break;
                }
                got2.extend_from_slice(&tmp[..k]);
            }
            assert_eq!(got2, payload, "RX hw-stale chunked mismatch for len {len}");
        }
    }

    #[test]
    fn rx_streaming_partial_packing_never_drops_bytes() {
        // Reproduces the live 3.2 Mbps AirPods H4 ACL packet arrival where polling occurs
        // mid-packet with 2 bytes in the packing buffer before the next 2 bytes complete the word.
        let mut uart = UartDm::new(FakeUartDm::new());
        uart.set_line(Line::Run3200000Flow).unwrap();

        let part1 = [0x02, 0x02, 0x20, 0x14, 0x00, 0x10, 0x00, 0x41, 0x00, 0x39];
        let part2 = [0xEF, 0x19, b'A', b'T', b'+', b'B', b'R', b'S', b'F', b'=', b'6', b'6', b'7', b'\r', 0x55];
        uart.regs_mut().feed_rx(&part1);
        let mut got = Vec::new();
        let mut buf = [0u8; 32];
        let n1 = uart.recv(&mut buf).unwrap();
        got.extend_from_slice(&buf[..n1]);

        uart.regs_mut().feed_rx(&part2);
        uart.regs_mut().trigger_stale();
        loop {
            let k = uart.recv(&mut buf).unwrap();
            if k == 0 {
                break;
            }
            got.extend_from_slice(&buf[..k]);
        }
        let mut expected = part1.to_vec();
        expected.extend_from_slice(&part2);
        assert_eq!(got, expected);
        assert_eq!(uart.stats().forced_stales, 0);
    }

    #[test]
    fn rx_mixed_full_words_then_hw_stale_snapshot_accounting() {
        // First 8 bytes arrive (2 full FIFO words -> driver drains 1 safe word = 4 bytes), then
        // 3 more bytes arrive and hardware fires RXSTALE with RX_TOTAL_SNAP = 11. Driver must
        // return all remaining 7 bytes cleanly without duplicating or dropping any!
        let mut uart = UartDm::new(FakeUartDm::new());
        uart.set_line(Line::Init115200Flow).unwrap();

        uart.regs_mut().feed_rx(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let mut buf = [0u8; 16];
        let mut got = Vec::new();
        let n1 = uart.recv(&mut buf).unwrap();
        got.extend_from_slice(&buf[..n1]);
        assert_eq!(got, &[1, 2, 3, 4]);

        uart.regs_mut().feed_rx(&[9, 10, 11]);
        uart.regs_mut().trigger_stale();
        assert_eq!(uart.regs().rx_total_snap, 11);

        let n2 = uart.recv(&mut buf).unwrap();
        got.extend_from_slice(&buf[..n2]);
        assert_eq!(got, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
        assert_eq!(uart.recv(&mut buf).unwrap(), 0);
    }

    #[test]
    fn line_switches_baud_clocks_csr_and_flow_control() {
        let mut uart = UartDm::new(FakeUartDm::new());

        // 2400 NoFlow
        uart.set_line(Line::Boot2400NoFlow).unwrap();
        assert_eq!(uart.regs().clk_hz, CLK_HZ_LOW);
        assert_eq!(uart.regs().csr, CSR_DIV_192);
        assert_eq!(uart.regs().mr1 & (UART_MR1_CTS_CTL | UART_MR1_RX_RDY_CTL), 0);
        assert_eq!(uart.regs().mr2, UART_MR2_8N1);
        assert_eq!(uart.regs().dmen, 0);
        assert!(uart.regs().rfr_reset_count >= 1);

        // 115200 NoFlow
        uart.set_line(Line::Init115200NoFlow).unwrap();
        assert_eq!(uart.regs().clk_hz, CLK_HZ_LOW);
        assert_eq!(uart.regs().csr, CSR_DIV_4);
        assert_eq!(uart.regs().mr1 & (UART_MR1_CTS_CTL | UART_MR1_RX_RDY_CTL), 0);

        // 115200 Flow (same baud -> must NOT reset FIFO or reprogram clock!)
        let clk_calls_before = uart.regs().clock_history.len();
        uart.regs_mut().feed_rx(&[0x04, 0x0E, 0x04, 0x01]);
        uart.set_line(Line::Init115200Flow).unwrap();
        assert_eq!(uart.regs().clock_history.len(), clk_calls_before);
        assert_eq!(
            uart.regs().mr1 & (UART_MR1_CTS_CTL | UART_MR1_RX_RDY_CTL),
            UART_MR1_CTS_CTL | UART_MR1_RX_RDY_CTL
        );
        // Bytes received before the same-baud flow toggle are preserved
        uart.regs_mut().trigger_stale();
        let mut kept = [0u8; 4];
        assert_eq!(uart.recv(&mut kept).unwrap(), 4);
        assert_eq!(kept, [0x04, 0x0E, 0x04, 0x01]);

        // 3.2 Mbaud Flow
        uart.set_line(Line::Run3200000Flow).unwrap();
        assert_eq!(uart.regs().clk_hz, CLK_HZ_3M2);
        assert_eq!(uart.regs().csr, CSR_DIV_1);
        assert_eq!(
            uart.regs().mr1 & (UART_MR1_CTS_CTL | UART_MR1_RX_RDY_CTL),
            UART_MR1_CTS_CTL | UART_MR1_RX_RDY_CTL
        );
    }

    #[test]
    fn tx_returns_zero_while_previous_transfer_in_flight() {
        let mut uart = UartDm::new(FakeUartDm::new());
        uart.set_line(Line::Run3200000Flow).unwrap();
        assert_eq!(uart.send(&[0x01, 0x03, 0x0C, 0x00]).unwrap(), 4);
        // Simulate hardware still shifting out previous transfer
        uart.regs_mut().tx_busy_polls = 2;
        assert_eq!(uart.send(&[0xFC]).unwrap(), 0);
        // Once idle again, next send succeeds
        uart.regs_mut().tx_busy_polls = 0;
        assert_eq!(uart.send(&[0xFC]).unwrap(), 1);
        assert_eq!(uart.regs().tx_wire, [0x01, 0x03, 0x0C, 0x00, 0xFC]);
    }

    #[test]
    fn qca_bt_link_h4_command_and_event_over_uartdm() {
        let mut uart = UartDm::new(FakeUartDm::new());
        uart.set_line(Line::Run3200000Flow).unwrap();
        let mut link = Link::new(uart);

        // Send HCI_Reset command through qca_bt::Link -> UartDm
        link.send_command(0x0C03, &[]).unwrap();
        assert_eq!(link.port().regs().tx_wire, [0x01, 0x03, 0x0C, 0x00]);

        // Inject Command Complete for HCI_Reset (7 bytes -> 1 full word + 3 packing bytes!)
        link.port()
            .regs_mut()
            .feed_rx(&[0x04, 0x0E, 0x04, 0x01, 0x03, 0x0C, 0x00]);
        link.port().regs_mut().trigger_stale();
        let pkt = link.recv().unwrap().expect("expected HCI event");
        assert_eq!(pkt.0, PacketType::Event);
        assert_eq!(pkt.1, [0x0E, 0x04, 0x01, 0x03, 0x0C, 0x00]);
    }

    #[test]
    fn rcg2_clock_math_matches_sdm429w_table() {
        let low = blsp2_uart2_rcg2(CLK_HZ_LOW).unwrap();
        assert_eq!(low.cfg_rcgr, 0x2101);
        assert_eq!(low.m, 144);
        assert_eq!(low.n, 0xC386);
        assert_eq!(low.d, 0xC2F6);

        let fast = blsp2_uart2_rcg2(CLK_HZ_3M2).unwrap();
        assert_eq!(fast.cfg_rcgr, 0x2101);
        assert_eq!(fast.m, 8);
        assert_eq!(fast.n, 0xFF8A);
        assert_eq!(fast.d, 0xFF82);
    }
}
