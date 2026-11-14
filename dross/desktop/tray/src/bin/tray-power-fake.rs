//! A battery for VMs: powerd's own `power` service and wire protocol, fed fixed readings instead of a machine's.
//! Bootstrap: `services`, a broker admin connection; values `percent` (default 82) and `charging` (1 or 0, default 1;
//! 0 is on battery). It can run as an init `service`, and then leaves when asked, as powerd does.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::{Deadline, Duration}, owned::OwnedHandle, println, sys};
use powerd::{battery::{self, Snapshot}, provider::Provider, service::Service};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("power fake bootstrap");
    let _ = sys::close(boot);
    let Some(services) = b.handle("services") else {
        println!("tray-power-fake: no services connection");
        return 1;
    };
    let percent = b.value_u64("percent").unwrap_or(82).min(100) as u32;
    let charging = b.value_u64("charging").unwrap_or(1) != 0;
    // SAFETY: the bootstrap's handle, used only here.
    let admin = unsafe { OwnedHandle::from_raw(services) };
    let supervision = dross_rt::service::Service::from(&b);
    let mut provider = match Provider::register(admin, Deadline::from_now(Duration::from_secs(5)), supervision.start() > 1) {
        Ok(provider) => provider,
        Err(error) => {
            println!("tray-power-fake: register {error:?}");
            return 1;
        }
    };
    let mut service = Service::new();
    println!("tray-power-fake: serving power, {percent}%{}", if charging { ", charging" } else { "" });
    let (mut generation, mut next) = (0, 0);
    loop {
        if supervision.stop_requested() {
            println!("tray-power-fake: stopping, as asked");
            return 0;
        }
        let now = sys::clock();
        provider.step(&mut service, now);
        // A reading goes stale after 15 s, so there's a new one well inside that.
        if now >= next {
            generation += 1;
            next = now + 2_000_000_000;
            let flags = if charging { battery::SYSTEM_CHARGING | battery::ADAPTER_ONLINE | battery::CHARGER_PRESENT } else { 0 };
            service.step(Some(Snapshot {
                valid: battery::CAPACITY | battery::SYSTEM_CHARGING | battery::ADAPTER_ONLINE | battery::CHARGER_PRESENT,
                flags,
                started_ns: now,
                finished_ns: now,
                generation,
                capacity_percent: percent,
                ..Snapshot::default()
            }));
        } else {
            service.step(None);
        }
        dross_rt::thread::sleep(Duration::from_millis(20));
    }
}
