// SPDX-License-Identifier: GPL-2.0-or-later
//! Explicit trusted deny-only qualification command. No hardware mappings.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::deadline::{Deadline, Duration};
use dross_rt::owned::{self, OwnedHandle};
use dross_rt::{Error, Handle, println, sys};

use pcid::apple::link::{
    Engine, MAX_RUN_NS,
    cold_deny::{Caller, Syscalls},
};
dross_rt::main!(main);
fn run(boot: Handle) -> Result<(), Error> {
    // The static init route consumes one direct factory using @!, never dup.
    let boot = unsafe { OwnedHandle::from_raw(boot) };
    let mut seed = owned::receive(boot.as_handle(), Deadline::from_now(Duration::from_secs(2)))?;
    if !pcid::apple::link::cold_deny::seed(seed.bytes(), seed.handle_count()) {
        return Err(Error::InvalidArgs);
    }
    let factory = seed.take_handle(0).ok_or(Error::BadHandle)?;
    let caller = Caller::new(factory, Syscalls)?;
    let mut engine = Engine::new(caller);
    let deadline = sys::clock()
        .checked_add(MAX_RUN_NS)
        .ok_or(Error::InvalidArgs)?;
    let result = engine.begin_cold_deny(deadline);
    println!("apple-pcie-deny: begin={result:?} original_deadline={deadline}; retained");
    let owner = engine.cold_custody();
    for index in 0..9 {
        println!(
            "apple-pcie-deny: cached info {index}={:?}",
            owner.info(index)
        );
    }
    for which in 0..2 {
        let count = owner.info(6 + which).unwrap_or(0).min(4300);
        for index in 0..count {
            println!(
                "apple-pcie-deny: cached snapshot={which} index={index} word={:?}",
                owner.word(which, index)
            );
        }
    }
    for index in 0..45 {
        println!(
            "apple-pcie-deny: cached fault {index}={:?}",
            owner.fault(index)
        );
    }
    println!("apple-pcie-deny: cached evidence complete; parked, no reset/RAM/DMA authority");
    // No checks or MMIO after the original budget. Kernel retains the owner,
    // metadata and deny configuration on close, fault, death and expiry.
    loop {
        dross_rt::thread::sleep(Duration::from_millis(100));
    }
}
fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(()) => 0,
        Err(e) => {
            println!("apple-pcie-deny: bootstrap refused {e:?}");
            3
        }
    }
}
