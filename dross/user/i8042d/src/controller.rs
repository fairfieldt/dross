//! The keyboard controller itself: taking it and its two devices from whatever state they are in to both reporting,
//! reading what they send, and leaving it all quiet again.
//!
//! Everything here goes through `Bus`, so that the tests can put a model of the controller under it, and comes out
//! through `Sink`.
use crate::keyboard::{Event, Keyboard};
use crate::pointer::{Packet, Step, Stream};
use core::fmt;

/// The controller's two ports, and a clock.
pub trait Bus {
    /// The status register: port 0x64, read.
    fn status(&mut self) -> u8;
    /// The output buffer: port 0x60, read. Reading it makes room for the next byte.
    fn read(&mut self) -> u8;
    /// A command for the controller: port 0x64, written.
    fn command(&mut self, command: u8);
    /// A byte for the keyboard, or the one the controller's last command still wanted: port 0x60, written.
    fn write(&mut self, byte: u8);
    /// Nanoseconds on a clock that only goes forward.
    fn now(&mut self) -> u64;
    /// Lets `ns` pass.
    fn pause(&mut self, ns: u64);
}

/// Where what the devices say goes.
pub trait Sink {
    /// The keyboard's report changed from `last` to `report`.
    fn keyboard(&mut self, report: &[u8; 8], last: &[u8; 8]);
    /// The pointing device moved, or its buttons did.
    fn pointer(&mut self, packet: Packet);
    /// A device restarted, lost what it had to say, or is no longer listened to: whatever was held on it is not.
    fn released(&mut self, keyboard: bool, pointer: bool);
    /// A line for the log.
    fn log(&mut self, line: fmt::Arguments);
}

// The status register.
const OUTPUT_FULL: u8 = 1 << 0;
const INPUT_FULL: u8 = 1 << 1;
/// The byte in the output buffer came from the second port.
const FROM_POINTER: u8 = 1 << 5;

// The controller's commands. Its self-test (0xaa) is not among them: on a laptop the "controller" is the embedded
// controller's firmware, and the test resets state there that only the BIOS knows how to put back.
const READ_CONFIGURATION: u8 = 0x20;
const WRITE_CONFIGURATION: u8 = 0x60;
const POINTER_PORT_OFF: u8 = 0xa7;
const POINTER_PORT_ON: u8 = 0xa8;
const KEYBOARD_PORT_OFF: u8 = 0xad;
/// The next byte written to port 0x60 goes to the pointing device.
const TO_POINTER: u8 = 0xd4;

// The configuration byte. A port that is off holds its device's clock line down, so the device keeps what it has
// to say.
const KEYBOARD_INTERRUPT: u8 = 1 << 0;
const POINTER_INTERRUPT: u8 = 1 << 1;
const KEYBOARD_OFF: u8 = 1 << 4;
const POINTER_OFF: u8 = 1 << 5;
const TRANSLATE: u8 = 1 << 6;

// What a device answers.
const ACKNOWLEDGED: u8 = 0xfa;
const SEND_AGAIN: u8 = 0xfe;
const SELF_TEST_PASSED: u8 = 0xaa;

// What either device is told.
/// The keyboard scans its keys; the pointing device reports its movement.
const ENABLE: u8 = 0xf4;
const RESET: u8 = 0xff;
// The keyboard.
const INDICATORS: u8 = 0xed;
const TYPEMATIC: u8 = 0xf3;
/// A second before a held key repeats, and then twice a second: the slowest there is, since every repeat is an
/// interrupt for a byte that changes nothing.
const TYPEMATIC_SLOWEST: u8 = 0x7f;
/// Stop scanning, forget what is buffered, and go back to the defaults.
const KEYBOARD_QUIET: u8 = 0xf5;
// The pointing device.
const RESOLUTION: u8 = 0xe8;
/// Eight counts a millimetre, the resolution Linux runs every PS/2 pointing device at; a reset leaves four.
const RESOLUTION_EIGHT: u8 = 3;
const IDENTIFY: u8 = 0xf2;
const SAMPLE_RATE: u8 = 0xf3;
/// Back to the defaults, one of which is not reporting. To a keyboard, if the controller turned out to pass the
/// byte there, it means the defaults too, and leaves it scanning.
const POINTER_DEFAULTS: u8 = 0xf6;
/// These three sample rates in a row ask a mouse with a wheel to report it; it then identifies itself as
/// `WHEEL_MOUSE` and sends four-byte packets. A device without a wheel takes them as three sample rates.
const WHEEL_KNOCK: [u8; 3] = [200, 100, 80];
const WHEEL_MOUSE: u8 = 3;
/// The sample rate to run at, which is also the default: the knock leaves its last rate behind.
const REPORTS_A_SECOND: u8 = 100;

const MS: u64 = 1_000_000;
/// How long the controller may take to accept a byte or answer a command of its own.
const CONTROLLER_NS: u64 = 500 * MS;
/// How long a device may take to acknowledge a byte: a byte each way is about two milliseconds on the wire.
const ACKNOWLEDGE_NS: u64 = 200 * MS;
/// A reset is acknowledged more slowly by some devices.
const RESET_ACKNOWLEDGE_NS: u64 = 1000 * MS;
/// How long a device's self-test after a reset may take. Mice take about half a second.
const SELF_TEST_NS: u64 = 2000 * MS;
/// How long a byte that follows another in an answer may take.
const NEXT_NS: u64 = 500 * MS;
/// Between looks at the status register while waiting for it to change.
const POLL_NS: u64 = 200_000;
/// A byte is sent at most this often when the device keeps asking for it again.
const SENDS: usize = 3;
/// Bytes thrown away before the output buffer counts as never emptying. The controller holds one and a device
/// buffers sixteen.
const DRAIN: usize = 32;
/// The configuration byte is believed when two reads running agree, within this many reads.
const CONFIGURATION_READS: usize = 8;
/// Bytes `serve` reads before it lets its caller look at something else.
const BURST: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Device {
    Keyboard,
    Pointer,
}
impl Device {
    /// Whose byte the output buffer holds.
    fn sent(status: u8) -> Self {
        if status & FROM_POINTER != 0 { Device::Pointer } else { Device::Keyboard }
    }
}

/// What a device made of a byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Acknowledged,
    /// It kept asking for the byte again.
    Refused,
    /// Nothing came back.
    Silent,
}

/// Why the controller cannot be served.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Nothing is at its ports: they read as an empty bus does, a full output buffer however often it is emptied.
    Absent,
    /// It doesn't take a byte, or doesn't answer a command.
    Stuck,
}

/// How the keyboard was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyboardFound {
    /// It acknowledged its setup.
    Answers,
    /// Nothing acknowledged. Its port is listened to all the same: a keyboard that only doesn't answer still types.
    Silent,
    /// The controller will not translate, so the keyboard's bytes are not the codes `Keyboard` reads. Its port is
    /// left off rather than read wrongly.
    Untranslated,
}

/// How the pointing device was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerFound {
    /// The controller has no second port.
    NoPort,
    /// Nothing on the port answers. A device plugged in later announces itself, and is set up then.
    NoDevice,
    Plain,
    Wheel,
}

/// The controller with both its devices, as served.
pub struct Controller<B: Bus> {
    bus: B,
    /// The configuration byte while the devices are served.
    serving: u8,
    keys: Keyboard,
    keyboard: KeyboardFound,
    scanning_ack: bool,
    stream: Stream,
    pointer_port: bool,
    overruns: u32,
    /// Bytes read and thrown away because no device was set up to send them.
    discarded: usize,
}

impl<B: Bus> Controller<B> {
    /// Takes the controller as an earlier owner left it (the BIOS, or a run of this driver that stopped or died at
    /// any point) and sets up both devices. On return both report and both can interrupt.
    pub fn start(bus: B, sink: &mut impl Sink) -> Result<Self, Fault> {
        Self::setup(bus, sink, false)
    }

    /// As at startup, but also verify the controller will retain the interrupt/translation bits
    /// before reopening the clocks. A controller that only works by polling isn't a successful wake.
    pub fn reactivate(bus: B, sink: &mut impl Sink) -> Result<Self, Fault> {
        Self::setup(bus, sink, true)
    }

    fn setup(bus: B, sink: &mut impl Sink, waking: bool) -> Result<Self, Fault> {
        let mut this = Self {
            bus,
            serving: 0,
            keys: Keyboard::default(),
            keyboard: KeyboardFound::Silent,
            scanning_ack: false,
            stream: Stream::idle(),
            pointer_port: false,
            overruns: 0,
            discarded: 0,
        };
        if !this.drain() {
            return Err(Fault::Absent);
        }
        // Both devices are kept from sending first, so that what the controller answers below is the controller's.
        // A command also ends the wait for a data byte that an earlier run's command may have left the controller
        // in; where it doesn't, the configuration write below is the first byte written to port 0x60 and follows a
        // command of its own.
        this.order(KEYBOARD_PORT_OFF)?;
        this.order(POINTER_PORT_OFF)?;
        let found = this.configuration()?;
        let quiet = (found | KEYBOARD_OFF | POINTER_OFF | TRANSLATE) & !(KEYBOARD_INTERRUPT | POINTER_INTERRUPT);
        this.configure(quiet)?;
        let translated = this.configuration()? & TRANSLATE != 0;
        // A controller with a second port takes its off bit back when told to turn the port on.
        this.order(POINTER_PORT_ON)?;
        this.pointer_port = this.configuration()? & POINTER_OFF == 0;
        this.order(POINTER_PORT_OFF)?;

        this.serving = quiet;
        if translated {
            // The keyboard answers only while its port is on. Nothing interrupts yet: its setup is polled.
            this.configure(quiet & !KEYBOARD_OFF)?;
            this.keyboard_setup(sink);
            this.serving = this.serving & !KEYBOARD_OFF | KEYBOARD_INTERRUPT;
        } else {
            this.keyboard = KeyboardFound::Untranslated;
            sink.log(format_args!("keyboard: the controller will not translate its codes (configuration {quiet:#04x}); not served"));
        }
        if this.pointer_port {
            this.serving = this.serving & !POINTER_OFF | POINTER_INTERRUPT;
        }
        if waking {
            // A device byte can masquerade as the CCB if clocks run during the readback.
            let inhibit = this.serving | KEYBOARD_OFF | POINTER_OFF;
            this.configure(inhibit)?;
            let mask = TRANSLATE | KEYBOARD_OFF | POINTER_OFF | KEYBOARD_INTERRUPT | POINTER_INTERRUPT;
            if this.configuration()? & mask != inhibit & mask {
                return Err(Fault::Stuck);
            }
        }
        // Not read back: the keyboard may be typing by now, and a key would pass for the answer.
        this.configure(this.serving)?;
        if this.pointer_port {
            this.pointer_setup(sink);
        } else {
            sink.log(format_args!("pointing device: the controller has no port for one"));
        }
        Ok(this)
    }

    pub fn keyboard(&self) -> KeyboardFound {
        self.keyboard
    }
    pub fn pointer(&self) -> PointerFound {
        match (self.pointer_port, self.stream.wheel()) {
            (false, _) => PointerFound::NoPort,
            (true, None) => PointerFound::NoDevice,
            (true, Some(false)) => PointerFound::Plain,
            (true, Some(true)) => PointerFound::Wheel,
        }
    }

    /// Whether the start found a keyboard that answers and a pointing device: what every laptop has. Less may be the
    /// BIOS answering in the controller's place (`crate`, "Before the USB driver").
    pub fn whole(&self) -> bool {
        self.keyboard == KeyboardFound::Answers && matches!(self.pointer(), PointerFound::Plain | PointerFound::Wheel)
    }

    /// A partial boot remains usable, but a missing keyboard scan-enable acknowledgement
    /// must not pass suspend preflight or be reported as a successful wake.
    pub fn sleep_ready(&self) -> bool {
        self.whole() && self.scanning_ack
    }

    /// How many bytes the devices sent that were thrown away, unread, while they were set up: what was on its way
    /// when the start began, and what came before a device acknowledged that it was told to stop.
    pub fn discarded(&self) -> usize {
        self.discarded
    }

    /// Whether the controller holds a byte to read.
    pub fn pending(&mut self) -> bool {
        self.bus.status() & OUTPUT_FULL != 0
    }

    /// Takes what the controller holds to the sink. False if it stopped with more still there, so that a device
    /// that never stops sending cannot keep the caller from everything else.
    pub fn serve(&mut self, sink: &mut impl Sink) -> bool {
        let now = self.bus.now();
        for _ in 0..BURST {
            let status = self.bus.status();
            if status & OUTPUT_FULL == 0 {
                return true;
            }
            // The error bits (parity, timeout) are not looked at: a controller that sets one puts 0xff in the
            // buffer, which is no key and no packet's start, and some laptops set them on good bytes.
            let byte = self.bus.read();
            match Device::sent(status) {
                Device::Keyboard => self.key(byte, sink),
                Device::Pointer => self.movement(byte, now, sink),
            }
        }
        false
    }

    /// Lets go of what is held and leaves the controller as the next owner should find it: neither device can
    /// interrupt or send. True if the controller says so itself when asked.
    pub fn stop(&mut self, sink: &mut impl Sink) -> bool {
        self.keys.release(|report, last| sink.keyboard(report, last));
        sink.released(true, true);
        let quiet = (self.serving | KEYBOARD_OFF | POINTER_OFF) & !(KEYBOARD_INTERRUPT | POINTER_INTERRUPT);
        let held = self.configure(quiet).and_then(|()| self.configuration());
        let drained = self.drain();
        match held {
            Ok(held) => {
                sink.log(format_args!("controller left quiet: configuration {held:#04x}"));
                drained && held & (KEYBOARD_INTERRUPT | POINTER_INTERRUPT | KEYBOARD_OFF | POINTER_OFF) == KEYBOARD_OFF | POINTER_OFF
            }
            Err(fault) => {
                sink.log(format_args!("controller could not be left quiet: {fault:?}"));
                false
            }
        }
    }

    fn key(&mut self, byte: u8, sink: &mut impl Sink) {
        // Its port is off, but a controller odd enough not to translate may not honour that either.
        if self.keyboard == KeyboardFound::Untranslated {
            return;
        }
        match self.keys.byte(byte, |report, last| sink.keyboard(report, last)) {
            Some(Event::Restarted) => {
                sink.released(true, false);
                sink.log(format_args!("keyboard: restarted; its keys are let go"));
            }
            Some(Event::Overrun) => {
                sink.released(true, false);
                self.overruns += 1;
                if self.overruns.is_power_of_two() {
                    sink.log(format_args!("keyboard: lost key codes; its keys are let go ({} times so far)", self.overruns));
                }
            }
            None => {}
        }
    }

    fn movement(&mut self, byte: u8, now: u64, sink: &mut impl Sink) {
        match self.stream.byte(byte, now) {
            Step::Packet(packet) => sink.pointer(packet),
            Step::Restarted => {
                sink.released(false, true);
                sink.log(format_args!("pointing device: restarted"));
                self.pointer_setup(sink);
            }
            Step::Pending => {}
        }
    }

    /// Leaves the keyboard scanning, with no indicator lit and the slowest repeat.
    fn keyboard_setup(&mut self, sink: &mut impl Sink) {
        // Quiet first: the keyboard drops what it has buffered, which may start in the middle of a key's sequence,
        // and no key arrives among the answers (what does arrive before its acknowledgement is dropped here). A
        // keyboard an earlier run left waiting for a command's second byte may take this for it, so it is said twice.
        if self.send(Device::Keyboard, KEYBOARD_QUIET, ACKNOWLEDGE_NS, sink) == Answer::Silent {
            self.keyboard = KeyboardFound::Silent;
            sink.log(format_args!("keyboard: none that answers; its port is listened to all the same"));
            return;
        }
        self.keyboard = KeyboardFound::Answers;
        self.send(Device::Keyboard, KEYBOARD_QUIET, ACKNOWLEDGE_NS, sink);
        // The indicators stay dark: which locks are on is the window server's to know, and the seat has no way back
        // (a USB keyboard's stay dark too). Said once all the same, because a laptop's embedded keypad follows the
        // Num Lock indicator: left lit by the BIOS, it would turn letters into digits.
        self.set(Device::Keyboard, INDICATORS, 0, sink);
        self.set(Device::Keyboard, TYPEMATIC, TYPEMATIC_SLOWEST, sink);
        self.scanning_ack = self.send(Device::Keyboard, ENABLE, ACKNOWLEDGE_NS, sink) == Answer::Acknowledged;
        if !self.scanning_ack {
            sink.log(format_args!("keyboard: did not acknowledge being told to scan"));
        }
    }

    /// Takes the pointing device from whatever state it is in to reporting, if one answers.
    fn pointer_setup(&mut self, sink: &mut impl Sink) {
        self.stream = Stream::idle();
        match self.pointer_wake(sink) {
            Some(wheel) => {
                self.stream = Stream::reporting(wheel);
                sink.log(format_args!("pointing device: reporting{}", if wheel { ", with a wheel" } else { "" }));
            }
            None => sink.log(format_args!("pointing device: none that answers")),
        }
    }

    /// The setup itself: whether the device has a wheel, or None if it stopped answering on the way.
    fn pointer_wake(&mut self, sink: &mut impl Sink) -> Option<bool> {
        // Quiet first, as for the keyboard. A device left waiting for a command's second byte may take this for it;
        // the reset that follows is then the first command it hears, and puts everything back whichever happened.
        self.tell(POINTER_DEFAULTS, sink)?;
        if self.send(Device::Pointer, RESET, RESET_ACKNOWLEDGE_NS, sink) == Answer::Acknowledged {
            // Its self-test result, then its id. A device that sends neither may still take the rest.
            if self.reply(Device::Pointer, SELF_TEST_NS, sink, |byte| byte == SELF_TEST_PASSED).is_some() {
                self.reply(Device::Pointer, NEXT_NS, sink, |_| true);
            } else {
                sink.log(format_args!("pointing device: no self-test result after its reset"));
            }
        }
        for rate in WHEEL_KNOCK {
            self.tell(SAMPLE_RATE, sink)?;
            self.tell(rate, sink)?;
        }
        self.tell(IDENTIFY, sink)?;
        // Its id is no acknowledgement: one of those here is an earlier answer that came late, and is passed over.
        let wheel = self.reply(Device::Pointer, NEXT_NS, sink, |id| id != ACKNOWLEDGED) == Some(WHEEL_MOUSE);
        self.tell(RESOLUTION, sink)?;
        self.tell(RESOLUTION_EIGHT, sink)?;
        self.tell(SAMPLE_RATE, sink)?;
        self.tell(REPORTS_A_SECOND, sink)?;
        // Last, so that no packet is in flight while an answer is waited for.
        self.tell(ENABLE, sink)?.then_some(wheel)
    }

    /// Sends the pointing device a byte: whether it acknowledged it, or None if nothing answers.
    fn tell(&mut self, byte: u8, sink: &mut impl Sink) -> Option<bool> {
        match self.send(Device::Pointer, byte, ACKNOWLEDGE_NS, sink) {
            Answer::Silent => None,
            answer => Some(answer == Answer::Acknowledged),
        }
    }

    /// Sends a command and its one parameter. A device that will not have the command is left as it is.
    fn set(&mut self, to: Device, command: u8, value: u8, sink: &mut impl Sink) {
        if self.send(to, command, ACKNOWLEDGE_NS, sink) == Answer::Acknowledged {
            self.send(to, value, ACKNOWLEDGE_NS, sink);
        }
    }

    /// Sends a device one byte and waits `patience` for its acknowledgement.
    fn send(&mut self, to: Device, byte: u8, patience: u64, sink: &mut impl Sink) -> Answer {
        for _ in 0..SENDS {
            let written = match to {
                Device::Keyboard => self.accept(),
                Device::Pointer => self.order(TO_POINTER).and_then(|()| self.accept()),
            };
            if written.is_err() {
                return Answer::Silent;
            }
            self.bus.write(byte);
            match self.reply(to, patience, sink, |answer| matches!(answer, ACKNOWLEDGED | SEND_AGAIN)) {
                Some(ACKNOWLEDGED) => return Answer::Acknowledged,
                Some(_) => {}
                None => return Answer::Silent,
            }
        }
        Answer::Refused
    }

    /// Waits up to `patience` for a byte from `from` that is `wanted`. Its other bytes are what it was sending
    /// before it heard what it was told, and are dropped. The other device is not kept waiting: the keyboard's keys
    /// go on to the sink while the pointing device is set up. (The pointing device has nothing to say while the
    /// keyboard is: that is before its port is on.)
    fn reply(&mut self, from: Device, patience: u64, sink: &mut impl Sink, wanted: impl Fn(u8) -> bool) -> Option<u8> {
        let end = self.bus.now().saturating_add(patience);
        loop {
            let status = self.bus.status();
            if status & OUTPUT_FULL != 0 {
                let byte = self.bus.read();
                match Device::sent(status) {
                    device if device == from && wanted(byte) => return Some(byte),
                    Device::Keyboard if from == Device::Pointer => self.key(byte, sink),
                    _ => self.discarded += 1,
                }
            } else {
                self.bus.pause(POLL_NS);
            }
            if self.bus.now() >= end {
                return None;
            }
        }
    }

    /// Reads the configuration byte. A device's byte can get into the output buffer ahead of the answer, so an
    /// answer is believed when it comes twice running.
    fn configuration(&mut self) -> Result<u8, Fault> {
        let mut last = None;
        for _ in 0..CONFIGURATION_READS {
            if !self.drain() {
                return Err(Fault::Stuck);
            }
            self.order(READ_CONFIGURATION)?;
            let byte = self.answer()?;
            if last == Some(byte) {
                return Ok(byte);
            }
            last = Some(byte);
        }
        Err(Fault::Stuck)
    }

    fn configure(&mut self, configuration: u8) -> Result<(), Fault> {
        self.order(WRITE_CONFIGURATION)?;
        self.accept()?;
        self.bus.write(configuration);
        Ok(())
    }

    /// Gives the controller a command.
    fn order(&mut self, command: u8) -> Result<(), Fault> {
        self.accept()?;
        self.bus.command(command);
        Ok(())
    }

    /// Waits until the controller can take a byte: it has taken the one before.
    fn accept(&mut self) -> Result<(), Fault> {
        let end = self.bus.now().saturating_add(CONTROLLER_NS);
        while self.bus.status() & INPUT_FULL != 0 {
            if self.bus.now() >= end {
                return Err(Fault::Stuck);
            }
            self.bus.pause(POLL_NS);
        }
        Ok(())
    }

    /// The controller's answer to a command of its own.
    fn answer(&mut self) -> Result<u8, Fault> {
        let end = self.bus.now().saturating_add(CONTROLLER_NS);
        while self.bus.status() & OUTPUT_FULL == 0 {
            if self.bus.now() >= end {
                return Err(Fault::Stuck);
            }
            self.bus.pause(POLL_NS);
        }
        Ok(self.bus.read())
    }

    /// Throws away what the output buffer holds, and what follows it there at once. False if it never empties.
    fn drain(&mut self) -> bool {
        for _ in 0..DRAIN {
            if self.bus.status() & OUTPUT_FULL == 0 {
                return true;
            }
            self.bus.read();
            self.discarded += 1;
            self.bus.pause(POLL_NS);
        }
        self.bus.status() & OUTPUT_FULL == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Machine, Wire, at};

    #[derive(Default)]
    struct Seen {
        reports: Vec<[u8; 8]>,
        packets: Vec<Packet>,
        released: Vec<(bool, bool)>,
        log: Vec<String>,
    }
    impl Sink for Seen {
        fn keyboard(&mut self, report: &[u8; 8], last: &[u8; 8]) {
            assert_eq!(self.reports.last().unwrap_or(&[0; 8]), last, "each report follows the one before");
            self.reports.push(*report);
        }
        fn pointer(&mut self, packet: Packet) {
            self.packets.push(packet);
        }
        fn released(&mut self, keyboard: bool, pointer: bool) {
            self.released.push((keyboard, pointer));
        }
        fn log(&mut self, line: fmt::Arguments) {
            self.log.push(line.to_string());
        }
    }
    impl Seen {
        /// The usages down in each report, modifiers apart.
        fn keys(&self) -> Vec<Vec<u8>> {
            self.reports.iter().map(|report| report[2..].iter().copied().filter(|key| *key != 0).collect()).collect()
        }
    }

    fn started(machine: Machine) -> (Wire, Controller<Wire>, Seen) {
        let wire = Wire::new(machine);
        let mut seen = Seen::default();
        let controller = Controller::start(wire.clone(), &mut seen).expect("start");
        (wire, controller, seen)
    }
    /// Lets `ms` pass, serving as the driver's loop does when interrupts come.
    fn run(wire: &Wire, controller: &mut Controller<Wire>, seen: &mut Seen, ms: u64) {
        let end = wire.now() + ms * MS;
        while wire.now() < end {
            controller.serve(seen);
            wire.clone().pause(POLL_NS);
        }
    }
    const MOVED: Packet = Packet { buttons: 0, dx: 3, dy: -2, wheel: 0 };

    #[test]
    fn a_start_sets_up_both_devices_and_lets_them_interrupt() {
        let (wire, mut controller, mut seen) = started(Machine::pc());
        assert_eq!((controller.keyboard(), controller.pointer()), (KeyboardFound::Answers, PointerFound::Wheel));
        assert_eq!(controller.discarded(), 0, "nothing was on its way");
        wire.with(|machine| {
            assert_eq!(machine.configuration & 0x73, 0x43, "both interrupts on, both ports on, translating");
            let keyboard = machine.keyboard.as_ref().unwrap();
            assert!(keyboard.scanning);
            assert_eq!((keyboard.indicators, keyboard.typematic), (0, 0x7f));
            let mouse = machine.mouse.as_ref().unwrap();
            assert!(mouse.reporting);
            assert_eq!((mouse.id, mouse.rate, mouse.resolution), (3, 100, 3));
        });
        // And then keys and movement arrive, the wheel with them.
        wire.with(|machine| {
            machine.keys(at(1), &[0x1e, 0x9e, 0xe0, 0x48, 0xe0, 0xc8]);
            machine.moves(at(2), 0, 3, 2, -1);
        });
        run(&wire, &mut controller, &mut seen, 50);
        assert_eq!(seen.keys(), [vec![0x04], vec![], vec![0x52], vec![]]);
        assert_eq!(seen.packets, [Packet { wheel: 1, ..MOVED }]);
        assert!(seen.released.is_empty());
    }

    #[test]
    fn translation_is_turned_on_where_it_was_off() {
        let (wire, mut controller, mut seen) = started(Machine { configuration: 0x25, ..Machine::pc() });
        assert_eq!(controller.keyboard(), KeyboardFound::Answers);
        wire.with(|machine| {
            assert_eq!(machine.configuration, 0x47, "translating, and the bit nothing here is about kept");
            machine.keys(at(1), &[0x1c]);
        });
        run(&wire, &mut controller, &mut seen, 10);
        assert_eq!(seen.keys(), [vec![0x28]]);
    }

    #[test]
    fn the_controller_is_only_told_what_a_laptop_takes() {
        let (wire, ..) = started(Machine::pc());
        wire.with(|machine| {
            let commands: Vec<u8> = machine.written.iter().filter(|(command, _)| *command).map(|(_, byte)| *byte).collect();
            assert!(commands.iter().all(|command| matches!(command, 0x20 | 0x60 | 0xa7 | 0xa8 | 0xad | 0xd4)), "{commands:02x?}");
            // The first byte for port 0x60 is a configuration, straight after its command.
            let first = machine.written.iter().position(|(command, _)| !command).unwrap();
            assert_eq!(machine.written[first - 1], (true, 0x60));
            // Neither device is asked for anything a plain one lacks.
            let keyboard: Vec<u8> = machine.keyboard.as_ref().unwrap().heard.clone();
            assert_eq!(keyboard, [0xf5, 0xf5, 0xed, 0x00, 0xf3, 0x7f, 0xf4]);
            let mouse: Vec<u8> = machine.mouse.as_ref().unwrap().heard.clone();
            assert_eq!(mouse, [0xf6, 0xff, 0xf3, 200, 0xf3, 100, 0xf3, 80, 0xf2, 0xe8, 3, 0xf3, 100, 0xf4]);
        });
    }

    #[test]
    fn nothing_at_the_ports_is_no_controller() {
        let mut seen = Seen::default();
        let absent = Wire::new(Machine { present: false, ..Machine::pc() });
        assert_eq!(Controller::start(absent.clone(), &mut seen).err(), Some(Fault::Absent));
        absent.with(|machine| assert!(machine.written.is_empty(), "nothing is written to ports nothing answers at"));
        let stuck = Wire::new(Machine { stuck: true, ..Machine::pc() });
        assert_eq!(Controller::start(stuck, &mut seen).err(), Some(Fault::Stuck));
    }

    #[test]
    fn a_controller_with_one_port_serves_the_keyboard() {
        let (wire, mut controller, mut seen) = started(Machine { pointer_port: false, mouse: None, ..Machine::pc() });
        assert_eq!((controller.keyboard(), controller.pointer()), (KeyboardFound::Answers, PointerFound::NoPort));
        wire.with(|machine| {
            assert_eq!(machine.configuration & 0x53, 0x41, "the keyboard's interrupt and port on, the other interrupt off");
            // The command that would pass a byte on is never given: here the byte would go to the keyboard.
            assert!(!machine.written.contains(&(true, 0xd4)));
            machine.keys(at(1), &[0x1e]);
        });
        run(&wire, &mut controller, &mut seen, 10);
        assert_eq!(seen.keys(), [vec![0x04]]);
    }

    #[test]
    fn a_second_port_with_nothing_on_it_waits_for_a_device() {
        let (wire, mut controller, mut seen) = started(Machine { mouse: None, ..Machine::pc() });
        assert_eq!(controller.pointer(), PointerFound::NoDevice);
        wire.with(|machine| assert_eq!(machine.configuration & 0x73, 0x43, "the port and its interrupt are on all the same"));
        // One is plugged in: it announces itself and is set up.
        wire.with(|machine| machine.plug(at(5), false));
        run(&wire, &mut controller, &mut seen, 2000);
        assert_eq!(controller.pointer(), PointerFound::Plain);
        wire.with(|machine| machine.moves(at(1), 1, 3, 2, 0));
        run(&wire, &mut controller, &mut seen, 20);
        assert_eq!(seen.packets, [Packet { buttons: 1, ..MOVED }]);
    }

    #[test]
    fn a_mouse_without_a_wheel_sends_three_bytes() {
        let (wire, mut controller, mut seen) = started(Machine::pc().wheel(false));
        assert_eq!(controller.pointer(), PointerFound::Plain);
        wire.with(|machine| {
            assert_eq!(machine.mouse.as_ref().unwrap().id, 0);
            machine.moves(at(1), 2, 3, 2, 0);
            machine.moves(at(2), 0, 3, 2, 0);
        });
        run(&wire, &mut controller, &mut seen, 20);
        assert_eq!(seen.packets, [Packet { buttons: 2, ..MOVED }, MOVED]);
    }

    #[test]
    fn a_keyboard_that_does_not_answer_is_still_listened_to() {
        let (wire, mut controller, mut seen) = started(Machine::pc().mute_keyboard());
        assert_eq!((controller.keyboard(), controller.pointer()), (KeyboardFound::Silent, PointerFound::Wheel));
        wire.with(|machine| {
            assert_eq!(machine.keyboard.as_ref().unwrap().heard, [0xf5], "one try, and no more is asked of it");
            assert_eq!(machine.configuration & 0x53, 0x43);
            machine.keys(at(1), &[0x1e]);
        });
        run(&wire, &mut controller, &mut seen, 10);
        assert_eq!(seen.keys(), [vec![0x04]]);
    }

    #[test]
    fn a_start_copes_with_what_a_dead_run_left() {
        // The run before died with both devices live: half a key's sequence and a packet's first bytes unread, the
        // keyboard waiting for an indicator byte, the mouse for a sample rate, in wheel mode.
        for wanting in [None, Some(0x60), Some(0xd4)] {
            let mut machine = Machine::pc();
            machine.configuration = 0x47;
            machine.wanting = wanting;
            machine.keyboard.as_mut().unwrap().waiting = Some(0xed);
            machine.keyboard.as_mut().unwrap().indicators = 2;
            let mouse = machine.mouse.as_mut().unwrap();
            (mouse.waiting, mouse.reporting, mouse.id) = (Some(0xf3), true, 3);
            machine.keys(0, &[0x48, 0xe0, 0xc8, 0x1e]);
            machine.moves(0, 1, 5, 5, 0);
            machine.moves(0, 1, 5, 5, 0);
            let (wire, mut controller, mut seen) = started(machine);
            assert_eq!((controller.keyboard(), controller.pointer()), (KeyboardFound::Answers, PointerFound::Wheel), "{wanting:?}");
            wire.with(|machine| {
                assert_eq!(machine.configuration & 0x73, 0x43, "{wanting:?}");
                assert_eq!(machine.wanting, None);
                let keyboard = machine.keyboard.as_ref().unwrap();
                assert!(keyboard.scanning && keyboard.indicators == 0 && keyboard.typematic == 0x7f, "{wanting:?}");
                let mouse = machine.mouse.as_ref().unwrap();
                assert!(mouse.reporting && mouse.id == 3 && mouse.rate == 100, "{wanting:?}");
                // The reset was heard as a reset, not as the sample rate the mouse was waiting for.
                assert_eq!(mouse.resets, 1, "{wanting:?}");
            });
            // None of what was left unread was taken for a key or a movement: it was thrown away.
            assert!(seen.reports.is_empty() && seen.packets.is_empty(), "{wanting:?}: {:?} {:?}", seen.reports, seen.packets);
            assert!(controller.discarded() >= 4, "{wanting:?}: {}", controller.discarded());
            wire.with(|machine| {
                machine.keys(at(1), &[0xe0, 0x48]);
                machine.moves(at(2), 0, 3, 2, 0);
            });
            run(&wire, &mut controller, &mut seen, 20);
            assert_eq!((seen.keys(), &seen.packets[..]), (vec![vec![0x52]], &[MOVED][..]), "{wanting:?}");
        }
    }

    #[test]
    fn a_start_copes_with_what_a_stopped_run_left() {
        let (wire, mut controller, mut seen) = started(Machine::pc());
        assert!(controller.stop(&mut seen));
        let machine = wire.take();
        assert_eq!(machine.configuration & 0x33, 0x30);
        let (wire, controller, _) = started(machine);
        assert_eq!((controller.keyboard(), controller.pointer()), (KeyboardFound::Answers, PointerFound::Wheel));
        wire.with(|machine| assert_eq!(machine.configuration & 0x73, 0x43));
    }

    #[test]
    fn a_keyboard_that_drops_a_half_said_command_is_set_up_the_same() {
        // A real keyboard, told a command where it waited for a parameter, gives up the old command and does the
        // new one; QEMU's takes the byte as the parameter.
        for aborts in [false, true] {
            let mut machine = Machine::pc();
            let keyboard = machine.keyboard.as_mut().unwrap();
            (keyboard.waiting, keyboard.aborts, keyboard.typematic) = (Some(0xf3), aborts, 0x20);
            let (wire, ..) = started(machine);
            wire.with(|machine| {
                let keyboard = machine.keyboard.as_ref().unwrap();
                assert!(keyboard.scanning && keyboard.typematic == 0x7f && keyboard.waiting.is_none(), "{aborts}");
            });
        }
    }

    #[test]
    fn a_byte_a_device_asks_for_again_is_sent_again() {
        let mut machine = Machine::pc();
        machine.keyboard.as_mut().unwrap().refuse = 1;
        machine.mouse.as_mut().unwrap().refuse = 2;
        let (wire, controller, _) = started(machine);
        assert_eq!((controller.keyboard(), controller.pointer()), (KeyboardFound::Answers, PointerFound::Wheel));
        wire.with(|machine| {
            assert_eq!(machine.keyboard.as_ref().unwrap().heard[..3], [0xf5, 0xf5, 0xf5]);
            assert_eq!(machine.mouse.as_ref().unwrap().heard[..4], [0xf6, 0xf6, 0xf6, 0xff]);
        });
    }

    #[test]
    fn keys_typed_while_the_pointing_device_is_set_up_are_not_kept_waiting() {
        let mut machine = Machine::pc();
        // The mouse's self-test takes 400 ms; the keyboard is done long before.
        machine.keys(100 * MS, &[0x2a, 0x1e]);
        machine.keys(300 * MS, &[0x9e, 0xaa]);
        let (wire, controller, seen) = started(machine);
        assert_eq!(controller.pointer(), PointerFound::Wheel);
        assert_eq!(seen.reports.iter().map(|report| (report[0], report[2])).collect::<Vec<_>>(), [(2, 0), (2, 4), (2, 0), (0, 0)]);
        assert!(wire.now() > 400 * MS);
        wire.with(|machine| assert!(machine.mouse.as_ref().unwrap().reporting));
    }

    #[test]
    fn what_is_typed_and_moved_before_setup_ends_is_dropped_whole() {
        // The second time the keyboard also waits for a parameter, and takes the first thing it is told for it.
        for waiting in [None, Some(0xed)] {
            let mut machine = Machine::pc();
            machine.keyboard.as_mut().unwrap().waiting = waiting;
            machine.mouse.as_mut().unwrap().reporting = true;
            // From the first instant until well after, the keyboard sends a key's sequences back to back, so that
            // whatever is read between two of its bytes splits one, and the mouse a movement every eight
            // milliseconds.
            for step in 0..250 {
                machine.keys(step * 4 * MS, &[0xe0, 0x4d, 0xe0, 0xcd]);
                machine.moves(step * 8 * MS + 4 * MS, 0, 1, 1, 0);
            }
            let (wire, mut controller, mut seen) = started(machine);
            run(&wire, &mut controller, &mut seen, 1300);
            assert!(seen.reports.len() > 100 && seen.packets.len() > 50, "{waiting:?}: {} {}", seen.reports.len(), seen.packets.len());
            // Only Right, pressed and let go in turn: never the keypad's 6 that half its sequence would be.
            let right = |at: usize, report: &[u8; 8]| report[2..] == [if at % 2 == 0 { 0x4f } else { 0 }, 0, 0, 0, 0, 0];
            assert!(seen.reports.iter().enumerate().all(|(at, report)| right(at, report)), "{waiting:?}: {:02x?}", seen.reports);
            // Only whole movements: a packet read from its middle would have other numbers.
            assert!(seen.packets.iter().all(|packet| *packet == Packet { buttons: 0, dx: 1, dy: -1, wheel: 0 }), "{waiting:?}: {:?}", seen.packets);
        }
    }

    #[test]
    fn a_stop_lets_go_and_leaves_the_controller_quiet() {
        let (wire, mut controller, mut seen) = started(Machine::pc());
        wire.with(|machine| {
            machine.keys(at(1), &[0x1d, 0x1e]);
            machine.moves(at(2), 1, 0, 0, 0);
        });
        run(&wire, &mut controller, &mut seen, 20);
        assert_eq!(seen.reports.len(), 2);
        // More arrives as the stop begins; it is not read as input.
        wire.with(|machine| machine.keys(at(0), &[0x30]));
        assert!(controller.stop(&mut seen));
        assert_eq!(seen.reports.last(), Some(&[0; 8]));
        assert_eq!(seen.released, [(true, true)]);
        wire.with(|machine| {
            assert_eq!(machine.configuration & 0x33, 0x30, "no interrupts, both ports off");
            assert_eq!(machine.status() & 1, 0, "nothing left in the output buffer");
        });
        assert_eq!(seen.reports.len(), 3);
    }

    #[test]
    fn sleep_reactivation_requires_devices_to_answer_again_after_controller_state_is_lost() {
        let (wire, mut controller, mut seen) = started(Machine::pc());
        assert!(controller.sleep_ready());
        assert!(controller.stop(&mut seen));
        // Stand-in for controller defaults replacing our quiet CCB during S3.
        wire.with(|m| *m = Machine::pc());
        let mut back = Controller::reactivate(wire.clone(), &mut seen).unwrap();
        assert!(back.sleep_ready());
        wire.with(|m| {
            m.keys(at(1), &[0x1e, 0x9e]);
            m.moves(at(3), 0, 3, 2, 0);
        });
        run(&wire, &mut back, &mut seen, 20);
        assert_eq!(seen.keys(), [vec![4], vec![]]);
        assert_eq!(seen.packets, [MOVED]);
        assert!(back.stop(&mut seen));
        wire.with(|m| *m = Machine::pc().mute_keyboard());
        assert!(!Controller::reactivate(wire.clone(), &mut seen).unwrap().sleep_ready());
        wire.with(|m| *m = Machine { irq_bits_ignored: true, ..Machine::pc() });
        assert!(matches!(Controller::reactivate(wire, &mut seen), Err(Fault::Stuck)));
    }

    #[test]
    fn a_pointing_device_that_restarts_is_set_up_again() {
        let (wire, mut controller, mut seen) = started(Machine::pc());
        wire.with(|machine| {
            machine.moves(at(1), 1, 3, 2, 0);
            machine.plug(at(10), true);
            // Typed during the new setup.
            machine.keys(at(200), &[0x1e]);
        });
        run(&wire, &mut controller, &mut seen, 1500);
        assert_eq!(seen.released, [(false, true)], "the button it held is let go");
        assert_eq!(seen.keys(), [vec![0x04]]);
        assert_eq!(controller.pointer(), PointerFound::Wheel);
        wire.with(|machine| {
            assert!(machine.mouse.as_ref().unwrap().reporting);
            machine.moves(at(1), 0, 3, 2, 0);
        });
        run(&wire, &mut controller, &mut seen, 20);
        assert_eq!(seen.packets, [Packet { buttons: 1, ..MOVED }, MOVED]);
    }

    #[test]
    fn a_start_after_the_bios_lets_go_finds_what_it_answered_for() {
        // The BIOS's stand-in answers for a keyboard and has no second port; the controller behind it has the stick.
        let (wire, mut controller, mut seen) = started(Machine { pointer_port: false, mouse: None, ..Machine::pc() });
        assert_eq!(controller.pointer(), PointerFound::NoPort);
        assert!(!controller.whole());
        assert!(controller.stop(&mut seen));
        let mut machine = wire.take();
        (machine.pointer_port, machine.mouse) = (true, Machine::pc().mouse);
        let (wire, mut controller, mut seen) = started(machine);
        assert!(controller.whole());
        wire.with(|machine| {
            assert_eq!(machine.configuration & 0x73, 0x43);
            machine.moves(at(1), 0, 3, 2, 0);
        });
        run(&wire, &mut controller, &mut seen, 20);
        assert_eq!(seen.packets, [MOVED]);
        // A keyboard that answers nothing is not whole either.
        assert!(!started(Machine::pc().mute_keyboard()).1.whole());
    }

    #[test]
    fn a_key_in_place_of_the_configuration_byte_is_not_believed() {
        // Twice a key gets into the output buffer ahead of the controller's answer. Read as the configuration, the
        // first would put its bit 3 into what is written back.
        let mut machine = Machine::pc();
        machine.configuration = 0x45;
        machine.strays.extend([0x1e, 0x9e]);
        let (wire, controller, _) = started(machine);
        assert_eq!(controller.keyboard(), KeyboardFound::Answers);
        wire.with(|machine| {
            assert!(machine.strays.is_empty());
            assert_eq!(machine.configuration, 0x47, "the controller's own byte, with both interrupts on");
        });
    }

    #[test]
    fn a_controller_that_will_not_translate_keeps_the_keyboard_off() {
        // The second controller doesn't keep the keyboard's port off either: its codes still arrive.
        for port_stays_on in [false, true] {
            let (wire, mut controller, mut seen) = started(Machine { translates: false, keyboard_port_stays_on: port_stays_on, ..Machine::pc() });
            assert_eq!((controller.keyboard(), controller.pointer()), (KeyboardFound::Untranslated, PointerFound::Wheel));
            wire.with(|machine| {
                assert_eq!(machine.configuration & 0x73, 0x12, "the keyboard's port and interrupt stay off");
                assert!(machine.keyboard.as_ref().unwrap().heard.is_empty());
                machine.keys(at(1), &[0x1c, 0xf0, 0x1c]);
                machine.moves(at(5), 0, 3, 2, 0);
            });
            run(&wire, &mut controller, &mut seen, 20);
            assert_eq!((seen.reports.len(), &seen.packets[..]), (0, &[MOVED][..]), "{port_stays_on}");
            wire.with(|machine| assert!(machine.keyboard.as_ref().unwrap().outbox.is_empty() == port_stays_on));
        }
    }

    #[test]
    fn a_keyboard_that_restarts_or_overruns_has_its_keys_let_go() {
        let (wire, mut controller, mut seen) = started(Machine::pc());
        wire.with(|machine| machine.keys(at(1), &[0x1e, 0xaa, 0x30, 0xff, 0x00]));
        run(&wire, &mut controller, &mut seen, 20);
        assert_eq!(seen.keys(), [vec![0x04], vec![], vec![0x05], vec![]]);
        assert_eq!(seen.released, [(true, false); 3]);
        assert_eq!(seen.log.iter().filter(|line| line.contains("lost key codes")).count(), 2, "the first and the second time");
    }

    #[test]
    fn serve_stops_while_a_device_floods() {
        let (wire, mut controller, mut seen) = started(Machine::pc());
        wire.with(|machine| {
            for _ in 0..40 {
                machine.moves(at(0), 0, 1, 0, 0);
            }
        });
        wire.clone().pause(200 * MS);
        assert!(!controller.serve(&mut seen));
        assert!(controller.pending());
        assert_eq!(seen.packets.len(), BURST / 4);
        while !controller.serve(&mut seen) {}
        assert_eq!(seen.packets.len(), 40);
        assert!(!controller.pending());
    }
}
