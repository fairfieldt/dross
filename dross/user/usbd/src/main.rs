//! Native USB host service entry point: the xHCI or OHCI engine, by the controller's class (`usbd::entry`).
#![no_std]
#![no_main]
// Its main thread reached at most 8 KiB of stack on vaio-vm: 128 KiB on 32-bit, where the 1 MiB every
// process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 128 << 10);
fn main(boot: dross_rt::Handle) -> i32 {
    usbd::entry::run(boot)
}
