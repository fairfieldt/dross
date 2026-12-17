//! The i8042d service: the library's controller on the machine's ports and interrupt lines, and what its devices say
//! on the seat. The library's documentation has the init.conf lines and what a start and a stop do.
#![no_std]
#![no_main]
extern crate alloc;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
use alloc::format;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
use core::fmt::Write;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
use dross_rt::{Error, FOREVER, port::Ports};
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, println, seat::Seat, service::Service, sys, thread};
use i8042d::controller::{Bus, Controller, Fault, KeyboardFound, PointerFound, Sink};
use i8042d::pointer::Packet;
// Its main thread reached at most 3.2 KiB of stack on the VAIO (the memory census, 2026-12-12): 32 KiB on
// 32-bit, where the 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 32 << 10);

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
/// How long a run tries again to bind a line the last run's binding still holds while the kernel retires it.
const BIND_MS: u64 = 2000;
/// After a start that found less than `Controller::whole`, or no controller, the time until the next start; after
/// the last, what was found is kept. Half a minute in all, for the USB driver to take the USB controllers from the
/// BIOS (lib.rs, "Before the USB driver").
const AGAIN_MS: [u64; 5] = [1000, 2000, 4000, 8000, 16000];

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[derive(Clone, Copy)]
struct Ports8042 {
    data: Ports,
    command: Ports,
}
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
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

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn bind(grant: Handle, line: u32, wake: Handle, bit: u64) -> Result<Handle, Error> {
    let end = sys::after_ms(BIND_MS);
    loop {
        match sys::irq_bind(grant, line, wake, bit, 0) {
            Err(Error::Busy) if sys::clock() < end => thread::sleep(Duration::from_millis(10)),
            bound => return bound,
        }
    }
}

#[derive(Clone, Copy)]
struct Mmio8042 {
    base: *mut u8,
}
impl Bus for Mmio8042 {
    fn status(&mut self) -> u8 {
        unsafe { self.base.add(4).read_volatile() }
    }
    fn read(&mut self) -> u8 {
        unsafe { self.base.read_volatile() }
    }
    fn command(&mut self, command: u8) {
        unsafe { self.base.add(4).write_volatile(command) }
    }
    fn write(&mut self, byte: u8) {
        unsafe { self.base.write_volatile(byte) }
    }
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn pause(&mut self, ns: u64) {
        thread::sleep(Duration::from_nanos(ns))
    }
}

fn run_mmio(mmio_handle: Handle, seat: Handle, service: &Service, run: u64) -> i32 {
    const VM_READ_WRITE: u64 = (1 << 0) | (1 << 1);
    let Ok(va) = sys::vm_map(mmio_handle, 0, 4096, 0, VM_READ_WRITE) else {
        println!("i8042d: failed to map MMIO page");
        return 1;
    };
    let mmio = Mmio8042 { base: va as usize as *mut u8 };
    let mut input = Input(Seat::new(seat, "i8042d", run));
    input.released(true, true);
    let mut controller: Option<Controller<Mmio8042>> = None;
    let mut starts = 0;
    let mut again = Some(0);
    loop {
        if service.stop_requested() {
            let quiet = controller.as_mut().is_none_or(|c| c.stop(&mut input));
            println!("stopped: run {run}{}", if quiet { "" } else { "; the controller may still interrupt" });
            return 0;
        }
        if again.is_some_and(|at| sys::clock() >= at) {
            if let Some(mut last) = controller.take() {
                last.stop(&mut input);
            }
            let next = AGAIN_MS.get(starts).copied();
            starts += 1;
            match Controller::start(mmio, &mut input) {
                Ok(started) => {
                    let next = next.filter(|_| !started.whole());
                    let keyboard = match started.keyboard() {
                        KeyboardFound::Answers => "keyboard",
                        KeyboardFound::Silent => "no keyboard answers",
                        KeyboardFound::Untranslated => "keyboard not served",
                    };
                    let pointer = match started.pointer() {
                        PointerFound::NoPort => "no pointing device port",
                        PointerFound::NoDevice => "no pointing device answers",
                        PointerFound::Plain => "pointing device",
                        PointerFound::Wheel => "pointing device with a wheel",
                    };
                    println!("ready (mmio): run {run}, {keyboard}, {pointer}");
                    again = next.map(sys::after_ms);
                    controller = Some(started);
                }
                Err(fault) => {
                    let msg = match fault {
                        Fault::Absent => "no keyboard controller at MMIO i8042",
                        Fault::Stuck => "the keyboard controller does not answer",
                    };
                    println!("{msg}");
                    again = Some(sys::after_ms(next.unwrap_or(2000)));
                }
            }
        }
        if let Some(c) = controller.as_mut() {
            let _ = c.serve(&mut input);
        }
        let _ = input.0.flush();
        thread::sleep(Duration::from_millis(8));
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("i8042d bootstrap");
    let service = Service::from(&b);
    let run = service.start();
    if let (Some(mmio), Some(seat)) = (b.handle("i8042"), b.handle("seat")) {
        return run_mmio(mmio, seat, &service, run);
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        println!("i8042d: needs @i8042 and @seat on non-x86");
        return 1;
    }
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    run_ports(b, service, run)
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn run_ports(b: Bootstrap, service: Service, run: u64) -> i32 {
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
    let (keyboard_irq, pointer_irq) = match (bind(keyboard, KEYBOARD_LINE, wake, KEYBOARD), bind(pointer, POINTER_LINE, wake, POINTER)) {
        (Ok(keyboard), Ok(pointer)) => (keyboard, pointer),
        failed => {
            println!("interrupt lines {KEYBOARD_LINE} and {POINTER_LINE} not bound: {failed:?}");
            return 1;
        }
    };
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, STOP);
    }
    // Before the controller is touched: a run that died with a key down left it repeating in the window server.
    let mut input = Input(Seat::new(seat, "i8042d", run));
    input.released(true, true);

    let ports = Ports8042 { data, command };
    let mut controller: Option<Controller<Ports8042>> = None;
    let mut starts = 0;
    // When the controller is next started: at once, then as `AGAIN_MS` says while a start finds less than it should.
    let mut again = Some(0);
    // The lines that fired and are shut until answered.
    let mut fired = 0;
    loop {
        if service.stop_requested() {
            let quiet = controller.as_mut().is_none_or(|controller| controller.stop(&mut input));
            println!("stopped: run {run}{}", if quiet { "" } else { "; the controller may still interrupt" });
            return 0;
        }
        if again.is_some_and(|at| sys::clock() >= at) {
            if let Some(mut last) = controller.take() {
                last.stop(&mut input);
            }
            let next = AGAIN_MS.get(starts).copied();
            starts += 1;
            match Controller::start(ports, &mut input) {
                Ok(started) => {
                    let next = next.filter(|_| !started.whole());
                    let keyboard = match started.keyboard() {
                        KeyboardFound::Answers => "keyboard",
                        KeyboardFound::Silent => "no keyboard answers",
                        KeyboardFound::Untranslated => "keyboard not served",
                    };
                    let pointer = match started.pointer() {
                        PointerFound::NoPort => "no pointing device port",
                        PointerFound::NoDevice => "no pointing device answers",
                        PointerFound::Plain => "pointing device",
                        PointerFound::Wheel => "pointing device with a wheel",
                    };
                    let mut line = format!("ready: run {run}, {keyboard}, {pointer}");
                    if started.discarded() != 0 {
                        let _ = write!(line, "; {} bytes sent before the devices were set up thrown away", started.discarded());
                    }
                    if let Some(ms) = next {
                        let _ = write!(line, "; started again in {ms} ms, as the BIOS may be answering for the controller");
                    }
                    println!("{line}");
                    again = next.map(sys::after_ms);
                    controller = Some(started);
                }
                Err(fault) => {
                    let fault = match fault {
                        Fault::Absent => "no keyboard controller at ports 0x60 and 0x64",
                        Fault::Stuck => "the keyboard controller does not answer",
                    };
                    match next {
                        Some(ms) => println!("{fault}; started again in {ms} ms"),
                        None => println!("{fault}; not started again until i8042d is restarted"),
                    }
                    again = next.map(sys::after_ms);
                }
            }
            // Either line may have fired while the devices were set up by polling.
            fired = KEYBOARD | POINTER;
        }
        let emptied = controller.as_mut().is_none_or(|controller| controller.serve(&mut input));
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
        if !emptied || controller.as_mut().is_some_and(|controller| controller.pending()) {
            continue;
        }
        let until = input.0.flush().unwrap_or(FOREVER).min(again.unwrap_or(FOREVER));
        fired = sys::notify_wait(wake, until).unwrap_or(0);
    }
}
