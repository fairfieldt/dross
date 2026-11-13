//! Automatic configure/complete seed/finite idle polling, no GUI or human input request.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{touch, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn copied(at: u64) -> [u8; 4096] {
    let mut b = [0; 4096];
    for (i, v) in b.iter_mut().enumerate() {
        // SAFETY: caller owns the exact4096B READ mapping throughout.
        *v = unsafe { core::ptr::read_volatile((at as *const u8).add(i)) };
    }
    b
}
fn run(boot: Bootstrap) -> Result<(), dross_abi::Error> {
    let authority = boot
        .handle("resource/qcom-touch-cold-power")
        .ok_or(dross_abi::Error::BadHandle)?;
    let output = sys::mem_create(touch::SNAPSHOT_BYTES, 0)?;
    let at = sys::vm_map(output, 0, touch::SNAPSHOT_BYTES, 0, vm::READ)?;
    let lease = sys::platform_power_acquire(authority)?;
    sys::touch_discover(lease, output)?;
    sys::touch_configure(lease, output)?;
    let seed = touch::Report::decode(&copied(at), touch::CONFIGURE)?;
    println!(
        "touch-report: configured epoch{} status{:02x} seedcount{}",
        seed.epoch,
        seed.status,
        seed.frame.ok_or(dross_abi::Error::InvalidArgs)?.count
    );
    let mut time = seed.time_ns;
    let (mut none, mut full, mut empty) = (0, 0, 0);
    for _ in 0..32 {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(12_500_000));
        sys::touch_poll(lease, output)?;
        let r = touch::Report::decode(&copied(at), touch::POLL)?;
        if r.epoch != seed.epoch || r.time_ns < time {
            return Err(dross_abi::Error::InvalidArgs);
        }
        time = r.time_ns;
        match r.frame {
            None => none += 1,
            Some(f) => {
                full += 1;
                if f.count == 0 {
                    empty += 1
                }
            }
        }
    }
    println!(
        "touch-report: finite idle polls32 NoFrame{none} complete{full} empty{empty}; no GUI input sent"
    );
    sys::vm_unmap(at, touch::SNAPSHOT_BYTES)?;
    sys::close(output)?;
    sys::close(lease)?;
    Ok(())
}
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("Touch reporting bootstrap");
    match run(boot) {
        Ok(()) => 0,
        Err(e) => {
            println!("touch-report: refused {e:?}; owner retained until reset");
            1
        }
    }
}
