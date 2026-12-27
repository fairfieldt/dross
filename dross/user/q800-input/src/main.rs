//! q800-input: the QEMU Quadra 800's ADB keyboard and mouse, as a restartable service writing the desktop seat.
//!
//! Bootstrap handles: `ring` (read-only Memory from the kernel's VIA1/ADB transport), `notify` (the kernel's
//! Notification, plus the bound `service/stop` channel), and `seat` (the window server's input channel).
//! Init line: `service q800-input @q800-input-ring=ring @q800-input-notify=notify @seat=seat`.
//!
//! The kernel owns VIA1; this service never touches MMIO. It maps the fixed event ring read-only, drains records
//! from its cursor on each notification, and turns raw ADB bytes into `dross_rt::seat` keyboard/mouse records.
//! Every run starts with the standard seat reset and an empty keyboard/mouse state so a crash or restart cannot
//! leave a key or button held in the window server.
#![no_std]
#![no_main]
extern crate alloc;

use dross_abi::vm;
use dross_rt::{Error, FOREVER, Handle, bootstrap::Bootstrap, println, seat::Seat, service::Service, sys};
use q800_input::keys::{self, Keyboard};
use q800_input::mouse;
use q800_input::ring::{Event, RING_BYTES, Ring, STOP_SIGNAL};

dross_rt::main!(main, stack = 32 * 1024);

/// How long a release waits for room on the seat channel.
const RELEASE_MS: u64 = 50;
/// Fallback poll interval if a notification were ever missed.
const WAIT_MS: u64 = 100;
/// At most this many ring records per wake, so the service checks its stop channel under load.
const BATCH: usize = 32;

struct Input {
    seat: Seat,
    keyboard: Keyboard,
}

impl Input {
    fn apply(&mut self, event: Event) {
        match event {
            Event::Key(byte) => {
                if let Some((usage, down)) = keys::decode(byte) {
                    if let Some((report, last)) = self.keyboard.set(usage, down) {
                        self.seat.keyboard(&report, &last);
                    }
                }
            }
            Event::Mouse { y, x } => {
                let report = mouse::decode(y, x);
                self.seat.mouse(report.buttons, i32::from(report.dx), i32::from(report.dy), 0);
            }
        }
    }

    fn release_all(&mut self) {
        self.keyboard.clear();
        self.seat.mouse(0, 0, 0, 0);
        if let Err(error) = self.seat.release_reset_hid(true, true, sys::after_ms(RELEASE_MS)) {
            println!("held input not let go on the seat: {error:?}");
        }
    }
}

fn main(boot: Handle) -> i32 {
    let b = match Bootstrap::read(boot) {
        Ok(b) => b,
        Err(e) => {
            println!("bootstrap {e:?}");
            return 1;
        }
    };
    let service = Service::from(&b);
    let run = service.start();
    let (Some(seat), Some(ring_handle), Some(notify)) =
        (b.handle("seat"), b.handle("ring"), b.handle("notify"))
    else {
        println!("needs @ring, @notify and @seat");
        return 1;
    };
    match sys::mem_size(ring_handle) {
        Ok(size) if size >= RING_BYTES as u64 => {}
        other => {
            println!("ring memory is wrong: {other:?}");
            return 1;
        }
    }
    let base = match sys::vm_map(ring_handle, 0, RING_BYTES as u64, 0, vm::READ) {
        Ok(base) => base,
        Err(e) => {
            println!("ring map {e:?}");
            return 1;
        }
    };
    // SAFETY: the kernel granted a read-only ring mapping of at least RING_BYTES; it lives for this process.
    let mut ring = match unsafe { Ring::new(base as *const u8) } {
        Some(ring) => ring,
        None => {
            println!("ring header is not a q800-input ring");
            return 1;
        }
    };
    if let Some(stop) = service.stop_channel() {
        if let Err(e) = sys::channel_bind(stop, notify, STOP_SIGNAL) {
            println!("stop channel bind {e:?}");
            return 1;
        }
    }
    let mut input = Input { seat: Seat::new(seat, "q800-input", run), keyboard: Keyboard::default() };
    // Standard reset: a run that died with keys or buttons down cannot leave them held.
    input.release_all();
    println!("run {run} ready");
    loop {
        if service.stop_requested() {
            input.release_all();
            println!("stopped: run {run}");
            return 0;
        }
        let drain = ring.drain(BATCH, |event| input.apply(event));
        let (lost, more) = (drain.lost, drain.more);
        if lost {
            input.release_all();
            println!("input ring overran; released held input (run {run})");
        }
        if more {
            continue;
        }
        let until = input
            .seat
            .flush()
            .unwrap_or(FOREVER)
            .min(sys::after_ms(WAIT_MS));
        match sys::notify_wait(notify, until) {
            Ok(bits) if bits & STOP_SIGNAL != 0 => continue,
            Ok(_) | Err(Error::TimedOut) => {}
            Err(e) => println!("notify wait {e:?}"),
        }
    }
}
