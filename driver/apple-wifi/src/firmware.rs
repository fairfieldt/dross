//! Source-pinned BCM4387 firmware filename selection from actual chip/OTP and
//! loader-supplied board data. Filename selection is not firmware verification.
use crate::{Error, Result, le32};
use alloc::{
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};

pub const EXPECTED_PCI_VENDOR: u16 = 0x14e4;
pub const EXPECTED_PCI_DEVICE: u16 = 0x4433;
pub const CHIP_ID: u32 = 0x4387;
pub const EXPECTED_BOARD: &str = "apple,hokkaido";
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Otp {
    module: String,
    vendor: String,
    version: String,
}
impl Otp {
    /// SYS_VENDOR tuple0x15: LE header8 then two terminated strings. Reject
    /// truncation, duplicate keys and path components before naming any file.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut rest = bytes;
        let mut found = None;
        while !rest.is_empty() {
            if rest[0] == 0 {
                break;
            }
            if rest.len() < 2 {
                return Err(Error::Truncated);
            }
            let len = rest[1] as usize;
            if rest.len() < 2 + len {
                return Err(Error::Truncated);
            }
            if rest[0] == 0x15 {
                if found.is_some() {
                    return Err(Error::Malformed);
                }
                found = Some(Self::sys_vendor(&rest[2..2 + len])?);
            }
            rest = &rest[2 + len..];
        }
        found.ok_or(Error::Unsupported)
    }
    fn sys_vendor(data: &[u8]) -> Result<Self> {
        if data.len() < 6 {
            return Err(Error::Truncated);
        }
        if le32(data, 0) != 8 {
            return Err(Error::Malformed);
        }
        let first = data[4..].iter().position(|b| *b == 0).ok_or(Error::Malformed)? + 4;
        let start = first + 1;
        let end =
            data.get(start..).ok_or(Error::Malformed)?.iter().position(|b| *b == 0).ok_or(Error::Malformed)? + start;
        let board = core::str::from_utf8(&data[start..end]).map_err(|_| Error::Malformed)?;
        let (mut module, mut vendor, mut version) = (None, None, None);
        for entry in board.split_ascii_whitespace() {
            let (tag, value) = entry.split_once('=').ok_or(Error::Malformed)?;
            if tag.len() != 1 || value.len() > 15 || value.is_empty() {
                return Err(Error::Malformed);
            }
            let destination = match tag {
                "M" => Some(&mut module),
                "V" => Some(&mut vendor),
                "m" => Some(&mut version),
                _ => None,
            };
            if let Some(destination) = destination {
                component(value)?;
                if destination.is_some() {
                    return Err(Error::Malformed);
                }
                *destination = Some(value.to_string());
            }
        }
        Ok(Self {
            module: module.ok_or(Error::Malformed)?,
            vendor: vendor.ok_or(Error::Malformed)?,
            version: version.ok_or(Error::Malformed)?,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Code,
    Nvram,
    Clm,
    Txcap,
}
impl FileKind {
    fn suffix(self) -> &'static str {
        match self {
            Self::Code => "bin",
            Self::Nvram => "txt",
            Self::Clm => "clm_blob",
            Self::Txcap => "txcap_blob",
        }
    }
}
pub struct Selection {
    pub observed_chip_revision: u8,
    variants: Vec<String>,
}
impl Selection {
    /// All inputs are observed values, never DTS placeholder MAC/antenna values.
    /// This first Apple backend only accepts J413's hokkaido board family.
    pub fn bcm4387(chip: u32, revision: u8, board: &str, antenna: &str, otp: &Otp) -> Result<Self> {
        if chip != CHIP_ID || revision >= 32 || board != EXPECTED_BOARD {
            return Err(Error::Unsupported);
        }
        component(antenna)?;
        if antenna == "XX" {
            return Err(Error::Malformed);
        }
        // pcie.c maps the 32-bit BCM4387 revision mask to 4387C2 (0xffffffff).
        let variants = vec![
            format!("{board}-{}-{}-{}-{antenna}", otp.module, otp.vendor, otp.version),
            format!("{board}-{}-{}-{}", otp.module, otp.vendor, otp.version),
            format!("{board}-{}-{}", otp.module, otp.vendor),
            format!("{board}-{}", otp.module),
            format!("{board}-{antenna}"),
            board.to_string(),
        ];
        Ok(Self { observed_chip_revision: revision, variants })
    }
    /// Same ordered specificity as pinned pcie.c/firmware.c, including generic
    /// final fallback. A future loader must independently require the correct
    /// NVRAM/calibration/regulatory assets before granting RF operation.
    pub fn candidates(&self, kind: FileKind) -> Vec<String> {
        let suffix = kind.suffix();
        let mut out: Vec<_> = self.variants.iter().map(|v| format!("brcm/brcmfmac4387c2-pcie.{v}.{suffix}")).collect();
        out.push(format!("brcm/brcmfmac4387c2-pcie.{suffix}"));
        out
    }
}
fn component(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 63
        || !value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        || value == "."
        || value == ".."
    {
        return Err(Error::Malformed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tuple(board: &[u8]) -> Vec<u8> {
        let mut body = vec![8, 0, 0, 0];
        body.extend_from_slice(b"chip\0");
        body.extend_from_slice(board);
        body.push(0);
        let mut out = vec![0x15, body.len() as u8];
        out.extend_from_slice(&body);
        out.push(0);
        out
    }
    #[test]
    fn otp_and_apple_specific_selection_require_real_data_and_reject_path_injection() {
        let b = tuple(b"M=RASP V=m m=6.11");
        let otp = Otp::parse(&b).unwrap();
        let s = Selection::bcm4387(CHIP_ID, 7, EXPECTED_BOARD, "X3", &otp).unwrap();
        assert!(Selection::bcm4387(4387, 7, EXPECTED_BOARD, "X3", &otp).is_err());
        assert!(Selection::bcm4387(CHIP_ID, 32, EXPECTED_BOARD, "X3", &otp).is_err());
        let names = s.candidates(FileKind::Nvram);
        assert_eq!(names.len(), 7);
        assert_eq!(names[0], "brcm/brcmfmac4387c2-pcie.apple,hokkaido-RASP-m-6.11-X3.txt");
        assert_eq!(names[5], "brcm/brcmfmac4387c2-pcie.apple,hokkaido.txt");
        assert_eq!(names[6], "brcm/brcmfmac4387c2-pcie.txt");
        assert!(Selection::bcm4387(CHIP_ID, 7, EXPECTED_BOARD, "XX", &otp).is_err());
        assert!(Selection::bcm4387(CHIP_ID, 7, EXPECTED_BOARD, "../X3", &otp).is_err());
        for bad in [b"M=RASP V=m m=6.11 M=OTHER".as_slice(), b"M=../../x V=m m=6.11", b"M=RASP V=m", b"M=RASP V=m m="] {
            assert!(Otp::parse(&tuple(bad)).is_err());
        }
        for end in 0..b.len() - 1 {
            assert!(Otp::parse(&b[..end]).is_err());
        }
    }
}
