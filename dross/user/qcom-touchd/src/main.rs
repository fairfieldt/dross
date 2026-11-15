// SPDX-License-Identifier: GPL-2.0-only
//! qcom-touchd: the OnePlus 6 and 6T touchscreen as an init service, writing touch frames to the seat.
//!
//! Bootstrap: `resource/qcom-touch-power` (power profile 4: the QUP clocks, BOB and LDO28), `resource/qcom-touch-se`
//! with `se-base` and `se-size` (I2C12's registers, mapped only while the lease is held), `resource/qcom-touch-irq`
//! with `irq` (its interrupt, INTID 389), `hardware/qcom-tlmm-gpio{49,50,88,99,125}` (the pins, read and write), and
//! `seat`, the window server's input channel, which init keeps open across runs.
//!
//! Each run: a cancel to the seat (contacts a previous run left down are dropped), the sensor held in reset, the power
//! lease (taken over from a previous run if there was one), the engine recovered from whatever the last run left, the
//! reset pulse, identity, discovery and configuration, then a poll every 12.5 ms. On init's stop request it quiesces
//! the engine (no interrupts) and the sensor (held in reset, IO supply off), cancels contacts still down, releases its
//! interrupt and exits; a crash leaves the same to the next run, which starts from reset either way.
//! A sensor this driver does not know (another product or layout) is reported once and the run idles until stopped,
//! rather than starting again every five seconds.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{Error, io, vm};
use dross_rt::{FOREVER, Handle, bootstrap::Bootstrap, println, service::Service, sys};
use oscar_desktop::protocol::Input;
use qcom_geni::i2c::{self, Controller};
use qcom_touchd::{pins, seat, sensor};
dross_rt::main!(main);

const POLL_NS: u64 = 12_500_000;
/// How long the window server gets to take a frame before it is kept for the next send.
const SEND_MS: u64 = 500;
/// How long a run waits for the power lease: another acquisition in flight, or the previous run still exiting.
const POWER_WAIT_MS: u64 = 10_000;

/// Read only through Debug, in the log line a failed run ends with.
#[derive(Debug)]
#[allow(dead_code)]
enum Fault {
    Grant(&'static str),
    Sys(&'static str, Error),
    Pin(pins::Refused),
    Bus(&'static str, qcom_geni::Error),
    Seat,
}

/// I2C12's register window, mapped; and its interrupt, if bound, to wait on between status reads.
#[derive(Clone, Copy)]
struct Mmio {
    base: u64,
    size: u32,
    irq: Option<(Handle, Handle)>,
}
impl qcom_geni::Registers for Mmio {
    fn read32(&self, offset: u32) -> qcom_geni::Result<u32> {
        if offset % 4 != 0 || offset >= self.size {
            return Err(qcom_geni::Error::Mapping);
        }
        io::device_fence();
        let value = io::read32(self.base + u64::from(offset));
        io::device_fence();
        Ok(value)
    }
    fn write32(&mut self, offset: u32, value: u32) -> qcom_geni::Result<()> {
        if offset % 4 != 0 || offset >= self.size {
            return Err(qcom_geni::Error::Mapping);
        }
        io::write32(self.base + u64::from(offset), value);
        io::device_fence();
        Ok(())
    }
    fn now_us(&self) -> u64 {
        sys::clock() / 1000
    }
    /// Between status reads of a transfer: until the engine interrupts, at most 1 ms (the transfer's own deadline
    /// is the bound that matters), or a yield without the interrupt.
    fn pause(&mut self) {
        match self.irq {
            Some((notify, interrupt)) => {
                if sys::notify_wait(notify, sys::clock() + 1_000_000).is_ok_and(|bits| bits & 1 != 0) {
                    let _ = sys::irq_ack(interrupt);
                }
            }
            None => sys::yield_now(),
        }
    }
}

/// The five pin pages, mapped read and write.
struct Pins([u64; 5]);
impl pins::Board for Pins {
    fn read(&mut self, pin: usize, offset: u32) -> u32 {
        io::device_fence();
        io::read32(self.0[pin] + u64::from(offset))
    }
    fn write(&mut self, pin: usize, offset: u32, value: u32) {
        io::write32(self.0[pin] + u64::from(offset), value);
        io::device_fence();
    }
    fn delay_ms(&mut self, ms: u64) {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(ms));
    }
}

fn write(seat: Handle, input: Input) -> seat::Sent {
    let Some(bytes) = seat::encode(input) else { return seat::Sent::Closed };
    let deadline = sys::after_ms(SEND_MS);
    loop {
        match sys::channel_write(seat, &bytes, &[]) {
            Ok(()) => return seat::Sent::Taken,
            Err(Error::ShouldWait) if sys::clock() < deadline => sys::yield_now(),
            Err(Error::ShouldWait) => return seat::Sent::Full,
            Err(_) => return seat::Sent::Closed,
        }
    }
}

fn pin_pages(boot: &Bootstrap) -> Result<Pins, Fault> {
    const NAMES: [&str; 5] = [
        "hardware/qcom-tlmm-gpio49",
        "hardware/qcom-tlmm-gpio50",
        "hardware/qcom-tlmm-gpio88",
        "hardware/qcom-tlmm-gpio99",
        "hardware/qcom-tlmm-gpio125",
    ];
    let mut pages = [0; 5];
    for (page, name) in pages.iter_mut().zip(NAMES) {
        let handle = boot.handle(name).ok_or(Fault::Grant(name))?;
        *page = sys::vm_map(handle, 0, 4096, 0, vm::READ | vm::WRITE).map_err(|e| Fault::Sys(name, e))?;
    }
    Ok(Pins(pages))
}

fn acquire(authority: Handle) -> Result<Handle, Fault> {
    let give_up = sys::after_ms(POWER_WAIT_MS);
    loop {
        match sys::platform_power_acquire(authority) {
            Err(Error::ShouldWait | Error::Busy) if sys::clock() < give_up => {
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(10));
            }
            result => return result.map_err(|e| Fault::Sys("power", e)),
        }
    }
}

/// What a run ended with.
enum End {
    Stopped,
    /// The sensor isn't one this driver knows: wait for the stop rather than start again.
    Unknown,
}

fn run(boot: &Bootstrap, service: &Service, seat_channel: Handle, out: &mut seat::Seat) -> Result<End, Fault> {
    let authority = boot.handle("resource/qcom-touch-power").ok_or(Fault::Grant("resource/qcom-touch-power"))?;
    let se = boot.handle("resource/qcom-touch-se").ok_or(Fault::Grant("resource/qcom-touch-se"))?;
    let (se_base, se_size) = boot
        .value_u64("se-base")
        .zip(boot.value_u64("se-size"))
        .filter(|&(_, size)| size == 0x4000)
        .ok_or(Fault::Grant("se-base/se-size"))?;
    let mut board = pin_pages(boot)?;

    pins::hold(&mut board).map_err(Fault::Pin)?;
    let lease = acquire(authority)?;
    println!("qcom-touchd: power held");
    let window = sys::mem_physical(se, se_base, se_size).map_err(|e| Fault::Sys("map I2C12", e))?;
    let at = sys::vm_map(window, 0, se_size, 0, vm::READ | vm::WRITE).map_err(|e| Fault::Sys("map I2C12", e))?;
    let mut mmio = Mmio { base: at, size: se_size as u32, irq: None };
    // The interrupt is a convenience: without it the transfers poll, as the kernel's session did.
    let mut bound = None;
    if let (Some(resource), Some(source)) = (boot.handle("resource/qcom-touch-irq"), boot.value_u64("irq")) {
        let notify = sys::notify_create().map_err(|e| Fault::Sys("notification", e))?;
        match sys::irq_bind(resource, source as u32, notify, 1, 0) {
            Ok(interrupt) => {
                mmio.irq = Some((notify, interrupt));
                bound = Some(interrupt);
            }
            Err(e) => println!("qcom-touchd: interrupt {source} not bound ({e:?}); polling the engine"),
        }
    }

    let result = session(service, seat_channel, out, &mut board, &mut mmio);
    // Whatever happened: no interrupts from the engine, the sensor in reset, the interrupt given back. The lease and
    // its power stay for the next run (they pass to it with the grant).
    let quiet = i2c::quiesce(&mut mmio);
    let held = pins::quiesce(&mut board);
    if let Some(interrupt) = bound {
        let _ = sys::close(interrupt);
    }
    let _ = (sys::close(lease), sys::close(window));
    if let Err(e) = quiet {
        println!("qcom-touchd: engine quiesce {e:?}");
    }
    if let Err(e) = held {
        println!("qcom-touchd: sensor reset {e:?}");
    }
    result
}

fn session(
    service: &Service,
    seat_channel: Handle,
    out: &mut seat::Seat,
    board: &mut Pins,
    mmio: &mut Mmio,
) -> Result<End, Fault> {
    i2c::reset_engine(mmio).map_err(|e| Fault::Bus("engine reset", e))?;
    i2c::select_fifo_mode(mmio).map_err(|e| Fault::Bus("engine FIFO mode", e))?;
    pins::release(board).map_err(Fault::Pin)?;
    let mut controller = Controller::attach_powered(*mmio, 19_200_000).map_err(|e| Fault::Bus("attach", e))?;
    let (mut sensor, seed) = match sensor::start(&mut controller, sys::clock) {
        Ok(started) => started,
        Err(e) if sensor::permanent(e) => {
            println!("qcom-touchd: the sensor is not the S3706B this driver knows ({e:?}); touch is off");
            return Ok(End::Unknown);
        }
        Err(e) => return Err(Fault::Bus("sensor start", e)),
    };
    let (max_x, max_y) = (sensor.discovery.max_x, sensor.discovery.max_y);
    println!("qcom-touchd: S3706B {}x{}, {} contacts; polling", max_x + 1, max_y + 1, sensor.discovery.objects);
    if let Some(frame) = seat::frame(&seed, sys::clock()) {
        if out.offer(frame, |input| write(seat_channel, input)) == seat::Sent::Closed {
            return Err(Fault::Seat);
        }
    }
    let tick = sys::notify_create().map_err(|e| Fault::Sys("notification", e))?;
    if let Some(stop) = service.stop_channel() {
        sys::channel_bind(stop, tick, 1).map_err(|e| Fault::Sys("stop channel", e))?;
    }
    let mut touched = false;
    let mut next = sys::clock();
    loop {
        if service.stop_requested() {
            return Ok(End::Stopped);
        }
        next = next.saturating_add(POLL_NS).max(sys::clock());
        let _ = sys::notify_wait(tick, next);
        if service.stop_requested() {
            return Ok(End::Stopped);
        }
        let report = sensor.poll(&mut controller).map_err(|e| Fault::Bus("poll", e))?;
        let sent = match seat::frame(&report, sys::clock()) {
            Some(frame) => {
                if !touched && matches!(frame, Input::TouchFrame { count, .. } if count > 0) {
                    touched = true;
                    println!("qcom-touchd: first contact this run");
                }
                out.offer(frame, |input| write(seat_channel, input))
            }
            None => out.flush(|input| write(seat_channel, input)),
        };
        if sent == seat::Sent::Closed {
            return Err(Fault::Seat);
        }
    }
}

fn main(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(boot) => boot,
        Err(e) => {
            println!("qcom-touchd: bootstrap {e:?}");
            return 1;
        }
    };
    let service = Service::from(&boot);
    println!("qcom-touchd: run {}", service.start());
    let Some(seat_channel) = boot.handle("seat") else {
        println!("qcom-touchd: no seat");
        return 1;
    };
    let mut out = seat::Seat::default();
    // Whatever the last run left down on the seat is dropped, not lifted.
    if out.offer(seat::cancel(sys::clock()), |input| write(seat_channel, input)) == seat::Sent::Closed {
        println!("qcom-touchd: the seat is closed");
        return 1;
    }
    let result = run(&boot, &service, seat_channel, &mut out);
    if out.down() {
        let _ = out.offer(seat::cancel(sys::clock()), |input| write(seat_channel, input));
    }
    match result {
        Ok(End::Stopped) => {
            println!("qcom-touchd: stopped after {} frames ({} dropped)", out.sent, out.dropped);
            0
        }
        Ok(End::Unknown) => {
            // Nothing to drive: wait for init's stop, so a restart loop doesn't retry hardware that will never fit.
            let wake = sys::notify_create().ok();
            if let (Some(wake), Some(stop)) = (wake, service.stop_channel()) {
                let _ = sys::channel_bind(stop, wake, 1);
            }
            while !service.stop_requested() {
                match wake {
                    Some(wake) => {
                        let _ = sys::notify_wait(wake, FOREVER);
                    }
                    None => dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1000)),
                }
            }
            0
        }
        Err(fault) => {
            println!("qcom-touchd: ended: {fault:?}; init starts the next run");
            1
        }
    }
}
