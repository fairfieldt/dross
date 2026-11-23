//! settingsd: the one keeper of the plain values the desktop remembers (DESIGN.md section 7). `keys` is what may be
//! set, `store` how it is kept, `wire` the `desktop/settings` protocol, `service` what a request does, and `client`
//! the programs' side. The program is `bin/oscar-settingsd.rs`; everything but the client runs on the host.
#![no_std]
extern crate alloc;

pub mod keys;
pub mod documents;
pub mod service;
pub mod store;
pub mod wire;
#[cfg(feature = "client")]
pub mod client;
