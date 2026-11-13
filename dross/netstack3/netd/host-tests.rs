//! Host tests for netd's pure modules (the binaries build with `test = false`):
//! rustc --edition 2024 --test netstack3/netd/host-tests.rs -o TARGET && TARGET
extern crate alloc;
#[path = "src/ethernet_diag.rs"]
mod ethernet_diag;
#[path = "src/announce.rs"]
mod announce;
