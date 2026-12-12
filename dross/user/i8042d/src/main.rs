//! The i8042d service: the library's controller on the machine's ports and interrupt lines, and what its devices say
//! on the seat. The library's documentation has the init.conf lines and what a start and a stop do.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{FOREVER, Handle, bootstrap::Bootstrap, deadline::Duration, port::Ports, println, seat::Seat, service::Service, sys, thread};
use i8042d::controller::{Bus, Controller, Fault, KeyboardFound, PointerFound, Sink};
use i8042d::pointer::Packet;
dross_rt::main!(main);

const DATA: u16 = 0x60;
const COMMAND: u16 = 0x64;
const KEYBOARD_LINE: u32 = 1;
const POINTER_LINE: u32 = 12;
// The bits of the one notification this waits on.
const KEYBOARD: u64 = 1 << 0;
const POINTER: u64 = 1 << 1;
const STOP: u64 = 1 << 2;
/// How long a release waits for room on the seat's channel.
const RELEASE_MS: u64 = 50;

struct Ports8042 {
    data: Ports,
    command: Ports,
}
impl Bus for Ports8042 {
    fn status(&mut self) -> u8 {
        self.command.read8(0)
    }
    fn read(&mut self) -> u8 {
        self.data.read8(0)
    }
    fn command(&mut self, command: u8) {
        self.command.write8(0, command)
    }
    fn write(&mut self, byte: u8) {
        self.data.write8(0, byte)
    }
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn pause(&mut self, ns: u64) {
        thread::sleep(Duration::from_nanos(ns))
    }
}

struct Input(Seat);
impl Sink for Input {
    fn keyboard(&mut self, report: &[u8; 8], last: &[u8; 8]) {
        self.0.keyboard(report, last)
    }
    fn pointer(&mut self, packet: Packet) {
        self.0.mouse(packet.buttons, packet.dx, packet.dy, packet.wheel)
    }
    fn released(&mut self, keyboard: bool, pointer: bool) {
        if pointer {
            // The buttons' edges; the release below is the state, and is tried until the channel has room.
            self.0.mouse(0, 0, 0, 0);
        }
        if let Err(error) = self.0.release_reset_hid(keyboard, pointer, sys::after_ms(RELEASE_MS)) {
            println!("held input not let go on the seat: {error:?}");
        }
    }
    fn log(&mut self, line: core::fmt::Arguments) {
        println!("{line}")
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("i8042d bootstrap");
    let service = Service::from(&b);
    let run = service.start();
    let (Some(data), Some(command), Some(keyboard), Some(pointer), Some(seat)) =
        (b.handle("data"), b.handle("command"), b.handle("keyboard-irq"), b.handle("pointer-irq"), b.handle("seat"))
    else {
        println!("needs @data, @command, @keyboard-irq, @pointer-irq and @seat");
        return 1;
    };
    let (Ok(data), Ok(command)) = (Ports::claim(data, DATA, 1), Ports::claim(command, COMMAND, 1)) else {
        println!("its grants do not cover ports {DATA:#x} and {COMMAND:#x}");
        return 1;
    };
    let Ok(wake) = sys::notify_create() else { return 1 };
    let (Ok(keyboard_irq), Ok(pointer_irq)) =
        (sys::irq_bind(keyboard, KEYBOARD_LINE, wake, KEYBOARD, 0), sys::irq_bind(pointer, POINTER_LINE, wake, POINTER, 0))
    else {
        println!("its grants do not cover interrupt lines {KEYBOARD_LINE} and {POINTER_LINE}");
        return 1;
    };
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, STOP);
    }
    // Before the controller is touched: a run that died with a key down left it repeating in the window server.
    let mut input = Input(Seat::new(seat, "i8042d", run));
    input.released(true, true);
    let mut controller = match Controller::start(Ports8042 { data, command }, &mut input) {
        Ok(controller) => controller,
        Err(Fault::Absent) => {
            println!("no keyboard controller at ports {DATA:#x} and {COMMAND:#x}");
            return 1;
        }
        Err(Fault::Stuck) => {
            println!("the keyboard controller does not answer");
            return 1;
        }
    };
    let keyboard = match controller.keyboard() {
        KeyboardFound::Answers => "keyboard",
        KeyboardFound::Silent => "no keyboard answers",
        KeyboardFound::Untranslated => "keyboard not served",
    };
    let pointer = match controller.pointer() {
        PointerFound::NoPort => "no pointing device port",
        PointerFound::NoDevice => "no pointing device answers",
        PointerFound::Plain => "pointing device",
        PointerFound::Wheel => "pointing device with a wheel",
    };
    println!("ready: run {run}, {keyboard}, {pointer}");

    // Either line may have fired while the devices were set up by polling, and is shut until answered.
    let mut fired = KEYBOARD | POINTER;
    loop {
        if service.stop_requested() {
            let quiet = controller.stop(&mut input);
            println!("stopped: run {run}{}", if quiet { "" } else { "; the controller may still interrupt" });
            return 0;
        }
        let emptied = controller.serve(&mut input);
        if fired & KEYBOARD != 0 {
            let _ = sys::irq_ack(keyboard_irq);
        }
        if fired & POINTER != 0 {
            let _ = sys::irq_ack(pointer_irq);
        }
        fired = 0;
        // A byte that came while its line was shut raised the line then. A controller that holds the line up until
        // the byte is read interrupts now that the line is open; one that only pulses it has had its say, so the
        // output buffer is looked at once more before waiting.
        if !emptied || controller.pending() {
            continue;
        }
        let until = input.0.flush().unwrap_or(FOREVER);
        fired = sys::notify_wait(wake, until).unwrap_or(0);
    }
}
