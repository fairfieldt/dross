//! Native xHCI service entry point.
#![no_std]
#![no_main]
dross_rt::main!(main);
fn main(boot: dross_rt::Handle) -> i32 {
    usbd::driver::run(boot)
}
