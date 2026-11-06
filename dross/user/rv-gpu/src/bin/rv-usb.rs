#![no_std]
#![no_main]
dross_rt::main!(main);
fn main(channel: dross_rt::Handle) -> i32 {
    rv_gpu::run_usb(channel)
}
