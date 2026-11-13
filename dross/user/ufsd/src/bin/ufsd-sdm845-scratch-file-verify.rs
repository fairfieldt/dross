#![no_std]
#![no_main]
extern crate alloc;
#[path = "../scratch_file.rs"]
mod file;
dross_rt::main!(main);
fn main(h: dross_rt::Handle) -> i32 {
    file::main(h, false)
}
