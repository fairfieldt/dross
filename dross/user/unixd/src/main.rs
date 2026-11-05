#![no_std]
#![no_main]
use dross_rt::{Handle, bootstrap::Bootstrap};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("unixd bootstrap");
    let service = b.handle("service").expect("unixd service");
    let environment =
        dross_unixd::Environment::with_hostname(b.value("hostname").unwrap_or("dross").as_bytes())
            .expect("hostname");
    match dross_unixd::run(service, environment) {
        Ok(()) | Err(dross_rt::Error::PeerClosed) => 0,
        Err(_) => 1,
    }
}
