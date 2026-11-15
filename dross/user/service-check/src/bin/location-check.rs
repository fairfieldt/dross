//! location-check: a `location/control` client through a broker view (`@x=view`, rules allowing it) that asks the
//! service's status every 100 ms for `%seconds=S`, for VM tests of a client across a restart of its service
//! (DRIVER-RESTART.md, "Clients reconnect"; aarch64/test-virtio.py `location-restart`). It uses the library's
//! reconnecting client, as oscar-gps does, and says how many answers came before and after a failure.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::{Deadline, Duration}, owned::OwnedHandle, println,
    protocol::directory, sys};
use oscar_location_control::client::Client;
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("location-check bootstrap");
    let Some(view) = b.handle("view") else {
        println!("location-check: needs @x=view");
        return 1;
    };
    let seconds = b.value_u64("seconds").unwrap_or(20);
    // SAFETY: init gave this program this one handle.
    let mut client = Client::reconnecting(directory::Client::new(unsafe { OwnedHandle::from_raw(view) }));
    let until = sys::after_ms(seconds * 1000);
    let (mut answered, mut failed) = (0u32, 0u32);
    let mut started = false;
    while sys::clock() < until {
        match client.status(Deadline::from_now(Duration::from_secs(3))) {
            Ok(_) => {
                answered += 1;
                if !started {
                    started = client.start(Deadline::from_now(Duration::from_secs(3))).is_ok();
                    println!("location-check: first status, receiver started {started}");
                }
            }
            Err(error) => {
                failed += 1;
                println!("location-check: status {error:?}");
            }
        }
        dross_rt::thread::sleep(Duration::from_millis(100));
    }
    println!("location-check: {answered} answered, {failed} failed");
    let _ = client.stop(Deadline::from_now(Duration::from_secs(3)));
    0
}
