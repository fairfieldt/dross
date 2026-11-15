//! The phone's key seat: takes `phone-buttonsd`'s key records and writes them to the window server's trusted seat as
//! seat keys (volume up and down and power). It holds no device authority; the worker has the hardware and this has
//! the seat. Touch is not here: `qcom-touchd` writes its frames to the seat itself.
//! Bootstrap: `keys`, the key worker's records; `seat`, the session's input channel.
//! When the worker ends or sends something wrong, its keys are released and the session goes on without them. This
//! stays, holding the seat.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Error, FOREVER, Handle, bootstrap::Bootstrap, println, sys};
use oscar_desktop::protocol::{Input, Message, Packet};
use phone_buttons_bridge::{PumpError, Pumped, pump};
dross_rt::main!(main);

/// How long the window server gets to take an input before its worker is given up.
const SEND_MS: u64 = 500;
const KEYS_BIT: u64 = 2;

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

fn main(bootstrap: Handle) -> i32 {
    let boot = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let seat = boot.handle("seat").expect("the session's seat");
    let notify = sys::notify_create().expect("notification");
    let mut keys = boot.handle("keys").map(|keys| {
        sys::channel_bind(keys, notify, KEYS_BIT).expect("bind key worker");
        (keys, phone_buttons_bridge::Bridge::default(), false)
    });
    println!("touch-seat: ready, keys {}", keys.is_some() as u8);
    loop {
        if let Some((channel, bridge, pressed)) = &mut keys {
            let channel = *channel;
            let pumped = pump(
                bridge,
                |bytes| {
                    let mut handles = [Handle(0); 1];
                    match sys::channel_read(channel, bytes, &mut handles, 0) {
                        Ok(read) => Ok(Some(read)),
                        Err(Error::ShouldWait | Error::TimedOut) => Ok(None),
                        Err(error) => Err(error),
                    }
                },
                |input| {
                    if !*pressed {
                        *pressed = true;
                        println!("touch-seat: first key reached the seat");
                    }
                    send(seat, input)
                },
            );
            // The channel is init's and outlives the worker: a run that ends or fails leaves it open for the next run,
            // whose first record the bridge takes as a fresh start. Only a channel that has itself gone ends the keys.
            match pumped {
                Ok(Pumped::Idle) => {}
                Ok(Pumped::Ended) => println!("touch-seat: key worker ended; keys wait for its next run"),
                Err(PumpError::Read(error)) => {
                    println!("touch-seat: keys {error:?}; held keys released, keys are off");
                    keys = None;
                }
                Err(error) => println!("touch-seat: keys {error:?}; held keys released, keys wait for the worker's next run"),
            }
        }
        // With no worker left there is nothing to wake for; the seat is still held.
        let _ = sys::notify_wait(notify, FOREVER);
    }
}
