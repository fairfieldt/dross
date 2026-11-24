//! Negative VM control: a *transferable* memory handle must not admit capture.
//! This fixture takes only an isolated private channel; it has no hardware grant.
#![no_std]
#![no_main]
use dross_rt::{Error, Handle, abi::rights, bootstrap::Bootstrap, sys};
dross_rt::main!(run);
fn run(h: Handle) -> i32 {
    let b = Bootstrap::read(h).unwrap();
    let ch = b.handle("fixture").unwrap();
    let mut m = [0; 8];
    assert_eq!(
        sys::channel_read(ch, &mut m, &mut [], sys::after_ms(10000)),
        Ok((8, 0))
    );
    assert_eq!(&m, b"MODEL_OK");
    let page = sys::mem_create(4096, 0).unwrap();
    let ro = sys::dup(page, rights::READ | rights::MAP | rights::TRANSFER).unwrap();
    sys::channel_write(ch, b"W48K\x3c\0\0\0", &[ro]).unwrap();
    assert_eq!(
        sys::channel_read(ch, &mut m, &mut [], sys::after_ms(10000)),
        Err(Error::PeerClosed)
    );
    sys::log("wake-fixture: transferable page refused, no RDY or audio");
    0
}
