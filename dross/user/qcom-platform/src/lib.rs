// SPDX-License-Identifier: GPL-2.0-only
//! Bounded SDM845 GCC/RPMh ownership for native UFS handoff.
//! Register semantics are pinned to Linux v6.12; see PROVENANCE.md.
//! No firmware physical address is inferred from an upstream device tree.
#![cfg_attr(not(test), no_std)]

#[cfg(feature="native-api")]
extern crate alloc;
pub mod adreno;
pub mod bt;
pub mod cmd_db;
pub mod coordinator;
pub mod gcc;
pub mod geni;
pub mod inventory;
pub mod ipa;
pub mod ledger;
pub mod mss;
pub mod publication;
pub mod protocol;
#[cfg(feature = "native-api")]
pub mod native;
pub mod rpmh;
pub mod ufs_handoff;
pub mod ufs;
pub mod usb;
pub mod wlan;
#[cfg(feature = "native-api")]
pub mod touch_ipc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Gcc,
    Rsc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Mapping,
    MalformedDb,
    MissingResource,
    WrongResourceType,
    Unsupported,
    Busy,
    Timeout(Block, u32),
    Poisoned,
    BadCommand,
    ControllerTimeout(u32),
    HandoffChanged,
}
pub type Result<T> = core::result::Result<T, Error>;

/// The owner supplies only scoped, validated mappings. GCC offsets are relative
/// to the GCC base; RSC offsets to the selected APSS driver, not to drv-0.
pub trait Registers {
    fn read(&self, block: Block, offset: u32) -> Result<u32>;
    fn write(&mut self, block: Block, offset: u32, value: u32) -> Result<()>;
    fn now_us(&self) -> u64;
    fn pause(&mut self);
}

pub(crate) fn update<R: Registers>(
    io: &mut R,
    block: Block,
    offset: u32,
    mask: u32,
    value: u32,
) -> Result<()> {
    let previous = io.read(block, offset)?;
    io.write(block, offset, (previous & !mask) | (value & mask))
}

pub(crate) fn wait<R: Registers>(
    io: &mut R,
    block: Block,
    offset: u32,
    mask: u32,
    value: u32,
    us: u64,
) -> Result<()> {
    let deadline = io.now_us().checked_add(us).ok_or(Error::Unsupported)?;
    loop {
        if io.read(block, offset)? & mask == value {
            return Ok(());
        }
        if io.now_us() >= deadline {
            return Err(Error::Timeout(block, offset));
        }
        io.pause();
    }
}

#[cfg(test)]
mod tests;
