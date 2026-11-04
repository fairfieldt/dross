// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Sole-owner OETH lifecycle fixture. It never opens PCI or sends RF frames.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
use oscar_ethernet::{MAX_PACKET, Packet, decode};
dross_rt::main!(main);
fn receive(channel: Handle, deadline: u64) -> Result<alloc::vec::Vec<u8>, Error> {
    let mut bytes = [0; MAX_PACKET];
    let mut handles = [Handle(0); 64];
    let (length, count) = sys::channel_read(channel, &mut bytes, &mut handles, deadline)?;
    for &handle in &handles[..count] {
        let _ = sys::close(handle);
    }
    if count != 0 {
        return Err(Error::InvalidArgs);
    }
    Ok(bytes[..length].to_vec())
}
fn run(channel: Handle) -> Result<(), Error> {
    let bytes = receive(channel, sys::after_ms(15_000))?;
    let Packet::Info(info) = decode(&bytes).map_err(|_| Error::InvalidArgs)? else {
        return Err(Error::InvalidArgs);
    };
    if info.mac == [0; 6] || info.mac[0] & 1 != 0 || info.mtu != 1500 || info.link.up {
        return Err(Error::InvalidArgs);
    }
    println!("wifi-portcheck: Info MAC {:02x?}, MTU{}, link down", info.mac, info.mtu);
    let deadline = sys::after_ms(15_000);
    loop {
        let bytes = receive(channel, deadline)?;
        match decode(&bytes).map_err(|_| Error::InvalidArgs)? {
            Packet::Link(link) if link.up => {
                println!("wifi-portcheck: link up, {} Mbps", link.mbps);
                break;
            }
            Packet::Link(_) => {}
            _ => return Err(Error::InvalidArgs),
        }
        if sys::clock() >= deadline {
            return Err(Error::TimedOut);
        }
    }
    let deadline = sys::after_ms(3000);
    let (mut frames, mut total) = (0u64, 0u64);
    while sys::clock() < deadline {
        match receive(channel, deadline) {
            Ok(bytes) => match decode(&bytes).map_err(|_| Error::InvalidArgs)? {
                Packet::Frame(frame) => {
                    frames += 1;
                    total += frame.len() as u64;
                }
                Packet::Link(link) if link.up => {}
                _ => return Err(Error::InvalidArgs),
            },
            Err(Error::TimedOut | Error::ShouldWait) => break,
            Err(error) => return Err(error),
        }
    }
    println!("wifi-portcheck: drained {frames} Ethernet frames/{total} bytes; closing sole OETH endpoint");
    Ok(())
}
fn main(handle: Handle) -> i32 {
    let bootstrap = match Bootstrap::read(handle) {
        Ok(value) => value,
        Err(error) => {
            println!("wifi-portcheck: bootstrap {error:?}");
            return 1;
        }
    };
    let Some(channel) = bootstrap.handle("ethernet") else {
        println!("wifi-portcheck: missing Ethernet capability");
        return 1;
    };
    let result = run(channel);
    let closed = sys::close(channel);
    match result.and(closed) {
        Ok(()) => {
            println!("wifi-portcheck: sole OETH endpoint closed");
            0
        }
        Err(error) => {
            println!("wifi-portcheck: failed {error:?}");
            1
        }
    }
}
