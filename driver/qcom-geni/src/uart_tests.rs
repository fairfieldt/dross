use super::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    vec,
    vec::Vec,
};

/// A GENI UART modelled from geni-se.h and qcom_geni_serial.c: FIFOs of
/// 32-bit words, main TX and secondary RX commands, latched IRQ status, a
/// level TX watermark, stale flush of a partial RX word, CTS/RTS and loopback.
/// One `pause` is one time step: up to `step_words` words move each way.
///
/// RTS (the engine's RFR output): manual when SE_UART_MANUAL_RFR bit 31 is
/// set; otherwise ready only while a read started with UART_PARAM_RFR_OPEN
/// runs and the RX FIFO is below the RFR watermark. A read started with
/// parameter 0 never makes it ready: what bt-stage3-5 measured on the phone
/// (RTS pin high in every sample, manual RFR 0, read started with 0). The
/// watermark part is this fake's reading of geni_se_init's RFR watermark,
/// unconfirmed on hardware.
struct Fake {
    registers: BTreeMap<u32, u32>,
    writes: Vec<(u32, u32)>,
    pauses: u32,
    tx_depth: usize,
    rx_depth: usize,
    tx_fifo: VecDeque<u32>,
    tx_active: bool,
    tx_left: usize,
    rx_active: bool,
    /// The running read was started with UART_PARAM_RFR_OPEN.
    rx_rfr_open: bool,
    wire: Vec<u8>,
    incoming: VecDeque<u8>,
    rx_fifo: VecDeque<(u32, usize)>,
    partial: Vec<u8>,
    cts_ready: bool,
    peer_ignores_rts: bool,
    step_words: usize,
    cancel_ack: bool,
    abort_ack: bool,
    /// Under internal loopback CTS never reads ready: the phone's bt-stage3-1
    /// transmitter that never finished (its cause is not known).
    loop_cts_stuck: bool,
    /// The far end of the wire, called after each step.
    peer: Option<Box<dyn FnMut(&mut Fake)>>,
}
impl Fake {
    fn ready(depth: usize) -> Self {
        Self {
            registers: BTreeMap::from([
                (reg::FW_REVISION, 2 << 8 | 0x71),
                (reg::TX_PARAMETERS, 32 << 24 | (depth as u32) << 16),
                (reg::RX_PARAMETERS, 32 << 24 | (depth as u32) << 16),
            ]),
            writes: Vec::new(),
            pauses: 0,
            tx_depth: depth,
            rx_depth: depth,
            tx_fifo: VecDeque::new(),
            tx_active: false,
            tx_left: 0,
            rx_active: false,
            rx_rfr_open: false,
            wire: Vec::new(),
            incoming: VecDeque::new(),
            rx_fifo: VecDeque::new(),
            partial: Vec::new(),
            cts_ready: true,
            peer_ignores_rts: false,
            step_words: 1,
            cancel_ack: true,
            abort_ack: true,
            loop_cts_stuck: false,
            peer: None,
        }
    }
    fn get(&self, o: u32) -> u32 {
        *self.registers.get(&o).unwrap_or(&0)
    }
    fn raise(&mut self, o: u32, bits: u32) {
        let v = self.get(o) | bits;
        self.registers.insert(o, v);
    }
    fn loopback(&self) -> bool {
        self.get(reg::LOOPBACK) == LOOPBACK_ALL
    }
    /// The engine's RTS output: manual, or automatic while an RFR_OPEN read
    /// runs and the RX FIFO is below the RFR watermark.
    fn rts_ready(&self) -> bool {
        let manual = self.get(reg::MANUAL_RFR);
        if manual & 1 << 31 != 0 {
            manual & 2 == 0
        } else {
            self.rx_active && self.rx_rfr_open && self.rx_fifo.len() < self.get(reg::RX_RFR) as usize
        }
    }
    fn cts_ready(&self) -> bool {
        if self.loopback() { !self.loop_cts_stuck && self.rts_ready() } else { self.cts_ready }
    }
    /// The TX watermark is level-triggered and latched.
    fn update(&mut self) {
        let wm = self.get(reg::TX_WATERMARK) as usize;
        if self.tx_active && wm != 0 && self.tx_fifo.len() <= wm {
            self.raise(reg::IRQ_STATUS, 1 << 30);
        }
        if self.rx_fifo.len() >= self.get(reg::RX_WATERMARK).max(1) as usize {
            self.raise(reg::S_IRQ_STATUS, 1 << 26);
        }
    }
    fn step(&mut self) {
        let honour_cts = self.get(reg::TX_TRANS_CFG) & 2 == 0;
        for _ in 0..self.step_words {
            if !self.tx_active || self.tx_fifo.is_empty() || (honour_cts && !self.cts_ready()) {
                break;
            }
            let word = self.tx_fifo.pop_front().unwrap().to_le_bytes();
            let n = self.tx_left.min(4);
            if self.loopback() {
                self.incoming.extend(&word[..n]);
            } else {
                self.wire.extend(&word[..n]);
            }
            self.tx_left -= n;
            if self.tx_left == 0 {
                self.tx_active = false;
                self.raise(reg::IRQ_STATUS, 1);
            }
        }
        let mut moved = 0;
        while self.rx_active && moved < 4 * self.step_words {
            if self.incoming.is_empty() || !(self.peer_ignores_rts || self.rts_ready()) {
                break;
            }
            self.partial.push(self.incoming.pop_front().unwrap());
            moved += 1;
            if self.partial.len() == 4 {
                self.push_word();
            }
        }
        // One quiet step stands in for the stale timeout.
        if self.rx_active && moved == 0 && !self.partial.is_empty() {
            self.push_word();
            self.raise(reg::S_IRQ_STATUS, 1 << 27);
        }
        self.update();
        if let Some(mut peer) = self.peer.take() {
            peer(self);
            self.peer = Some(peer);
        }
    }
    fn push_word(&mut self) {
        let mut word = [0; 4];
        let n = self.partial.len();
        word[..n].copy_from_slice(&self.partial);
        self.partial.clear();
        if self.rx_fifo.len() == self.rx_depth {
            self.raise(reg::S_IRQ_STATUS, 1 << 25);
        } else {
            self.rx_fifo.push_back((u32::from_le_bytes(word), n));
        }
    }
}
#[derive(Clone)]
struct Io(Rc<RefCell<Fake>>);
impl Registers for Io {
    fn read32(&self, o: u32) -> Result<u32> {
        let mut f = self.0.borrow_mut();
        Ok(match o {
            reg::STATUS => f.tx_active as u32 | (f.rx_active as u32) << 12,
            reg::TX_STATUS => f.tx_fifo.len() as u32,
            reg::RX_STATUS => match f.rx_fifo.back() {
                None => 0,
                Some(&(_, n)) => f.rx_fifo.len() as u32 | if n < 4 { 1 << 31 | (n as u32) << 28 } else { 0 },
            },
            reg::RX_FIFO => f.rx_fifo.pop_front().ok_or(Error::Incomplete)?.0,
            reg::IOS => (!f.cts_ready as u32) << 1 | 1,
            _ => f.get(o),
        })
    }
    fn write32(&mut self, o: u32, v: u32) -> Result<()> {
        let mut f = self.0.borrow_mut();
        f.writes.push((o, v));
        match o {
            reg::IRQ_CLEAR | reg::S_IRQ_CLEAR => {
                let status = if o == reg::IRQ_CLEAR { reg::IRQ_STATUS } else { reg::S_IRQ_STATUS };
                let old = f.get(status);
                f.registers.insert(status, old & !v);
            }
            reg::COMMAND => {
                assert_eq!(v, 1 << 27);
                // v6.12 qcom_geni_serial.c:669-673: a new command over words a
                // cancel left behind discards them.
                if !f.tx_active {
                    f.tx_fifo.clear();
                }
                f.tx_active = true;
                f.tx_left = f.get(reg::TX_TRANS_LEN) as usize;
            }
            reg::S_COMMAND => {
                // UART_START_READ (opcode 1, bits 31:27); parameter 0 or
                // UART_PARAM_RFR_OPEN; never over a running read.
                assert_eq!(v >> 27, 1, "{v:#x}");
                assert!(v & 0x07ff_ffff == 0 || v & 0x07ff_ffff == PARAM_RFR_OPEN, "{v:#x}");
                assert!(!f.rx_active, "a read started over a running one");
                f.rx_active = true;
                f.rx_rfr_open = v & PARAM_RFR_OPEN != 0;
            }
            reg::TX_FIFO => {
                if f.tx_fifo.len() == f.tx_depth {
                    f.raise(reg::IRQ_STATUS, 1 << 29);
                } else {
                    f.tx_fifo.push_back(v);
                }
            }
            reg::COMMAND_CTRL => {
                if v == 4 && f.cancel_ack {
                    f.tx_active = false;
                    f.raise(reg::IRQ_STATUS, 1 << 4);
                }
                if v == 2 && f.abort_ack {
                    f.tx_active = false;
                    f.raise(reg::IRQ_STATUS, 1 << 5);
                }
            }
            reg::S_COMMAND_CTRL => {
                if v == 4 && f.cancel_ack {
                    f.rx_active = false;
                    f.raise(reg::S_IRQ_STATUS, 1 << 4);
                }
                let aborted = v == 2 && f.abort_ack;
                f.registers.insert(o, if aborted { 0 } else { v });
                if aborted {
                    f.rx_active = false;
                }
            }
            _ => {
                f.registers.insert(o, v);
            }
        }
        f.update();
        Ok(())
    }
    fn now_us(&self) -> u64 {
        self.0.borrow().pauses as u64
    }
    fn pause(&mut self) {
        let mut f = self.0.borrow_mut();
        f.pauses += 1;
        f.step();
    }
}

const SLOW: u32 = 7_372_800;
const FAST: u32 = 102_400_000;

fn port(depth: usize, line: LineState) -> (Port<Io>, Rc<RefCell<Fake>>) {
    let f = Rc::new(RefCell::new(Fake::ready(depth)));
    let mut p = Port::attach(Io(f.clone()), 10).unwrap();
    let hz = if line == LineState::Run3200000Flow { FAST } else { SLOW };
    p.set_line(line, hz, Oversampling::X32, 10).unwrap();
    f.borrow_mut().writes.clear();
    (p, f)
}
fn writes_to(f: &Rc<RefCell<Fake>>, o: u32) -> Vec<u32> {
    f.borrow().writes.iter().filter(|w| w.0 == o).map(|w| w.1).collect()
}
fn receive_all(p: &mut Port<Io>, n: usize, polls: u32) -> Vec<u8> {
    let mut got = Vec::new();
    for _ in 0..1000 {
        if got.len() >= n {
            break;
        }
        let mut buf = [0; 64];
        let k = p.receive(&mut buf, polls).unwrap();
        got.extend(&buf[..k]);
    }
    got
}

#[test]
fn packing_matches_geni_se_config_packing_for_uart_and_i2c() {
    // UART: 8 bits, 4 per word, LSB first (qcom_geni_serial_port_setup).
    assert_eq!(PACKING, [0x0004_380e, 0x000c_3e0e]);
    // The MSB-first vectors i2c.rs writes are the same function's output.
    assert_eq!(packing(8, 4, true), [0xfe | 0x1fe << 10, 0x2fe | 0x3ff << 10]);
}

#[test]
fn inventory_only_reads_and_decodes_every_field() {
    let mut fake = Fake::ready(16);
    for (o, v) in [
        (reg::STATUS, 0),
        (reg::CLOCK, 2 << 4 | 1),
        (reg::S_CLOCK, 2 << 4 | 1),
        (reg::CLK_SELECT, 0xd),
        (reg::DMA_MODE, 0),
    ] {
        fake.registers.insert(o, v);
    }
    fake.cts_ready = false;
    let f = Rc::new(RefCell::new(fake));
    let inv = inventory(&Io(f.clone())).unwrap();
    assert!(f.borrow().writes.is_empty());
    assert_eq!(inv.protocol(), PROTOCOL_UART);
    assert_eq!((inv.tx_depth(), inv.tx_width(), inv.rx_depth(), inv.rx_width()), (16, 32, 16, 32));
    assert_eq!(inv.clock_bank(), 5);
    assert_eq!(inv.m_divider(), (true, 2));
    assert!(inv.rx_high() && inv.cts_high());
    assert!(!inv.main_active() && !inv.secondary_active() && !inv.dma_mode && !inv.fifo_disabled);
    assert_eq!(check_handoff(&inv), Ok(()));
}

#[test]
fn attach_refuses_wrong_protocol_dma_geometry_or_busy_engine_without_writes() {
    for (o, v, error) in [
        (reg::FW_REVISION, 3 << 8, Error::Unsupported),
        (reg::FW_REVISION, 0, Error::Unsupported),
        (reg::IF_DISABLE, 1, Error::Unsupported),
        (reg::DMA_MODE, 1, Error::Unsupported),
        (reg::GSI_EVENTS, 0xf, Error::Unsupported),
        (reg::TX_PARAMETERS, 16 << 24 | 16 << 16, Error::Unsupported),
        (reg::RX_PARAMETERS, 32 << 24 | 2 << 16, Error::Unsupported),
        (reg::TX_PARAMETERS, 32 << 24, Error::Unsupported),
    ] {
        let mut fake = Fake::ready(16);
        fake.registers.insert(o, v);
        let f = Rc::new(RefCell::new(fake));
        assert_eq!(Port::attach(Io(f.clone()), 10).err(), Some(error), "{o:#x}={v:#x}");
        assert!(f.borrow().writes.is_empty());
    }
    let busy: [fn(&mut Fake); 2] = [|f| f.tx_active = true, |f| f.tx_fifo.push_back(1)];
    for busy in busy {
        let mut fake = Fake::ready(16);
        busy(&mut fake);
        let f = Rc::new(RefCell::new(fake));
        assert_eq!(Port::attach(Io(f.clone()), 10).err(), Some(Error::Busy));
        assert!(f.borrow().writes.is_empty());
    }
}

#[test]
fn attach_programs_linux_port_setup_and_starts_the_read() {
    let f = Rc::new(RefCell::new(Fake::ready(16)));
    let p = Port::attach(Io(f.clone()), 10).unwrap();
    let r = |o| f.borrow().get(o);
    assert_eq!(r(reg::RX_STALE_CNT), 160);
    assert_eq!([r(reg::TX_PACK0), r(reg::TX_PACK1)], PACKING);
    assert_eq!([r(reg::RX_PACK0), r(reg::RX_PACK1)], PACKING);
    assert_eq!((r(reg::RX_WATERMARK), r(reg::RX_RFR)), (2, 14));
    assert_eq!(r(reg::SE_IRQ_ENABLE), 0xc);
    assert!(f.borrow().rx_active);
    assert_eq!(p.line(), None);
    // No GCC, DFS bank select, divider, pin or DMA-address register is written.
    for o in [reg::CLK_SELECT, reg::CLOCK, reg::S_CLOCK, reg::DMA_MODE, 0x240, 0xc30, 0xc34, 0xd30, 0xd34] {
        assert!(writes_to(&f, o).is_empty(), "{o:#x}");
    }
    assert!(f.borrow().writes.iter().all(|w| !(0xc00..0xe00).contains(&w.0)), "DMA blocks untouched");
}

#[test]
fn attach_stops_a_read_left_running_and_discards_its_last_words() {
    let mut fake = Fake::ready(16);
    fake.rx_active = true;
    fake.rx_fifo.extend([(0x11, 4), (0x22, 1)]);
    fake.registers.insert(reg::S_IRQ_STATUS, 1 << 27);
    let f = Rc::new(RefCell::new(fake));
    Port::attach(Io(f.clone()), 10).unwrap();
    assert_eq!(writes_to(&f, reg::S_COMMAND_CTRL), [4]);
    assert!(f.borrow().rx_fifo.is_empty());
    assert_eq!(writes_to(&f, reg::S_COMMAND), [1 << 27 | 1 << 7]);
    // A read that ignores both cancel and abort keeps the engine refused.
    let mut fake = Fake::ready(16);
    fake.rx_active = true;
    fake.cancel_ack = false;
    fake.abort_ack = false;
    let f = Rc::new(RefCell::new(fake));
    assert_eq!(Port::attach(Io(f.clone()), 5).err(), Some(Error::Busy));
    assert!(f.borrow().pauses <= 10);
}

#[test]
fn divider_table_for_the_three_rates_at_both_engine_clocks() {
    use Oversampling::*;
    for (hz, baud, os, div) in [
        (SLOW, 2400, X32, 96),
        (SLOW, 115_200, X32, 2),
        (FAST, 3_200_000, X32, 1),
        (SLOW, 2400, X16, 192),
        (SLOW, 115_200, X16, 4),
        (FAST, 3_200_000, X16, 2),
    ] {
        assert_eq!(divider(hz, baud, os), Ok(div), "{hz} {baud} {os:?}");
    }
    // Linux would accept these within 2 % (find_clk_rate_in_tol); not exact.
    for (hz, baud) in [(FAST, 115_200), (FAST, 2400), (SLOW, 3_200_000), (19_200_000, 115_200)] {
        assert_eq!(divider(hz, baud, X32), Err(Error::Unsupported), "{hz} {baud}");
    }
    assert_eq!(divider(SLOW, 0, X32), Err(Error::BadRequest));
    assert_eq!(divider(u32::MAX, 1, X32), Err(Error::Unsupported)); // beyond CLK_DIV_MSK
    assert_eq!(Oversampling::from_wrapper_version(0x1002_0000), X32);
    assert_eq!(Oversampling::from_wrapper_version(0x2004_ffff), X32);
    assert_eq!(Oversampling::from_wrapper_version(QUP_SE_VERSION_2_5), X16);
    let c = line_config(LineState::Run3200000Flow, FAST, X32).unwrap();
    assert_eq!((c.divider, c.clock_cfg), (1, 0x11));
    assert_eq!(line_config(LineState::Boot2400NoFlow, SLOW, X32).unwrap().clock_cfg, 96 << 4 | 1);
    assert_eq!(line_config(LineState::Run3200000Flow, SLOW, X32), Err(Error::Unsupported));
}

#[test]
fn line_states_set_8n1_divider_and_flow_control_bits_as_linux() {
    let f = Rc::new(RefCell::new(Fake::ready(16)));
    // Leftover parity and CTS bits from a previous owner are cleared.
    for (o, v) in
        [(reg::TX_TRANS_CFG, 3 | 0x40), (reg::RX_TRANS_CFG, 8), (reg::TX_PARITY_CFG, 0x11), (reg::RX_PARITY_CFG, 1)]
    {
        f.borrow_mut().registers.insert(o, v);
    }
    let mut p = Port::attach(Io(f.clone()), 10).unwrap();
    for (line, hz, cts_masked, rfr, divider) in [
        (LineState::Boot2400NoFlow, SLOW, true, 1 << 31 | 2, 96),
        (LineState::Init115200NoFlow, SLOW, true, 1 << 31 | 2, 2),
        (LineState::Init115200Flow, SLOW, false, 0, 2),
        (LineState::Run3200000Flow, FAST, false, 0, 1),
    ] {
        f.borrow_mut().writes.clear();
        p.set_line(line, hz, Oversampling::X32, 10).unwrap();
        let r = |o| f.borrow().get(o);
        assert_eq!(r(reg::TX_TRANS_CFG), 0x40 | if cts_masked { 2 } else { 0 }, "{line:?}");
        assert_eq!(r(reg::MANUAL_RFR), rfr);
        assert_eq!((r(reg::RX_TRANS_CFG), r(reg::TX_PARITY_CFG), r(reg::RX_PARITY_CFG)), (0, 0x10, 0));
        assert_eq!((r(reg::TX_WORD_LEN), r(reg::RX_WORD_LEN), r(reg::TX_STOP_BIT_LEN)), (8, 8, 0));
        assert_eq!((r(reg::CLOCK), r(reg::S_CLOCK)), (divider << 4 | 1, divider << 4 | 1));
        assert_eq!(p.line(), Some(line));
        // The read stopped first (cancel), then the line words, manual RFR
        // (hci_ldisc.c:316-319 order: set_termios, then set_rts), and the
        // read started again with RFR_OPEN, its RX enables back on.
        let w = &f.borrow().writes;
        let at = |o: u32, v: Option<u32>| w.iter().position(|x| x.0 == o && v.is_none_or(|v| x.1 == v)).unwrap();
        let cancel = at(reg::S_COMMAND_CTRL, Some(4));
        let trans = at(reg::TX_TRANS_CFG, None);
        let clock = at(reg::S_CLOCK, None);
        let rfr = at(reg::MANUAL_RFR, None);
        let start = at(reg::S_COMMAND, Some(1 << 27 | 1 << 7));
        assert!(cancel < trans && clock < rfr && rfr < start, "{line:?} {w:x?}");
        assert_eq!(writes_to(&f, reg::S_COMMAND).len(), 1);
        assert!(w[start..].iter().any(|x| x.0 == reg::S_IRQ_ENABLE && x.1 & 3 << 26 == 3 << 26));
        assert!(w[start..].iter().any(|x| x.0 == reg::IRQ_ENABLE && x.1 & 3 << 26 == 3 << 26));
        assert!(f.borrow().rx_active);
        assert!(writes_to(&f, reg::CLK_SELECT).is_empty());
    }
    assert_eq!(p.set_line(LineState::Run3200000Flow, SLOW, Oversampling::X32, 10), Err(Error::Unsupported));
    assert_eq!(p.line(), Some(LineState::Run3200000Flow));
}

#[test]
fn send_packs_four_bytes_per_word_and_the_length_excludes_padding() {
    let (mut p, f) = port(16, LineState::Init115200NoFlow);
    let state = p.send(&[1, 2, 3, 4, 5, 6, 7], 10).unwrap();
    assert!(!state.fifo_empty);
    assert_eq!(writes_to(&f, reg::TX_TRANS_LEN), [7]);
    assert_eq!(writes_to(&f, reg::COMMAND), [1 << 27]);
    assert_eq!(writes_to(&f, reg::TX_FIFO), [0x0403_0201, 0x0007_0605]);
    assert_eq!(writes_to(&f, reg::TX_WATERMARK), [2, 0]);
    assert_eq!(p.wait_tx_idle(10), Ok(TxState { idle: true, fifo_empty: true }));
    assert_eq!(f.borrow().wire, [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(p.counters().tx_bytes, 7);
}

#[test]
fn a_long_send_refills_on_the_watermark_and_the_next_waits_for_done() {
    let (mut p, f) = port(4, LineState::Run3200000Flow);
    let data: Vec<u8> = (0..=255).collect();
    p.send(&data, 100).unwrap();
    // Four words first, then refills of what the watermark frees.
    assert_eq!(writes_to(&f, reg::TX_FIFO).len(), 64);
    p.send(&[0xaa], 100).unwrap();
    assert_eq!(writes_to(&f, reg::COMMAND).len(), 2);
    p.wait_tx_idle(10).unwrap();
    assert_eq!(&f.borrow().wire[..256], &data[..]);
    assert_eq!(f.borrow().wire[256..], [0xaa]);
}

#[test]
fn cts_is_honoured_with_flow_and_ignored_without() {
    let (mut p, f) = port(4, LineState::Init115200Flow);
    f.borrow_mut().cts_ready = false;
    assert_eq!(p.send(&[9; 40], 20), Err(Error::Timeout));
    assert!(f.borrow().wire.is_empty());
    let (mut p, f) = port(4, LineState::Init115200NoFlow);
    f.borrow_mut().cts_ready = false;
    p.send(&[9; 40], 20).unwrap();
    p.wait_tx_idle(20).unwrap();
    assert_eq!(f.borrow().wire, [9; 40]);
}

#[test]
fn send_bound_is_exact_then_the_command_is_cancelled() {
    let (mut p, f) = port(4, LineState::Init115200Flow);
    f.borrow_mut().cts_ready = false;
    assert_eq!(p.send(&[1; 64], 7), Err(Error::Timeout));
    assert_eq!(f.borrow().pauses, 7);
    assert_eq!(writes_to(&f, reg::COMMAND_CTRL), [4]);
    assert_eq!(p.counters().tx_cancelled, 1);
    assert!(!p.poisoned());
    // The words a cancel left behind do not block the next send; as Linux's
    // start_tx_fifo, the new command starts over them and they never leave.
    assert_eq!(f.borrow().tx_fifo.len(), 4);
    assert_eq!(p.send(&[2], 3), Ok(TxState { idle: false, fifo_empty: false }));
    f.borrow_mut().cts_ready = true;
    p.wait_tx_idle(4).unwrap();
    assert_eq!(f.borrow().wire.last(), Some(&2));
    assert_eq!(f.borrow().wire.len(), 1, "no stale byte left");
    assert_eq!(p.counters().tx_stale, 1);
    // A bounded wait for an earlier command: Busy, without starting another.
    let (mut p, f) = port(4, LineState::Init115200Flow);
    p.send(&[1; 8], 5).unwrap();
    f.borrow_mut().cts_ready = false;
    let n = f.borrow().writes.len();
    assert_eq!(p.send(&[2], 3), Err(Error::Busy));
    assert_eq!(f.borrow().writes.len(), n);
    assert_eq!(p.wait_tx_idle(4), Err(Error::Timeout));
    assert_eq!(p.set_line(LineState::Init115200NoFlow, SLOW, Oversampling::X32, 10), Err(Error::Busy));
}

#[test]
fn an_unacknowledged_cancel_and_abort_poison_the_port() {
    let (mut p, f) = port(4, LineState::Init115200Flow);
    {
        let mut f = f.borrow_mut();
        f.cts_ready = false;
        f.cancel_ack = false;
        f.abort_ack = false;
    }
    assert_eq!(p.send(&[1; 64], 5), Err(Error::Timeout));
    assert_eq!(writes_to(&f, reg::COMMAND_CTRL), [4, 2]);
    assert_eq!(f.borrow().pauses, 15);
    assert!(p.poisoned());
    let n = f.borrow().writes.len();
    assert_eq!(p.send(&[1], 5), Err(Error::Poisoned));
    assert_eq!(p.receive(&mut [0; 4], 5), Err(Error::Poisoned));
    assert_eq!(f.borrow().writes.len(), n);
}

#[test]
fn send_refuses_bad_requests_and_an_illegal_command_fails() {
    let f = Rc::new(RefCell::new(Fake::ready(16)));
    let mut p = Port::attach(Io(f.clone()), 10).unwrap();
    assert_eq!(p.send(&[1], 5), Err(Error::BadRequest)); // no line state yet
    p.set_line(LineState::Init115200NoFlow, SLOW, Oversampling::X32, 10).unwrap();
    assert_eq!(p.send(&[], 5), Err(Error::BadRequest));
    assert_eq!(p.send(&[0; MAX_SEND + 1], 5), Err(Error::BadRequest));
    assert_eq!(p.receive(&mut [], 5), Err(Error::BadRequest));
    assert!(writes_to(&f, reg::COMMAND).is_empty());
    // ILLEGAL_CMD while waiting for the watermark (Linux WARNs on it).
    struct Illegal(Io);
    impl Registers for Illegal {
        fn read32(&self, o: u32) -> Result<u32> {
            let v = self.0.read32(o)?;
            Ok(if o == reg::IRQ_STATUS { v | 1 << 2 } else { v })
        }
        fn write32(&mut self, o: u32, v: u32) -> Result<()> {
            self.0.write32(o, v)
        }
        fn now_us(&self) -> u64 {
            self.0.now_us()
        }
        fn pause(&mut self) {
            self.0.pause()
        }
    }
    f.borrow_mut().step_words = 0;
    let (_, state) = p.into_parts();
    let mut p = Port::from_parts(Illegal(Io(f.clone())), state);
    assert_eq!(p.send(&[3; 200], 5), Err(Error::Bus));
    assert_eq!(p.counters().tx_cancelled, 1);
}

#[test]
fn receive_returns_partial_last_words_with_their_valid_byte_count() {
    let (mut p, f) = port(16, LineState::Init115200Flow);
    f.borrow_mut().incoming.extend([1, 2, 3, 4, 5, 6, 7]);
    let got = receive_all(&mut p, 7, 10);
    assert_eq!(got, [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(p.counters().rx_last, 1);
    assert_eq!(p.counters().rx_bytes, 7);
    for (status, words, bytes) in [
        (3 | 1 << 31 | 2 << 28, 3, 10),
        (3 | 1 << 31, 3, 12), // RX_LAST_BYTE_VALID 0 counts as 4
        (3 | 3 << 28, 3, 12), // valid bytes without RX_LAST are ignored
        (1 | 1 << 31 | 1 << 28, 1, 1),
        (0, 0, 0),
    ] {
        let fifo = RxFifo::decode(status).unwrap();
        assert_eq!((fifo.words, fifo.bytes()), (words, bytes), "{status:#x}");
    }
    assert_eq!(RxFifo::decode(1 | 1 << 31 | 5 << 28), Err(Error::Malformed));
}

#[test]
fn a_small_buffer_carries_the_rest_of_a_word_to_the_next_receive() {
    let (mut p, f) = port(16, LineState::Init115200Flow);
    f.borrow_mut().incoming.extend([10, 11, 12, 13, 14, 15, 16]);
    for _ in 0..4 {
        f.borrow_mut().step();
    }
    let mut buf = [0; 3];
    assert_eq!(p.receive(&mut buf, 0), Ok(3));
    assert_eq!(buf, [10, 11, 12]);
    assert_eq!(p.receive(&mut buf, 0), Ok(3));
    assert_eq!(buf, [13, 14, 15]);
    assert_eq!(p.receive(&mut buf, 0), Ok(1));
    assert_eq!(buf[0], 16);
    assert_eq!(p.receive(&mut buf, 0), Ok(0));
}

#[test]
fn receive_bound_is_exact_when_nothing_arrives() {
    let (mut p, f) = port(16, LineState::Run3200000Flow);
    assert_eq!(p.receive(&mut [0; 16], 9), Ok(0));
    assert_eq!(f.borrow().pauses, 9);
    assert!(f.borrow().writes.is_empty());
}

#[test]
fn automatic_rts_holds_the_peer_so_a_paused_reader_loses_nothing() {
    let (mut p, f) = port(4, LineState::Init115200Flow);
    let data: Vec<u8> = (0..64).collect();
    f.borrow_mut().incoming.extend(&data);
    for _ in 0..40 {
        f.borrow_mut().step();
    }
    // Held at the RFR watermark, depth - 2 words.
    assert_eq!(f.borrow().rx_fifo.len(), 2);
    assert_eq!(receive_all(&mut p, 64, 5), data);
    assert_eq!(p.counters().overrun, 0);
}

#[test]
fn a_peer_ignoring_rts_overruns_and_the_counter_shows_it() {
    let (mut p, f) = port(4, LineState::Init115200Flow);
    f.borrow_mut().peer_ignores_rts = true;
    f.borrow_mut().incoming.extend(0..64u8);
    for _ in 0..40 {
        f.borrow_mut().step();
    }
    let got = receive_all(&mut p, 16, 0);
    assert_eq!(got, (0..16).collect::<Vec<u8>>());
    assert_eq!(p.counters().overrun, 1);
    assert_eq!(f.borrow().get(reg::S_IRQ_STATUS) & 1 << 25, 0, "status cleared");
}

#[test]
fn parity_and_gp1_drop_the_poll_break_keeps_data_and_all_are_counted() {
    for (bits, parity, framing, brk, dropped) in [
        (1u32 << 9, 1, 0, 0, 4),
        (1 << 10, 0, 1, 0, 4),
        (1 << 9 | 1 << 10, 1, 1, 0, 4),
        (1 << 11, 0, 0, 1, 0),
        (1 << 12, 0, 0, 1, 0),
        (1 << 9 | 1 << 11, 1, 0, 0, 4), // break is not counted with a drop, as Linux
    ] {
        let (mut p, f) = port(16, LineState::Init115200Flow);
        f.borrow_mut().rx_fifo.push_back((0x6463_6261, 4));
        f.borrow_mut().raise(reg::S_IRQ_STATUS, bits);
        let mut buf = [0; 8];
        let n = p.receive(&mut buf, 0).unwrap();
        let c = p.counters();
        assert_eq!((c.parity, c.framing, c.brk, c.dropped), (parity, framing, brk, dropped), "{bits:#x}");
        assert_eq!(n, 4 - dropped as usize);
        assert_eq!(writes_to(&f, reg::S_IRQ_CLEAR), [bits]);
    }
}

#[test]
fn internal_loopback_echoes_and_with_flow_stalls_tx_when_the_reader_pauses() {
    let (mut p, f) = port(16, LineState::Run3200000Flow);
    p.set_loopback(true).unwrap();
    assert_eq!(f.borrow().get(reg::LOOPBACK), 3);
    p.set_line(LineState::Run3200000Flow, FAST, Oversampling::X32, 10).unwrap();
    assert_eq!(writes_to(&f, reg::LOOPBACK), [3, 3]);
    let data: Vec<u8> = (0..60).map(|i| i as u8 ^ 0x5a).collect();
    p.send(&data, 10).unwrap();
    assert_eq!(receive_all(&mut p, 60, 10), data);
    assert!(f.borrow().wire.is_empty(), "nothing on the pins");
    // Reader paused: RTS drops at depth - 2, CTS follows it, TX stalls.
    p.send(&[0x33; 64], 10).unwrap();
    assert_eq!(p.wait_tx_idle(100), Err(Error::Timeout));
    assert_eq!(f.borrow().rx_fifo.len(), 14);
    assert_eq!(p.counters().overrun, 0);
    assert_eq!(receive_all(&mut p, 64, 10), vec![0x33; 64]);
    p.wait_tx_idle(10).unwrap();
    p.set_loopback(false).unwrap();
    assert_eq!(f.borrow().get(reg::LOOPBACK), 0);
}

#[test]
fn moving_port_state_repeats_no_setup() {
    let (p, f) = port(16, LineState::Init115200NoFlow);
    let (_, state) = p.into_parts();
    let mut p = Port::from_parts(Io(f.clone()), state);
    assert!(f.borrow().writes.is_empty());
    p.send(&[1], 5).unwrap();
    assert_eq!(p.line(), Some(LineState::Init115200NoFlow));
}

#[test]
fn a_loopback_transmit_that_never_finishes_is_flushed_and_the_port_goes_on() {
    // bt-stage3-1: loopback at 115200 with flow, the 8 pattern bytes, and a
    // transmitter that never finishes (here: CTS never ready in loopback).
    let (mut p, f) = port(32, LineState::Init115200Flow);
    f.borrow_mut().loop_cts_stuck = true;
    p.set_loopback(true).unwrap();
    p.set_line(LineState::Init115200Flow, SLOW, Oversampling::X32, 10).unwrap();
    p.send(&[0x55, 0xaa, 0x33, 0xcc, 0x0f, 0xf0, 0x69, 0x96], 10).unwrap();
    assert_eq!(p.receive(&mut [0; 8], 20), Ok(0));
    assert_eq!(p.wait_tx_idle(20), Err(Error::Timeout));
    assert_eq!(p.set_line(LineState::Boot2400NoFlow, SLOW, Oversampling::X32, 10), Err(Error::Busy));
    // The flush cancels the command once; its two words stay in the FIFO.
    assert_eq!(p.flush_tx(10), Ok(true));
    assert_eq!(writes_to(&f, reg::COMMAND_CTRL), [4]);
    assert_eq!(f.borrow().tx_fifo.len(), 2);
    assert!(!p.poisoned());
    // Nothing running: no write.
    let n = f.borrow().writes.len();
    assert_eq!(p.flush_tx(10), Ok(false));
    assert_eq!(f.borrow().writes.len(), n);
    // Loopback off, start-up's 2400 line, and the power-off byte goes alone.
    p.set_loopback(false).unwrap();
    p.set_line(LineState::Boot2400NoFlow, SLOW, Oversampling::X32, 10).unwrap();
    p.send(&[0xc0], 10).unwrap();
    p.wait_tx_idle(20).unwrap();
    assert_eq!(f.borrow().wire, [0xc0]);
    let c = p.counters();
    assert_eq!((c.tx_cancelled, c.tx_stale), (1, 1));
}

#[test]
fn a_flush_the_engine_ignores_poisons_the_port() {
    let (mut p, f) = port(4, LineState::Init115200Flow);
    {
        let mut f = f.borrow_mut();
        f.cts_ready = false;
        f.cancel_ack = false;
        f.abort_ack = false;
    }
    p.send(&[1; 8], 5).unwrap();
    assert_eq!(p.flush_tx(5), Err(Error::Poisoned));
    assert_eq!(writes_to(&f, reg::COMMAND_CTRL), [4, 2]);
    assert!(p.poisoned());
    assert_eq!(p.flush_tx(5), Err(Error::Poisoned));
    assert_eq!(writes_to(&f, reg::COMMAND_CTRL), [4, 2]);
}

/// bt-stage3-5: with the read started with parameter 0, RTS sat not ready for
/// the whole version wait. The read now starts with RFR_OPEN at attach and
/// again after each line change, so RTS reads ready whenever flow is on; a
/// no-flow line holds it not ready (manual RFR) although the read runs.
#[test]
fn rts_reads_ready_after_attach_and_each_flow_line_change() {
    let f = Rc::new(RefCell::new(Fake::ready(32)));
    let mut p = Port::attach(Io(f.clone()), 10).unwrap();
    assert!(f.borrow().rx_active && f.borrow().rts_ready(), "ready after attach (manual RFR 0 at hand-off)");
    // Start-up's order: 2400 no flow, 115200 flow, 115200 no flow, 115200
    // flow twice, 115200 no flow, 3.2 M flow; then 2400 no flow at shutdown.
    use LineState::*;
    for line in [
        Boot2400NoFlow,
        Init115200Flow,
        Init115200NoFlow,
        Init115200Flow,
        Init115200Flow,
        Init115200NoFlow,
        Run3200000Flow,
        Boot2400NoFlow,
    ] {
        let hz = if line == Run3200000Flow { FAST } else { SLOW };
        p.set_line(line, hz, Oversampling::X32, 10).unwrap();
        let f = f.borrow();
        assert!(f.rx_active && f.rx_rfr_open, "{line:?}: read running with RFR_OPEN");
        assert_eq!(f.rts_ready(), line.flow(), "{line:?}");
    }
    // Bytes the peer holds for our RTS arrive once flow is on.
    f.borrow_mut().incoming.extend([1, 2, 3]);
    for _ in 0..4 {
        f.borrow_mut().step();
    }
    assert!(f.borrow().rx_fifo.is_empty(), "held while RTS is not ready");
    p.set_line(Init115200Flow, SLOW, Oversampling::X32, 10).unwrap();
    assert_eq!(receive_all(&mut p, 3, 10), [1, 2, 3]);
}

#[test]
fn a_read_started_without_rfr_open_never_makes_rts_ready() {
    // The engine as bt-stage3-5 left it: manual RFR 0 (automatic), a read
    // started with parameter 0, room in the RX FIFO.
    let mut fake = Fake::ready(32);
    fake.registers.insert(reg::RX_RFR, 30);
    fake.rx_active = true;
    assert!(!fake.rts_ready());
    fake.rx_rfr_open = true;
    assert!(fake.rts_ready());
    // Manual not-ready overrides it.
    fake.registers.insert(reg::MANUAL_RFR, 1 << 31 | 2);
    assert!(!fake.rts_ready());
}

#[test]
fn received_bytes_survive_a_line_change_with_a_stale_last_word() {
    // Whole words and a stale-flushed last word are taken out of the FIFO
    // when the read stops and handed out after the change: v6.12's path for
    // this port (SE DMA) never stops the read in set_termios, so it loses
    // none of them.
    let (mut p, f) = port(16, LineState::Init115200Flow);
    f.borrow_mut().rx_fifo.extend([(0x0403_0201, 4), (0x0807_0605, 4)]);
    p.set_line(LineState::Init115200NoFlow, SLOW, Oversampling::X32, 10).unwrap();
    assert!(f.borrow().rx_fifo.is_empty());
    assert_eq!(receive_all(&mut p, 8, 0), [1, 2, 3, 4, 5, 6, 7, 8]);
    let (mut p, f) = port(16, LineState::Init115200Flow);
    f.borrow_mut().rx_fifo.extend([(0x0403_0201, 4), (0x05, 1)]);
    f.borrow_mut().raise(reg::S_IRQ_STATUS, 1 << 27);
    p.set_line(LineState::Init115200NoFlow, SLOW, Oversampling::X32, 10).unwrap();
    assert!(f.borrow().rx_fifo.is_empty());
    // A small buffer takes them in pieces, and the next word after the
    // change follows them.
    f.borrow_mut().rx_fifo.push_back((0x0706, 2));
    let mut got: Vec<u8> = Vec::new();
    for _ in 0..4 {
        let mut buf = [0; 2];
        let n = p.receive(&mut buf, 0).unwrap();
        got.extend(&buf[..n]);
    }
    assert_eq!(got, [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!((p.counters().rx_last, p.counters().dropped), (2, 0));
}

/// The error status a line change clears is counted, and data read with a
/// parity or GP1 error is dropped, as a receive would.
#[test]
fn a_line_change_counts_the_errors_it_clears() {
    let (mut p, f) = port(16, LineState::Init115200NoFlow);
    f.borrow_mut().rx_fifo.extend([(0x0403_0201, 4)]);
    f.borrow_mut().raise(reg::S_IRQ_STATUS, 1 << 10 | 1 << 12);
    p.set_line(LineState::Run3200000Flow, FAST, Oversampling::X32, 10).unwrap();
    let c = p.counters();
    assert_eq!((c.framing, c.brk, c.dropped), (1, 0, 4));
    assert_eq!(p.receive(&mut [0; 8], 0), Ok(0));
    f.borrow_mut().raise(reg::S_IRQ_STATUS, 1 << 11 | 1 << 25);
    p.set_line(LineState::Init115200NoFlow, SLOW, Oversampling::X32, 10).unwrap();
    let c = p.counters();
    assert_eq!((c.framing, c.brk, c.overrun), (1, 1, 1));
    assert_eq!(f.borrow().get(reg::S_IRQ_STATUS) & (1 << 10 | 1 << 11 | 1 << 12 | 1 << 25), 0);
}

/// qca_set_speed's switch over the engine: 115200 without flow (manual RFR
/// not ready, read running) while the command leaves and during the settle;
/// then 3.2 Mbaud with flow. RTS is not ready from the stop of the read
/// until the read starts again with RFR_OPEN, then ready, and a reply the
/// peer held for it arrives at once. stop_read alone (the kernel's step
/// before the clock change, as R11) leaves RTS not ready and set_line
/// finds the read stopped.
#[test]
fn rts_is_ready_after_the_switch_to_3_2_mbaud_and_not_before() {
    let (mut p, f) = port(32, LineState::Init115200NoFlow);
    {
        let f = f.borrow();
        assert!(f.rx_active && f.rx_rfr_open && !f.rts_ready(), "no flow: held not ready while the read runs");
    }
    f.borrow_mut().incoming.extend([4, 0xff, 2, 0, 0x92]);
    for _ in 0..4 {
        f.borrow_mut().step();
    }
    assert!(f.borrow().rx_fifo.is_empty(), "held by RTS");
    p.stop_read(10).unwrap();
    {
        let f = f.borrow();
        assert!(!f.rx_active && !f.rts_ready());
    }
    let cancels = writes_to(&f, reg::S_COMMAND_CTRL).len();
    p.set_line(LineState::Run3200000Flow, FAST, Oversampling::X32, 10).unwrap();
    assert_eq!(writes_to(&f, reg::S_COMMAND_CTRL).len(), cancels, "set_line found the read stopped");
    {
        let f = f.borrow();
        assert!(f.rx_active && f.rx_rfr_open && f.rts_ready());
        assert_eq!(f.get(reg::MANUAL_RFR), 0);
        assert_eq!(f.get(reg::TX_TRANS_CFG) & 2, 0, "CTS honoured");
        assert_eq!(f.get(reg::CLOCK), 1 << 4 | 1);
    }
    assert_eq!(receive_all(&mut p, 5, 10), [4, 0xff, 2, 0, 0x92]);
    // The RX FIFO filling to the RFR watermark (depth - 2) takes RTS back.
    f.borrow_mut().incoming.extend(core::iter::repeat_n(0x55, 4 * 32));
    for _ in 0..80 {
        f.borrow_mut().step();
    }
    assert!(!f.borrow().rts_ready());
    assert_eq!(f.borrow().rx_fifo.len(), 30);
    assert_eq!(receive_all(&mut p, 4 * 32, 10).len(), 4 * 32);
    assert!(f.borrow().rts_ready());
    assert_eq!(p.counters().overrun, 0);
}

#[test]
fn a_read_that_ignores_cancel_and_abort_poisons_the_port_at_a_line_change() {
    let (mut p, f) = port(16, LineState::Init115200Flow);
    {
        let mut f = f.borrow_mut();
        f.cancel_ack = false;
        f.abort_ack = false;
    }
    assert_eq!(p.set_line(LineState::Init115200NoFlow, SLOW, Oversampling::X32, 5), Err(Error::Poisoned));
    assert!(p.poisoned());
    assert_eq!(writes_to(&f, reg::S_COMMAND_CTRL), [4, 2]);
    // Neither the line words nor a second read were written; two bounded waits.
    assert!(writes_to(&f, reg::TX_TRANS_CFG).is_empty() && writes_to(&f, reg::S_COMMAND).is_empty());
    assert!(f.borrow().pauses <= 10);
    assert_eq!(p.line(), Some(LineState::Init115200Flow));
    assert_eq!(p.set_line(LineState::Init115200Flow, SLOW, Oversampling::X32, 5), Err(Error::Poisoned));
}

#[path = "uart_bt_tests.rs"]
mod bt;
