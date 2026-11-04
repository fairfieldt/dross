//! Private retained GPU phase acceptance. The caller schedules this while its
//! Vulkan client is idle; the external observer verifies that client afterward.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

fn status(channel: Handle) -> Result<(), Error> {
    let mut bytes = [0; 32];
    let mut handles = [Handle(0); 64];
    let (n, count) = sys::channel_read(channel, &mut bytes, &mut handles, sys::after_ms(10_000))?;
    for &handle in &handles[..count] {
        let _ = sys::close(handle);
    }
    if n != 8 || count != 0 {
        return Err(Error::InvalidArgs);
    }
    let result = i64::from_le_bytes(bytes[..8].try_into().unwrap());
    if result != 0 {
        println!("gpu-pmcheck: supervisor returned {result}");
        return Err(Error::Busy);
    }
    Ok(())
}
fn check(b: &Bootstrap) -> Result<(), Error> {
    let channel = b.handle("supervisor").ok_or(Error::InvalidArgs)?;
    status(channel)?;
    println!("gpu-pmcheck: private supervisor ready");
    sys::channel_write(channel, &3u32.to_le_bytes(), &[])?;
    status(channel)?;
    println!("gpu-pmcheck: retained GPU suspended");
    let wake = sys::notify_create()?;
    let result = sys::notify_wait(wake, sys::after_ms(100));
    let _ = sys::close(wake);
    if result != Err(Error::TimedOut) {
        return Err(Error::InvalidArgs);
    }
    sys::channel_write(channel, &4u32.to_le_bytes(), &[])?;
    status(channel)?;
    println!("gpu-pmcheck: retained GPU resumed; external client check required");
    Ok(())
}
fn main(handle: Handle) -> i32 {
    let b = Bootstrap::read(handle).expect("GPU PM bootstrap");
    let _ = sys::close(handle);
    match check(&b) {
        Ok(()) => {
            if let Some(ready) = b.handle("ready") {
                if let Err(error) = sys::channel_write(ready, b"gpu-pmcheck ready\n", &[]) {
                    println!("gpu-pmcheck: completion delivery failed {error:?}; retaining capabilities");
                    retain();
                }
            }
            0
        }
        Err(error) => {
            println!("gpu-pmcheck: failed {error:?}; retaining capabilities until reset");
            retain()
        }
    }
}

fn retain() -> ! {
    let notify = sys::notify_create().expect("GPU acceptance retention wait");
    loop { let _ = sys::notify_wait(notify, dross_rt::FOREVER); }
}
