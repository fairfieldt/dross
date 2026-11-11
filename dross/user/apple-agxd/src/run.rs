// SPDX-License-Identifier: GPL-2.0-or-later
//! Native acceptance launcher: one fresh restricted renderer connection per
//! child, through the existing CONNECT contract. No hardware authority is given.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{Error, rights};
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    println, sys,
};
dross_rt::main!(main);

fn run(boot: Handle) -> Result<i32, Error> {
    let b = Bootstrap::read(boot)?;
    sys::close(boot)?;
    let image = b.handle("image").ok_or(Error::NotFound)?;
    let factory = b.handle("factory").ok_or(Error::NotFound)?;
    let name = b.value("child").ok_or(Error::InvalidArgs)?;
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        return Err(Error::InvalidArgs);
    }
    let timeout = b.value_u64("timeout-ms").unwrap_or(20_000);
    // results/apple-m2/20261110-preflight/agx-files-native-1 records ~48s for
    // 80 device lifetimes, followed by pixel and six-second liveness checks.
    if timeout == 0 || timeout > 120_000 {
        return Err(Error::InvalidArgs);
    }
    let park = sys::notify_create()?;
    let renderer = dross_rt::protocol::gpu::connect(factory)?;
    let mut child = Builder::default()
        .value("program", name)
        .handle("gpu", renderer);
    for (key, value) in &b.values {
        if !matches!(key.as_str(), "program" | "child" | "timeout-ms") {
            child = child.value(key, value);
        }
    }
    // The acceptance carrier can draw into one already-scoped Oscar window
    // and read its explicitly supplied assets. Never forward the factory,
    // parent image, owner capsule, private resources or a physical display.
    for (key, handle) in &b.handles {
        if key == "window" {
            child = child.handle(
                key,
                sys::dup(
                    *handle,
                    rights::READ | rights::WRITE | rights::WAIT | rights::TRANSFER,
                )?,
            );
        } else if key.starts_with("file/") {
            child = child.handle(
                key,
                sys::dup(*handle, rights::READ | rights::MAP | rights::TRANSFER)?,
            );
        }
    }
    let started = sys::clock();
    let process = bootstrap::spawn(image, name, child, u64::MAX)?;
    match sys::process_wait(process, sys::after_ms(timeout)) {
        Ok(status) => {
            sys::close(process)?;
            println!(
                "agx runner: {name} exited {status} after {} ms; owner retirement is checked separately",
                (sys::clock() - started) / 1_000_000
            );
            i32::try_from(status).map_err(|_| Error::OutOfRange)
        }
        Err(error) => {
            println!(
                "agx runner: {name} wait {error:?}; retaining child and connection custody until supervisor recovery"
            );
            loop {
                core::hint::black_box(process);
                let _ = sys::notify_wait(park, dross_rt::FOREVER);
            }
        }
    }
}
fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(status) => status,
        Err(error) => {
            println!("agx runner: startup failed {error:?}");
            1
        }
    }
}
