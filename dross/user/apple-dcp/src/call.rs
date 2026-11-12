// SPDX-License-Identifier: GPL-2.0-or-later
//! Offline IOMFB call record, m1n1 cf37927d fw/dcp/dcpep.py DCPCallChannel.call.
//! This decodes a copied record, not a mailbox or a live shared-memory window.
use crate::Error;

#[derive(Debug, PartialEq, Eq)]
pub struct Call<'a> {
    pub tag: [u8; 4],
    pub input: &'a [u8],
    /// Reserved output bytes are not a completed response without separate
    /// correlated acknowledgement evidence. Never use their contents as proof.
    pub output_storage: &'a [u8],
}

pub fn decode(record: &[u8]) -> Result<Call<'_>, Error> {
    if record.len() < 12 || record.len() > 65536 {
        return Err(Error::Bounds);
    }
    let tag = [record[3], record[2], record[1], record[0]];
    if !tag.iter().all(u8::is_ascii_graphic) {
        return Err(Error::Format);
    }
    let input = u32::from_le_bytes(record[4..8].try_into().unwrap()) as usize;
    let output = u32::from_le_bytes(record[8..12].try_into().unwrap()) as usize;
    let split = 12usize.checked_add(input).ok_or(Error::Bounds)?;
    let end = split.checked_add(output).ok_or(Error::Bounds)?;
    if end != record.len() {
        return Err(Error::Bounds);
    }
    Ok(Call {
        tag,
        input: &record[12..split],
        output_storage: &record[split..end],
    })
}
