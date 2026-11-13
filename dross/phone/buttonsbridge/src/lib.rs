// SPDX-License-Identifier: GPL-2.0-only
//! The supervisor's side of the phone's key worker (`phone/buttonsd`), the counterpart of `phone/windowcheck`'s touch bridge:
//! each worker record is checked by `qcom_buttons::ipc::Receiver` and becomes the `Input::SeatKey` the trusted seat sends to
//! the window server. Only the supervisor that owns the seat sends input; the worker never does.
//!
//! - Volume up and down and power are the keyboard page's usages `0x80`, `0x81`, `0x66`, which the window server's layout
//!   names `Key::VolumeUp`, `Key::VolumeDown` and `Key::Power` on every layout; they type nothing. The shell decides what
//!   they do (media volume; power for screen off later).
//! - The slider is a state, not keys: it is kept here (`slider()`) for the shell and produces no input.
//! - A worker that ends, fails or vanishes produces a release for every key still down, so no key is left stuck.
//! - A new run of the worker on the same channel (init restarts it as a `service`, dross/DRIVER-RESTART.md) starts with
//!   a seed record: sequence 1 under a new epoch. That ends the old run, releasing its keys if it never sent its
//!   terminal record, and the bridge takes the new run's records from there.
//!
//! Wiring, as for touch (the supervisor spawns the worker with a `keys` channel and drains it each frame):
//!
//! ```ignore
//! let (keys, keys_sender) = sys::channel_create()?;
//! let worker = bootstrap::spawn(boot.handle("buttonsd")?, "phone-buttonsd",
//!     Builder::default().handle("keys", keys_sender)
//!         .handle("resource/qcom-pmic-pon-read", ..).handle("resource/qcom-pmic-keys-read", ..)
//!         .handle("hardware/qcom-tlmm-gpio24", ..) /* 52, 124, 126 */
//!         .handle("resource/qcom-keys-irq-control", ..).handle("resource/qcom-tlmm-irq", ..),
//!     u64::MAX)?;
//! let mut bridge = phone_buttons_bridge::Bridge::default();
//! // each frame:
//! pump(&mut bridge,
//!     |buf| match sys::channel_read(keys, buf, &mut handles, 0) {
//!         Ok((n, h)) => Ok(Some((n, h))), Err(Error::ShouldWait | Error::TimedOut) => Ok(None), Err(e) => Err(e) },
//!     |input| send_seat(input))?;
//! // when the worker process exits without a terminal record: for i in bridge.abandon() { send_seat(i)? }
//! ```
#![cfg_attr(not(test), no_std)]
extern crate alloc;
use alloc::vec::Vec;
use oscar_desktop::protocol::{Input, KeyState};
use qcom_buttons::ipc::{BYTES, Fault, Output, Receiver, Record, SliderState};

/// The seat message for one key edge. Modifiers are always clear: these keys have none.
pub fn seat_key(usage: u8, pressed: bool) -> Input {
    Input::SeatKey { usage, state: if pressed { KeyState::Press } else { KeyState::Release }, modifiers: 0 }
}

#[derive(Debug, Default)]
pub struct Bridge {
    receiver: Receiver,
    finished: bool,
    /// Worker runs seen, counting the first.
    runs: u64,
}

impl Bridge {
    /// One message from the worker's channel: its bytes and the handles it carried (none are allowed).
    /// Returns the seat inputs to send, in order. After an error the worker is finished and `abandon` gives the releases.
    /// A seed record of a new worker run releases what the old run held first.
    pub fn accept(&mut self, bytes: &[u8], handles: usize) -> Result<Vec<Input>, Fault> {
        let mut inputs = Vec::new();
        if self.new_run(bytes, handles) {
            inputs = self.abandon();
            self.receiver = Receiver::default();
            self.finished = false;
            self.runs += 1;
        }
        if self.finished {
            return Err(Fault::Closed);
        }
        match self.receiver.accept(bytes, handles) {
            Ok(Output::Key { usage, pressed }) => inputs.push(seat_key(usage, pressed)),
            Ok(Output::Slider(_)) => {}
            Ok(Output::Terminal { release, count }) => {
                self.finished = true;
                inputs.extend(release[..count].iter().map(|&u| seat_key(u, false)));
            }
            Err(f) => return Err(f),
        }
        if self.runs == 0 {
            self.runs = 1;
        }
        Ok(inputs)
    }

    /// The first record of a run other than the one being received.
    fn new_run(&self, bytes: &[u8], handles: usize) -> bool {
        handles == 0
            && Record::decode(bytes).is_ok_and(|r| {
                r.sequence == 1 && (self.finished || self.receiver.epoch().is_some_and(|epoch| epoch != r.epoch))
            })
    }

    /// Worker runs whose first record was accepted.
    pub fn runs(&self) -> u64 {
        self.runs
    }

    /// The worker ended without a terminal record, or sent something the receiver refused: release what it held.
    /// Gives the releases once; later calls give none.
    pub fn abandon(&mut self) -> Vec<Input> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        match self.receiver.abandon() {
            Output::Terminal { release, count } => release[..count].iter().map(|&u| seat_key(u, false)).collect(),
            _ => Vec::new(),
        }
    }

    /// The last slider state, for the shell; None before the worker's seed.
    pub fn slider(&self) -> Option<SliderState> {
        self.receiver.slider()
    }

    pub fn finished(&self) -> bool {
        self.finished
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Pumped {
    /// The channel was drained; the worker is still running.
    Idle,
    /// The worker ended cleanly (terminal record) and its releases were sent.
    Ended,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PumpError<E> {
    /// The worker sent something the receiver refused; its keys were released.
    Worker(Fault),
    /// Reading the channel failed (not "nothing waiting"); its keys were released.
    Read(E),
    /// The seat refused an input; the worker is abandoned and what could be released was.
    Seat(E),
}

/// Drain the worker channel into the seat. `read` returns `Ok(None)` when nothing is waiting, or the byte count and handle
/// count of a message written into the buffer. `send` delivers one input to the seat. On any failure the keys the worker
/// held are released (best effort) before the error is returned.
pub fn pump<E: Clone>(
    bridge: &mut Bridge,
    mut read: impl FnMut(&mut [u8; BYTES]) -> Result<Option<(usize, usize)>, E>,
    mut send: impl FnMut(Input) -> Result<(), E>,
) -> Result<Pumped, PumpError<E>> {
    // What the seat has really been told is down: a refused release leaves the key down there, whatever the receiver thinks.
    let mut held: Vec<u8> = Vec::new();
    let release = |bridge: &mut Bridge, held: &mut Vec<u8>, send: &mut dyn FnMut(Input) -> Result<(), E>| {
        let _ = bridge.abandon();
        for usage in held.drain(..) {
            let _ = send(seat_key(usage, false));
        }
    };
    loop {
        let mut bytes = [0u8; BYTES];
        match read(&mut bytes) {
            Ok(None) => return Ok(Pumped::Idle),
            Err(e) => {
                release(bridge, &mut held, &mut send);
                return Err(PumpError::Read(e));
            }
            Ok(Some((n, handles))) => match bridge.accept(&bytes[..n.min(BYTES)], handles) {
                Ok(inputs) => {
                    for input in inputs {
                        let Input::SeatKey { usage, state, .. } = input else { continue };
                        if let Err(e) = send(input) {
                            release(bridge, &mut held, &mut send);
                            return Err(PumpError::Seat(e));
                        }
                        match state {
                            KeyState::Release => held.retain(|&u| u != usage),
                            _ => held.push(usage),
                        }
                    }
                    if bridge.finished() {
                        return Ok(Pumped::Ended);
                    }
                }
                Err(f) => {
                    release(bridge, &mut held, &mut send);
                    return Err(PumpError::Worker(f));
                }
            },
        }
    }
}

#[cfg(test)]
mod tests;
