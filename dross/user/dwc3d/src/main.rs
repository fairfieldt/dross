#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let boot = Bootstrap::read(boot).expect("dwc3d bootstrap");
    match dwc3d::native::run(&boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("dwc3d: {error:?}");
            1
        }
    }
}
