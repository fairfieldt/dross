#![no_std]
#![no_main]
use dross_rt::{Handle, bootstrap::Bootstrap};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("unixd bootstrap");
    let service = b.handle("service").expect("unixd service");
    let mut environment =
        dross_unixd::Environment::with_hostname(b.value("hostname").unwrap_or("dross").as_bytes())
            .expect("hostname");
    if let Some(system) = b.handle("resource/system") { dross_unixd::compat::initialize_system(system).expect("system capability"); }
    dross_unixd::linux::set_clock(b.value_u64("boot-epoch").unwrap_or(1_767_225_600));
    dross_unixd::linux::unix::vfs::init();
    if let Some(rootfs) = b.handle("rootfs") {
        environment.rootfs(rootfs).expect("rootfs");
    }
    match dross_unixd::run(service, environment) {
        Ok(()) | Err(dross_rt::Error::PeerClosed) => 0,
        Err(_) => 1,
    }
}
