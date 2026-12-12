//! The far end of acpid's `events` channel for `test-qemu.py`, and a second owner of the SCI's line: QEMU's `edu`
//! device, which acpid's `%link` put on line 9, driven through pcid and answered on that line from an init `gsi`
//! grant, as any PCI driver on the VAIO answers the line it shares with the SCI.
//!
//! Lines it logs:
//!
//! ```text
//! power button pressed|released      a record on `events`, as powerd parses it
//! lid closed|open
//! edu on                             the device answered on the line; it now asks every millisecond
//! edu off: R raised, A answered, O on the line not its
//! ```
//!
//! Orders are single bytes on the second serial port: `e` starts the device asking, `x` stops it, `r` restarts acpid,
//! `s` stops it, `g` starts it, `q` ends this program. init's answers are logged as `order X: init answered N`.
//!
//! Bootstrap: `events`, `initctl`, `serial` (ioport 0x2f8 8), `line` (a `gsi` grant with line 9) and its pcid
//! connection.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::initctl::{CONNECT, Op, REPLY_BYTES, REQUEST, REQUEST_BYTES};
use dross_rt::pci::{Mmio, Pci};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, port::Ports, println, sys};
use powerd::platform::Event;
dross_rt::main!(main);

const SERVICE: &str = "acpid";
const SERIAL: u16 = 0x2f8;
const LINE: u32 = 9;
const EDU: (u16, u16) = (0x1234, 0x11e8);
// The edu device's registers.
const IRQ_STATUS: usize = 0x24;
const IRQ_RAISE: usize = 0x60;
const IRQ_ACK: usize = 0x64;
const COMMAND_INTX_OFF: u32 = 1 << 10;
// The bits of the notification this waits on.
const EVENTS: u64 = 1;
const ANSWER: u64 = 2;
const IRQ: u64 = 4;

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

/// The edu device and the line it is on: whether it asks, and what came of it.
struct Edu {
    mmio: Mmio,
    irq: Handle,
    on: bool,
    raised: u64,
    answered: u64,
    others: u64,
    told: bool,
    next: u64,
}
impl Edu {
    fn open(pci: &Pci, grant: Handle, wake: Handle) -> Result<Self, Error> {
        let device = pci.open(pci.find(EDU.0, EDU.1, 0)?)?;
        device.enable()?;
        let command = device.config_read(4, 2)?;
        if command & COMMAND_INTX_OFF != 0 {
            device.config_write(4, 2, command & !COMMAND_INTX_OFF)?;
        }
        let mmio = device.map_bar(0)?;
        // A PCI pin is level-triggered and shared, as the SCI is.
        use dross_rt::abi::irq::{ACTIVE_LOW, GIVEN, LEVEL};
        let end = sys::after_ms(2000);
        let irq = loop {
            match sys::irq_bind_flags(grant, LINE, wake, IRQ, 0, GIVEN | LEVEL | ACTIVE_LOW) {
                Err(Error::Busy) if sys::clock() < end => sys::yield_now(),
                other => break other?,
            }
        };
        core::mem::forget(device);
        Ok(Self { mmio, irq, on: false, raised: 0, answered: 0, others: 0, told: false, next: 0 })
    }
    fn raise(&mut self) {
        self.mmio.write32(IRQ_RAISE, 1);
        self.raised += 1;
    }
    /// The line fired: the device's interrupt if it says so, answered either way.
    fn interrupt(&mut self) {
        let status = self.mmio.read32(IRQ_STATUS);
        if status != 0 {
            self.mmio.write32(IRQ_ACK, status);
            self.answered += 1;
            if !self.told && self.answered >= 100 {
                self.told = true;
                println!("edu on");
            }
        } else {
            self.others += 1;
        }
        let _ = sys::irq_ack(self.irq);
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("acpi-check bootstrap");
    let (Some(events), Some(initctl), Some(serial), Some(grant), Some(pci)) =
        (b.handle("events"), b.handle("initctl"), b.handle("serial"), b.handle("line"), b.handle("pci"))
    else {
        println!("needs @events, @initctl, @serial, @line and a pcid connection");
        return 1;
    };
    let serial = Ports::claim(serial, SERIAL, 8).expect("the second serial port");
    if serial.read8(5) == 0xff {
        println!("no second serial port to take orders on");
        return 1;
    }
    serial.write8(1, 0);
    serial.write8(3, 0x80);
    serial.write8(0, 1);
    serial.write8(1, 0);
    serial.write8(3, 0x03);
    serial.write8(2, 0x07);
    serial.write8(4, 0x03);
    let wake = sys::notify_create().expect("notification");
    sys::channel_bind(events, wake, EVENTS).expect("events channel");
    let mut edu = match Edu::open(&Pci::new(pci), grant, wake) {
        Ok(edu) => edu,
        Err(error) => {
            println!("no edu device on line {LINE}: {error:?}");
            return 1;
        }
    };
    let mut waiting: Option<(char, Handle)> = None;
    let mut orders = alloc::collections::VecDeque::new();
    println!("ready");
    loop {
        let mut bytes = [0u8; 32];
        while let Ok((length, _)) = sys::channel_read(events, &mut bytes, &mut [], 0) {
            match Event::parse(&bytes[..length]) {
                Some(Event::PowerButton { pressed }) => println!("power button {}", if pressed { "pressed" } else { "released" }),
                Some(Event::Lid { closed }) => println!("lid {}", if closed { "closed" } else { "open" }),
                Some(other) => println!("event {other:?}"),
                None => println!("a record powerd would refuse: {:02x?}", &bytes[..length]),
            }
        }
        let bits = sys::notify_wait(wake, if edu.on { edu.next } else { sys::after_ms(10) }).unwrap_or(0);
        if bits & IRQ != 0 {
            edu.interrupt();
        }
        if edu.on && sys::clock() >= edu.next {
            edu.raise();
            edu.next = sys::after_ms(1);
        }
        while serial.read8(5) & 1 != 0 {
            orders.push_back(serial.read8(0) as char);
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
        if waiting.is_some() {
            continue;
        }
        let Some(name) = orders.pop_front() else { continue };
        let op = match name {
            'e' => {
                edu.on = true;
                edu.told = false;
                edu.next = sys::clock();
                println!("order e: the device asks every millisecond");
                continue;
            }
            'x' => {
                edu.on = false;
                // What it still asks for arrives on the line.
                let end = sys::after_ms(100);
                while sys::clock() < end {
                    if sys::notify_wait(wake, end).unwrap_or(0) & IRQ != 0 {
                        edu.interrupt();
                    }
                }
                println!("edu off: {} raised, {} answered, {} on the line not its", edu.raised, edu.answered, edu.others);
                continue;
            }
            'r' => Op::Restart,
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
    }
}
