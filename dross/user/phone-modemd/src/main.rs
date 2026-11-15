//! phone-modemd: the modem's files for modemd, a client of ufsd (src/files.rs). An init `service` holding nothing of
//! UFS: a restart costs only the request it was answering, which modemd asks again.
//!
//! Bootstrap: `modem-files`, modemd's channel; `modem-storage`, a broker view whose rules name ufsd's `block/modem`;
//! `resource/qcom-mss-start`, which the kernel's seal of the modem's firmware takes.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println};
dross_rt::main!(main);

#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::{bootstrap::Bootstrap, deadline::Duration, service::Service, thread};
    use phone_modemd::files;
    let Ok(boot) = Bootstrap::read(handle) else { return 1 };
    let service = Service::from(&boot);
    let Some(channel) = boot.handle("modem-files") else {
        println!("phone-modemd: no modem-files channel");
        return 1;
    };
    let grants = files::Grants::from(&boot);
    if grants.is_none() {
        println!("phone-modemd: modem-start grant or modem-storage view missing; requests are refused");
    }
    println!("phone-modemd: run {}: serving modem files", service.start());
    let served = thread::spawn_with(
        thread::Options { stack_bytes: 1 << 20, ..Default::default() },
        move || files::serve(channel, grants),
    );
    if let Err(e) = served {
        println!("phone-modemd: no files thread {e:?}");
        return 1;
    }
    loop {
        if service.stop_requested() {
            let _ = service.stopped(&[], &[]);
            return 0;
        }
        thread::sleep(Duration::from_nanos(100_000_000));
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    println!("phone-modemd: SDM845 only");
    1
}
