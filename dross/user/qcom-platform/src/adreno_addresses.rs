// SPDX-License-Identifier: GPL-2.0-only
//! SDM845 A630 address domains. tools/check-addresses.py compiles the real
//! Linux/R11 accessors and compares these translations to stock FDT resources.
pub const GPU_BASE: u64 = 0x05000000;
pub const GPU_BYTES: u64 = 0x40000;
pub const GMU_BASE: u64 = 0x0506a000;
pub const GMU_FULL_BYTES: u64 = 0x30000;
pub const GMU_USER_BYTES: u64 = 0x26000;
pub const RSCC_OFFSET: u32 = 0x23000;
pub const PDC_BASE: u64 = 0x0b280000;
pub const PDC_SEQ_BASE: u64 = 0x0b480000;
pub const PDC_BYTES: u64 = 0x10000;
pub const GPUCC_BASE: u64 = 0x05090000;
pub const CM3_SYSRESET_WORD: u32 = 0x5000;
pub const CM3_SYSRESET_OFFSET: u32 = CM3_SYSRESET_WORD * 4;
pub const CM3_SYSRESET: u64 = GMU_BASE + CM3_SYSRESET_OFFSET as u64;
#[derive(Clone, Copy, Debug)]
pub enum Space {
    Gpu,
    Gmu,
    Rscc,
    Pdc,
    PdcSequence,
}
pub fn physical(space: Space, word: u32) -> Option<u64> {
    let (base, bytes) = match space {
        Space::Gpu => (GPU_BASE, GPU_BYTES),
        Space::Gmu => (GMU_BASE, GMU_FULL_BYTES),
        Space::Rscc => (
            GMU_BASE + RSCC_OFFSET as u64,
            GMU_USER_BYTES - RSCC_OFFSET as u64,
        ),
        Space::Pdc => (PDC_BASE, PDC_BYTES),
        Space::PdcSequence => (PDC_SEQ_BASE, PDC_BYTES),
    };
    let offset = u64::from(word).checked_mul(4)?;
    (offset.checked_add(4)? <= bytes).then_some(base + offset)
}
/// Offset into the actual userspace grant. GMU words which alias GPUCC are
/// refused; GX retention uses the separate lease-checked kernel operation.
pub fn user_offset(space: Space, word: u32) -> Option<u32> {
    let physical = physical(space, word)?;
    let base = match space {
        Space::Gpu => GPU_BASE,
        Space::Gmu | Space::Rscc => GMU_BASE,
        Space::Pdc => PDC_BASE,
        Space::PdcSequence => PDC_SEQ_BASE,
    };
    let offset = physical - base;
    if matches!(space, Space::Gmu | Space::Rscc) && offset.checked_add(4)? > GMU_USER_BYTES {
        return None;
    }
    u32::try_from(offset).ok()
}
