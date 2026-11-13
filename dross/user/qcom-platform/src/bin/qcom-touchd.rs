//! Finite CPU-only worker. Its supervisor alone holds the compositor seat.
//! With `session-ms` it serves a session that long instead of one touch: it goes on after a lift, and waits out
//! a moment when the probe watchdog is lent to something else (a USB session step) rather than ending.
//! `session-ms` 0 is a phone in normal use: it serves for as long as the phone is up.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{Error, touch, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use qcom_platform::touch_ipc::Record;
dross_rt::main!(main);
fn snapshot(at: u64, operation: u64) -> Result<touch::Report, Error> {
    let mut bytes = [0; 4096];
    for (i, b) in bytes.iter_mut().enumerate() {
        // SAFETY: the worker retains the exact private READ output mapping.
        *b = unsafe { (at as *const u8).add(i).read_volatile() };
    }
    touch::Report::decode(&bytes, operation)
}
fn send(channel: Handle, record: Record) -> Result<(), Error> {
    // Full queue is terminal; never drop a boundary frame and continue polling.
    sys::channel_write(channel, &record.encode()?, &[])
}
fn run(boot: Bootstrap) -> Result<(), Error> {
    let authority = boot
        .handle("resource/qcom-touch-cold-power")
        .ok_or(Error::BadHandle)?;
    let frames = boot.handle("frames").ok_or(Error::BadHandle)?;
    if authority == frames {
        return Err(Error::InvalidArgs);
    }
    let output = sys::mem_create(touch::SNAPSHOT_BYTES, 0)?;
    let at = sys::vm_map(output, 0, touch::SNAPSHOT_BYTES, 0, vm::READ)?;
    // At most 10 min, the longest a USB session may keep the boot alive; no end in normal use.
    let session = boot.value_u64("session-ms").map(|ms| if ms == 0 { u64::MAX } else { ms.min(600_000) * 1_000_000 });
    // The watchdog serves one operation at a time, and the power coordinator one acquisition. In a session
    // another holder's turn is a few milliseconds: a USB session step, or the console taking its own power as
    // this starts (Busy, 0.38 s into results/phone-shell/oneplus6-boot-1).
    let unshared = |operation: &dyn Fn() -> Result<(), Error>| -> Result<(), Error> {
        let give_up = sys::clock().saturating_add(1_000_000_000);
        loop {
            match operation() {
                Err(Error::ShouldWait | Error::Busy) if session.is_some() && sys::clock() < give_up => {
                    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(2_000_000));
                }
                result => return result,
            }
        }
    };
    let lease = {
        let give_up = sys::clock().saturating_add(3_000_000_000);
        loop {
            match sys::platform_power_acquire(authority) {
                Err(Error::ShouldWait | Error::Busy) if session.is_some() && sys::clock() < give_up => {
                    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(10_000_000));
                }
                result => break result?,
            }
        }
    };
    println!("qcom-touchd: sensor power held");
    unshared(&|| sys::touch_discover(lease, output).map(|_| ()))?;
    unshared(&|| sys::touch_configure(lease, output).map(|_| ()))?;
    let seed = snapshot(at, touch::CONFIGURE)?;
    let record = Record::from_report(seed, 1)?.ok_or(Error::InvalidArgs)?;
    send(frames, record)?;
    println!("qcom-touchd: sensor configured; polling");
    let mut sequence = 1u64;
    let mut time = seed.time_ns;
    // Thirty seconds for a person to reach the screen; the stream ends half a
    // second after a lift that follows contact. Each poll is 12.5 ms apart.
    let span = session.unwrap_or(30_000_000_000);
    let mut until = sys::clock().saturating_add(span);
    let mut touched = false;
    for _ in 0..span / 12_500_000 {
        if sys::clock() >= until {
            break;
        }
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(12_500_000));
        if sys::clock() >= until {
            break;
        }
        unshared(&|| sys::touch_poll(lease, output).map(|_| ()))?;
        let r = snapshot(at, touch::POLL)?;
        if r.epoch != seed.epoch || r.time_ns < time || r.seed {
            return Err(Error::InvalidArgs);
        }
        time = r.time_ns;
        if let Some(record) =
            Record::from_report(r, sequence.checked_add(1).ok_or(Error::OutOfRange)?)?
        {
            match record.frame.map(|f| f.count) {
                Some(0) if touched && session.is_none() => {
                    until = until.min(sys::clock().saturating_add(500_000_000));
                    touched = false;
                }
                Some(n) if n > 0 => touched = true,
                _ => {}
            }
            send(frames, record)?;
            sequence = record.sequence;
        }
    }
    // Explicit terminal cancellation remains distinct from a complete empty lift.
    send(
        frames,
        Record {
            sequence: sequence.checked_add(1).ok_or(Error::OutOfRange)?,
            epoch: seed.epoch,
            time_ns: sys::clock().max(time),
            seed: false,
            frame: None,
        },
    )?;
    sys::vm_unmap(at, touch::SNAPSHOT_BYTES)?;
    sys::close(output)?;
    sys::close(lease)?;
    println!("qcom-touchd: finite complete-frame stream ended after{sequence} records");
    Ok(())
}
fn main(handle: Handle) -> i32 {
    match Bootstrap::read(handle).and_then(run) {
        Ok(()) => 0,
        Err(e) => {
            println!("qcom-touchd: terminal {e:?}; supervisor must cancel");
            1
        }
    }
}
