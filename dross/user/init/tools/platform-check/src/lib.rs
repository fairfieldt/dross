#![no_std]
extern crate alloc;
#[path = "../../../src/platform.rs"]
mod platform;
#[path = "../../../src/routing.rs"]
mod routing;
#[cfg(test)]
#[path = "../../../src/shipped_elf.rs"]
mod shipped_elf;
