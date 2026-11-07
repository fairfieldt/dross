//! Test-image supervisor only: does not configure hardware or change installed init.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    sys,
};
dross_rt::main!(main);
fn main(h: Handle) -> i32 {
    let b = Bootstrap::read(h).expect("test bootstrap");
    let _ = sys::close(h);
    let system = b.handle("resource/system").expect("system resource");
    let (personality, service) = sys::channel_create().expect("Unix service channel");
    let rights = dross_abi::rights::READ
        | dross_abi::rights::WRITE
        | dross_abi::rights::TRANSFER
        | dross_abi::rights::DUPLICATE;
    let seed = Builder::default()
        .handle("service", service)
        .handle("resource/system", sys::dup(system, rights).unwrap())
        .handle(
            "rootfs",
            sys::dup(
                b.handle("module/rootfs.tar").unwrap(),
                dross_abi::rights::READ | dross_abi::rights::MAP | dross_abi::rights::TRANSFER,
            )
            .unwrap(),
        )
        .value("boot-epoch", b.value("boot-epoch").unwrap_or("0"));
    bootstrap::spawn(
        b.handle("module/unixd").expect("native Unix server"),
        "unixd",
        seed,
        u64::MAX,
    )
    .expect("start Unix server");
    sys::raw(
        dross_abi::sys::PERSONALITY_REGISTER,
        [system.0 as u64, personality.0 as u64, 0, 0, 0, 0],
    )
    .expect("register Unix server");
    // Without firmware's display, as on RV64, oscar-windowcheck makes its own in memory.
    let mut boot = Builder::default();
    if let Some(display) = b.handle("display") {
        boot = boot
            .handle("display", display)
            .value("stride", b.value("display-stride").unwrap())
            .value("width", b.value("display-width").unwrap())
            .value("height", b.value("display-height").unwrap());
    }
    let boot = boot
        .handle("windowd", b.handle("module/oscar-windowd").unwrap())
        .handle("doom", b.handle("module/oscar-doom").unwrap())
        .send()
        .unwrap();
    let process = sys::spawn_linux(
        b.handle("module/oscar-windowcheck").unwrap(),
        &["oscar-windowcheck"],
        &[],
        Some(boot),
    )
    .unwrap();
    let code = sys::process_wait(process, dross_rt::FOREVER).unwrap_or(-1);
    dross_rt::println!("desktop test: {}", if code == 0 { "ok" } else { "failed" });
    sys::system_exit(b.handle("resource/system").unwrap(), u64::from(code != 0))
}
