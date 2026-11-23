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
    let mut next_sample = 0;
    let mut last_state = None;
    let cellular = b.handle("cellular-status");
    let mut radio_samples = 0;
    while sys::clock() < until {
        if let Some(channel) = cellular {
            let mut report = [0u8; 14];
            while sys::channel_read(channel, &mut report, &mut [], 0) == Ok((14, 0)) {
                if &report[..4] != b"NAS1" { continue; }
                let strength = report[13] as i8;
                let dbm = (strength < 0).then_some(strength);
                println!("location-check: cellular registration {}, RSSI dBm {dbm:?}", report[12]);
                radio_samples += 1;
            }
        }
        match client.status(Deadline::from_now(Duration::from_secs(3))) {
            Ok(status) => {
                answered += 1;
                if !started {
                    if let Ok(description) = client.describe(Deadline::from_now(Duration::from_secs(3))) {
                        println!("location-check: backend {:?}, readiness {:?}", description.backend, description.readiness);
                    }
                    started = client.start(Deadline::from_now(Duration::from_secs(3))).is_ok();
                    println!("location-check: first status, receiver started {started}");
                } else if last_state != Some(status.state) || sys::clock() >= next_sample {
                    println!("location-check: {:?}, elapsed {} ms, vehicles in view {}, heard {}, best {} dB-Hz, first fix ms {:?}",
                        status.state, status.since_start_ms, status.in_view, status.heard, status.best_cn0, status.first_fix_ms);
                    last_state = Some(status.state);
                    next_sample = sys::after_ms(5000);
                }
            }
            Err(error) => {
                failed += 1;
                println!("location-check: status {error:?}");
            }
        }
        dross_rt::thread::sleep(Duration::from_millis(100));
    }
    if cellular.is_some() { println!("location-check: cellular samples {radio_samples}"); }
    println!("location-check: {answered} answered, {failed} failed");
    match client.stop(Deadline::from_now(Duration::from_secs(3))) {
        Ok(status) => {
            println!("location-check: Stop confirmed, state {:?}", status.state);
            if started && status.state == oscar_location_control::State::Off { 0 } else { 1 }
        }
        Err(error) => {
            println!("location-check: Stop failed: {error:?}");
            1
        }
    }
}
