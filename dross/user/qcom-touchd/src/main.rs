// SPDX-License-Identifier: GPL-2.0-only
//! qcom-touchd: the OnePlus 6 and 6T touchscreen as an init service, writing touch frames to the seat.
//!
//! Bootstrap: `resource/qcom-touch-power` (power profile 4: the QUP clocks, BOB and LDO28), `resource/qcom-touch-se`
//! with `se-base` and `se-size` (I2C12's registers, mapped only while the lease is held), `resource/qcom-touch-irq`
//! with `irq` (the attention pin's interrupt, from the kernel's TLMM cascade), `hardware/qcom-tlmm-gpio{49,50,88,99,
//! 125}` (the pins, read and write), and `seat`, the window server's input channel, which init keeps open across runs.
//!
//! Each run: a cancel to the seat (contacts a previous run left down are dropped), the sensor held in reset, the power
//! lease (taken over from a previous run if there was one), the engine recovered from whatever the last run left, the
//! reset pulse, identity, discovery and configuration, then it sleeps until the sensor's attention interrupt and reads
//! one report per interrupt (a wait with no interrupt reads once a second, so a lost one can't stall touch). Each
//! frame's time is its report's. It logs its wake-to-seat time (interrupt delivered to frame written) a line per 256 frames
//! (oscar_desktop::latency; dross/phone/touch_latency.py). On init's stop request it quiesces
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

/// The longest wait without an interrupt before reading the sensor anyway.
const IDLE_CHECK_NS: u64 = 1_000_000_000;
const ATTENTION_BIT: u64 = 1;
const STOP_BIT: u64 = 2;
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

/// I2C12's register window, mapped.
#[derive(Clone, Copy)]
struct Mmio {
    base: u64,
    size: u32,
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
    /// Between status reads of a transfer (a few milliseconds at 400 kHz, bounded by the transfer's deadline).
    fn pause(&mut self) {
        sys::yield_now()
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
    let mut mmio = Mmio { base: at, size: se_size as u32 };
    let attention = (
        boot.handle("resource/qcom-touch-irq").ok_or(Fault::Grant("resource/qcom-touch-irq"))?,
        boot.value_u64("irq").and_then(|v| u32::try_from(v).ok()).ok_or(Fault::Grant("irq"))?,
    );
    let mut bound = None;
    let result = session(service, seat_channel, out, &mut board, &mut mmio, attention, &mut bound);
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
    (resource, source): (Handle, u32),
    bound: &mut Option<Handle>,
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
    // The attention line, level low: set its trigger, then bind it (the kernel turns it on).
    pins::arm_attention(board).map_err(Fault::Pin)?;
    let wake = sys::notify_create().map_err(|e| Fault::Sys("notification", e))?;
    let interrupt = sys::irq_bind(resource, source, wake, ATTENTION_BIT, 0).map_err(|e| Fault::Sys("attention interrupt", e))?;
    *bound = Some(interrupt);
    if let Some(stop) = service.stop_channel() {
        sys::channel_bind(stop, wake, STOP_BIT).map_err(|e| Fault::Sys("stop channel", e))?;
    }
    let mut touched = false;
    let mut latency = oscar_desktop::latency::Samples::default();
    let (mut wakes, mut checks) = (0u64, 0u64);
    loop {
        if service.stop_requested() {
            if let Some(s) = latency.take() {
                log_latency(s, wakes, checks);
            }
            return Ok(End::Stopped);
        }
        let bits = sys::notify_wait(wake, sys::clock().saturating_add(IDLE_CHECK_NS)).unwrap_or(0);
        let woke = sys::clock();
        if bits & STOP_BIT != 0 || service.stop_requested() {
            continue;
        }
        if bits & ATTENTION_BIT != 0 {
            wakes += 1;
        } else {
            checks += 1;
        }
        // Reading the report clears the sensor's interrupt status, so its attention line goes high again.
        let report = sensor.poll(&mut controller).map_err(|e| Fault::Bus("poll", e))?;
        let reported = sys::clock();
        let sent = match seat::frame(&report, reported) {
            Some(frame) => {
                if !touched && matches!(frame, Input::TouchFrame { count, .. } if count > 0) {
                    touched = true;
                    println!("qcom-touchd: first contact this run");
                }
                let sent = out.offer(frame, |input| write(seat_channel, input));
                if sent == seat::Sent::Taken && bits & ATTENTION_BIT != 0 {
                    if let Some(s) = latency.add(woke, sys::clock()) {
                        log_latency(s, wakes, checks);
                    }
                }
                sent
            }
            None => out.flush(|input| write(seat_channel, input)),
        };
        if sent == seat::Sent::Closed {
            return Err(Fault::Seat);
        }
        // Clears the pin's status and turns it on again: a line still low fires again at once.
        sys::irq_ack(interrupt).map_err(|e| Fault::Sys("attention ack", e))?;
    }
}

fn log_latency(s: oscar_desktop::latency::Summary, wakes: u64, checks: u64) {
    println!(
        "qcom-touchd: wake-to-seat us p50 {} p95 {} max {} over {} frames ({wakes} interrupts, {checks} idle checks)",
        s.p50, s.p95, s.max, s.frames
    );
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
