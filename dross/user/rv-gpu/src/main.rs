//! Native Cedar register, ROM, memory and scanout acceptance payload.
#![no_std]
#![no_main]
dross_rt::main!(main);
fn main(channel: dross_rt::Handle) -> i32 {
    rv_gpu::run(channel, |_, _| 0)
}
