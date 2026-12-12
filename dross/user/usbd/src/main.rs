//! Native USB host service entry point: the xHCI or OHCI engine, by the controller's class (`usbd::entry`).
#![no_std]
#![no_main]
dross_rt::main!(main);
fn main(boot: dross_rt::Handle) -> i32 {
    usbd::entry::run(boot)
}
