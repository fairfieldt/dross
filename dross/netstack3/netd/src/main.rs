//! One native Netstack3 engine, with the private ONET Unix adapter and explicit
//! native factory/socket channels. No driver discovery or PCI authority.
#![no_std]
#![no_main]
extern crate alloc;
mod address;
mod announce;
mod ethernet;
mod ip_link;
mod transport;
mod ethernet_diag;
mod health;
mod legacy;
mod native;
mod observer;
mod query;
mod links;
mod second;
mod primary;
mod seed;
mod service;
mod wait;
use dross_rt::Handle;
// Its main thread reached at most 48 KiB of stack on vaio-vm: 256 KiB on 32-bit, where the 1 MiB every
// process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 256 << 10);
fn main(boot: Handle) -> i32 {
    match service::run(boot) {
        Ok(()) => 0,
        Err(error) => {
            dross_rt::sys::log(&alloc::format!("netd: stopped: {error:?}"));
            1
        }
    }
}
