//! The phone's UFS owner: it serves Dross's disk (the `userdata` partition), marks the boot slot good, and reads
//! the modem's files for modemd (src/files.rs), which boots and serves the modem. Phase 4.2 splits this into
//! ufsd and boot-slots. Grants and bootstrap: src/main.rs.
#![no_std]

extern crate alloc;

#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod files;
#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod storage;
