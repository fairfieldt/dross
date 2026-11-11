// SPDX-License-Identifier: GPL-2.0-only
//! Separate one-shot, controller-only entry. Never calls codec inventory.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("audio controller bootstrap");
    match apple_audio::native::Owner::from_bootstrap(&boot) {
        Ok(owner) => owner.controller_check(),
        Err(error) => {
            dross_rt::println!(
                "audio-controller: bootstrap unavailable {error:?}; retaining epoch"
            );
            loop {
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(1));
            }
        }
    }
}
