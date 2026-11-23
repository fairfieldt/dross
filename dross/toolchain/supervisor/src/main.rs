//! Adapts the ARM/RV execution-test bootstrap to a normal application launch.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    FOREVER, Handle,
    bootstrap::{self, Builder},
    sys,
};
static APP: &[u8] = include_bytes!(env!("DROSS_STD_APP"));
dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let mut bytes = [0; 256];
    let mut handles = [Handle(0); 16];
    let (_, count) = sys::channel_read(bootstrap, &mut bytes, &mut handles, FOREVER)
        .expect("execution-test bootstrap");
    assert!(count >= 2);
    let system = handles[1];
    let length = (APP.len() as u64 + 4095) & !4095;
    let image = sys::mem_create(length, 0).expect("application memory");
    let at = sys::vm_map(
        image,
        0,
        length,
        0,
        dross_rt::abi::vm::READ | dross_rt::abi::vm::WRITE,
    )
    .unwrap();
    unsafe { core::ptr::copy_nonoverlapping(APP.as_ptr(), at as *mut u8, APP.len()) };
    let (console, child_console) = sys::channel_create().unwrap();
    let child = bootstrap::spawn(
        image,
        "std-smoke",
        Builder::default()
            .handle("console", child_console)
            .value("boot-epoch", "1700000000")
            .value("program", "std-smoke")
            .value("arg", "native"),
        u64::MAX,
    )
    .expect("native launch");
    let code = sys::process_wait(child, sys::after_ms(30_000)).expect("native completion");
    let mut output = alloc::vec::Vec::new();
    let mut bytes = alloc::vec![0; 60 << 10];
    loop {
        match sys::channel_read(console, &mut bytes, &mut [], sys::clock()) {
            Ok((n, 0)) => output.extend_from_slice(&bytes[..n]),
            Err(dross_rt::Error::PeerClosed) => break,
            other => panic!("console result {other:?}"),
        }
    }
    if option_env!("DROSS_STD_CUSTOM_PROGRAM") == Some("1") {
        sys::log(core::str::from_utf8(&output).expect("custom program diagnostic output"));
    } else {
        assert!(output.starts_with(b"BIN\xff\0END"));
        sys::log(core::str::from_utf8(&output[8..]).expect("diagnostic output"));
        dross_rt::println!("std-supervisor: binary console passed");
    }
    dross_rt::println!("std-supervisor: exit={code}");
    sys::system_exit(system, if code == 0 { 0 } else { 1 })
}
