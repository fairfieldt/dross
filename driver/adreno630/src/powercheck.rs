// SPDX-License-Identifier: GPL-2.0-only
//! Read-only Adreno cold-power inventory. No votes, clock writes, DMA or firmware start.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "native_gmu.rs"]
mod native;
use dross_rt::{Handle, bootstrap::Bootstrap, println};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("Adreno cold-power inventory");
    let io = native::PowerInventory::map(&boot).expect("read-only Adreno power/clock grants");
    match io.inventory(&boot) {
        Ok(()) => 0,
        Err(e) => {
            println!("adreno630: inventory failed {e:?}");
            1
        }
    }
}
