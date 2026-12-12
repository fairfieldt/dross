#![no_std]
#![no_main]
// Its main thread reached at most 62 KiB of stack on vaio-vm, running Python: 256 KiB on 32-bit, where the 1 MiB every
// process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 256 << 10);
fn main(bootstrap: dross_rt::Handle) -> i32 {
    oscar_trash::native::client_main(bootstrap, true)
}
