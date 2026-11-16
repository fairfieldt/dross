//! The modem's files for modemd (src/files.rs), a client of ufsd: the MBA, modem bundle and wlanmdsp from the active
//! slot's modem partition through ufsd's `block/modem`, sealed here, and LUN 5's NV snapshot from ufsd. Grants and
//! bootstrap: src/main.rs.
#![no_std]

extern crate alloc;

#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod files;
