//! The phone's seat: takes `qcom-touchd`'s complete contact records and writes them to the window server's
//! trusted seat as touch frames. It holds no device authority; the worker has the sensor and this has the seat.
//! Bootstrap: `frames`, the worker's records; `seat`, the session's input channel.
//! When the worker ends or sends something wrong, the contacts in flight are cancelled, never lifted, and the
//! session goes on without touch. This stays, holding the seat: the window server ends when its seat closes.
#![no_std]
#![no_main]
extern crate alloc;
// The same record-to-frame rules the finite window check proved on the phone.
#[path = "../../../phone/windowcheck/src/touch.rs"]
#[allow(dead_code)]
mod touch;
use dross_rt::{Error, FOREVER, Handle, bootstrap::Bootstrap, println, sys};
use oscar_desktop::protocol::{Input, Message, Packet};
dross_rt::main!(main);

/// How long the window server gets to take a frame before touch is given up.
const SEND_MS: u64 = 500;

fn send(seat: Handle, input: Input) -> Result<(), Error> {
    let bytes = Packet::new(0, 0, Message::Input(input)).encode().map_err(|_| Error::InvalidArgs)?;
    let deadline = sys::after_ms(SEND_MS);
    loop {
        match sys::channel_write(seat, &bytes, &[]) {
            Err(Error::ShouldWait) if sys::clock() < deadline => sys::yield_now(),
            result => return result,
        }
    }
}

fn run(boot: &Bootstrap) -> Result<u64, Error> {
    let frames = boot.handle("frames").ok_or(Error::BadHandle)?;
    let seat = boot.handle("seat").ok_or(Error::BadHandle)?;
    let mut bridge = touch::Bridge::default();
    let mut sent = 0u64;
    let mut touched = false;
    let outcome = loop {
        let mut bytes = [0; qcom_platform::touch_ipc::BYTES];
        let mut handles = [Handle(0); 1];
        let (n, count) = match sys::channel_read(frames, &mut bytes, &mut handles, FOREVER) {
            Ok(read) => read,
            Err(error) => break Err(error),
        };
        let input = match bridge.accept(&bytes[..n], count) {
            Ok(input) => input,
            Err(error) => break Err(error),
        };
        if let Err(error) = send(seat, input) {
            break Err(error);
        }
        sent += 1;
        if !touched && matches!(input, Input::TouchFrame { count, cancel: false, .. } if count > 0) {
            touched = true;
            println!("touch-seat: first contact reached the seat");
        }
        if bridge.cancelled() {
            // The worker's own last record: its span is over.
            break Ok(sent);
        }
    };
    if let Some(cancel) = bridge.cancel(sys::clock()) {
        let _ = send(seat, cancel);
    }
    outcome
}

fn main(bootstrap: Handle) -> i32 {
    let boot = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    println!("touch-seat: ready");
    match run(&boot) {
        Ok(sent) => println!("touch-seat: worker ended after {sent} frames; touch is off, the seat stays open"),
        Err(error) => println!("touch-seat: {error:?}; contacts cancelled, touch is off, the seat stays open"),
    }
    loop {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(3600));
    }
}
