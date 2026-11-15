//! adrenod's renderer protocol (`wire`) and the rules each connection is held to (`server`), shared by adrenod, the
//! `vulkan-turnip` driver module and host tests. See `../adrenod/DESIGN.md`.
#![no_std]
extern crate alloc;

pub mod server;
pub mod wire;
