// SPDX-License-Identifier: GPL-2.0-or-later
//! Live GpuContextData fields for source-qualified DestroyContext (tag0x18).
use super::*;

pub(super) fn live_fields(memory: &Uat, buffer: OwnerBuffer) -> Result<[u8; 4], Error> {
    if buffer.len() < queue::CONTEXT_BYTES as u64 {
        return Err(Error::OutOfRange);
    }
    let a = memory.read_owner32(buffer, 0)?;
    let b = memory.read_owner32(buffer, 4)?;
    let c = memory.read_owner32(buffer, 0x20)?;
    Ok(fields(a, b, c))
}
fn fields(a: u32, b: u32, c: u32) -> [u8; 4] {
    [a as u8, (a >> 8) as u8, b as u8, (c >> 24) as u8]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_v13_5_destroy_context_packed_fields_use_live_values() {
        // gpu.rs1295–1353 and fw/channels.rs DestroyContext. V>=13.3 removes
        // the old padding, so U32 fields are packed and the pointer is@0x14.
        let context = region(0xffffffb000008000, 0x40).unwrap();
        let bytes = queue::invalidate_context(context, [0x12, 0x34, 0x56, 0x78]).unwrap();
        let mut expected = [0; 64];
        expected[0] = 0x18;
        expected[8] = 0x78;
        expected[0x11..0x14].copy_from_slice(&[0x12, 0x34, 0x56]);
        expected[0x14..0x1c].copy_from_slice(&0xffffffb000008000u64.to_le_bytes());
        assert_eq!(bytes, expected);
        assert!(queue::invalidate_context(region(0x10000, 0x40).unwrap(), [0; 4]).is_err());
        assert!(
            queue::invalidate_context(region(0xffffffb000008000, 0x3f).unwrap(), [0; 4]).is_err()
        );
    }
    #[test]
    fn actual_selected_primary_enum_matches_live_fields_and_every_packet_byte() {
        // check.py compiles the unmodified pinned enum/context definitions,
        // selects only G14/V13.5 attributes and erases pointer pointees alone.
        let fixture = include_bytes!(env!("AGX_EXECUTION_CONTEXT_FIXTURE"));
        assert_eq!(fixture.len(), 3 * (8 + 12 + 64));
        for record in fixture.chunks_exact(8 + 12 + 64) {
            let address = u64::from_le_bytes(record[..8].try_into().unwrap());
            let words: alloc::vec::Vec<_> = record[8..20]
                .chunks_exact(4)
                .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
                .collect();
            let packet = queue::invalidate_context(
                region(address, 0x40).unwrap(),
                fields(words[0], words[1], words[2]),
            )
            .unwrap();
            assert_eq!(packet, record[20..]);
        }
    }
}
