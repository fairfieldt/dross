// SPDX-License-Identifier: GPL-2.0-only
//! Linux v6.12 a6xx_gmu_fw_load / a6xx_ucode_check_version and adreno_fw_create_bo.
//! Source/hash manifest: results/oneplus-6/port-20261111/graphics/references.json.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Empty,
    Unaligned,
    TooLarge,
    Truncated,
    UnsafeSqe,
}

/// A630 uses the legacy flat ITCM image, not the newer block-header format.
/// Validation grants no authority to load or execute the image.
pub fn gmu(image: &[u8]) -> Result<&[u8], Error> {
    if image.is_empty() {
        return Err(Error::Empty);
    }
    if image.len() % 4 != 0 {
        return Err(Error::Unaligned);
    }
    if image.len() > 0x8000 {
        return Err(Error::TooLarge);
    }
    Ok(image)
}

#[derive(Debug)]
pub struct Sqe<'a> {
    pub code: &'a [u8],
    pub version: u32,
    pub patch: u32,
}

/// The first container dword is excluded from GPU instructions. Reject SQE
/// revisions lacking the security fixes required by Linux for A630.
pub fn sqe(image: &[u8]) -> Result<Sqe<'_>, Error> {
    if image.len() % 4 != 0 {
        return Err(Error::Unaligned);
    }
    if image.len() < 16 {
        return Err(Error::Truncated);
    }
    let code = &image[4..];
    let version = u32::from_le_bytes(code[..4].try_into().unwrap());
    let patch = u32::from_le_bytes(code[8..12].try_into().unwrap());
    if !((version & 0xf == 0xa && patch & 0xf >= 1) || version & 0xfff >= 0x190) {
        return Err(Error::UnsafeSqe);
    }
    Ok(Sqe { code, version, patch })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gmu_requires_flat_aligned_itcm_extent() {
        assert_eq!(gmu(&[]), Err(Error::Empty));
        assert_eq!(gmu(&[0; 3]), Err(Error::Unaligned));
        assert_eq!(gmu(&[0; 0x8004]), Err(Error::TooLarge));
        assert_eq!(gmu(&[0; 0x8000]).unwrap().len(), 0x8000);
    }
    #[test]
    fn sqe_security_gate_uses_code_not_container_version() {
        let mut b = [0u8; 16];
        b[..4].copy_from_slice(&0x999u32.to_le_bytes());
        b[4..8].copy_from_slice(&0x189u32.to_le_bytes());
        assert_eq!(sqe(&b).unwrap_err(), Error::UnsafeSqe);
        b[4..8].copy_from_slice(&0x190u32.to_le_bytes());
        assert_eq!(sqe(&b).unwrap().code.len(), 12);
        b[4..8].copy_from_slice(&0x16au32.to_le_bytes());
        assert_eq!(sqe(&b).unwrap_err(), Error::UnsafeSqe);
        b[12..16].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(sqe(&b).unwrap().patch, 1);
    }
    #[test]
    fn sqe_truncation_and_misalignment() {
        assert_eq!(sqe(&[0; 12]).unwrap_err(), Error::Truncated);
        assert_eq!(sqe(&[0; 17]).unwrap_err(), Error::Unaligned);
    }
}
