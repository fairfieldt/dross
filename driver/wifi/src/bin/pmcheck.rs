// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Bounded private Wi-Fi lifecycle fixture. No PCI/MMIO/DMA or Ethernet peer.
#![no_std]
#![no_main]
extern crate alloc;
use deck_wifi::pm::Op;
#[path = "common/pm_control.rs"]
mod pm_control;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
use pm_control::exchange;
dross_rt::main!(main);

fn run(b: &Bootstrap, channel: Handle) -> Result<(), Error> {
    if let Some(pci) = b.handle("pci") {
        sys::close(pci)?;
    }
    // The first request may queue during the bounded initial station boot.
    let paused = exchange(channel, Op::Pause, 1, 120_000)?;
    if exchange(channel, Op::Pause, 1, 2000)? != paused {
        return Err(Error::InvalidArgs);
    }
    let running = exchange(channel, Op::Resume, 2, 70_000)?;
    if exchange(channel, Op::Resume, 2, 2000)? != running {
        return Err(Error::InvalidArgs);
    }
    sys::close(channel)?;
    println!("wifi-pmcheck: disconnect/rejoin and exact replays passed; healthy control endpoint closed");
    if let Some(ready) = b.handle("ready") {
        sys::channel_write(ready, b"wifi-pmcheck ready\n", &[])?;
    }
    Ok(())
}
fn main(handle: Handle) -> i32 {
    let bootstrap = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(_) => return 1,
    };
    let Some(channel) = bootstrap.handle("power") else {
        return 1;
    };
    match run(&bootstrap, channel) {
        Ok(()) => 0,
        Err(error) => {
            println!("wifi-pmcheck: failed {error:?}");
            1
        }
    }
}
