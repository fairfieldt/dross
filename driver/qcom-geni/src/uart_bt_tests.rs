//! qca-bt's WCN3990 start-up over this UART: the fake engine of uart_tests.rs
//! with qca-bt's fake controller on its pins. The controller sends only while
//! the engine's RTS is ready (its CTS), so the start-up reaches the version
//! only when the read runs with RFR_OPEN, as bt-stage3-5 showed on the phone.
use super::*;
use qca_bt::{
    fake::{self, FakeChip, Knobs},
    port::{self as bt, Line},
    startup::{Config, Error as StartupError, Report, Stage, Startup, Step},
};
use std::cell::Cell;

/// Fake time per engine step, on the controller's microsecond clock.
const STEP_US: u64 = 25;
/// The kernel's bound on uart.rs's own waits (qcom_bt_uart.rs POLLS).
const POLLS: u32 = 1000;
/// Engine 6's FIFOs on the phone: 32 words each (bt-stage2).
const DEPTH: usize = 32;

fn line_state(line: Line) -> LineState {
    match line {
        Line::Boot2400NoFlow => LineState::Boot2400NoFlow,
        Line::Init115200NoFlow => LineState::Init115200NoFlow,
        Line::Init115200Flow => LineState::Init115200Flow,
        Line::Run3200000Flow => LineState::Run3200000Flow,
    }
}

/// qca-bt's port as the kernel offers it (qcom_bt_uart.rs): UART_SEND puts at
/// most one TX FIFO into one transmit command, only when none runs;
/// UART_RECV drains once; UART_LINE picks the rate and the line state.
struct Uart<R: Registers> {
    port: Port<R>,
    fake: Rc<RefCell<Fake>>,
    line: Rc<Cell<Line>>,
}
impl<R: Registers> bt::Port for Uart<R> {
    type Error = Error;
    fn send(&mut self, bytes: &[u8]) -> Result<usize> {
        if !self.port.tx_state()?.idle {
            return Ok(0);
        }
        let n = bytes.len().min(DEPTH * 4);
        self.port.send(&bytes[..n], POLLS)?;
        Ok(n)
    }
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.port.receive(buf, 0)
    }
    fn set_line(&mut self, line: Line) -> Result<()> {
        let hz = if line == Line::Run3200000Flow { FAST } else { SLOW };
        self.port.set_line(line_state(line), hz, Oversampling::X32, POLLS)?;
        self.line.set(line);
        Ok(())
    }
    fn tx_empty(&mut self) -> Result<bool> {
        let s = self.port.tx_state()?;
        Ok(s.idle && s.fifo_empty)
    }
    fn flush_tx(&mut self) -> Result<()> {
        self.port.flush_tx(POLLS).map(|_| ())
    }
    fn now_ms(&mut self) -> u64 {
        self.fake.borrow().pauses as u64 * STEP_US / 1000
    }
    fn now_us(&mut self) -> u64 {
        self.fake.borrow().pauses as u64 * STEP_US
    }
}

/// The pre-fix read: the same driver, but every read started with parameter
/// 0 (what images up to bt-stage3-5 wrote).
#[derive(Clone)]
struct ReadWithoutRfrOpen(Io);
impl Registers for ReadWithoutRfrOpen {
    fn read32(&self, o: u32) -> Result<u32> {
        self.0.read32(o)
    }
    fn write32(&mut self, o: u32, v: u32) -> Result<()> {
        self.0.write32(o, if o == reg::S_COMMAND { v & !PARAM_RFR_OPEN } else { v })
    }
    fn now_us(&self) -> u64 {
        self.0.now_us()
    }
    fn pause(&mut self) {
        self.0.pause()
    }
}

/// The engine attached as on the phone (manual RFR 0 at hand-off), the
/// controller on its pins, every engine step moving bytes both ways.
fn wired<R: Registers>(wrap: impl Fn(Io) -> R) -> (Uart<R>, Rc<RefCell<FakeChip>>, Rc<RefCell<Fake>>) {
    wired_with(Knobs::default(), wrap)
}
fn wired_with<R: Registers>(
    knobs: Knobs,
    wrap: impl Fn(Io) -> R,
) -> (Uart<R>, Rc<RefCell<FakeChip>>, Rc<RefCell<Fake>>) {
    let f = Rc::new(RefCell::new(Fake::ready(DEPTH)));
    f.borrow_mut().step_words = 2;
    f.borrow_mut().peer_ignores_rts = knobs.ignores_host_rts;
    let chip = Rc::new(RefCell::new(FakeChip::new(knobs)));
    let line = Rc::new(Cell::new(Line::Init115200Flow));
    let (c, l) = (chip.clone(), line.clone());
    f.borrow_mut().peer = Some(Box::new(move |f: &mut Fake| {
        let now = f.pauses as u64 * STEP_US;
        let mut chip = c.borrow_mut();
        let sent: Vec<u8> = f.wire.drain(..).collect();
        chip.hear(now, &sent, l.get());
        chip.tick(now);
        let mut rx = VecDeque::new();
        chip.deliver(now, l.get(), f.rts_ready(), &mut rx);
        f.incoming.extend(rx);
    }));
    let port = Port::attach(wrap(Io(f.clone())), POLLS).unwrap();
    (Uart { port, fake: f.clone(), line }, chip, f)
}

fn run<'a, R: Registers>(
    s: &mut Startup<'a, Uart<R>>,
    patch: &'a [u8],
    nvm: &'a mut [u8],
) -> core::result::Result<Report, StartupError<Error>> {
    let mut nvm = Some(nvm);
    for _ in 0..1_000_000 {
        match s.step()? {
            Step::Busy => {}
            Step::Wait(_) => Io(s.port().fake.clone()).pause(),
            Step::NeedFiles(_) => s.provide_files(patch, nvm.take().unwrap())?,
            Step::Done => return Ok(s.report().unwrap()),
        }
    }
    panic!("start-up did not finish");
}

/// v6.12 hci_qca.c qca_setup for WCN3990 over the engine: power bytes,
/// version, baud switch, patch, NVM, reset. With the read started with
/// RFR_OPEN at attach and after every line change, RTS is ready on each flow
/// line state and the controller answers.
#[test]
fn qca_startup_reaches_hci_ready_over_the_engine() {
    let patch = fake::patch_file(300, 3, 0x000a, 0x0201, 0x0002);
    let mut nvm = fake::nvm_set();
    let config = Config { reply_timeout_ms: 1_000, ..Config::default() };
    let (uart, chip, f) = wired(|io| io);
    let mut s = Startup::new(uart, config);
    let r = run(&mut s, &patch, &mut nvm).unwrap();
    assert_eq!(r.version, Knobs::default().version);
    let chip = chip.borrow();
    assert_eq!(chip.patch, patch);
    assert!(chip.ibs_active());
    assert_eq!(s.port().line.get(), Line::Run3200000Flow);
    let f = f.borrow();
    assert!(f.rx_active && f.rx_rfr_open && f.rts_ready());
    // One read start at attach and one per line change, each with RFR_OPEN.
    let starts = writes_to_all(&f, reg::S_COMMAND);
    assert!(starts.len() >= 8 && starts.iter().all(|&v| v == START_READ), "{starts:x?}");
    assert_eq!(s.port().port.counters().overrun, 0);
}

/// The same start-up with every read started with parameter 0: RTS is never
/// ready, the controller holds its version answer, and the start-up fails at
/// the version, as bt-stage3-5 did on the phone.
#[test]
fn without_rfr_open_the_controller_never_answers_the_version_query() {
    let patch = fake::patch_file(300, 3, 0x000a, 0x0201, 0x0002);
    let mut nvm = fake::nvm_set();
    let config = Config { reply_timeout_ms: 1_000, ..Config::default() };
    let (uart, chip, f) = wired(ReadWithoutRfrOpen);
    let mut s = Startup::new(uart, config);
    assert_eq!(run(&mut s, &patch, &mut nvm).unwrap_err(), StartupError::Timeout(Stage::Version));
    let chip = chip.borrow();
    assert!(chip.powered());
    assert_eq!(chip.commands().count(), 1, "version query heard");
    assert!(chip.waiting() > 0, "its answer held for RTS");
    let f = f.borrow();
    assert!(f.rx_active && !f.rx_rfr_open && !f.rts_ready());
    assert_eq!(s.port().port.counters().rx_bytes, 0);
}

fn writes_to_all(f: &Fake, o: u32) -> Vec<u32> {
    f.writes.iter().filter(|w| w.0 == o).map(|w| w.1).collect()
}

/// Both ends of Linux's 1-10 ms wait after the baud command reach HCI ready
/// over the engine: the controller answers at the new rate once it has
/// switched and RTS is ready (the read restarted with RFR_OPEN at 3.2 Mbaud).
#[test]
fn the_baud_switch_works_over_the_engine_at_both_ends_of_the_wait() {
    for settle_us in [2_000, 10_000] {
        let patch = fake::patch_file(300, 3, 0x000a, 0x0201, 0x0002);
        let mut nvm = fake::nvm_set();
        let config = Config { reply_timeout_ms: 1_000, baud_settle_us: settle_us, ..Config::default() };
        let (uart, chip, f) = wired(|io| io);
        let mut s = Startup::new(uart, config);
        run(&mut s, &patch, &mut nvm).unwrap();
        assert!(!s.baud_answered_early());
        assert_eq!(chip.borrow().lost, 0);
        assert!(f.borrow().rts_ready());
    }
}

/// A controller that answers the baud command at once, at 115200 and
/// whatever our RTS says: the answer reaches the engine during the settle,
/// the start-up reads it there (Linux's receive path runs with
/// QCA_DROP_VENDOR_EVENT set from before the command), and the line change
/// that follows loses nothing.
#[test]
fn an_answer_during_the_settle_is_read_before_the_line_change() {
    let patch = fake::patch_file(300, 3, 0x000a, 0x0201, 0x0002);
    let mut nvm = fake::nvm_set();
    let config = Config { reply_timeout_ms: 1_000, ..Config::default() };
    let knobs = Knobs { baud_reply_at_old_speed: true, ignores_host_rts: true, ..Knobs::default() };
    let (uart, chip, _) = wired_with(knobs, |io| io);
    let mut s = Startup::new(uart, config);
    run(&mut s, &patch, &mut nvm).unwrap();
    assert!(s.baud_answered_early());
    assert_eq!(chip.borrow().lost, 0);
    let c = s.port().port.counters();
    assert_eq!((c.framing, c.dropped, c.overrun), (0, 0, 0));
}
