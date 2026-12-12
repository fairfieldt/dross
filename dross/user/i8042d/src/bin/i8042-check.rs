//! The seat's far end for `test-qemu.py`: it reads the seat as the window server does and logs what arrives, and
//! gives init the orders the test sends it.
//!
//! Every record goes through the window server's own account of the seat's writers (`oscar_desktop::seat`), so that
//! what a writer's new run makes the window server let go is logged as well. One line for each:
//!
//! ```text
//! reset run N released M        a writer's new run; the M lines after it, marked `released`, are what was let go
//! key UU down|up mods MM        a key moved: its usage and the report's modifier byte
//! keys MM UU UU UU UU UU UU     the keyboard's whole state
//! motion DX DY down|up          movement, and the primary button
//! wheel N
//! secondary                     the secondary button was pressed
//! ```
//!
//! Orders are single bytes on the second serial port, whose other end the test holds: `r` restarts i8042d, `k` ends
//! it as a crash would, `s` stops it, `g` starts it, and `q` ends this program. Each is given to init over `initctl`
//! and logged when given and when init has answered, while the seat goes on being read.
//!
//! Bootstrap: `seat` (the other end of i8042d's channel), `initctl` (the operator's end of init's control channel)
//! and `serial` (ioport 0x2f8 8).
//!
//! On a machine with no second serial port (the Sony VAIO has none), give it `seat` alone and `%seconds=N`: it logs
//! what is typed and moved for N seconds, then ends, which passes.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{collections::VecDeque, format, string::String, vec::Vec};
use dross_rt::initctl::{CONNECT, Op, REPLY_BYTES, REQUEST, REQUEST_BYTES};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, port::Ports, println, sys};
use oscar_desktop::protocol::{Input, KeyState, Message, Packet};
use oscar_desktop::seat::SeatWriters;
dross_rt::main!(main);

const SERVICE: &str = "i8042d";
const SERIAL: u16 = 0x2f8;
// The serial port's registers.
const DATA: u16 = 0;
const INTERRUPTS: u16 = 1;
const FIFO: u16 = 2;
const LINE: u16 = 3;
const MODEM: u16 = 4;
const LINE_STATUS: u16 = 5;
const RECEIVED: u8 = 1;
/// How often the serial port is looked at.
const POLL_MS: u64 = 10;
// The bits of the notification this waits on.
const SEAT: u64 = 1;
const ANSWER: u64 = 2;

fn show(message: &Message) -> String {
    match message {
        Message::Input(Input::SeatKey { usage, state, modifiers }) => {
            let state = match state {
                KeyState::Press => "down",
                KeyState::Release => "up",
                KeyState::Repeat => "repeat",
            };
            format!("key {usage:02x} {state} mods {modifiers:02x}")
        }
        Message::Input(Input::KeyboardState { modifiers, keys }) => {
            keys.iter().fold(format!("keys {modifiers:02x}"), |line, key| format!("{line} {key:02x}"))
        }
        Message::SeatMotion { dx, dy, down } => format!("motion {dx} {dy} {}", if *down { "down" } else { "up" }),
        Message::SeatWheel { delta, .. } => format!("wheel {delta}"),
        Message::Input(Input::SecondaryPress { .. }) => String::from("secondary"),
        other => format!("other {other:?}"),
    }
}

/// Sends init one order for the service. The channel its answer comes on.
fn order(initctl: Handle, op: Op) -> Result<Handle, Error> {
    let (client, server) = sys::channel_create()?;
    let mut connect = [0; 8];
    connect[..4].copy_from_slice(CONNECT);
    connect[4..].copy_from_slice(&sys::process_self_id().to_le_bytes());
    sys::channel_write(initctl, &connect, &[server])?;
    let mut request = [0; REQUEST_BYTES];
    request[..4].copy_from_slice(REQUEST);
    request[4..8].copy_from_slice(&(op as u32).to_le_bytes());
    request[16..16 + SERVICE.len()].copy_from_slice(SERVICE.as_bytes());
    sys::channel_write(client, &request, &[])?;
    Ok(client)
}

/// Logs the seat's records for `seconds`, then ends: for a person typing at a machine with no way to send orders.
fn watch(seat: Handle, seconds: u64) -> i32 {
    let wake = sys::notify_create().expect("notification");
    sys::channel_bind(seat, wake, SEAT).expect("seat channel");
    let mut writers = SeatWriters::default();
    let mut bytes = [0u8; 1024];
    let end = sys::after_ms(seconds * 1000);
    println!("ready: type and move the stick; every record is shown for {seconds} s");
    loop {
        loop {
            match sys::channel_read(seat, &mut bytes, &mut [], 0) {
                Ok((length, _)) => match Packet::decode(&bytes[..length]) {
                    Ok(packet) => {
                        let mut messages = Vec::new();
                        if let Some(reset) = writers.take(packet, |message| messages.push(message)) {
                            println!("reset run {} released {}", reset.run, reset.released);
                        }
                        for message in &messages {
                            println!("{}", show(message));
                        }
                    }
                    Err(fault) => println!("a record the window server would refuse: {fault:?}"),
                },
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(error) => {
                    println!("the seat is gone: {error:?}");
                    return 1;
                }
            }
        }
        if sys::clock() >= end {
            println!("done after {seconds} s");
            return 0;
        }
        let _ = sys::notify_wait(wake, end);
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("i8042-check bootstrap");
    if let (Some(seat), None, Some(seconds)) = (b.handle("seat"), b.handle("serial"), b.value_u64("seconds")) {
        return watch(seat, seconds);
    }
    let (Some(seat), Some(initctl), Some(serial)) = (b.handle("seat"), b.handle("initctl"), b.handle("serial")) else {
        println!("needs @seat, @initctl and @serial, or @seat and %seconds");
        return 1;
    };
    let serial = Ports::claim(serial, SERIAL, 8).expect("the second serial port");
    if serial.read8(LINE_STATUS) == 0xff {
        println!("no second serial port to take orders on");
        return 1;
    }
    // 8 bits, no parity, FIFOs on and empty, no interrupts: it is polled.
    serial.write8(INTERRUPTS, 0);
    serial.write8(LINE, 0x80);
    serial.write8(DATA, 1);
    serial.write8(INTERRUPTS, 0);
    serial.write8(LINE, 0x03);
    serial.write8(FIFO, 0x07);
    serial.write8(MODEM, 0x03);

    let wake = sys::notify_create().expect("notification");
    sys::channel_bind(seat, wake, SEAT).expect("seat channel");
    let mut writers = SeatWriters::default();
    let mut orders = VecDeque::new();
    let mut waiting: Option<(char, Handle)> = None;
    let mut bytes = [0u8; 1024];
    println!("ready");
    loop {
        loop {
            match sys::channel_read(seat, &mut bytes, &mut [], 0) {
                Ok((length, _)) => match Packet::decode(&bytes[..length]) {
                    Ok(packet) => {
                        let mut messages = Vec::new();
                        let reset = writers.take(packet, |message| messages.push(message));
                        let released = reset.map_or(0, |reset| reset.released);
                        if let Some(reset) = reset {
                            println!("reset run {} released {released}", reset.run);
                        }
                        for (at, message) in messages.iter().enumerate() {
                            println!("{}{}", if at < released { "released " } else { "" }, show(message));
                        }
                    }
                    Err(fault) => println!("a record the window server would refuse: {fault:?}"),
                },
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(error) => {
                    println!("the seat is gone: {error:?}");
                    return 1;
                }
            }
        }
        while serial.read8(LINE_STATUS) & RECEIVED != 0 {
            orders.push_back(serial.read8(DATA) as char);
        }
        if let Some((name, answer)) = waiting {
            let mut reply = [0u8; REPLY_BYTES];
            match sys::channel_read(answer, &mut reply, &mut [], 0) {
                Ok((length, _)) if length >= 8 => {
                    println!("order {name}: init answered {}", i32::from_le_bytes(reply[4..8].try_into().unwrap()));
                    let _ = sys::close(answer);
                    waiting = None;
                }
                Err(Error::ShouldWait | Error::TimedOut) => {}
                other => {
                    println!("order {name}: no answer from init: {other:?}");
                    let _ = sys::close(answer);
                    waiting = None;
                }
            }
        }
        // One order at a time: init answers a restart when the new run is up.
        if waiting.is_none() && let Some(name) = orders.pop_front() {
            let op = match name {
                'r' => Op::Restart,
                'k' => Op::Kill,
                's' => Op::Stop,
                'g' => Op::Start,
                'q' => {
                    println!("order q: done");
                    return 0;
                }
                _ => {
                    println!("order {name:?}: not an order");
                    continue;
                }
            };
            match order(initctl, op) {
                Ok(answer) => {
                    println!("order {name}: given");
                    let _ = sys::channel_bind(answer, wake, ANSWER);
                    waiting = Some((name, answer));
                }
                Err(error) => println!("order {name}: not given: {error:?}"),
            }
            continue;
        }
        let _ = sys::notify_wait(wake, sys::after_ms(POLL_MS));
    }
}
