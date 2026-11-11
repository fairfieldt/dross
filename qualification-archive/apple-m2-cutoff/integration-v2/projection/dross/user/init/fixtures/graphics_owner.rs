//! CPU-only init registry fixture, loaded under the apple-agxd module name.
//! No graphics executor, owner stop ACK, physical/DMA/firmware operation exists.
#![no_std]
#![no_main]
extern crate alloc;

use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, println, sys};

dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("CPU owner fixture bootstrap");
    sys::close(boot).expect("CPU owner fixture boot close");
    if !b.handles.is_empty() {
        println!("init owner fixture: FAILED unexpected authority/control");
        return 1;
    }
    println!("init owner fixture: CPU-only, no control or GPU authority");
    match b.value("fixture") {
        Some("exit") => {
            println!("init owner fixture: exit0 without owner-stop ACK");
            0
        }
        Some("alive") => loop {
            dross_rt::thread::sleep(Duration::from_millis(100));
            println!("init owner fixture: still alive without owner-stop ACK");
        },
        _ => {
            println!("init owner fixture: FAILED unknown CPU scenario");
            1
        }
    }
}
