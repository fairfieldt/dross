//! What a key costs in Six on dross, in the native build: `six::cost`, printed to the console. Bootstrap: fonts as `file/NAME`.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, &b);
    oscar_six::cost::run(text, sys::clock, &mut |line| println!("{}", line.trim_end()));
    0
}
