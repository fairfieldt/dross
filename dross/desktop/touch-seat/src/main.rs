//! The phone's seat: takes `qcom-touchd`'s complete contact records and `phone-buttonsd`'s key records and
//! writes them to the window server's trusted seat, as touch frames and as seat keys (volume up and down and
//! power). It holds no device authority; the workers have the hardware and this has the seat.
//! Bootstrap: `frames`, the touch worker's records; `keys`, the key worker's, if there is one; `seat`, the
//! session's input channel.
//! When a worker ends or sends something wrong, its contacts are cancelled, never lifted, or its keys released,
//! and the session goes on without it. This stays, holding the seat: the window server ends when its seat closes.
//! The key worker is an init service: its channel stays open across its restarts, and a new run's first record
//! starts it again here (phone_buttons_bridge).
#![no_std]
#![no_main]
extern crate alloc;
// The same record-to-frame rules the finite window check proved on the phone.
#[path = "../../../phone/windowcheck/src/touch.rs"]
#[allow(dead_code)]
mod touch;
use dross_rt::{Error, FOREVER, Handle, bootstrap::Bootstrap, println, sys};
use oscar_desktop::protocol::{Input, Message, Packet};
use phone_buttons_bridge::{PumpError, Pumped, pump};
dross_rt::main!(main);

/// How long the window server gets to take an input before its worker is given up.
const SEND_MS: u64 = 500;
const TOUCH_BIT: u64 = 1;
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

struct Touch {
    frames: Handle,
    bridge: touch::Bridge,
    sent: u64,
    touched: bool,
}
impl Touch {
    /// Passes on what the worker has sent. `Ok(false)` once its own last record has gone through.
    fn drain(&mut self, seat: Handle) -> Result<bool, Error> {
        loop {
            let mut bytes = [0; qcom_platform::touch_ipc::BYTES];
            let mut handles = [Handle(0); 1];
            let (n, count) = match sys::channel_read(self.frames, &mut bytes, &mut handles, 0) {
                Ok(read) => read,
                Err(Error::ShouldWait | Error::TimedOut) => return Ok(true),
                Err(error) => return Err(error),
            };
            let input = self.bridge.accept(&bytes[..n], count)?;
            send(seat, input)?;
            self.sent += 1;
            if !self.touched && matches!(input, Input::TouchFrame { count, cancel: false, .. } if count > 0) {
                self.touched = true;
                println!("touch-seat: first contact reached the seat");
            }
            if self.bridge.cancelled() {
                return Ok(false);
            }
        }
    }
}

fn main(bootstrap: Handle) -> i32 {
    let boot = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let seat = boot.handle("seat").expect("the session's seat");
    let notify = sys::notify_create().expect("notification");
    let mut touch = boot.handle("frames").map(|frames| {
        sys::channel_bind(frames, notify, TOUCH_BIT).expect("bind touch worker");
        Touch { frames, bridge: touch::Bridge::default(), sent: 0, touched: false }
    });
    let mut keys = boot.handle("keys").map(|keys| {
        sys::channel_bind(keys, notify, KEYS_BIT).expect("bind key worker");
        (keys, phone_buttons_bridge::Bridge::default(), false, 0u64)
    });
    println!("touch-seat: ready, touch {} keys {}", touch.is_some() as u8, keys.is_some() as u8);
    loop {
        if let Some(worker) = &mut touch {
            let ended = match worker.drain(seat) {
                Ok(true) => None,
                Ok(false) => Some(alloc::format!("worker ended after {} frames", worker.sent)),
                Err(error) => Some(alloc::format!("{error:?}; contacts cancelled")),
            };
            if let Some(why) = ended {
                if let Some(cancel) = worker.bridge.cancel(sys::clock()) {
                    let _ = send(seat, cancel);
                }
                println!("touch-seat: {why}; touch is off, the seat stays open");
                touch = None;
            }
        }
        if let Some((channel, bridge, pressed, runs)) = &mut keys {
            let channel = *channel;
            // A worker that ended may already have its next run's records queued behind its last: drain to idle.
            let off = loop {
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
                if bridge.runs() > (*runs).max(1) {
                    println!("touch-seat: key worker started again (run {})", bridge.runs());
                    // So the new run's first key is said too.
                    *pressed = false;
                }
                *runs = bridge.runs();
                match pumped {
                    Ok(Pumped::Idle) => break false,
                    // Its next run, if init starts one, seeds the same channel.
                    Ok(Pumped::Ended) => println!("touch-seat: key worker ended; held keys released"),
                    Err(PumpError::Worker(fault)) => println!("touch-seat: key worker sent {fault:?}; held keys released"),
                    Err(error) => {
                        println!("touch-seat: keys {error:?}; held keys released, keys are off");
                        break true;
                    }
                }
            };
            if off {
                keys = None;
            }
        }
        // With no worker left there is nothing to wake for; the seat is still held.
        let _ = sys::notify_wait(notify, FOREVER);
    }
}
