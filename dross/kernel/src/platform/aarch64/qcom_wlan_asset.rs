//! Private immutable module adapter for the fixed WLFW firmware service.
use crate::memory::Memory;
use alloc::sync::Arc;
use dross_abi::Error;
use wcn3990::wlan_asset::{self, ImmutableSource, Verified};
#[derive(Clone)]
pub(super) struct Module {
    memory: Arc<Memory>,
}
pub(super) type Asset = Verified<Module>;
// SAFETY: Module has no public constructor. verify checks the real immutable
// Module/Slice backing with !writable, and this Arc pins that exact owner.
unsafe impl ImmutableSource for Module {
    fn len(&self) -> u64 {
        self.memory.size()
    }
    fn read(&self, offset: u64, bytes: &mut [u8]) -> wcn3990::Result<()> {
        self.memory
            .read(offset, bytes)
            .map_err(|_| wcn3990::Error::Uncertain)
    }
}
pub(super) fn verify(memory: Arc<Memory>) -> Result<Asset, Error> {
    if !memory.is_immutable() || memory.writable() || !memory.is_ram() {
        return Err(Error::AccessDenied);
    }
    if memory.size() != wlan_asset::LOGICAL_BYTES && memory.size() != wlan_asset::MODULE_BYTES {
        return Err(Error::InvalidArgs);
    }
    Verified::verify(Module { memory }).map_err(|e| match e {
        wcn3990::Error::Length | wcn3990::Error::Range => Error::InvalidArgs,
        _ => Error::AccessDenied,
    })
}

// SAFETY: derived Module::clone clones only the identical Arc<Memory>; no byte
// source, immutable property or logical size is selected during cloning.
unsafe impl wlan_asset::ImmutableClone for Module {}

/// Verified vendor board data bundle (wcn3990 BOARD-DATA.json), same module rules.
pub(super) type Board = wcn3990::board_data::BoardData<Module>;
pub(super) fn verify_board(memory: Arc<Memory>) -> Result<Board, Error> {
    use wcn3990::board_data::{BoardData, LOGICAL_BYTES, MODULE_BYTES};
    if !memory.is_immutable() || memory.writable() || !memory.is_ram() {
        return Err(Error::AccessDenied);
    }
    if memory.size() != LOGICAL_BYTES && memory.size() != MODULE_BYTES {
        return Err(Error::InvalidArgs);
    }
    BoardData::verify(Module { memory }).map_err(|e| match e {
        wcn3990::Error::Length | wcn3990::Error::Range => Error::InvalidArgs,
        _ => Error::AccessDenied,
    })
}
