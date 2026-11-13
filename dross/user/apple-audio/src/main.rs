// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("audio bootstrap");
    match apple_audio::native::Owner::from_bootstrap(&boot) {
        Ok(mut owner) => {
            match (boot.handle("playback"), boot.handle("cutoff")) {
                (Some(playback), Some(cutoff)) => match boot.handle("model") {
                    Some(model) => owner.speaker_lease(cutoff, playback, model),
                    None => dross_rt::println!("audio: speaker lease needs the model channel"),
                },
                (Some(descriptor), None) => owner.silent_transport(descriptor),
                (None, Some(descriptor)) => owner.muted_inventory(descriptor),
                (None, None) => owner.inventory(),
            }
            owner.retain()
        }
        Err(error) => {
            dross_rt::println!("audio: bootstrap unavailable {error:?}; retaining epoch");
            loop {
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(1));
            }
        }
    }
}
