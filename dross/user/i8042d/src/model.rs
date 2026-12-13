//! A keyboard controller with a keyboard and a mouse on it, for testing what QEMU's cannot be made to show: a
//! controller with one port, a port with nothing on it, devices that are slow, silent or left half way through a
//! command, and bytes that arrive at the wrong moment. Time is the model's own and passes only as the driver waits.
//!
//! The controller is the stricter of the two kinds there are: like QEMU's, it goes on waiting for a command's data
//! byte through other commands. It panics at a command the driver has no business giving, the self-test first of all.
use crate::controller::Bus;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

const MS: u64 = 1_000_000;
/// A byte takes about this long on a device's wire, each way.
const WIRE_NS: u64 = MS;
const KEYBOARD_SELF_TEST_NS: u64 = 300 * MS;
const MOUSE_SELF_TEST_NS: u64 = 400 * MS;

const ACKNOWLEDGED: u8 = 0xfa;
const SEND_AGAIN: u8 = 0xfe;
const SELF_TEST_PASSED: u8 = 0xaa;

/// Milliseconds, for the times things are scripted to happen at.
pub fn at(ms: u64) -> u64 {
    ms * MS
}

/// What a device has still to send. Its answers to what it is told go ahead of what it has to report, as they do
/// from a real device: an acknowledgement can land in the middle of a key's sequence.
#[derive(Default)]
pub struct Outbox {
    answers: VecDeque<(u64, u8)>,
    reports: VecDeque<(u64, u8)>,
    /// When the last report queued will have gone.
    busy: u64,
}
impl Outbox {
    /// Queues an answer to be ready `after` from `now`.
    fn answer(&mut self, now: u64, after: u64, byte: u8) {
        self.answers.push_back((now + after, byte));
    }
    /// Queues a byte the device reports by itself at `now`, to go when the reports ahead of it have gone.
    fn report(&mut self, now: u64, byte: u8) {
        let ready = now.max(self.busy + WIRE_NS);
        self.busy = ready;
        self.reports.push_back((ready, byte));
    }
    fn take(&mut self, now: u64) -> Option<u8> {
        let ready = |queue: &mut VecDeque<(u64, u8)>| queue.pop_front_if(|(ready, _)| *ready <= now).map(|(_, byte)| byte);
        ready(&mut self.answers).or_else(|| ready(&mut self.reports))
    }
    /// The device forgets what it had to say.
    fn clear(&mut self, now: u64) {
        self.answers.clear();
        self.reports.clear();
        self.busy = now;
    }
    pub fn is_empty(&self) -> bool {
        self.answers.is_empty() && self.reports.is_empty()
    }
}

pub struct KeyboardModel {
    pub scanning: bool,
    pub indicators: u8,
    pub typematic: u8,
    /// The command whose parameter it waits for.
    pub waiting: Option<u8>,
    /// Told a command while it waits for a parameter, it drops the old command for the new one, as real keyboards
    /// do. Otherwise it takes any byte as the parameter, as QEMU's does.
    pub aborts: bool,
    /// How many of the next bytes it asks for again.
    pub refuse: usize,
    /// It types and never answers.
    pub mute: bool,
    /// Every byte it was sent.
    pub heard: Vec<u8>,
    pub outbox: Outbox,
}
impl KeyboardModel {
    fn new() -> Self {
        Self { scanning: true, indicators: 0, typematic: 0x2b, waiting: None, aborts: false, refuse: 0, mute: false, heard: Vec::new(), outbox: Outbox::default() }
    }
    fn hear(&mut self, byte: u8, now: u64) {
        self.heard.push(byte);
        if self.mute {
            return;
        }
        if self.refuse > 0 {
            self.refuse -= 1;
            return self.outbox.answer(now, WIRE_NS, SEND_AGAIN);
        }
        if let Some(command) = self.waiting.take() {
            if !(self.aborts && byte >= 0xed) {
                match command {
                    0xed => self.indicators = byte & 7,
                    _ => self.typematic = byte & 0x7f,
                }
                return self.outbox.answer(now, WIRE_NS, ACKNOWLEDGED);
            }
        }
        let answer = match byte {
            0xed | 0xf3 => {
                self.waiting = Some(byte);
                ACKNOWLEDGED
            }
            0xf4 => {
                self.scanning = true;
                ACKNOWLEDGED
            }
            0xf5 | 0xf6 => {
                self.scanning = byte == 0xf6;
                self.typematic = 0x2b;
                self.outbox.clear(now);
                ACKNOWLEDGED
            }
            0xff => {
                (self.scanning, self.indicators, self.typematic) = (true, 0, 0x2b);
                self.outbox.clear(now);
                self.outbox.answer(now, WIRE_NS, ACKNOWLEDGED);
                return self.outbox.answer(now, KEYBOARD_SELF_TEST_NS, SELF_TEST_PASSED);
            }
            _ => SEND_AGAIN,
        };
        self.outbox.answer(now, WIRE_NS, answer);
    }
}

pub struct MouseModel {
    pub reporting: bool,
    /// 0, or 3 once it has been asked to report its wheel.
    pub id: u8,
    pub has_wheel: bool,
    pub rate: u8,
    pub resolution: u8,
    pub waiting: Option<u8>,
    pub refuse: usize,
    pub heard: Vec<u8>,
    /// How often it was reset.
    pub resets: usize,
    /// The sample rates it was last set to, for the wheel knock.
    rates: Vec<u8>,
    pub outbox: Outbox,
}
impl MouseModel {
    fn new(has_wheel: bool) -> Self {
        Self { reporting: false, id: 0, has_wheel, rate: 100, resolution: 2, waiting: None, refuse: 0, heard: Vec::new(), resets: 0, rates: Vec::new(), outbox: Outbox::default() }
    }
    fn defaults(&mut self) {
        (self.reporting, self.rate, self.resolution) = (false, 100, 2);
    }
    fn hear(&mut self, byte: u8, now: u64) {
        self.heard.push(byte);
        if self.refuse > 0 {
            self.refuse -= 1;
            return self.outbox.answer(now, WIRE_NS, SEND_AGAIN);
        }
        if let Some(command) = self.waiting.take() {
            if command == 0xf3 {
                self.rate = byte;
                self.rates.push(byte);
                if self.has_wheel && self.rates.ends_with(&[200, 100, 80]) {
                    self.id = 3;
                }
            } else {
                self.resolution = byte;
            }
            return self.outbox.answer(now, WIRE_NS, ACKNOWLEDGED);
        }
        match byte {
            0xe8 | 0xf3 => self.waiting = Some(byte),
            0xf2 => {
                self.outbox.answer(now, WIRE_NS, ACKNOWLEDGED);
                return self.outbox.answer(now, 2 * WIRE_NS, self.id);
            }
            0xf4 => self.reporting = true,
            0xf5 => self.reporting = false,
            0xf6 => self.defaults(),
            0xff => {
                self.defaults();
                self.id = 0;
                self.resets += 1;
                self.rates.clear();
                self.outbox.clear(now);
                self.outbox.answer(now, WIRE_NS, ACKNOWLEDGED);
                self.outbox.answer(now, MOUSE_SELF_TEST_NS, SELF_TEST_PASSED);
                return self.outbox.answer(now, MOUSE_SELF_TEST_NS + WIRE_NS, 0x00);
            }
            _ => return self.outbox.answer(now, WIRE_NS, SEND_AGAIN),
        }
        self.outbox.answer(now, WIRE_NS, ACKNOWLEDGED);
    }
}

/// Something that happens by itself.
pub enum Happening {
    /// These bytes come from the keyboard, if it is scanning.
    Keys(Vec<u8>),
    /// The mouse moves, as it counts: right, up and the wheel towards the user are positive. It says so if it is
    /// reporting.
    Moves { buttons: u8, dx: i32, dy: i32, wheel: i32 },
    /// A mouse is plugged in, or the one there loses power and gets it back: it announces itself.
    Plug { wheel: bool },
}

pub struct Machine {
    pub now: u64,
    /// False: nothing is at the ports.
    pub present: bool,
    /// The controller never takes what it is sent.
    pub stuck: bool,
    /// False: the controller has one port. Its second port's off bit stays set, and 0xd4 is no command to it: the
    /// byte after it goes where every other byte does, to the keyboard.
    pub pointer_port: bool,
    /// False: the translate bit doesn't stay set.
    pub translates: bool,
    /// The keyboard sends whatever the configuration says of its port.
    pub keyboard_port_stays_on: bool,
    pub irq_bits_ignored: bool,
    pub configuration: u8,
    /// The command whose data byte the controller waits for.
    pub wanting: Option<u8>,
    /// Bytes that get into the output buffer ahead of the answers to the next configuration reads, one each.
    pub strays: VecDeque<u8>,
    /// The output buffer, and whether its byte is the mouse's.
    pub output: Option<(u8, bool)>,
    /// The controller's own answers, which go ahead of the devices' bytes.
    pub answers: VecDeque<u8>,
    pub keyboard: Option<KeyboardModel>,
    pub mouse: Option<MouseModel>,
    /// Everything written: whether to the command port, and the byte.
    pub written: Vec<(bool, u8)>,
    pub script: Vec<(u64, Happening)>,
}

impl Machine {
    /// As a BIOS leaves a PC with a keyboard and a wheel mouse: the keyboard scanning and interrupting, the mouse's
    /// port off.
    pub fn pc() -> Self {
        Self {
            now: 0,
            present: true,
            stuck: false,
            pointer_port: true,
            translates: true,
            keyboard_port_stays_on: false,
            irq_bits_ignored: false,
            configuration: 0x65,
            wanting: None,
            strays: VecDeque::new(),
            output: None,
            answers: VecDeque::new(),
            keyboard: Some(KeyboardModel::new()),
            mouse: Some(MouseModel::new(true)),
            written: Vec::new(),
            script: Vec::new(),
        }
    }
    pub fn wheel(mut self, has_wheel: bool) -> Self {
        self.mouse = Some(MouseModel::new(has_wheel));
        self
    }
    pub fn mute_keyboard(mut self) -> Self {
        self.keyboard.as_mut().unwrap().mute = true;
        self
    }

    /// The keyboard sends `bytes`, starting `after` from now.
    pub fn keys(&mut self, after: u64, bytes: &[u8]) {
        self.script.push((self.now + after, Happening::Keys(bytes.to_vec())));
    }
    /// The mouse moves `after` from now.
    pub fn moves(&mut self, after: u64, buttons: u8, dx: i32, dy: i32, wheel: i32) {
        self.script.push((self.now + after, Happening::Moves { buttons, dx, dy, wheel }));
    }
    /// A mouse is plugged in, or restarts, `after` from now.
    pub fn plug(&mut self, after: u64, wheel: bool) {
        self.script.push((self.now + after, Happening::Plug { wheel }));
    }

    fn happen(&mut self) {
        while let Some(next) = (0..self.script.len()).filter(|&at| self.script[at].0 <= self.now).min_by_key(|&at| self.script[at].0) {
            let (time, happening) = self.script.remove(next);
            match happening {
                Happening::Keys(bytes) => {
                    if let Some(keyboard) = self.keyboard.as_mut().filter(|keyboard| keyboard.scanning) {
                        bytes.iter().for_each(|&byte| keyboard.outbox.report(time, byte));
                    }
                }
                Happening::Moves { buttons, dx, dy, wheel } => {
                    if let Some(mouse) = self.mouse.as_mut().filter(|mouse| mouse.reporting) {
                        let first = 0x08 | buttons | u8::from(dx < 0) << 4 | u8::from(dy < 0) << 5;
                        let packet = [first, dx as u8, dy as u8, wheel as u8];
                        let length = if mouse.id == 3 { 4 } else { 3 };
                        packet[..length].iter().for_each(|&byte| mouse.outbox.report(time, byte));
                    }
                }
                Happening::Plug { wheel } => {
                    let mut mouse = MouseModel::new(wheel);
                    mouse.outbox.report(time, SELF_TEST_PASSED);
                    mouse.outbox.report(time, 0x00);
                    self.mouse = Some(mouse);
                }
            }
        }
    }

    /// Moves the next byte into the output buffer, if it is empty: the controller's own first, then a device's
    /// whose port is on.
    fn settle(&mut self) {
        self.happen();
        if self.output.is_some() {
            return;
        }
        let now = self.now;
        let keyboard_on = self.configuration & 0x10 == 0 || self.keyboard_port_stays_on;
        self.output = self.answers.pop_front().map(|byte| (byte, false))
            .or_else(|| self.keyboard.as_mut().filter(|_| keyboard_on).and_then(|keyboard| keyboard.outbox.take(now)).map(|byte| (byte, false)))
            .or_else(|| self.mouse.as_mut().filter(|_| self.configuration & 0x20 == 0).and_then(|mouse| mouse.outbox.take(now)).map(|byte| (byte, true)));
    }

    pub fn status(&mut self) -> u8 {
        if !self.present {
            return 0xff;
        }
        // A look takes a little time, so that a driver that only looks still gets somewhere.
        self.now += 1_000;
        self.settle();
        let (full, pointer) = self.output.map_or((0, 0), |(_, mouse)| (1, u8::from(mouse) << 5));
        0x14 | full | pointer | u8::from(self.stuck) << 1
    }

    fn read(&mut self) -> u8 {
        if !self.present {
            return 0xff;
        }
        self.output.take().map_or(0, |(byte, _)| byte)
    }

    fn command(&mut self, command: u8) {
        self.written.push((true, command));
        if self.stuck {
            return;
        }
        match command {
            0x20 => {
                if let Some(stray) = self.strays.pop_front().filter(|_| self.output.is_none()) {
                    self.output = Some((stray, false));
                }
                self.answers.push_back(self.configuration);
            }
            0x60 => self.wanting = Some(0x60),
            0xa7 if self.pointer_port => self.configuration |= 0x20,
            0xa8 if self.pointer_port => self.configuration &= !0x20,
            0xa7 | 0xa8 => {}
            0xad => self.configuration |= 0x10,
            0xd4 if self.pointer_port => self.wanting = Some(0xd4),
            0xd4 => {}
            0xaa => panic!("the driver asked for the controller's self-test"),
            _ => panic!("the driver gave the controller command {command:#04x}"),
        }
    }

    fn write(&mut self, byte: u8) {
        self.written.push((false, byte));
        if self.stuck {
            return;
        }
        let now = self.now;
        match self.wanting.take() {
            Some(0x60) => {
                self.configuration = if self.irq_bits_ignored { byte & !3 } else { byte };
                if !self.pointer_port {
                    self.configuration |= 0x20;
                }
                if !self.translates {
                    self.configuration &= !0x40;
                }
            }
            Some(_) => {
                // A byte for a device turns its port on, as on the real controller.
                self.configuration &= !0x20;
                if let Some(mouse) = &mut self.mouse {
                    mouse.hear(byte, now);
                }
            }
            None => {
                self.configuration &= !0x10;
                if let Some(keyboard) = &mut self.keyboard {
                    keyboard.hear(byte, now);
                }
            }
        }
    }
}

/// A machine a test and the driver under test both hold.
#[derive(Clone)]
pub struct Wire(Rc<RefCell<Machine>>);
impl Wire {
    pub fn new(machine: Machine) -> Self {
        Self(Rc::new(RefCell::new(machine)))
    }
    pub fn with<T>(&self, look: impl FnOnce(&mut Machine) -> T) -> T {
        look(&mut self.0.borrow_mut())
    }
    pub fn now(&self) -> u64 {
        self.0.borrow().now
    }
    /// The machine as it stands, for another driver to start on.
    pub fn take(&self) -> Machine {
        self.0.replace(Machine::pc())
    }
}
impl Bus for Wire {
    fn status(&mut self) -> u8 {
        self.0.borrow_mut().status()
    }
    fn read(&mut self) -> u8 {
        self.0.borrow_mut().read()
    }
    fn command(&mut self, command: u8) {
        self.0.borrow_mut().command(command)
    }
    fn write(&mut self, byte: u8) {
        self.0.borrow_mut().write(byte)
    }
    fn now(&mut self) -> u64 {
        self.0.borrow().now
    }
    fn pause(&mut self, ns: u64) {
        self.0.borrow_mut().now += ns;
    }
}
