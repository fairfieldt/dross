#![no_std]
#![no_main]
use dross_rt::Handle;
dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    oscar_files::app::run(bootstrap, false)
}
