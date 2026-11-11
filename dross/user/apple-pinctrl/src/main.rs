// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("pinctrl bootstrap");
    match apple_pinctrl::native::Owner::from_bootstrap(&boot) {
        Ok(owner) => {
            dross_rt::println!("pinctrl: private GPIO166 reset service ready; no pin access yet");
            if let Some(ready) = boot.handle("ready") {
                sys::channel_write(ready, b"ready", &[]).expect("pinctrl ready");
            }
            owner.serve()
        }
        Err(error) => {
            dross_rt::println!("pinctrl: bootstrap unavailable {error:?}; epoch retained");
            loop {
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(1));
            }
        }
    }
}
