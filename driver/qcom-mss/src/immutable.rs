//! Exact firmware extents inside immutable, zero page-padded boot modules.
//! Boot packer records logical bytes but Memory::module exposes whole pages.
use crate::{
    Error, Result,
    bundle::{Bundle, MAX_BYTES},
};
fn trim(input: &[u8], logical: usize) -> Result<&[u8]> {
    if logical == 0 || logical > input.len() {
        return Err(Error::Range);
    }
    if logical != input.len() {
        let rounded = logical.checked_add(4095).ok_or(Error::Overflow)? & !4095;
        if input.len() != rounded || input[logical..].iter().any(|b| *b != 0) {
            return Err(Error::Format);
        }
    }
    Ok(&input[..logical])
}
/// Full monolithic ELF32 Hexagon MBA. No destination is taken from the caller;
/// this only derives its signed file extent for fixed reserved-DDR staging.
pub fn mba(input: &[u8]) -> Result<&[u8]> {
    if input.len() > 1 << 20 || input.len() < 52 {
        return Err(Error::Range);
    }
    if u16::from_le_bytes(input[16..18].try_into().unwrap()) != 2
        || u16::from_le_bytes(input[18..20].try_into().unwrap()) != 164
        || u32::from_le_bytes(input[32..36].try_into().unwrap()) != 0
        || u16::from_le_bytes(input[48..50].try_into().unwrap()) != 0
    {
        return Err(Error::Format);
    }
    let image = qcom_mdt::Image::parse(input).map_err(|_| Error::Format)?;
    if image.is_split() || !image.programs().iter().any(|p| p.kind == 1 && p.memory != 0) {
        return Err(Error::Format);
    }
    let mut end = 0usize;
    for p in image.programs().iter().filter(|p| p.files != 0) {
        let stop = (p.offset as usize).checked_add(p.files as usize).ok_or(Error::Overflow)?;
        end = end.max(stop);
    }
    trim(input, end)
}
pub fn modem(input: &[u8]) -> Result<Bundle<'_>> {
    if input.len() < 24 || input.len() > MAX_BYTES {
        return Err(Error::Range);
    }
    let logical = usize::try_from(u64::from_le_bytes(input[16..24].try_into().unwrap())).map_err(|_| Error::Range)?;
    Bundle::parse(trim(input, logical)?)
}
#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    fn elf() -> alloc::vec::Vec<u8> {
        let mut b = vec![0; 8208];
        b[..7].copy_from_slice(b"\x7fELF\x01\x01\x01");
        b[16..18].copy_from_slice(&2u16.to_le_bytes());
        b[18..20].copy_from_slice(&164u16.to_le_bytes());
        b[20..24].copy_from_slice(&1u32.to_le_bytes());
        b[28..32].copy_from_slice(&52u32.to_le_bytes());
        b[40..42].copy_from_slice(&52u16.to_le_bytes());
        b[42..44].copy_from_slice(&32u16.to_le_bytes());
        b[44..46].copy_from_slice(&3u16.to_le_bytes());
        for (i, p) in [
            [0, 0, 0, 0, 148, 0, 0x07000000, 0],
            [0, 4096, 0, 0, 16, 4096, 0x02000000, 4096],
            [1, 8192, 0x4417000, 0x80e00000, 16, 32, 5, 4096],
        ]
        .iter()
        .enumerate()
        {
            for (j, w) in p.iter().enumerate() {
                b[52 + i * 32 + j * 4..56 + i * 32 + j * 4].copy_from_slice(&u32::to_le_bytes(*w));
            }
        }
        b[8192..].fill(0xa5);
        b
    }
    #[test]
    fn mba_exact_extent_and_zero_page_padding_are_equivalent() {
        let exact = elf();
        let mut padded = exact.clone();
        padded.resize(12288, 0);
        assert_eq!(mba(&exact).unwrap(), exact);
        assert_eq!(mba(&padded).unwrap(), exact);
        padded[9000] = 1;
        assert_eq!(mba(&padded), Err(Error::Format));
    }
    #[test]
    fn mba_rejects_truncation_split_and_oversized_padding() {
        let mut b = elf();
        b.resize(16384, 0);
        assert!(mba(&b).is_err());
        let mut b = elf();
        b.truncate(8207);
        assert!(mba(&b).is_err());
        let mut b = elf();
        b[18..20].copy_from_slice(&183u16.to_le_bytes());
        assert!(mba(&b).is_err());
    }
    #[test]
    fn bundle_page_padding_does_not_accept_hidden_records_or_data() {
        let mut b = vec![0; 74];
        b[..8].copy_from_slice(b"DROSSMSS");
        b[8..12].copy_from_slice(&1u32.to_le_bytes());
        b[12..16].copy_from_slice(&2u32.to_le_bytes());
        b[16..24].copy_from_slice(&74u64.to_le_bytes());
        b[24..26].copy_from_slice(&u16::MAX.to_le_bytes());
        b[32..40].copy_from_slice(&72u64.to_le_bytes());
        b[40..48].copy_from_slice(&1u64.to_le_bytes());
        b[56..64].copy_from_slice(&73u64.to_le_bytes());
        b[64..72].copy_from_slice(&1u64.to_le_bytes());
        b.resize(4096, 0);
        assert_eq!(modem(&b).unwrap().parts.len(), 2);
        b[74] = 1;
        assert!(modem(&b).is_err());
        b[74] = 0;
        b[16..24].copy_from_slice(&4097u64.to_le_bytes());
        assert!(modem(&b).is_err());
    }
}
