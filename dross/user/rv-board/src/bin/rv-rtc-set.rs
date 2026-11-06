//! Set the DA9063 RTC from the time the host sends over UART, read it back and
//! check that it ticks. `rv64/run-unmatched.py` answers the prompt. Writes only
//! COUNT_S..COUNT_Y, CONTROL_E's RTC_EN if off, and PAGE_CON, which it restores.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::vm;
use dross_rt::{bootstrap::Bootstrap, println, sys, Handle};
use rv_board::{i2c::{I2c, Registers}, native::Mmio, sensors};
use rv_storage::platform::{self, Uart};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let (boot, system, uart) = platform::read_with_uart(handle).expect("board bootstrap");
    let code = match uart { Some(uart) => run(&boot, &uart), None => 1 };
    platform::finish(boot, handle, system, code)
}
/// Bounded: `T<unix seconds>\n`, or None after the deadline.
fn receive(uart: &Uart) -> Option<u64> {
    let memory = sys::mem_physical(uart.physical, uart.base & !4095, 4096).ok()?;
    let mapped = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE).ok()? + uart.base % 4096;
    let (rx, rxctrl) = ((mapped + 4) as *const u32, (mapped + 12) as *mut u32);
    unsafe { rxctrl.write_volatile(1) };
    println!("rv-rtc-set: send host time");
    let end = sys::after_ms(30_000);
    let mut value = None;
    let mut text = [0u8; 24];
    let mut len = 0;
    while sys::clock() < end && value.is_none() {
        dross_rt::io::device_fence();
        let v = unsafe { rx.read_volatile() };
        if v & 0x8000_0000 != 0 { sys::yield_now(); continue; }
        match v as u8 {
            b'\n' => value = text[..len].strip_prefix(b"T").and_then(|t| core::str::from_utf8(t).ok()).and_then(|t| t.parse().ok()),
            c if len < text.len() => { text[len] = c; len += 1; }
            _ => len = 0,
        }
    }
    let _ = sys::vm_unmap(mapped & !4095, 4096);
    let _ = sys::close(memory);
    value
}
fn wait_ms(ms: u64) { let end = sys::after_ms(ms); while sys::clock() < end { sys::yield_now(); } }
fn read<R: Registers>(bus: &mut I2c<R>) -> Option<sensors::DateTime> {
    (0..3).find_map(|_| sensors::da9063(bus).ok()?.time)
}
fn run(boot: &Bootstrap, uart: &Uart) -> i32 {
    let Ok((io, hz)) = Mmio::from_boot(boot) else { println!("rv-rtc-set: I2C grant"); return 1; };
    let Ok(mut bus) = I2c::claim(io, hz) else { println!("rv-rtc-set: I2C claim"); return 1; };
    let code = (|| {
        println!("rv-rtc-set: before {:?}", sensors::da9063(&mut bus));
        let epoch = receive(uart).ok_or("no host time")?;
        let time = sensors::from_epoch(epoch).map_err(|_| "time out of range")?;
        sensors::set_rtc(&mut bus, time).map_err(|_| "set failed")?;
        let started = sys::clock();
        let first = read(&mut bus).ok_or("first read")?;
        wait_ms(3000);
        let second = read(&mut bus).ok_or("second read")?;
        let (a, b) = (sensors::to_epoch(first), sensors::to_epoch(second));
        let elapsed = (sys::clock() - started) / 1_000_000;
        println!("rv-rtc-set: host {epoch}, read {a}, {} ms later {b}", elapsed);
        // A second's rounding either way around the 3 s the kernel's clock measured.
        if !(2..=4).contains(&b.saturating_sub(a)) { return Err("not ticking"); }
        println!("rv-rtc-set: {:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC", second.year, second.month, second.day, second.hour, second.minute, second.second);
        Ok(())
    })();
    let stop = bus.stop();
    match (code, stop) {
        (Ok(()), Ok(())) => { println!("rv-rtc-set: RTC set and ticking, I2C restored PASS"); 0 }
        (code, stop) => { println!("rv-rtc-set: {code:?} {stop:?}"); 1 }
    }
}
