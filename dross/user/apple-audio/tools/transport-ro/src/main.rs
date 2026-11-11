// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    match apple_audio_transport_ro::native::run(boot) {
        Ok(()) => 0,
        Err(e) => {
            println!("audio-transport-ro: STOP {e:?}; no retry or device write");
            2
        }
    }
}
