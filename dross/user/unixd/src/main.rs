#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    if let Some(source) = option_env!("DROSS_BUILD_SHA") {
        dross_rt::println!("build {}", source);
    }
    let b = Bootstrap::read(boot).expect("unixd bootstrap");
    let service = b.handle("service").expect("unixd service");
    let mut environment =
        dross_unixd::Environment::with_hostname(b.value("hostname").unwrap_or("dross").as_bytes())
            .expect("hostname");
    if let Some(system) = b.handle("resource/system") { dross_unixd::compat::initialize_system(system).expect("system capability"); }
    if let Some(shutdown) = b.handle("native-shutdown") { dross_unixd::qemu::initialize_shutdown(shutdown); }
    if let Some(power) = b.handle("power-request") { dross_unixd::qemu::initialize_power(power); }
    if let Some(grants) = b.handle("grant-request") { dross_unixd::qemu::initialize_grants(grants); }
    if let Some(initctl) = b.handle("initctl") { dross_unixd::qemu::initialize_initctl(initctl); }
    if let Some(view) = b.handle("storage-view") { dross_unixd::qemu::initialize_storage(view); }
    dross_unixd::linux::set_clock(b.value_u64("boot-epoch").unwrap_or(1_767_225_600));
    if let Some(info) = b.handle("resource/system").and_then(|system| dross_rt::sys::system_memory_info(system).ok()) {
        dross_unixd::linux::unix::vfs::set_physical_memory(info.physical_free);
    }
    dross_unixd::linux::unix::vfs::init();
    if let Some(rootfs) = b.handle("rootfs") {
        environment.rootfs(rootfs).expect("rootfs");
    }
    // init's control, root's alone (0600): listed in /dev; opening it is served by name (fs::initctl).
    if dross_unixd::qemu::initctl_available() {
        let _ = dross_unixd::linux::unix::vfs::device_node("/dev/initctl", 0);
    }
    let result = if let Some(admin) = b.handle("admin") {
        dross_unixd::run_with_admin(service, admin, environment)
    } else {
        dross_unixd::run(service, environment)
    };
    match result {
        Ok(()) | Err(dross_rt::Error::PeerClosed) => 0,
        Err(_) => 1,
    }
}
