// SPDX-License-Identifier: GPL-2.0-only
//! Finite kernel GPU power-lease acknowledgement and read-only post-clock gate.
//! No DMA, GMU firmware, GPU command or secure-world call is issued by this program.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "native_gmu.rs"]
mod native;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("GPU lease check bootstrap");
    let authority = boot.handle("resource/qcom-gpu-power").expect("fixed GPU power authority");
    let _lease = match sys::platform_power_acquire(authority) {
        Ok(lease) => lease,
        Err(error) => {
            println!("adreno630: GPU power lease refused {error:?}; no firmware or DMA attempted");
            return 1;
        }
    };
    println!("adreno630: actual kernel GPU power lease acknowledged; inventory follows");
    let inventory = native::PowerInventory::map(&boot).expect("readonly post-clock inventory mappings");
    if let Err(error) = inventory.inventory(&boot) {
        println!("adreno630: post-clock inventory failed {error:?}; kernel custody retained");
        return 1;
    }
    println!("adreno630: lease/clock gate complete; no DMA, GMU firmware or GPU commands");
    0
}
