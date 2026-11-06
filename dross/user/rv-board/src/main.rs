#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{bootstrap::Bootstrap, println, sys, Handle};
use rv_board::{i2c::I2c, native::Mmio, sensors};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let (boot, system) = rv_storage::platform::read(handle).expect("board bootstrap");
    let result = run(&boot);
    if let Some(system) = system {
        let mut info = [0u64; 4];
        // What the kernel took from the RTC at boot; 0 when it could not use it.
        if sys::raw(dross_abi::sys::SYSTEM_INFO, [system.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0]).is_ok() {
            println!("rv-board: kernel boot epoch {}", info[3]);
        }
    }
    rv_storage::platform::finish(boot, handle, system, result)
}
fn run(boot: &Bootstrap) -> i32 {
    let (io, hz) = match Mmio::from_boot(boot) { Ok(v) => v, Err(e) => { println!("rv-board: I2C grant {e:?}"); return 1; } };
    let mut bus = match I2c::claim(io, hz) { Ok(v) => v, Err(e) => { println!("rv-board: I2C claim {e:?}"); return 1; } };
    let mut result = 0;
    match sensors::tmp451(&mut bus) {
        Ok(t) => println!("rv-board: TMP451 local={} remote={} (1/16 C), config={:02x}", t.local_sixteenths, t.remote_sixteenths, t.configuration),
        Err(e) => { println!("rv-board: TMP451 {e:?}"); result = 1; },
    }
    match sensors::da9063(&mut bus) {
        Ok(p) => {
            println!("rv-board: DA9063 id={:02x?}, page={:02x}, RTC={:02x?}", p.identity, p.original_page, p.rtc_raw);
            if let Some(t) = p.time { println!("rv-board: RTC {:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second); }
            else { println!("rv-board: RTC time not valid"); }
        },
        Err(e) => { println!("rv-board: DA9063 {e:?}"); result = 1; },
    }
    match bus.stop() { Ok(()) => println!("rv-board: I2C stopped and restored PASS"), Err(e) => { println!("rv-board: I2C stop {e:?}"); result = 1; } }
    result
}
