//! IPA immediate commands: payload encoders, from Linux v6.12 `ipa_cmd.c` and
//! `ipa_cmd.h`.
//!
//! An immediate command is one GSI transfer element on the AP command TX
//! channel whose length field holds the opcode, pointing at a payload in
//! system memory. Every payload here is little endian on the wire, and every
//! address is a DMA (device) address. Encoders whose fields could overflow
//! return an error instead of truncating, so a wrong offset can never turn into
//! a write of the wrong region.

use crate::{Error, Result};

/// `enum ipa_cmd_opcode` (`ipa_cmd.h` L41-52).
pub const IP_V4_FILTER_INIT: u16 = 0x3;
pub const IP_V6_FILTER_INIT: u16 = 0x4;
pub const IP_V4_ROUTING_INIT: u16 = 0x7;
pub const IP_V6_ROUTING_INIT: u16 = 0x8;
pub const HDR_INIT_LOCAL: u16 = 0x9;
pub const REGISTER_WRITE: u16 = 0xc;
pub const IP_PACKET_INIT: u16 = 0x10;
pub const DMA_SHARED_MEM: u16 = 0x13;
pub const IP_PACKET_TAG_STATUS: u16 = 0x14;

/// The largest payload any command uses: `union ipa_cmd_payload`
/// (`ipa_cmd.c` L147-155) is the three-word table-init structure.
pub const PAYLOAD_MAX: usize = 24;

/// `struct ipa_cmd_hw_ip_fltrt_init` (`ipa_cmd.c` L31-35) and its flag masks
/// (`ipa_cmd.c` L38-41).
pub const FLTRT_HASH_SIZE_MASK: u64 = (1 << 12) - 1;
pub const FLTRT_HASH_ADDR_MASK: u64 = 0xffff << 12;
pub const FLTRT_NHASH_SIZE_MASK: u64 = 0xfff << 28;
pub const FLTRT_NHASH_ADDR_MASK: u64 = 0xffff << 40;

/// Encoded flags word for a table init command
/// (`ipa_cmd_table_init_add`, `ipa_cmd.c` L263-310).
///
/// `offset` and `hash_offset` are IPA-local offsets and get the shared-memory
/// base added before encoding, as Linux does.
pub fn fltrt_flags(size: u16, offset: u32, mem_offset: u32, hash_size: u16, hash_offset: u32) -> Result<u64> {
    let offset = offset.checked_add(mem_offset).ok_or(Error::Range)?;
    if offset > 0xffff || size > 0xfff {
        return Err(Error::Range);
    }
    let mut val = ((offset as u64) << 40) & FLTRT_NHASH_ADDR_MASK;
    val |= ((size as u64) << 28) & FLTRT_NHASH_SIZE_MASK;
    if hash_size != 0 {
        let hash_offset = hash_offset.checked_add(mem_offset).ok_or(Error::Range)?;
        if hash_offset > 0xfff || hash_size > 0xfff {
            return Err(Error::Range);
        }
        val |= ((hash_offset as u64) << 12) & FLTRT_HASH_ADDR_MASK;
        val |= (hash_size as u64) & FLTRT_HASH_SIZE_MASK;
    }
    Ok(val)
}

/// A table init payload: hash rules address, flags, non-hashed rules address.
pub fn table_init(hash_addr: u64, flags: u64, nhash_addr: u64) -> [u8; 24] {
    let mut b = [0u8; 24];
    b[0..8].copy_from_slice(&hash_addr.to_le_bytes());
    b[8..16].copy_from_slice(&flags.to_le_bytes());
    b[16..24].copy_from_slice(&nhash_addr.to_le_bytes());
    b
}

/// `struct ipa_cmd_hw_hdr_init_local` (`ipa_cmd.c` L44-49) with its masks
/// (`ipa_cmd.c` L52-53).
pub const HDR_INIT_TABLE_SIZE_MASK: u32 = (1 << 12) - 1;
pub const HDR_INIT_HDR_ADDR_MASK: u32 = 0xffff << 12;

pub fn hdr_init_local(table_addr: u64, offset: u32, size: u16, mem_offset: u32) -> Result<[u8; 16]> {
    let offset = offset.checked_add(mem_offset).ok_or(Error::Range)?;
    if offset > 0xffff || size > 0xfff {
        return Err(Error::Range);
    }
    let flags = ((size as u32) & HDR_INIT_TABLE_SIZE_MASK) | ((offset << 12) & HDR_INIT_HDR_ADDR_MASK);
    let mut b = [0u8; 16];
    b[0..8].copy_from_slice(&table_addr.to_le_bytes());
    b[8..12].copy_from_slice(&flags.to_le_bytes());
    Ok(b)
}

/// `struct ipa_cmd_hw_dma_mem_mem` (`ipa_cmd.c` L100-107) and its direction
/// flag (`ipa_cmd.c` L124). Before IPA v4.0 the pipeline-clear option is not
/// used for this command and both flag bits are zero.
pub const DMA_SHARED_MEM_DIRECTION_READ: u16 = 1 << 0;

pub fn dma_shared_mem(
    size: u16,
    local_offset: u32,
    system_addr: u64,
    toward_ipa: bool,
    mem_offset: u32,
) -> Result<[u8; 16]> {
    if size == 0 {
        return Err(Error::Range);
    }
    let local = local_offset.checked_add(mem_offset).ok_or(Error::Range)?;
    if local > 0xffff {
        return Err(Error::Range);
    }
    let flags = if toward_ipa { 0 } else { DMA_SHARED_MEM_DIRECTION_READ };
    let mut b = [0u8; 16];
    // b[0..2] is clear-after-read: zero before v4.0 and unused here.
    b[2..4].copy_from_slice(&size.to_le_bytes());
    b[4..6].copy_from_slice(&(local as u16).to_le_bytes());
    b[6..8].copy_from_slice(&flags.to_le_bytes());
    b[8..16].copy_from_slice(&system_addr.to_le_bytes());
    Ok(b)
}

/// `struct ipa_cmd_register_write` (`ipa_cmd.c` L68-75) and the clear-option
/// field it carries before IPA v4.0 (`ipa_cmd.c` L78-85, L417-...).
pub const REGISTER_WRITE_CLEAR_OPTIONS_MASK: u32 = 0x3;

/// Which pipeline state a register write waits to be clear
/// (`enum pipeline_clear_options`, `ipa_cmd.c` L38-42).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum PipelineClear {
    Hps = 0x0,
    SrcGrp = 0x1,
    Full = 0x2,
}

pub fn register_write(offset: u32, value: u32, mask: u32, clear: PipelineClear) -> Result<[u8; 16]> {
    if offset > 0xffff {
        return Err(Error::Range);
    }
    let mut b = [0u8; 16];
    // b[0..2] flags: SKIP_CLEAR is never set.
    b[2..4].copy_from_slice(&(offset as u16).to_le_bytes());
    b[4..8].copy_from_slice(&value.to_le_bytes());
    b[8..12].copy_from_slice(&mask.to_le_bytes());
    b[12..16].copy_from_slice(&((clear as u32) & REGISTER_WRITE_CLEAR_OPTIONS_MASK).to_le_bytes());
    Ok(b)
}

/// `struct ipa_cmd_ip_packet_tag_status` (`ipa_cmd.c` L136-140).
pub const TAG_STATUS_TAG_MASK: u64 = u64::MAX & !0xffff;

pub fn ip_packet_tag_status(tag: u64) -> [u8; 8] {
    let mut b = [0u8; 8];
    b.copy_from_slice(&(tag & TAG_STATUS_TAG_MASK).to_le_bytes());
    b
}

/// `struct ipa_cmd_ip_packet_init` (`ipa_cmd.c` L87-91), for IPA before v5.0.
pub fn ip_packet_init(dest_endpoint: u8) -> [u8; 8] {
    let mut b = [0u8; 8];
    b[0] = dest_endpoint & 0x1f;
    b
}
