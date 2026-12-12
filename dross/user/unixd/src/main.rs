#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap};
// The deepest any of its stacks went on the VAIO was 11.2 KiB, a worker's (the memory census, 2026-12-12): its
// main thread 64 KiB on 32-bit, where the 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 64 << 10);
fn main(boot: Handle) -> i32 {
    // Its threads (the workers serving Linux programs' calls, their timers and watchers: 25 on the VAIO with an SSH
    // session) reached at most 11.2 KiB of stack there (the memory census, 2026-12-12): 64 KiB each on 32-bit, where
    // the 256 KiB they had adds up.
    dross_rt::thread::state_stack(64 << 10);
    if let Some(source) = option_env!("DROSS_BUILD_SHA") {
        dross_rt::println!("build {}", source);
    }
    let b = Bootstrap::read(boot).expect("unixd bootstrap");
    let service = b.handle("service").expect("unixd service");
    let mut environment =
        dross_unixd::Environment::with_hostname(b.value("hostname").unwrap_or("dross").as_bytes())
            .expect("hostname");
    // Older bootstrap builders use the System key. Retain only the diagnostic rights in that case.
    let diagnostics = b.handle("diagnostics").or_else(|| {
        let legacy = b.handle("resource/system")?;
        let read = dross_rt::sys::dup(legacy, dross_abi::rights::READ);
        let _ = dross_rt::sys::close(legacy);
        read.ok()
    });
    if let Some(diagnostics) = diagnostics {
        dross_unixd::compat::initialize_system(diagnostics).expect("diagnostic capability");
    }
    if let Some(power) = b.handle("power-request") { dross_unixd::qemu::initialize_power(power); }
    if let Some(power) = b.handle("init-power-request") { dross_unixd::qemu::initialize_init_power(power); }
    if let Some(grants) = b.handle("grant-request") { dross_unixd::qemu::initialize_grants(grants); }
    if let Some(initctl) = b.handle("initctl") { dross_unixd::qemu::initialize_initctl(initctl); }
    if let Some(view) = b.handle("storage-view") { dross_unixd::qemu::initialize_storage(view); }
    dross_unixd::linux::set_clock(b.value_u64("boot-epoch").unwrap_or(1_767_225_600));
    if let Some(info) = diagnostics.and_then(|handle| dross_rt::sys::system_memory_info(handle).ok()) {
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
