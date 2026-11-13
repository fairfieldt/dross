//! Read-only OS filesystem view on the physically qualified finite SDM845 UFS
//! transport. Its shared window is ordinary CPU RAM, never descriptor/DMA RAM.
//! Reads copy complete, validated one-block completions into that window. This
//! introduces no reset, writable view, metadata update or journal replay.
use crate::{Error, Refusal, Result, block::BlockDevice, hci::Hardware, probe::Probe, safety::View};
use dma_memory::DmaMemory;
/// fsd's cache can fetch a64KiB chunk, so its window must hold at least one.
pub const WINDOW_BYTES: usize = 65536;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OsPartition {
    SystemA,
    SystemB,
    OdmA,
    OdmB,
}
impl OsPartition {
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "system_a" => Ok(Self::SystemA),
            "system_b" => Ok(Self::SystemB),
            "odm_a" => Ok(Self::OdmA),
            "odm_b" => Ok(Self::OdmB),
            _ => Err(Error::Refused(Refusal::BadValue("partition"))),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::SystemA => "system_a",
            Self::SystemB => "system_b",
            Self::OdmA => "odm_a",
            Self::OdmB => "odm_b",
        }
    }
}
/// CPU copy destination only. It has no device-address or cache-maintenance API.
pub trait Window {
    fn len(&self) -> usize;
    fn write(&self, offset: usize, bytes: &[u8]);
}
pub struct PhoneDisk<H: Hardware, C: DmaMemory, W: Window> {
    probe: Probe<H, C>,
    window: W,
    view: View,
}
impl<H: Hardware, C: DmaMemory, W: Window> PhoneDisk<H, C, W> {
    /// Returns the actual transport on error so the caller retains ownership
    /// until a known healthy list stop or the independent finite boot reset.
    #[allow(clippy::result_large_err)]
    pub fn open(
        mut probe: Probe<H, C>,
        window: W,
        name: OsPartition,
    ) -> core::result::Result<Self, (Probe<H, C>, Error)> {
        if window.len() != WINDOW_BYTES {
            return Err((probe, Error::BadMemory));
        }
        let view = match probe.seal_os_readonly(name) {
            Ok(v) => v,
            Err(e) => return Err((probe, e)),
        };
        for offset in (0..WINDOW_BYTES).step_by(4096) {
            window.write(offset, &[0; 4096]);
        }
        Ok(Self { probe, window, view })
    }
    pub fn window(&self) -> &W {
        &self.window
    }
    pub fn stop(&mut self) -> Result<()> {
        self.probe.finish()
    }
    pub fn uncertain(&self) -> bool {
        self.probe.uncertain()
    }
    fn locate(&self, lba: u64, count: u32) -> Result<u64> {
        if count == 0
            || u64::from(count) * u64::from(self.view.block_size) > self.window.len() as u64
            || lba
                .checked_add(u64::from(count))
                .is_none_or(|end| end > self.view.blocks)
        {
            return Err(Error::OutOfRange);
        }
        self.view.first.checked_add(lba).ok_or(Error::OutOfRange)
    }
}
impl<H: Hardware, C: DmaMemory, W: Window> BlockDevice for PhoneDisk<H, C, W> {
    fn view(&self) -> &View {
        &self.view
    }
    fn read(&mut self, lba: u64, count: u32) -> Result<()> {
        let first = self.locate(lba, count)?;
        for i in 0..count {
            let bytes = self.probe.read_one(first + u64::from(i))?;
            self.window.write(i as usize * self.view.block_size as usize, &bytes);
        }
        Ok(())
    }
    fn write(&mut self, _lba: u64, _count: u32) -> Result<()> {
        Err(Error::ReadOnly)
    }
    // This type never submits writes. There is nothing to make persistent;
    // READ-only clients need no SYNCHRONIZE CACHE/device state change.
    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Superblock identity/feature inventory only; fsd still performs its complete
/// read-only mount checks. Offsets follow vendored lwext4 ext4_types.h's packed
/// ext4_sblock (same source fsd uses), not a claim that every feature is supported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ext4Metadata {
    pub block_bytes: u32,
    pub compatible: u32,
    pub incompatible: u32,
    pub readonly_compatible: u32,
}
pub fn ext4_metadata(first_block: &[u8]) -> Result<Ext4Metadata> {
    let superblock = first_block.get(1024..2048).ok_or(Error::Malformed)?;
    if u16::from_le_bytes(superblock[56..58].try_into().unwrap()) != 0xef53 {
        return Err(Error::Malformed);
    }
    let u32_at = |o| u32::from_le_bytes(superblock[o..o + 4].try_into().unwrap());
    let log_block_bytes = u32_at(24);
    if log_block_bytes > 2 {
        return Err(Error::Malformed);
    }
    let block_bytes = 1024u32 << log_block_bytes;
    Ok(Ext4Metadata {
        block_bytes,
        compatible: u32_at(92),
        incompatible: u32_at(96),
        readonly_compatible: u32_at(100),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn superblock_inspection_checks_length_magic_and_supported_block_size_without_mount_claim() {
        let mut block = [0; 4096];
        assert_eq!(ext4_metadata(&block), Err(Error::Malformed));
        block[1080..1082].copy_from_slice(&0xef53u16.to_le_bytes());
        block[1048..1052].copy_from_slice(&2u32.to_le_bytes());
        block[1116..1120].copy_from_slice(&0x12345678u32.to_le_bytes());
        block[1120..1124].copy_from_slice(&0x80u32.to_le_bytes());
        block[1124..1128].copy_from_slice(&0x400u32.to_le_bytes());
        assert_eq!(
            ext4_metadata(&block),
            Ok(Ext4Metadata {
                block_bytes: 4096,
                compatible: 0x12345678,
                incompatible: 0x80,
                readonly_compatible: 0x400
            })
        );
        assert_eq!(ext4_metadata(&block[..2047]), Err(Error::Malformed));
        for invalid in [3u32, 22, 31, 32, u32::MAX] {
            block[1048..1052].copy_from_slice(&invalid.to_le_bytes());
            assert_eq!(ext4_metadata(&block), Err(Error::Malformed));
        }
    }
}
