//! CPU-only observer for the unchanged real supervisor's pre-CONNECT refusal.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, Error, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b=Bootstrap::read(boot).unwrap();sys::close(boot).unwrap();
    assert_eq!(b.value("fixture"),Some("graphics-factory-watch"));
    assert_eq!(b.handles.len(),3);
    sys::channel_write(b.handle("ready").unwrap(),b"ready",&[]).unwrap();
    let mut bytes=[0u8;64];let mut handles=[Handle(0);16];
    let result=sys::channel_read(b.handle("probe").unwrap(),&mut bytes,&mut handles,sys::after_ms(3000));
    if result!=Err(Error::TimedOut) {
        println!("factory-watch: unexpected CONNECT/request: {:?}",result);
        sys::channel_write(b.handle("quiet").unwrap(),b"bad",&[]).unwrap();
        return 1;
    }
    println!("factory-watch: real supervisor rejected duplicate epoch with zero CONNECT requests PASS");
    sys::channel_write(b.handle("quiet").unwrap(),b"quiet",&[]).unwrap();
    0
}
