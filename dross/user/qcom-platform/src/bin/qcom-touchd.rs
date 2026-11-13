//! Finite CPU-only worker. Its supervisor alone holds the compositor seat.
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
    let lease = sys::platform_power_acquire(authority)?;
    sys::touch_discover(lease, output)?;
    sys::touch_configure(lease, output)?;
    let seed = snapshot(at, touch::CONFIGURE)?;
    let record = Record::from_report(seed, 1)?.ok_or(Error::InvalidArgs)?;
    send(frames, record)?;
    let mut sequence = 1u64;
    let mut time = seed.time_ns;
    // Thirty seconds for a person to reach the screen; the stream ends half a
    // second after a lift that follows contact. Each poll is 12.5 ms apart.
    let mut until = sys::clock()
        .checked_add(30_000_000_000)
        .ok_or(Error::InvalidArgs)?;
    let mut touched = false;
    for _ in 0..2_400 {
        if sys::clock() >= until {
            break;
        }
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(12_500_000));
        if sys::clock() >= until {
            break;
        }
        sys::touch_poll(lease, output)?;
        let r = snapshot(at, touch::POLL)?;
        if r.epoch != seed.epoch || r.time_ns < time || r.seed {
            return Err(Error::InvalidArgs);
        }
        time = r.time_ns;
        if let Some(record) =
            Record::from_report(r, sequence.checked_add(1).ok_or(Error::OutOfRange)?)?
        {
            match record.frame.map(|f| f.count) {
                Some(0) if touched => {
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
