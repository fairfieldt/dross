//! The test injector (vaio/perf/README.md): plays scripted keys, pointer moves, clicks and wheel turns onto the seat at
//! the times the script gives, so a scenario runs the same way unattended every time. It is one more writer on the
//! seat, so what it writes skips every driver (i8042d, usbd, the EC): what it measures starts at the seat.
//!
//! It serves `seat/inject` through the broker, which a root shell reaches as /dev/seat-inject (unixd). What a client
//! writes is a stream of RECORD-byte records, in any pieces; the first starts the script's clock, LEAD_NS later, and
//! each record plays at its own time from then. A client that closes before the end leaves its script playing. Each
//! record played is a trace mark (INJECTED, or SCENARIO for a mark of the script's own), on the kernel's clock.
//!
//! A record, little-endian: `SIJ1`, the time from the script's start in microseconds (u32), the kind (u8), flags (u8:
//! a key's 1 pressed or 0 released; a pointer's buttons), a key's HID usage (u8), unused (u8), x and y (i32: a
//! pointer's place on the display, a motion's counts, a wheel's turn in x), the step's id (u32), its arg (u32), and
//! four zero bytes.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{collections::VecDeque, vec::Vec};
use dross_abi::trace;
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, Channel, OwnedHandle},
    println,
    protocol::{directory, schema},
    seat::Seat,
    service::Service,
    sys,
};
dross_rt::main!(main, stack = 64 << 10);

const SERVICE: &str = "seat/inject";
const RECORD: usize = 32;
const MAGIC: &[u8; 4] = b"SIJ1";
/// From the first record's arrival to the script's start: the rest of a script written in pieces arrives meanwhile.
const LEAD_NS: u64 = 50_000_000;
/// A script's records held at once (2 MiB of them would be more than any scenario).
const MAX_PENDING: usize = 65_536;
const MAX_CLIENTS: usize = 2;

const KEY: u8 = 1;
const POINTER: u8 = 2;
const MOTION: u8 = 3;
const WHEEL: u8 = 4;
/// No input: a mark of the script's own (SCENARIO, its id and arg).
const MARK: u8 = 5;
/// The script's end: a mark, and every key it holds is let go.
const END: u8 = 6;

#[derive(Clone, Copy)]
struct Step {
    at_us: u32,
    kind: u8,
    flags: u8,
    usage: u8,
    x: i32,
    y: i32,
    id: u32,
    arg: u32,
}

fn decode(r: &[u8]) -> Option<Step> {
    let word = |at: usize| u32::from_le_bytes(r[at..at + 4].try_into().unwrap());
    (&r[..4] == MAGIC).then(|| Step {
        at_us: word(4),
        kind: r[8],
        flags: r[9],
        usage: r[10],
        x: word(12) as i32,
        y: word(16) as i32,
        id: word(20),
        arg: word(24),
    })
}

/// The keyboard as a boot report has it, so the seat sends exactly the keys that moved.
struct Keys {
    report: [u8; 8],
    buttons: u8,
}

impl Keys {
    fn key(&mut self, seat: &mut Seat, usage: u8, down: bool) {
        let last = self.report;
        if (0xe0..=0xe7).contains(&usage) {
            let bit = 1 << (usage - 0xe0);
            self.report[0] = if down { self.report[0] | bit } else { self.report[0] & !bit };
        } else if down {
            if !self.report[2..].contains(&usage) {
                if let Some(free) = self.report[2..].iter_mut().find(|k| **k == 0) {
                    *free = usage;
                }
            }
        } else {
            for k in &mut self.report[2..] {
                if *k == usage {
                    *k = 0;
                }
            }
        }
        seat.keyboard(&self.report, &last);
    }
    fn release_all(&mut self, seat: &mut Seat) {
        let last = self.report;
        self.report = [0; 8];
        if last != self.report {
            seat.keyboard(&self.report, &last);
        }
    }
}

fn play(seat: &mut Seat, keys: &mut Keys, step: &Step) {
    let what = (step.kind as u32) << 16 | (step.flags as u32) << 8 | step.usage as u32;
    if matches!(step.kind, MARK | END) {
        sys::trace_mark(trace::SCENARIO, step.id, what, step.arg);
    } else if step.kind == POINTER {
        // Where it points, as the window server's SEAT mark says it, so the two pair exactly.
        sys::trace_mark(trace::INJECTED, step.id, what, (step.x as u32) << 16 | (step.y as u32 & 0xffff));
    } else {
        sys::trace_mark(trace::INJECTED, step.id, what, step.arg);
    }
    match step.kind {
        KEY if (4..=0xe7).contains(&step.usage) => keys.key(seat, step.usage, step.flags & 1 != 0),
        POINTER => {
            keys.buttons = step.flags;
            seat.tablet(step.flags, step.x, step.y, 0);
        }
        MOTION => {
            keys.buttons = step.flags;
            seat.mouse(step.flags, step.x, step.y, 0);
        }
        WHEEL => seat.mouse(keys.buttons, 0, 0, step.x),
        END => keys.release_all(seat),
        _ => {}
    }
}

fn register(services: Handle) -> Result<OwnedHandle, Error> {
    // SAFETY: the bootstrap's handle, used only here; init keeps the admin channel across runs.
    let mut admin = directory::Client::resumed(unsafe { OwnedHandle::from_raw(services) });
    let (ours, theirs) = Channel::pair().map_err(|_| Error::NoMemory)?;
    admin
        .register(SERVICE, schema::PROTOCOL_SEAT_INJECT, directory::ENDPOINT_RIGHTS, theirs.into_untyped(),
            Deadline::from_now(Duration::from_secs(10)))
        .map_err(|_| Error::NotFound)?;
    core::mem::forget(admin);
    Ok(ours.into_untyped())
}

/// One client's script: the bytes of a record not yet whole, and the records waiting for their time.
struct Script {
    /// The client's connection, until it closes.
    end: Option<OwnedHandle>,
    partial: Vec<u8>,
    start: Option<u64>,
    steps: VecDeque<Step>,
    bad: bool,
}

impl Script {
    /// Takes what the client wrote; false once it has gone and there is nothing left to play.
    fn read(&mut self, bytes: &mut [u8]) {
        let mut handles = [Handle(0); 4];
        while let Some(end) = &self.end {
            match sys::channel_read(end.as_handle().as_raw(), bytes, &mut handles, 0) {
                Ok((n, nh)) => {
                    for h in &handles[..nh] {
                        let _ = sys::close(*h);
                    }
                    self.start.get_or_insert_with(|| sys::clock() + LEAD_NS);
                    self.partial.extend_from_slice(&bytes[..n]);
                    let whole = self.partial.len() / RECORD * RECORD;
                    for r in self.partial[..whole].chunks_exact(RECORD) {
                        match decode(r) {
                            Some(step) if self.steps.len() < MAX_PENDING => self.steps.push_back(step),
                            _ => self.bad = true,
                        }
                    }
                    self.partial.drain(..whole);
                }
                Err(Error::ShouldWait | Error::TimedOut) => return,
                Err(_) => self.end = None,
            }
        }
    }
    fn next_time(&self) -> Option<u64> {
        Some(self.start? + self.steps.front()?.at_us as u64 * 1000)
    }
}

fn main(boot: Handle) -> i32 {
    let b = match Bootstrap::read(boot) {
        Ok(b) => b,
        Err(e) => {
            println!("seat-inject: bootstrap {e:?}");
            return 1;
        }
    };
    let service = Service::from(&b);
    let Some(services) = b.handle("services") else {
        println!("seat-inject: needs services");
        return 1;
    };
    let Some(mut seat) = Seat::from_bootstrap(&b, "seat-inject") else {
        println!("seat-inject: needs seat");
        return 1;
    };
    let Ok(wake) = sys::notify_create() else {
        return 1;
    };
    let provider = match register(services) {
        Ok(p) => p,
        Err(e) => {
            println!("seat-inject: {SERVICE} not registered: {e:?}");
            return 1;
        }
    };
    let _ = sys::channel_bind(provider.as_handle().as_raw(), wake, 1);
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, 1);
    }
    println!("seat-inject: serving {SERVICE} (run {})", service.start());
    let mut keys = Keys { report: [0; 8], buttons: 0 };
    let mut scripts: Vec<Script> = Vec::new();
    let mut buffer = alloc::vec![0u8; 64 << 10];
    loop {
        if service.stop_requested() {
            keys.release_all(&mut seat);
            return 0;
        }
        while let Ok(message) = owned::receive(provider.as_handle(), Deadline::IMMEDIATE) {
            let Ok(offer) = directory::decode_offer(message) else { continue };
            let room = scripts.len() < MAX_CLIENTS;
            if room {
                let _ = sys::channel_bind(offer.endpoint.as_handle().as_raw(), wake, 1);
                scripts.push(Script {
                    end: Some(offer.endpoint),
                    partial: Vec::new(),
                    start: None,
                    steps: VecDeque::new(),
                    bad: false,
                });
            }
            let status = if room { 0 } else { schema::STATUS_UNAVAILABLE };
            if let Ok(reply) = directory::offer_reply(offer.id, status) {
                let _ = owned::try_send(provider.as_handle(), reply);
            }
        }
        for script in &mut scripts {
            script.read(&mut buffer);
            while script.next_time().is_some_and(|t| t <= sys::clock()) {
                let step = script.steps.pop_front().unwrap();
                play(&mut seat, &mut keys, &step);
                if let (END, Some(end)) = (step.kind, &script.end) {
                    let _ = sys::channel_write(end.as_handle().as_raw(), &step.id.to_le_bytes(), &[]);
                }
            }
            if script.bad {
                println!("seat-inject: a record without SIJ1 (or too many waiting); the rest of that script is dropped");
                script.steps.clear();
                script.bad = false;
            }
        }
        scripts.retain(|s| s.end.is_some() || !s.steps.is_empty());
        let retry = seat.flush();
        let next = scripts.iter().filter_map(Script::next_time).chain(retry).min().unwrap_or(u64::MAX);
        let _ = sys::notify_wait(wake, next);
    }
}
